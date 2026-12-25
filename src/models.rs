//! 获取 OpenAI 兼容供应商的模型列表。

use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const FORMAT_ERROR: &str = r#"模型列表返回格式不对：需要 OpenAI 兼容的 {"data":[{"id":"..."}]}。"#;

pub fn models_url(endpoint: &str) -> Result<String, String> {
    let base = endpoint.trim().trim_end_matches('/');
    if base.is_empty() || !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("请填写以 http:// 或 https:// 开头的 API 端点。".to_owned());
    }
    Ok(format!("{base}/models"))
}

pub fn parse_models(body: &[u8]) -> Result<Vec<String>, String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| FORMAT_ERROR.to_owned())?;
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| FORMAT_ERROR.to_owned())?;
    if data.is_empty() {
        return Err("这个供应商返回了空的模型列表。".to_owned());
    }
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for item in data {
        if let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) {
            if !id.is_empty() && seen.insert(id.to_owned()) {
                models.push(id.to_owned());
            }
        }
    }
    if models.is_empty() {
        return Err(FORMAT_ERROR.to_owned());
    }
    Ok(models)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("无法启动模型列表请求：{error}"))
}

fn snippet(body: &str, key: &str) -> String {
    let key = key.trim();
    let redacted = if key.is_empty() {
        body.to_owned()
    } else {
        body.replace(key, "[已隐藏]")
    };
    let folded = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    folded.chars().take(200).collect()
}

pub fn fetch_models(endpoint: &str, api_key: &str) -> Result<Vec<String>, String> {
    if api_key.trim().is_empty() {
        return Err("请先填写 API Key。".to_owned());
    }
    models_url(endpoint)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("无法启动模型列表请求：{error}"))?;
    let client = client()?;
    // 校验过端点后交给 fetch_at 统一拼接 /models，避免重复拼接。
    runtime.block_on(fetch_at(&client, endpoint, api_key))
}

pub(crate) async fn fetch_at(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    let url = models_url(endpoint)?;
    let key = api_key.trim();
    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {key}"))
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "获取模型列表超时。".to_owned()
            } else {
                format!("无法连接供应商：{error}")
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let detail = snippet(&body, key);
        let reason = match status.as_u16() {
            401 | 403 => format!("获取模型列表失败（HTTP {status}）：请检查 API Key。"),
            404 => format!(
                "获取模型列表失败（HTTP 404）：请检查 API 端点是否为网关根地址（通常以 /v1 结束），不要填到 /chat/completions。"
            ),
            _ => format!("获取模型列表失败（HTTP {status}）"),
        };
        return Err(if detail.is_empty() {
            reason
        } else {
            format!("{reason} {detail}")
        });
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("读取模型列表失败：{error}"))?;
    parse_models(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn spawn_once(response: String) -> (String, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(String::new()));
        let sink = captured.clone();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            *sink.lock().unwrap() = String::from_utf8_lossy(&request).into_owned();
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        (format!("http://{addr}/v1"), captured)
    }

    fn http_response(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[test]
    fn models_url_trims_whitespace_and_trailing_slashes() {
        assert_eq!(models_url(" https://api.x.com/v1/// ").unwrap(), "https://api.x.com/v1/models");
        assert_eq!(models_url("http://127.0.0.1:9").unwrap(), "http://127.0.0.1:9/models");
    }

    #[test]
    fn models_url_rejects_non_http_endpoints() {
        assert!(models_url("").is_err());
        assert!(models_url("ftp://x/v1").is_err());
    }

    #[test]
    fn parse_models_accepts_openai_list_and_dedupes_in_order() {
        let body = br#"{"data":[{"id":" a "},{"id":"a"},{"id":"b"},{"id":"c"}]}"#;
        assert_eq!(parse_models(body).unwrap(), vec!["a", "b", "c"]);
    }

    #[test]
    fn parse_models_reports_errors_for_bad_shape_and_empty_list() {
        assert!(parse_models(br#"{"data":[]}"#).unwrap_err().contains("空的模型列表"));
        assert!(parse_models(br#"{"objects":[{"id":"a"}]}"#).unwrap_err().contains("格式不对"));
        assert!(parse_models(br#"{"data":[{"id":123}]}"#).unwrap_err().contains("格式不对"));
        assert!(parse_models(b"not json").unwrap_err().contains("格式不对"));
        assert!(parse_models(br#"{"data":[{"id":""},{"id":" "}]}"#).unwrap_err().contains("格式不对"));
    }

    #[test]
    fn fetch_models_sends_get_models_with_bearer_token() {
        let body = r#"{"data":[{"id":"m-1"}]}"#;
        let (endpoint, captured) = spawn_once(http_response("200 OK", "application/json", body));
        let client = test_client();
        let out = runtime().block_on(fetch_at(&client, &endpoint, " sk-test ")).unwrap();
        assert_eq!(out, vec!["m-1"]);
        let request = captured.lock().unwrap().clone();
        assert!(request.starts_with("GET /v1/models HTTP/1.1"), "{request}");
        assert!(request.to_lowercase().contains("authorization: bearer sk-test"), "{request}");
    }

    #[test]
    fn fetch_models_maps_http_errors_and_never_echoes_key() {
        let client = test_client();
        let sent = "sk-sent-secret";

        let (endpoint, _) = spawn_once(http_response(
            "401 Unauthorized",
            "application/json",
            r#"{"error":"bad key sk-sent-secret"}"#,
        ));
        let err = runtime().block_on(fetch_at(&client, &endpoint, sent)).unwrap_err();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(err.contains("API Key"), "{err}");
        assert!(!err.contains(sent), "{err}");

        let (endpoint, _) = spawn_once(http_response("403 Forbidden", "text/plain", "denied"));
        let err = runtime().block_on(fetch_at(&client, &endpoint, sent)).unwrap_err();
        assert!(err.contains("HTTP 403") && err.contains("API Key"), "{err}");

        let (endpoint, _) = spawn_once(http_response("404 Not Found", "text/plain", "missing"));
        let err = runtime().block_on(fetch_at(&client, &endpoint, sent)).unwrap_err();
        assert!(err.contains("网关根地址") && err.contains("/v1"), "{err}");

        let (endpoint, _) = spawn_once(http_response(
            "500 Internal Server Error",
            "text/plain",
            "line one\nline two\nthird",
        ));
        let err = runtime().block_on(fetch_at(&client, &endpoint, sent)).unwrap_err();
        assert!(err.contains("HTTP 500"), "{err}");
        assert!(!err.contains('\n'), "{err}");
        let snippet = err.split_once('：').map(|(_, tail)| tail).unwrap_or(&err);
        assert!(snippet.chars().count() <= 200, "{err}");

        let (endpoint, _) = spawn_once(http_response("200 OK", "application/json", "not json"));
        let err = runtime().block_on(fetch_at(&client, &endpoint, sent)).unwrap_err();
        assert!(err.contains("格式不对"), "{err}");
    }

    #[test]
    fn fetch_models_requires_key_before_network() {
        let err = fetch_models("http://127.0.0.1:9/v1", "  ").unwrap_err();
        assert_eq!(err, "请先填写 API Key。");
    }

    #[test]
    fn fetch_models_reports_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(300));
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(50))
            .build()
            .unwrap();
        let err = runtime()
            .block_on(fetch_at(&client, &format!("http://{addr}/v1"), "sk-x"))
            .unwrap_err();
        assert!(err.contains("超时"), "{err}");
    }
}
