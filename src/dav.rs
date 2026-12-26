//! WebDAV 上的文件搬运：GET / PUT / DELETE / MKCOL。
//!
//! 设置同步（[`crate::webdav`]）只碰一个 `settings.json`，会话同步要搬很多
//! 文件，所以这里单独一层最小的文件客户端：不解析 PROPFIND，目录由索引
//! 里的清单自己给出来。

use std::collections::HashSet;

use reqwest::{Client, Method, StatusCode, Url};
use tokio::runtime::Runtime;

/// 一次同步用的远端文件客户端。
pub struct Dav {
    client: Client,
    base: Url,
    username: String,
    password: String,
    runtime: Runtime,
    request_timeout: Option<std::time::Duration>,
    /// 已经确认存在的目录，避免每次上传都重复 MKCOL。
    ready: HashSet<String>,
}

impl Dav {
    pub fn new(url: &str, username: &str, password: &str) -> Result<Self, String> {
        let base = folder(url)?;
        let client = Client::builder()
            .build()
            .map_err(|_| "无法创建 WebDAV 客户端。".to_owned())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法启动 WebDAV 同步线程。".to_owned())?;
        Ok(Self {
            client,
            base,
            username: username.to_owned(),
            password: password.to_owned(),
            runtime,
            request_timeout: None,
            ready: HashSet::new(),
        })
    }

    pub fn with_request_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    /// 只把 `base` 这个目录本身建出来：设置页的连通性检测要用它，
    /// 建目录失败时给出比「上传失败 HTTP 409」更能说明问题的话。
    pub fn create_base(&mut self) -> Result<(), String> {
        let url = self.base.clone();
        let status = self
            .runtime
            .block_on(async { self.request(Method::from_bytes(b"MKCOL").unwrap(), url).send().await })
            .map_err(network_error)?
            .status();
        match status {
            status if status.is_success() => Ok(()),
            StatusCode::METHOD_NOT_ALLOWED => Ok(()),
            StatusCode::UNAUTHORIZED => Err("账号或密码不对（HTTP 401）。".to_owned()),
            StatusCode::FORBIDDEN => Err("没有创建目录的权限（HTTP 403）。".to_owned()),
            StatusCode::NOT_FOUND => Err("上级目录不存在（HTTP 404）。".to_owned()),
            StatusCode::CONFLICT => Err("上级目录不存在，或者服务器不允许在这里建子目录（HTTP 409）。".to_owned()),
            status => Err(format!("WebDAV 返回了 HTTP {}。", status.as_u16())),
        }
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        let path = path.trim_start_matches('/');
        if path.is_empty() || path.split('/').any(|part| part == ".." || part == "." || part.is_empty()) {
            return Err("同步路径不合法。".to_owned());
        }
        self.base.join(path).map_err(|_| "同步路径不合法。".to_owned())
    }

    fn request(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        let request = self.client.request(method, url).header("Cache-Control", "no-cache");
        let request = if let Some(timeout) = self.request_timeout { request.timeout(timeout) } else { request };
        if self.username.is_empty() && self.password.is_empty() {
            request
        } else {
            request.basic_auth(&self.username, Some(&self.password))
        }
    }

