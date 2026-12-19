//! Tavily 的 MCP 搜索客户端。只实现本程序使用的 Streamable HTTP 握手和单次工具调用。

use crate::render::web_url;
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const ENDPOINT: &str = "https://mcp.tavily.com/mcp/";
const VERSION: &str = "2025-06-18";
const LIMIT: usize = 512 * 1024;
const MAX_RESULTS: usize = 20;
const MAX_IMAGES: usize = 8;
const MAX_QUERY_CHARS: usize = 400;
const IMAGE_TITLE_CHARS: usize = 200;
const IMAGE_DESCRIPTION_CHARS: usize = 300;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Source {
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub published_date: Option<String>,
}

/// Tavily 随搜索结果返回的一张网络图片。只保留展示所需的字段。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Image {
    #[serde(default)]
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub description: String,
}

pub async fn search(key: &str, query: &str) -> Result<Vec<Source>, String> {
    let client = client().build().map_err(|_| "无法建立 Tavily 连接。")?;
    search_at(client, ENDPOINT, key, query).await
}

pub async fn search_images(key: &str, query: &str) -> Result<Vec<Image>, String> {
    let client = client().build().map_err(|_| "无法建立 Tavily 连接。")?;
    images_at(client, ENDPOINT, key, query).await
}

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
}

async fn search_at(client: Client, endpoint: &str, key: &str, query: &str) -> Result<Vec<Source>, String> {
    let result = call_at(client, endpoint, key, json!({
        "query": query.chars().take(MAX_QUERY_CHARS).collect::<String>(),
        "max_results": MAX_RESULTS,
        "search_depth": "advanced",
        "include_images": false,
        "include_raw_content": false
    })).await?;
    sources(result)
}

async fn images_at(client: Client, endpoint: &str, key: &str, query: &str) -> Result<Vec<Image>, String> {
    let result = call_at(client, endpoint, key, json!({
        "query": query.chars().take(MAX_QUERY_CHARS).collect::<String>(),
        "max_results": 5,
        "search_depth": "basic",
        "include_images": true,
        "include_image_descriptions": true,
        "include_raw_content": false
    })).await?;
    images(result)
}

/// 一次 MCP 握手 + 一次 `tavily_search` 工具调用，返回工具结果的 JSON。
async fn call_at(client: Client, endpoint: &str, key: &str, arguments: Value) -> Result<Value, String> {
    if key.trim().is_empty() {
        return Err("请先在模型与搜索中填写 Tavily API Key。".to_owned());
    }
    let mut session = Session { client, endpoint, key: key.trim(), version: VERSION.to_owned(), id: None };
    let response = session.post(json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"AI Tool","version":env!("CARGO_PKG_VERSION")}}
    })).await?;
    session.id = response.headers().get("mcp-session-id")
        .and_then(|value| value.to_str().ok()).map(str::to_owned);
    let init = read_reply(response, 1).await?;
    session.version = init["protocolVersion"].as_str()
        .filter(|version| matches!(*version, "2025-03-26" | VERSION | "2025-11-25"))
        .ok_or("Tavily 返回了当前版本不支持的 MCP 协议。")?.to_owned();
    session.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await?;
    let response = session.post(json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"tavily_search","arguments":arguments}
    })).await?;
    let result = read_reply(response, 2).await;
    if let Some(id) = &session.id {
        let _ = session.client.delete(endpoint).bearer_auth(session.key)
            .header("Mcp-Session-Id", id).header("MCP-Protocol-Version", &session.version)
            .timeout(Duration::from_secs(1)).send().await;
    }
    result
}

struct Session<'a> {
    client: Client,
    endpoint: &'a str,
    key: &'a str,
    version: String,
    id: Option<String>,
}

impl Session<'_> {
    async fn post(&self, message: Value) -> Result<Response, String> {
        let mut request = self.client.post(self.endpoint)
            .bearer_auth(self.key)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", &self.version)
            .json(&message);
        if let Some(id) = &self.id {
            request = request.header("Mcp-Session-Id", id);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_timeout() { "Tavily 搜索超时。".to_owned() } else { "无法连接 Tavily MCP。".to_owned() }
        })?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err("Tavily 拒绝了当前 API Key。".to_owned()),
            429 | 432 | 433 => Err("Tavily 搜索受到速率或额度限制。".to_owned()),
            status => Err(format!("Tavily MCP 返回 HTTP {status}。")),
        }
    }
}

