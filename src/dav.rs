//! WebDAV 上的文件搬运：GET / PUT / DELETE / MKCOL。
//!
//! 设置同步（[`crate::webdav`]）只碰一个 `settings.json`，会话同步要搬很多
//! 文件，所以这里单独一层最小的文件客户端：不解析 PROPFIND，目录由索引
//! 里的清单自己给出来。

use std::collections::HashSet;

use reqwest::{Client, Method, StatusCode, Url};
use tokio::runtime::Runtime;

/// 会话数据在远端挂载在用户 WebDAV 目录下的这个子目录里。
pub const ROOT: &str = "vault/";

/// 一次同步用的远端文件客户端。
pub struct Dav {
    client: Client,
    base: Url,
    username: String,
    password: String,
    runtime: Runtime,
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
            ready: HashSet::new(),
        })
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
                .block_on(self.request(Method::from_bytes(b"MKCOL").unwrap(), url).send())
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
            .block_on(self.request(Method::GET, url).send())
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
            .block_on(
                self.request(Method::PUT, url)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes.to_vec())
                    .send(),
            )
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
            .block_on(self.request(Method::DELETE, url).send())
            .map_err(network_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(()),
            status if status.is_success() => Ok(()),
            status => Err(format!("删除远端文件失败（HTTP {}）。", status.as_u16())),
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

    #[test]
    fn plain_http_is_only_allowed_on_loopback() {
        assert!(folder("http://127.0.0.1:17171/dav/").is_ok());
        assert!(folder("http://example.invalid/dav/").is_err());
        assert!(folder("https://alice:secret@example.invalid/dav/").is_err());
        assert!(folder("https://example.invalid/dav/?token=1").is_err());
    }
}