    /// 逐级建出 `path` 的父目录；409/405 视为已经存在。
    pub fn ensure(&mut self, path: &str) -> Result<(), String> {
        let mut chain = String::new();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !chain.is_empty() {
                chain.push('/');
            }
            chain.push_str(part);
            if self.ready.contains(&chain) {
                continue;
            }
            let mut url = self.url(&chain)?;
            if !url.path().ends_with('/') {
                url.set_path(&format!("{}/", url.path()));
            }
            let status = self
                .runtime
                .block_on(async { self.request(Method::from_bytes(b"MKCOL").unwrap(), url).send().await })
                .map_err(network_error)?
                .status();
            if status.is_success()
                || status == StatusCode::METHOD_NOT_ALLOWED
                || status == StatusCode::CONFLICT
                || status == StatusCode::NOT_FOUND
            {
                self.ready.insert(chain.clone());
                continue;
            }
            return Err(format!("无法创建远端目录 {}（HTTP {}）。", chain, status.as_u16()));
        }
        Ok(())
    }

    pub fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        let url = self.url(path)?;
        let response = self
            .runtime
            .block_on(async { self.request(Method::GET, url).send().await })
            .map_err(network_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::OK => {
                let bytes = self
                    .runtime
                    .block_on(response.bytes())
                    .map_err(network_error)?;
                Ok(Some(bytes.to_vec()))
            }
            status => Err(format!("读取远端文件失败（HTTP {}）。", status.as_u16())),
        }
    }

    pub fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.ensure(path)?;
        let url = self.url(path)?;
        let response = self
            .runtime
            .block_on(async {
                self.request(Method::PUT, url)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes.to_vec())
                    .send().await
            })
            .map_err(network_error)?;
        match response.status() {
            status if status.is_success() => Ok(()),
            status => Err(format!("上传远端文件失败（HTTP {}）。", status.as_u16())),
        }
    }

    pub fn delete(&mut self, path: &str) -> Result<(), String> {
        let url = self.url(path)?;
        let response = self
            .runtime
            .block_on(async { self.request(Method::DELETE, url).send().await })
            .map_err(network_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(()),
            StatusCode::MULTI_STATUS => Err("远端目录仅部分删除（HTTP 207），将重试。".to_owned()),
            status if status.is_success() => Ok(()),
            status => Err(format!("删除远端文件失败（HTTP {}）。", status.as_u16())),
        }
    }

    /// 把远端的旧消息段改名到 MIME 安全的扩展名。部分 IIS WebDAV 拒绝 GET
    /// `.jsonl`（404.3），但同目录的 `.json` 可以正常下载。
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let from_url = self.url(from)?;
        let to_url = self.url(to)?;
        // RFC 4918 要求绝对 URI，但 IIS 在反向代理后可能拒绝异主机绝对地址
        // （400.1）；先试标准形式，再退回同源路径形式。
        let destinations = [to_url.as_str().to_owned(), to_url.path().to_owned()];
        let mut last = StatusCode::BAD_REQUEST;
        for destination in destinations {
            let response = self
                .runtime
                .block_on(async {
                    self.request(Method::from_bytes(b"MOVE").unwrap(), from_url.clone())
                        .header("Destination", destination)
                        .header("Overwrite", "F")
                        .send()
                        .await
                })
                .map_err(network_error)?;
            let status = response.status();
            if status.is_success() {
                return Ok(());
            }
            last = status;
            if status != StatusCode::BAD_REQUEST {
                break;
            }
        }
        match last {
            StatusCode::UNAUTHORIZED => Err("账号或密码不对（HTTP 401）。".to_owned()),
            StatusCode::FORBIDDEN => Err("没有重命名远端文件的权限（HTTP 403）。".to_owned()),
            StatusCode::NOT_FOUND => Err("旧消息段不存在（HTTP 404）。".to_owned()),
            StatusCode::PRECONDITION_FAILED => Err("目标消息段已存在（HTTP 412）。".to_owned()),
            status => Err(format!("重命名远端文件失败（HTTP {}）。", status.as_u16())),
        }
    }
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "访问 WebDAV 超时。".to_owned()
    } else if error.is_connect() {
        "连不上 WebDAV 服务器。".to_owned()
    } else {
        "访问 WebDAV 时网络出错。".to_owned()
    }
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// 从用户填的地址推出 WebDAV 目录；只接受 https（回环地址允许 http）。
pub fn folder(input: &str) -> Result<Url, String> {
    let mut url = Url::parse(input).map_err(|_| "请输入完整的 WebDAV 地址。".to_owned())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("地址里不要带用户名和密码，请填在下面的输入框里。".to_owned());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("地址里不要带查询参数。".to_owned());
    }
    let secure = url.scheme() == "https"
        || (url.scheme() == "http" && url.host_str().is_some_and(is_loopback));
    if !secure {
        return Err("WebDAV 地址需要用 https（本机调试可以用 127.0.0.1）。".to_owned());
    }
    let mut path = url.path().to_owned();
    if path.ends_with(".json") {
        path = match path.rsplit_once('/') {
            Some((head, _)) => format!("{head}/"),
            None => "/".to_owned(),
        };
    }
    if !path.ends_with('/') {
        path.push('/');
    }
    url.set_path(&path);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_urls_keep_the_directory_and_drop_the_file_name() {
        assert_eq!(
            folder("https://example.invalid/dav/").unwrap().as_str(),
            "https://example.invalid/dav/"
        );
        assert_eq!(
            folder("https://example.invalid/dav/settings.json").unwrap().as_str(),
            "https://example.invalid/dav/"
        );
        assert_eq!(
            folder("https://example.invalid/dav").unwrap().as_str(),
            "https://example.invalid/dav/"
        );
    }

    /// 一个只认四种方法的假 WebDAV，用来验证客户端真的按协议在搬文件。
    fn stub_server() -> (String, std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("监听");
        let address = format!("http://{}/dav/", listener.local_addr().unwrap());
        let files = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new()));
        let store = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(read) = stream.read(&mut chunk) else { return };
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buffer[..end]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if buffer.len() >= end + 4 + length {
                            let request_line = head.lines().next().unwrap_or("").to_owned();
                            let path = request_line.split(' ').nth(1).unwrap_or("/").to_owned();
                            let body = buffer[end + 4..end + 4 + length].to_vec();
                            let (status, payload) = {
                                let mut files = store.lock().unwrap();
                                if request_line.starts_with("put ") {
                                    files.insert(path.clone(), body);
                                    (201, Vec::new())
                                } else if request_line.starts_with("mkcol ") {
                                    (201, Vec::new())
                                } else if request_line.starts_with("get ") {
                                    match files.get(&path) {
                                        Some(bytes) => (200, bytes.clone()),
                                        None => (404, Vec::new()),
                                    }
                                } else if request_line.starts_with("delete ") {
                                    let prefix = format!("{}/", path.trim_end_matches('/'));
                                    let before = files.len();
                                    files.retain(|key, _| key != &path && !key.starts_with(&prefix));
                                    if before != files.len() { (204, Vec::new()) } else { (404, Vec::new()) }
                                } else {
                                    (405, Vec::new())
                                }
                            };
                            let reply = format!(
                                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload.len()
                            );
                            let _ = stream.write_all(reply.as_bytes());
                            let _ = stream.write_all(&payload);
                            let _ = stream.flush();
                            break;
                        }
                    }
                }
            }
        });
        (address, files)
    }

    #[test]
    fn the_settings_probe_runs_on_a_plain_thread_without_an_outer_runtime() {
        // 设置页的检测跑在普通工作线程里，`check` 自带运行时。外面再包一层
        // 会在 block_on 里 panic（历史上就是这样卡在「正在检测」），
        // 所以这里钉住「不带外层运行时也能跑通、并且有超时兜底」。
        let (base, _files) = stub_server();
        let handle = std::thread::spawn(move || {
            crate::webdav::check(&format!("{base}settings.json"), "", "")
        });
        let message = handle.join().expect("工作线程不该崩").expect("检测应通过");
        assert!(message.contains("已写入、读回并删除"), "{message}");
    }

    /// 一个「写进去要过几次 GET 才看得见」的假服务器：用来钉住读回重试。
    fn soft_read_stub(misses: usize) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("监听");
        let address = format!("http://{}/dav/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut stored: Option<Vec<u8>> = None;
            let mut reads = 0usize;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(read) = stream.read(&mut chunk) else { return };
                    if read == 0 { break; }
                    buffer.extend_from_slice(&chunk[..read]);
                    let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&buffer[..end]).to_lowercase();
                    let length = head.lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buffer.len() < end + 4 + length { continue; }
                    let line = head.lines().next().unwrap_or("").to_owned();
                    let body = buffer[end + 4..end + 4 + length].to_vec();
                    let (status, payload) = if line.starts_with("put ") {
                        stored = Some(body);
                        (201, Vec::new())
                    } else if line.starts_with("mkcol ") {
                        (201, Vec::new())
                    } else if line.starts_with("get ") {
                        reads += 1;
                        match &stored {
                            Some(bytes) if reads > misses => (200, bytes.clone()),
                            _ => (404, Vec::new()),
                        }
                    } else if line.starts_with("delete ") {
                        stored = None;
                        (204, Vec::new())
                    } else {
                        (405, Vec::new())
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                    let _ = stream.write_all(&payload);
                    let _ = stream.flush();
                    break;
                }
            }
        });
        address
    }

    #[test]
    fn the_settings_probe_retries_when_writes_show_up_late() {
        // 前两次读回到 404，之后才看得见：这是服务端延迟可见，不是不支持。
        let base = soft_read_stub(2);
        let message = crate::webdav::check(&format!("{base}settings.json"), "", "")
            .expect("重试后应当成功");
        assert!(message.contains("已写入、读回并删除"), "{message}");
        assert!(message.contains("重试"), "{message}");
    }

    #[test]
    fn the_settings_probe_names_the_file_when_reads_never_succeed() {
        let base = soft_read_stub(usize::MAX);
        let error = crate::webdav::check(&format!("{base}settings.json"), "", "").unwrap_err();
        assert!(error.contains("写入后无法读回探测文件"), "{error}");
    }

    #[test]
    fn the_settings_probe_builds_writes_reads_and_cleans_up() {
        let (base, files) = stub_server();
        let message = crate::webdav::check(&format!("{base}settings.json"), "tester", "fake").expect("检测应通过");
        assert!(message.contains("已写入、读回并删除"), "{message}");
        // 探测文件删干净了，别留在用户的 WebDAV 上。
        assert!(files.lock().unwrap().is_empty(), "{:?}", files.lock().unwrap().keys());
    }

    #[test]
    fn the_settings_probe_reports_an_unreachable_server() {
        // 端口上没有服务：要给出「连不上」，而不是含糊的失败。
        let base = "http://127.0.0.1:1/dav/settings.json";
        let error = crate::webdav::check(base, "tester", "fake").unwrap_err();
        assert!(error.contains("连不上"), "{error}");
    }

    #[test]
    fn files_round_trip_against_a_stub_server() {
        let (address, files) = stub_server();
        let mut dav = Dav::new(&address, "", "").expect("创建客户端");
        dav.put("vault/sessions/a/meta.json", b"{\"schema\":2}").expect("上传");
        assert!(files.lock().unwrap().contains_key("/dav/vault/sessions/a/meta.json"));
        let bytes = dav.get("vault/sessions/a/meta.json").expect("下载").expect("应存在");
        assert_eq!(bytes, b"{\"schema\":2}");
        dav.delete("vault/sessions/a/meta.json").expect("删除");
        assert!(dav.get("vault/sessions/a/meta.json").expect("再读").is_none());
    }

    #[test]
    fn plain_http_is_only_allowed_on_loopback() {
        assert!(folder("http://127.0.0.1:17171/dav/").is_ok());
        assert!(folder("http://example.invalid/dav/").is_err());
        assert!(folder("https://alice:secret@example.invalid/dav/").is_err());
        assert!(folder("https://example.invalid/dav/?token=1").is_err());
    }
}