async fn read_reply(mut response: Response, id: u64) -> Result<Value, String> {
    let stream = response.headers().get(reqwest::header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"text/event-stream"));
    let mut body = Vec::new();
    let mut event = Vec::new();
    let mut consumed = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取 Tavily MCP 响应失败。")? {
        consumed += chunk.len();
        if consumed > LIMIT {
            return Err("Tavily 返回了过长的响应。".to_owned());
        }
        body.extend_from_slice(&chunk);
        if stream {
            while let Some(end) = body.iter().position(|byte| *byte == b'\n') {
                let line = &body[..end];
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if let Some(value) = line.strip_prefix(b"data:") {
                    event.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
                    event.push(b'\n');
                } else if line.is_empty() && !event.is_empty() {
                    if let Ok(reply) = serde_json::from_slice::<Value>(&event) {
                        if reply["id"].as_u64() == Some(id) {
                            return result(reply, id);
                        }
                    }
                    event.clear();
                }
                body.drain(..=end);
            }
        }
    }
    if stream {
        return Err("Tavily MCP 流在工具响应前结束。".to_owned());
    }
    result(serde_json::from_slice(&body).map_err(|_| "Tavily MCP 响应不是有效 JSON。")?, id)
}

fn result(mut reply: Value, id: u64) -> Result<Value, String> {
    if reply["id"].as_u64() != Some(id) || !reply["error"].is_null() || !reply["result"].is_object() {
        return Err("Tavily MCP 拒绝了请求或响应不完整。".to_owned());
    }
    Ok(reply["result"].take())
}

