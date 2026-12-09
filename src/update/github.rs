use reqwest::header::{ACCEPT, ACCEPT_ENCODING, LOCATION};
use reqwest::{Client, Response, StatusCode, Url};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

const REPOSITORY: &str = "Shu-Huai/AI-Tool";
const SETUP: &str = "AI-Tool-Setup-x64.exe";
const MAX_METADATA_SIZE: usize = 1024 * 1024;
const MAX_ASSET_SIZE: u64 = 256 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const CHECK_TIMEOUT: Duration = Duration::from_secs(25);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub(super) struct Release {
    pub(super) version: String,
    url: Url,
    size: u64,
    digest: String,
}

impl Release {
    /// The size and lowercase SHA-256 hex string passed to the handoff helper.
    pub(super) fn integrity(&self) -> (u64, &str) {
        (self.size, &self.digest)
    }
}

#[derive(Deserialize)]
struct ReleaseMetadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<AssetMetadata>,
}

#[derive(Deserialize)]
struct AssetMetadata {
    name: String,
    state: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug)]
enum UpdateError {
    Runtime,
    CurrentVersion,
    Metadata,
    Tag,
    Asset,
    AssetUrl,
    Digest,
    Size,
    HashMismatch,
    Redirect,
    Network,
    Timeout,
    Http(StatusCode),
    LocalFile(io::Error),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime => f.write_str("无法启动更新服务。"),
            Self::CurrentVersion => f.write_str("当前应用的版本号无效。"),
            Self::Metadata => f.write_str("GitHub 返回的发布信息无效或超出大小限制。"),
            Self::Tag => f.write_str("GitHub 发布版本号应使用 vX.Y.Z 格式。"),
            Self::Asset => f.write_str("GitHub 发布缺少唯一的 Windows x64 安装包。"),
            Self::AssetUrl => f.write_str("安装包地址与 GitHub 发布不匹配。"),
            Self::Digest => f.write_str("安装包缺少有效的 SHA-256 校验值。"),
            Self::Size => f.write_str("安装包大小与发布信息不符或超出限制。"),
            Self::HashMismatch => f.write_str("安装包的 SHA-256 校验失败。"),
            Self::Redirect => f.write_str("安装包重定向到未经允许的地址，或重定向次数过多。"),
            Self::Network => f.write_str("无法连接 GitHub 或读取下载内容。"),
            Self::Timeout => f.write_str("GitHub 请求超时。"),
            Self::Http(code) => write!(f, "GitHub 返回 HTTP {}。", code.as_u16()),
            Self::LocalFile(error) => write!(f, "无法读写安装包文件（{error}）。"),
        }
    }
}

impl From<io::Error> for UpdateError {
    fn from(error: io::Error) -> Self {
        Self::LocalFile(error)
    }
}

impl From<reqwest::Error> for UpdateError {
    fn from(error: reqwest::Error) -> Self {
        // Keep the signed release URLs out of error messages.
        if error.is_timeout() { Self::Timeout } else { Self::Network }
    }
}

pub(super) fn check(current: &str) -> Result<Option<Release>, String> {
    let current = Version::parse(current).map_err(|_| UpdateError::CurrentVersion.to_string())?;
    runtime().and_then(|runtime| runtime.block_on(fetch_latest(&current))).map_err(|error| error.to_string())
}

pub(super) fn download(release: &Release, path: &Path) -> Result<(), String> {
    download_new(release, path).map_err(|error| error.to_string())
}

pub(super) fn verify(release: &Release, path: &Path) -> Result<(), String> {
    let (size, digest) = release.integrity();
    verify_file(path, size, digest)
}

pub(super) fn verify_file(path: &Path, size: u64, digest: &str) -> Result<(), String> {
    verify_local_file(path, size, digest).map_err(|error| error.to_string())
}

fn runtime() -> Result<tokio::runtime::Runtime, UpdateError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| UpdateError::Runtime)
}