fn sources(result: Value) -> Result<Vec<Source>, String> {
    if result["isError"] == true {
        return Err("Tavily 搜索未成功，请检查密钥、额度和搜索词。".to_owned());
    }
    let structured = |value: &Value| serde_json::from_value::<Vec<Source>>(value["results"].clone()).ok();
    let mut found = structured(&result["structuredContent"]).unwrap_or_default();
    if found.is_empty() {
        if let Some(content) = result["content"].as_array() {
            for text in content.iter().filter_map(|item| item["text"].as_str()) {
                if let Some(parsed) = serde_json::from_str(text).ok().and_then(|value| structured(&value)) {
                    found.extend(parsed);
                } else {
                    found.extend(parse_text(text));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|source| web_url(&source.url) && seen.insert(source.url.clone()));
    found.truncate(MAX_RESULTS);
    for source in &mut found {
        source.title = source.title.chars().take(250).collect();
        source.content = source.content.chars().take(1400).collect();
    }
    if found.is_empty() {
        return Err("Tavily 没有返回可引用的搜索结果。".to_owned());
    }
    Ok(found)
}

fn images(result: Value) -> Result<Vec<Image>, String> {
    if result["isError"] == true {
        return Err("Tavily 图片搜索未成功，请检查密钥、额度和搜索词。".to_owned());
    }
    let mut found = Vec::new();
    collect_images(&result["structuredContent"], &mut found);
    if found.is_empty() {
        if let Some(content) = result["content"].as_array() {
            for text in content.iter().filter_map(|item| item["text"].as_str()) {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    collect_images(&parsed, &mut found);
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|image| crate::render::image_url(&image.url) && seen.insert(image.url.clone()));
    found.truncate(MAX_IMAGES);
    for image in &mut found {
        image.title = compact_text(&image.title).chars().take(IMAGE_TITLE_CHARS).collect();
        image.description = compact_text(&image.description).chars().take(IMAGE_DESCRIPTION_CHARS).collect();
    }
    if found.is_empty() {
        return Err("Tavily 没有返回可用的图片。".to_owned());
    }
    Ok(found)
}

fn collect_images(value: &Value, found: &mut Vec<Image>) {
    if let Some(items) = value["images"].as_array() {
        for item in items {
            let parsed = if let Some(url) = item.as_str() {
                Some(Image { title: String::new(), url: url.to_owned(), description: String::new() })
            } else {
                serde_json::from_value::<Image>(item.clone()).ok()
            };
            if let Some(image) = parsed {
                if !image.url.trim().is_empty() {
                    found.push(image);
                }
            }
        }
    }
    if let Some(results) = value["results"].as_array() {
        for result in results {
            collect_images(result, found);
        }
    }
}

fn compact_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_text(text: &str) -> Vec<Source> {
    let Some((_, results)) = text.split_once("Detailed Results:") else { return Vec::new(); };
    results.trim().split("\n\n").filter_map(|item| {
        let mut title = "";
        let mut url = "";
        for line in item.lines() {
            if let Some(value) = line.strip_prefix("Title: ") { title = value; }
            if let Some(value) = line.strip_prefix("URL: ") { url = value; }
            if line.starts_with("Content: ") { break; }
        }
        if url.is_empty() { return None; }
        Some(Source {
            title: title.to_owned(),
            url: url.trim().to_owned(),
            content: item.split_once("Content: ").map_or("", |(_, content)| content).to_owned(),
            published_date: None,
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn reads_formatted_and_structured_results_and_rejects_unusable_urls() {
        let text = "Detailed Results:\n\nTitle: Example\nID: a\nURL: https://example.com/one\nContent: One\n\nTitle: Two\nURL: https://example.com/two\nContent: Two";
        let found = sources(json!({"content":[{"type":"text","text":text}]})).unwrap();
        assert_eq!(found[1].title, "Two");
        let found = sources(json!({"structuredContent":{"results":[
            {"title":"Unsafe","url":"file:///x"},{"title":"Valid","url":"https://example.com"}
        ]}})).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Valid");
        assert!(sources(json!({"isError":true,"content":[]})).is_err());
    }

    #[test]
    fn keeps_up_to_twenty_sources() {
        let results: Vec<_> = (1..=20).map(|index| json!({
            "title": format!("Result {index}"),
            "url": format!("https://example.com/{index}")
        })).collect();
        let found = sources(json!({"structuredContent":{"results":results}})).unwrap();
        assert_eq!(found.len(), 20);
        assert_eq!(found[19].url, "https://example.com/20");
    }

    #[test]
    #[ignore = "需要访问本机 HTTP 回环端口"]
    fn performs_handshake_and_reads_a_streamed_tool_result() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/mcp/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for expected in ["initialize", "notifications/initialized", "tools/call", "DELETE"] {
                let (stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut stream = BufReader::new(stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    if line == "\r\n" { break; }
                    assert!(!line.is_empty());
                    headers.push_str(&line);
                }
                let normalized = headers.to_ascii_lowercase();
                assert!(normalized.contains("authorization: bearer fake-test-key\r\n"));
                if expected != "initialize" {
                    assert!(normalized.contains("mcp-session-id: test-session\r\n"));
                }
                if expected == "DELETE" {
                    assert!(headers.starts_with("DELETE /mcp/"));
                } else {
                    let length: usize = normalized.lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .unwrap().parse().unwrap();
                    let mut bytes = vec![0; length];
                    stream.read_exact(&mut bytes).unwrap();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["method"], expected);
                    if expected == "tools/call" {
                        assert_eq!(body["params"]["name"], "tavily_search");
                        assert_eq!(body["params"]["arguments"]["query"], "synthetic query");
                        assert_eq!(body["params"]["arguments"]["max_results"], 20);
                        assert_eq!(body["params"]["arguments"]["search_depth"], "advanced");
                    }
                }
                let (status, content_type, extra, body) = match expected {
                    "initialize" => ("200 OK", "application/json", "Mcp-Session-Id: test-session\r\n",
                        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}"#),
                    "tools/call" => ("200 OK", "text/event-stream", "",
                        "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\r\ndata: \"result\":{\"structuredContent\":{\"results\":[{\"title\":\"Synthetic result\",\"url\":\"https://example.com/one\"}]}}}\r\n\r\n"),
                    _ => ("202 Accepted", "application/json", "", ""),
                };
                write!(stream.get_mut(), "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let test_client = client().no_proxy().build().unwrap();
        let found = runtime.block_on(search_at(test_client, &endpoint, "fake-test-key", "synthetic query")).unwrap();
        server.join().unwrap();
        assert_eq!(found[0].url, "https://example.com/one");
    }

    #[test]
    fn image_results_come_from_structured_or_json_text_and_only_keep_https_urls() {
        let found = images(json!({"structuredContent":{"images":[
            {"url":"https://example.com/a.png","title":"  A   title ","description":" desc "},
            {"url":"http://example.com/plain.png","title":"http"},
            {"url":"javascript:alert(1)","title":"bad"},
            {"url":"https://example.com/a.png","title":"repeat"}
        ]}})).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://example.com/a.png");
        assert_eq!(found[0].title, "A title");
        assert_eq!(found[0].description, "desc");

        let text = json!({"images":[{"url":"https://example.com/b.png"}, "https://example.com/c.png"]}).to_string();
        let found = images(json!({"content":[{"type":"text","text":text}]})).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].title, "");
    }

    #[test]
    fn images_keep_at_most_eight_usable_links() {
        let list: Vec<_> = (1..=12).map(|index| json!({
            "url": format!("https://example.com/{index}.png"), "title": "x"
        })).collect();
        let found = images(json!({"structuredContent":{"images":list}})).unwrap();
        assert_eq!(found.len(), MAX_IMAGES);
        assert_eq!(found[7].url, "https://example.com/8.png");
        let error = images(json!({"structuredContent":{"images":[{"url":"http://example.com/bad.png"}]}})).unwrap_err();
        assert!(error.contains("没有返回可用的图片"));
        assert!(images(json!({"isError":true,"images":[]})).is_err());
    }

    #[test]
    #[ignore = "需要真实密钥与网络"]
    fn live_image_search_returns_usable_image_links() {
        let settings = crate::settings::Settings::load_or_create().expect("应能读到配置");
        assert!(
            settings.search_configured(),
            "先在 {} 里填 tavily_api_key",
            crate::settings::Settings::path().display()
        );
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let found = runtime.block_on(search_images(&settings.tavily_api_key, "Rust 吉祥物 Ferris"))
            .expect("真实图片搜索应当成功");
        assert!(!found.is_empty());
        for image in &found {
            assert!(crate::render::image_url(&image.url), "图片地址必须是 https：{}", image.url);
        }
        for (index, image) in found.iter().enumerate() {
            eprintln!("{}. {} — {}", index + 1, image.title, image.url);
        }
    }
}