fn client(timeout: Duration) -> Result<Client, UpdateError> {
    Ok(Client::builder()
        .user_agent(concat!("AI-Tool-Updater/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .timeout(timeout)
        .build()?)
}

async fn fetch_latest(current: &Version) -> Result<Option<Release>, UpdateError> {
    let mut response = client(CHECK_TIMEOUT)?
        .get(format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"))
        .header(ACCEPT, "application/vnd.github+json")
        .header("x-github-api-version", "2026-03-10")
        .send()
        .await?;

    match response.status() {
        StatusCode::NOT_FOUND => return Ok(None),
        StatusCode::OK => {}
        code => return Err(UpdateError::Http(code)),
    }
    if response.content_length().is_some_and(|length| length > MAX_METADATA_SIZE as u64) {
        return Err(UpdateError::Metadata);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_METADATA_SIZE - body.len() {
            return Err(UpdateError::Metadata);
        }
        body.extend_from_slice(&chunk);
    }
    parse_latest(current, &body)
}

fn parse_latest(current: &Version, body: &[u8]) -> Result<Option<Release>, UpdateError> {
    let metadata: ReleaseMetadata = serde_json::from_slice(body).map_err(|_| UpdateError::Metadata)?;
    if metadata.draft || metadata.prerelease {
        return Ok(None);
    }
    let tag = metadata.tag_name.strip_prefix('v').ok_or(UpdateError::Tag)?;
    let version = Version::parse(tag).map_err(|_| UpdateError::Tag)?;
    if !version.pre.is_empty() || !version.build.is_empty() || version.cmp_precedence(current).is_le() {
        return Ok(None);
    }

    let mut installers = metadata.assets.into_iter().filter(|asset| asset.name == SETUP);
    let asset = installers.next().ok_or(UpdateError::Asset)?;
    if asset.state != "uploaded" || installers.next().is_some() {
        return Err(UpdateError::Asset);
    }
    let canonical_url = format!("https://github.com/{REPOSITORY}/releases/download/{}/{SETUP}", metadata.tag_name);
    if asset.browser_download_url != canonical_url {
        return Err(UpdateError::AssetUrl);
    }
    let digest = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"))
        .ok_or(UpdateError::Digest)?;
    validate_size(asset.size)?;
    decode_digest(digest)?;
    Ok(Some(Release {
        version: version.to_string(),
        url: Url::parse(&canonical_url).map_err(|_| UpdateError::AssetUrl)?,
        size: asset.size,
        digest: digest.to_ascii_lowercase(),
    }))
}

fn download_new(release: &Release, path: &Path) -> Result<(), UpdateError> {
    let runtime = runtime()?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = runtime.block_on(async {
        tokio::time::timeout(DOWNLOAD_TIMEOUT, receive_installer(release, &mut file))
            .await
            .map_err(|_| UpdateError::Timeout)?
    }).and_then(|()| file.sync_all().map_err(UpdateError::from));
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

async fn receive_installer(release: &Release, target: &mut File) -> Result<(), UpdateError> {
    let client = client(DOWNLOAD_TIMEOUT)?;
    let mut response = installer_response(&client, release.url.clone()).await?;
    if response.content_length().is_some_and(|length| length != release.size) {
        return Err(UpdateError::Size);
    }

    let mut integrity = Integrity::new(release.size, &release.digest)?;
    while let Some(chunk) = response.chunk().await? {
        integrity.add(&chunk)?;
        target.write_all(&chunk)?;
    }
    integrity.finish()
}

async fn installer_response(client: &Client, mut url: Url) -> Result<Response, UpdateError> {
    for count in 0..=MAX_REDIRECTS {
        let response = client.get(url.clone()).header(ACCEPT_ENCODING, "identity").send().await?;
        match response.status() {
            StatusCode::OK => return Ok(response),
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT => {
                if count == MAX_REDIRECTS {
                    break;
                }
                let location = response.headers().get(LOCATION).and_then(|value| value.to_str().ok())
                    .ok_or(UpdateError::Redirect)?;
                url = url.join(location).map_err(|_| UpdateError::Redirect)?;
                if !allowed_redirect(&url) {
                    return Err(UpdateError::Redirect);
                }
            }
            code => return Err(UpdateError::Http(code)),
        }
    }
    Err(UpdateError::Redirect)
}

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && matches!(url.host_str(), Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com"))
}

fn verify_local_file(path: &Path, size: u64, digest: &str) -> Result<(), UpdateError> {
    let mut integrity = Integrity::new(size, digest)?;
    let mut file = File::open(path)?;
    if file.metadata()?.len() != size {
        return Err(UpdateError::Size);
    }
    let mut buffer = [0; 64 * 1024];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        integrity.add(&buffer[..length])?;
    }
    integrity.finish()
}

fn validate_size(size: u64) -> Result<(), UpdateError> {
    (1..=MAX_ASSET_SIZE).contains(&size).then_some(()).ok_or(UpdateError::Size)
}

fn decode_digest(hex: &str) -> Result<[u8; 32], UpdateError> {
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(UpdateError::Digest);
    }
    let mut digest = [0; 32];
    for (digit, offset) in digest.iter_mut().zip((0..64).step_by(2)) {
        *digit = u8::from_str_radix(&hex[offset..offset + 2], 16).map_err(|_| UpdateError::Digest)?;
    }
    Ok(digest)
}

struct Integrity {
    size: u64,
    digest: [u8; 32],
    received: u64,
    hasher: Sha256,
}

impl Integrity {
    fn new(size: u64, digest: &str) -> Result<Self, UpdateError> {
        validate_size(size)?;
        Ok(Self { size, digest: decode_digest(digest)?, received: 0, hasher: Sha256::new() })
    }

    fn add(&mut self, bytes: &[u8]) -> Result<(), UpdateError> {
        self.received += bytes.len() as u64;
        if self.received > self.size {
            return Err(UpdateError::Size);
        }
        self.hasher.update(bytes);
        Ok(())
    }

    fn finish(self) -> Result<(), UpdateError> {
        if self.received != self.size {
            return Err(UpdateError::Size);
        }
        if self.hasher.finalize().as_slice() != self.digest {
            return Err(UpdateError::HashMismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn response(tag: &str) -> Value {
        json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": [{
                "name": "AI-Tool-Setup-x64.exe",
                "state": "uploaded",
                "browser_download_url": format!("https://github.com/Shu-Huai/AI-Tool/releases/download/{tag}/AI-Tool-Setup-x64.exe"),
                "size": 3,
                "digest": "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            }]
        })
    }

    fn parse(current: &str, metadata: Value) -> Result<Option<Release>, UpdateError> {
        parse_latest(&Version::parse(current).unwrap(), &serde_json::to_vec(&metadata).unwrap())
    }

    #[test]
    fn only_newer_stable_versions_with_a_valid_installer_are_offered() {
        let release = parse("1.9.9", response("v1.10.0")).unwrap().unwrap();
        assert_eq!(release.version, "1.10.0");
        assert!(parse("1.10.0", response("v1.10.0")).unwrap().is_none());
        assert!(parse("2.0.0", response("v1.10.0")).unwrap().is_none());
        assert!(parse("1.9.9", response("v1.10.0-rc.1")).unwrap().is_none());
        assert!(parse("1.9.9", response("v1.10.0+special")).unwrap().is_none());
        for field in ["draft", "prerelease"] {
            let mut metadata = response("v2.0.0");
            metadata[field] = json!(true);
            assert!(parse("1.9.9", metadata).unwrap().is_none());
        }
        assert!(matches!(parse("1.9.9", response("2.0.0")), Err(UpdateError::Tag)));
    }

    #[test]
    fn missing_duplicate_or_unverified_installer_metadata_is_rejected() {
        let mut metadata = response("v2.0.0");
        metadata["assets"][0]["name"] = json!("AI-Tool-Portable-x64.zip");
        assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::Asset)));

        let mut metadata = response("v2.0.0");
        let duplicate = metadata["assets"][0].clone();
        metadata["assets"].as_array_mut().unwrap().push(duplicate);
        assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::Asset)));

        let mut metadata = response("v2.0.0");
        metadata["assets"][0]["state"] = json!("starter");
        assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::Asset)));

        let mut metadata = response("v2.0.0");
        metadata["assets"][0]["browser_download_url"] = json!("https://github.com/Other/Tool/releases/download/v2.0.0/AI-Tool-Setup-x64.exe");
        assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::AssetUrl)));

        for digest in [Value::Null, json!("sha1:abc"), json!(format!("sha256:{}", "x".repeat(64)))] {
            let mut metadata = response("v2.0.0");
            metadata["assets"][0]["digest"] = digest;
            assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::Digest)));
        }

        for size in [0, MAX_ASSET_SIZE + 1] {
            let mut metadata = response("v2.0.0");
            metadata["assets"][0]["size"] = json!(size);
            assert!(matches!(parse("1.0.0", metadata), Err(UpdateError::Size)));
        }
    }

    #[test]
    fn redirects_accept_only_githubs_https_release_hosts() {
        for url in [
            "https://release-assets.githubusercontent.com/github-production-release-asset/42/file?jwt=secret",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/42/file",
        ] {
            assert!(allowed_redirect(&Url::parse(url).unwrap()));
        }
        for url in [
            "http://release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com:8080/file",
            "https://release-assets.githubusercontent.com.evil.test/file",
            "https://user@release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com@evil.test/file",
            "https://raw.githubusercontent.com/Other/repo/file",
            "https://github.com/Other/repo/releases/latest",
        ] {
            assert!(!allowed_redirect(&Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn byte_validation_detects_short_long_and_forged_installers() {
        let release = parse("1.0.0", response("v2.0.0")).unwrap().unwrap();
        for (bytes, expected) in [
            (&b"ab"[..], Some(UpdateError::Size)),
            (&b"abcd"[..], Some(UpdateError::Size)),
            (&b"xyz"[..], Some(UpdateError::HashMismatch)),
            (&b"abc"[..], None),
        ] {
            let mut verification = Integrity::new(release.size, &release.digest).unwrap();
            let result = verification.add(bytes).and_then(|()| verification.finish());
            match expected {
                Some(error) => assert_eq!(result.unwrap_err().to_string(), error.to_string()),
                None => result.unwrap(),
            }
        }
    }

    #[test]
    fn verification_checks_the_staged_file_and_download_does_not_overwrite_it() {
        let staged = std::env::temp_dir().join(format!(
            "ai-tool-update-test-{}-{}.exe",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let release = parse("1.0.0", response("v2.0.0")).unwrap().unwrap();
        fs::write(&staged, b"abc").unwrap();
        let verified = verify(&release, &staged);
        let collision = download(&release, &staged);
        let original = fs::read(&staged).unwrap();
        fs::write(&staged, b"xyz").unwrap();
        let (size, digest) = release.integrity();
        let tampered = verify_file(&staged, size, digest);
        fs::remove_file(staged).unwrap();

        assert!(verified.is_ok());
        assert!(collision.is_err());
        assert_eq!(original, b"abc");
        assert_eq!(tampered.unwrap_err(), UpdateError::HashMismatch.to_string());
    }
}
