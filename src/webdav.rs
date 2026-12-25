//! WebDAV transport, three-way settings merge, and per-device sync state.

use crate::settings::Settings;
use reqwest::header::{CACHE_CONTROL, ETAG, IF_MATCH, IF_NONE_MATCH};
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    BCryptGenRandom, CryptProtectData, CryptUnprotectData, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const DOCUMENT_SCHEMA: u32 = 1;
const DOCUMENT_NAME: &str = "settings.json";
const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
const SYNC_ATTEMPTS: usize = 3;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub url: String,
    pub username: String,
    pub enabled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Local,
    Remote,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Conflict {
    /// RFC 6901 JSON Pointer, stable even if a provider field contains / or ~.
    pub path: String,
    pub local: Option<Value>,
    pub remote: Option<Value>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Document {
    schema_version: u32,
    document_id: String,
    revision: u64,
    settings: Map<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct OpenConflict {
    display: Conflict,
    original: Option<Value>,
    had_baseline: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SyncState {
    observed: Option<Document>,
    etag: Option<String>,
    conflicts: Vec<OpenConflict>,
    unreliable_etag: Option<String>,
}

#[derive(Clone, Default)]
pub struct Device {
    pub config: Config,
    protected_password: Vec<u8>,
    state: SyncState,
    // A slice for the UI while historical baselines stay private.
    conflicts: Vec<Conflict>,
}

pub struct Outcome {
    pub settings: Settings,
    pub warning: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct DeviceFile {
    config: Config,
    protected_password: Vec<u8>,
    protected_state: Vec<u8>,
}

impl Device {
    pub fn load() -> Result<Self, String> {
        Self::load_at(&device_path())
    }

    fn load_at(path: &Path) -> Result<Self, String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(format!("无法读取本机同步状态（{}）", error)),
        };
        let file: DeviceFile = serde_json::from_slice(&bytes)
            .map_err(|_| "本机 WebDAV 配置文件格式不正确。".to_owned())?;
        let state = if file.protected_state.is_empty() {
            SyncState::default()
        } else {
            let bytes = dpapi(&file.protected_state, false)?;
            serde_json::from_slice(&bytes)
                .map_err(|_| "本机 WebDAV 同步记录格式不正确。".to_owned())?
        };
        let mut device = Self {
            config: file.config,
            protected_password: file.protected_password,
            ..Self::default()
        };
        device.set_state(state);
        Ok(device)
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_at(&device_path())
    }

    fn save_at(&self, path: &Path) -> Result<(), String> {
        let state = serde_json::to_vec(&self.state).map_err(|_| "无法编码本机同步状态。")?;
        let file = DeviceFile {
            config: self.config.clone(),
            protected_password: self.protected_password.clone(),
            protected_state: dpapi(&state, true)?,
        };
        let bytes = serde_json::to_vec(&file).map_err(|_| "无法编码本机同步配置。")?;
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                fs::create_dir_all(dir)?;
            }
            let temporary = path.with_extension("json.tmp");
            let mut file = fs::File::create(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            if let Err(error) = fs::rename(&temporary, path) {
                let _ = fs::remove_file(&temporary);
                return Err(error);
            }
            Ok(())
        };
        write().map_err(|error| format!("无法保存本机 WebDAV 同步配置（{}）", error))
    }

    /// A missing password input keeps the existing password for the same account.
    pub fn configure(&mut self, mut config: Config, password: Option<&str>) -> Result<(), String> {
        config.url = config.url.trim().to_owned();
        config.username = config.username.trim().to_owned();
        if config.username.contains(':') || config.username.chars().any(char::is_control) {
            return Err("WebDAV 用户名不能包含冒号或控制字符。".to_owned());
        }
        if config.enabled || !config.url.is_empty() {
            config.url = endpoint(&config.url)?.into();
        }
        let new_account = config.url != self.config.url || config.username != self.config.username;
        let password = match password {
            Some("") => Vec::new(),
            Some(password) => dpapi(password.as_bytes(), true)?,
            None if new_account => Vec::new(),
            None => self.protected_password.clone(),
        };
        if new_account {
            self.set_state(SyncState::default());
        }
        self.config = config;
        self.protected_password = password;
        Ok(())
    }

    pub fn has_password(&self) -> bool {
        !self.protected_password.is_empty()
    }

    /// 解密后的连接信息，供会话同步另开一个客户端用。
    pub fn credentials(&self) -> Result<(String, String, String), String> {
        let password = if self.protected_password.is_empty() {
            String::new()
        } else {
            String::from_utf8(dpapi(&self.protected_password, false)?)
                .map_err(|_| "无法读取此设备的 WebDAV 密码。".to_owned())?
        };
        Ok((self.config.url.clone(), self.config.username.clone(), password))
    }

    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    fn set_state(&mut self, state: SyncState) {
        self.conflicts = state
            .conflicts
            .iter()
            .map(|conflict| conflict.display.clone())
            .collect();
        self.state = state;
    }

    /// Run on a worker. Local settings and state are applied by the caller only
    /// after the request has been matched to the current device and settings.
    pub fn sync(
        &mut self,
        local: &Settings,
        choices: &BTreeMap<String, Choice>,
    ) -> Result<Outcome, String> {
        let url = endpoint(&self.config.url)?;
        let password = if self.protected_password.is_empty() {
            String::new()
        } else {
            String::from_utf8(dpapi(&self.protected_password, false)?)
                .map_err(|_| "无法读取此设备的 WebDAV 密码。".to_owned())?
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法启动 WebDAV 同步线程。".to_owned())?;
        let (outcome, state) = runtime.block_on(sync_remote(
            url,
            &self.config.username,
            &password,
            &self.state,
            local,
            choices,
        ))?;
        self.set_state(state);
        Ok(outcome)
    }
}

fn device_path() -> PathBuf {
    Settings::path().with_file_name("webdav.json")
}

fn endpoint(input: &str) -> Result<Url, String> {
    let mut url = Url::parse(input)
        .map_err(|_| "请输入完整的 WebDAV 地址。".to_owned())?;
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost" || host == "[::1]" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
    });
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("WebDAV 地址需使用 HTTPS，本机测试可使用 HTTP 回环地址。".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err("WebDAV 地址不能包含凭据、查询参数或片段，请使用独立的账号和密码字段。".to_owned());
    }
    if !url.path().ends_with("/settings.json") {
        url.path_segments_mut()
            .map_err(|_| "WebDAV 地址需要指向目录或 settings.json。".to_owned())?
            .pop_if_empty()
            .push(DOCUMENT_NAME);
    }
    Ok(url)
}

fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let length = u32::try_from(input.len()).map_err(|_| "本机同步状态过大。".to_owned())?;
    let mut input = input.to_vec();
    let source = CRYPT_INTEGER_BLOB {
        cbData: length,
        pbData: input.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // No machine-wide scope: DPAPI ties this state to the current Windows user.
    let status = unsafe {
        if protect {
            CryptProtectData(&source, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&source, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    input.fill(0);
    if status == 0 || output.pbData.is_null() {
        return Err("Windows 无法处理本机 WebDAV 凭据或同步状态。".to_owned());
    }
    // DPAPI owns this allocation and requires LocalFree, not the Rust allocator.
    unsafe {
        let data = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = data.to_vec();
        data.fill(0);
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

fn document_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    let status = unsafe { BCryptGenRandom(null_mut(), bytes.as_mut_ptr(), 16, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status < 0 {
        return Err("Windows 无法生成 WebDAV 配置标识。".to_owned());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut output = String::with_capacity(36);
    for (index, byte) in bytes.into_iter().enumerate() {
        use std::fmt::Write as _;
        if matches!(index, 4 | 6 | 8 | 10) {
            output.push('-');
        }
        let _ = write!(&mut output, "{byte:02x}");
    }
    Ok(output)
}

struct Fetched {
    document: Document,
    etag: Option<String>,
}

struct Remote<'a> {
    client: Client,
    url: Url,
    username: &'a str,
    password: &'a str,
}

impl Remote<'_> {
    fn request(&self, method: Method) -> RequestBuilder {
        let request = self.client.request(method, self.url.clone())
            .header(CACHE_CONTROL, "no-cache");
        if self.username.is_empty() && self.password.is_empty() {
            request
        } else {
            request.basic_auth(self.username, Some(self.password))
        }
    }

    async fn get(&self) -> Result<Option<Fetched>, String> {
        let mut response = self.request(Method::GET).send().await.map_err(network_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => return Ok(None),
            StatusCode::OK => {}
            status => return Err(status_error(status)),
        }
        let etag = response.headers().get(ETAG).and_then(strong_etag);
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            if chunk.len() > MAX_DOCUMENT_BYTES - bytes.len() {
                return Err("远端 settings.json 超过允许的同步大小。".to_owned());
            }
            bytes.extend_from_slice(&chunk);
        }
        let document: Document = serde_json::from_slice(&bytes)
            .map_err(|_| "远端 settings.json 损坏或格式不正确。".to_owned())?;
        if document.schema_version != DOCUMENT_SCHEMA {
            return Err("远端设置格式版本不受支持。".to_owned());
        }
        if document.document_id.trim().is_empty()
            || document.document_id.len() > 128
            || document.revision == 0
        {
            return Err("远端设置缺少有效的文件标识或版本号。".to_owned());
        }
        decode_settings(&document.settings)?;
        Ok(Some(Fetched { document, etag }))
    }

    /// 上传前先确保目录存在：不少 WebDAV 服务端不会替客户端建集合。
    async fn ensure_directory(&self) -> Result<(), String> {
        let mut url = self.url.clone();
        let Some((head, _)) = url.path().trim_end_matches('/').rsplit_once('/') else {
            return Ok(());
        };
        let path = if head.is_empty() { "/".to_owned() } else { format!("{head}/") };
        url.set_path(&path);
        let mut request = self.client
            .request(Method::from_bytes(b"MKCOL").unwrap(), url)
            .header(CACHE_CONTROL, "no-cache");
        if !self.username.is_empty() || !self.password.is_empty() {
            request = request.basic_auth(self.username, Some(self.password));
        }
        let status = request.send().await.map_err(network_error)?.status();
        if status.is_success()
            || status == StatusCode::METHOD_NOT_ALLOWED
            || status == StatusCode::CONFLICT
            || status == StatusCode::NOT_FOUND
        {
            return Ok(());
        }
        Err(status_error(status))
    }

    async fn put(&self, document: &Document, etag: Option<&str>) -> Result<StatusCode, String> {
        let mut request = self.request(Method::PUT);
        request = match etag {
            Some(tag) => request.header(IF_MATCH, tag),
            None => request.header(IF_NONE_MATCH, "*"),
        };
        let bytes = serde_json::to_vec(document).map_err(|_| "无法编码远端同步设置。")?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err("同步设置超过允许的上传大小。".to_owned());
        }
        Ok(request.header("Content-Type", "application/json")
            .body(bytes).send().await.map_err(network_error)?.status())
    }
}

/// 设置页的「检测连接」：建目录、写一个探测文件、读回、删掉。
/// 只有这一串全过，才说明这条连接真的能用来同步设置与会话。
pub fn check(url: &str, username: &str, password: &str) -> Result<String, String> {
    let endpoint = endpoint(url)?;
    let mut dav = crate::dav::Dav::new(endpoint.as_str(), username, password)?
        .with_request_timeout(Duration::from_secs(10));
    dav.create_base()?;
    // Use a regular, unique filename so simultaneous probes cannot overwrite each other.
    use std::hash::{BuildHasher, RandomState};
    let nonce = RandomState::new().hash_one((std::process::id(), crate::vault::now_millis()));
    let probe = format!("aitool-probe-{nonce:016x}.txt");
    let outcome = check_round_trip(&mut dav, &probe);
    let cleanup = dav.delete(&probe);
    match (outcome, cleanup) {
        (Ok(attempts), Ok(())) => {
            let note = if attempts == 0 { String::new() } else { format!("（读回重试 {attempts} 次）") };
            Ok(format!("WebDAV 连通性检测通过，探测文件已写入、读回并删除。{note}"))
        }
        (Ok(_), Err(error)) => Err(format!("探测文件可写可读，但未能删除：{error}")),
        (Err(error), _) => Err(error),
    }
}

fn check_round_trip(dav: &mut crate::dav::Dav, probe: &str) -> Result<usize, String> {
    let body = b"AI Tool probe".to_vec();
    // 不少服务端上传成功会先回 201/204，读回却要等几秒才看得到；
    // 只试一次会把正常服务器误判成「不支持标准 WebDAV」。
    let mut last = None;
    for attempt in 0..RETRIES {
        let written = dav.put(probe, &body).map_err(|error| match error.as_str() {
            "上传远端文件失败（HTTP 401）。" => "账号或密码不对（HTTP 401）。".to_owned(),
            "上传远端文件失败（HTTP 403）。" => "目录没有写权限（HTTP 403）。".to_owned(),
            other => other.to_owned(),
        });
        if let Err(error) = written {
            return Err(error);
        }
        match dav.get(probe) {
            Ok(Some(bytes)) if bytes == body => return Ok(attempt),
            Ok(Some(bytes)) => last = Some(format!("内容不一致（收到 {} 字节）", bytes.len())),
            Ok(None) => last = Some("刚写进去的文件还读不到".to_owned()),
            Err(error) => return Err(match error.as_str() {
                "读取远端文件失败（HTTP 401）。" => "账号或密码不对（HTTP 401）。".to_owned(),
                other => other.to_owned(),
            }),
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    Err(format!(
        "写入后无法读回探测文件：{}。请检查当前目录是否可读。",
        last.unwrap_or_else(|| "没有响应".to_owned())
    ))
}

/// 读回探测文件最多试几次，每次间隔 400ms。
const RETRIES: usize = 4;

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "WebDAV 请求超时，稍后会重试。".to_owned()
    } else {
        "无法连接或读取 WebDAV 服务，稍后会重试。".to_owned()
    }
}

fn status_error(status: StatusCode) -> String {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "WebDAV 认证失败或目录没有相应权限。".to_owned(),
        StatusCode::CONFLICT | StatusCode::NOT_FOUND => "WebDAV 目录不存在，或无法写入该位置。".to_owned(),
        StatusCode::LOCKED => "远端配置正在被锁定，请稍后重试。".to_owned(),
        _ if status.is_redirection() => "WebDAV 地址返回重定向，请填写最终地址。".to_owned(),
        _ => format!("WebDAV 返回 HTTP {}。", status.as_u16()),
    }
}

fn strong_etag(header: &reqwest::header::HeaderValue) -> Option<String> {
    let bytes = header.as_bytes();
    if bytes.len() < 2 || bytes.first() != Some(&b'"') || bytes.last() != Some(&b'"')
        || !bytes[1..bytes.len() - 1].iter().all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte))
    {
        return None;
    }
    header.to_str().ok().map(str::to_owned)
}

fn decode_settings(fields: &Map<String, Value>) -> Result<Settings, String> {
    let settings = Settings::from_value(Value::Object(fields.clone()))
        .map_err(|_| "同步设置含有无效的字段值。".to_owned())?;
    if settings.schema > crate::settings::SCHEMA {
        return Err("同步设置需要更新的应用版本。".to_owned());
    }
    Ok(settings)
}

async fn sync_remote(
    url: Url,
    username: &str,
    password: &str,
    previous: &SyncState,
    settings: &Settings,
    choices: &BTreeMap<String, Choice>,
) -> Result<(Outcome, SyncState), String> {
    let builder = Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none());
    let builder = if url.scheme() == "http" { builder.no_proxy() } else { builder };
    let client = builder.build().map_err(network_error)?;
    let remote = Remote { client, url, username, password };
    let Value::Object(local) = serde_json::to_value(settings).map_err(|_| "无法读取本机设置。")? else {
        return Err("本机设置格式不正确。".to_owned());
    };
    for _ in 0..SYNC_ATTEMPTS {
        let fetched = remote.get().await?;
        let (merged, mut output, conflicts) = merge_document(&local, previous, fetched.as_ref(), choices);
        let effective = decode_settings(&merged)?;
        write_back_effective(&mut output, &effective, &conflicts)?;
        let changes = fetched.as_ref().is_none_or(|item| item.document.settings != output);
        if !changes {
            return Ok(finish(effective, fetched, conflicts, None, previous.unreliable_etag.clone()));
        }
        if let Some(item) = &fetched {
            if item.etag.is_none() || item.etag == previous.unreliable_etag {
                let warning = "远端没有提供可靠的强 ETag，暂时无法自动上传。本机修改已保留。";
                // A local conflict resolution may only take effect after a write.
                let (safe, _, conflicts) = merge_document(&local, previous, fetched.as_ref(), &BTreeMap::new());
                return Ok(finish(decode_settings(&safe)?, fetched, conflicts, Some(warning), previous.unreliable_etag.clone()));
            }
        }
        let (id, revision) = match &fetched {
            Some(item) => (
                item.document.document_id.clone(),
                item.document.revision.checked_add(1).ok_or("远端配置版本号已达上限。")?,
            ),
            None => (document_id()?, 1),
        };
        let expected = Document { schema_version: DOCUMENT_SCHEMA, document_id: id, revision, settings: output };
        let etag = fetched.as_ref().and_then(|item| item.etag.as_deref());
        // 第一次写之前把目录建出来，省得服务端回 409 就整轮失败。
        remote.ensure_directory().await?;
        let put = remote.put(&expected, etag).await;
        if let Ok(status) = &put {
            if *status == StatusCode::PRECONDITION_FAILED {
                continue;
            }
            if !status.is_success() {
                return Err(status_error(*status));
            }
        }
        // Also GET after an uncertain PUT or a PUT without an ETag.
        match remote.get().await {
            Ok(Some(confirmed)) if confirmed.document == expected => {
                let unchanged = etag.is_some() && confirmed.etag.as_deref() == etag;
                let unreliable = unchanged.then_some(confirmed.etag.clone()).flatten();
                let warning = if unchanged || confirmed.etag.is_none() {
                    Some("远端写入已回读确认，但后续上传需要可用的强 ETag。")
                } else {
                    None
                };
                return Ok(finish(effective, Some(confirmed), conflicts, warning, unreliable));
            }
            Ok(_) if put.is_ok() => continue,
            Ok(_) => return Err(put.unwrap_err()),
            Err(error) => return Err(error),
        }
    }
    Err("远端配置在写入期间发生变化，已保留本机修改，稍后会重试。".to_owned())
}

fn finish(
    settings: Settings,
    remote: Option<Fetched>,
    conflicts: Vec<OpenConflict>,
    warning: Option<&str>,
    unreliable_etag: Option<String>,
) -> (Outcome, SyncState) {
    let (observed, etag) = remote.map_or((None, None), |item| (Some(item.document), item.etag));
    (
        Outcome { settings, warning: warning.map(str::to_owned) },
        SyncState { observed, etag, conflicts, unreliable_etag },
    )
}

/// 把规范化后的有效设置写回上传内容（覆盖旧版镜像，保留未知键），
/// 但未决冲突的路径必须继续上传远端一侧，不能把本机选择写回去。
fn write_back_effective(
    output: &mut Fields,
    effective: &Settings,
    conflicts: &[OpenConflict],
) -> Result<(), String> {
    let Value::Object(known) = serde_json::to_value(effective).map_err(|_| "无法读取本机设置。")? else {
        return Ok(());
    };
    let remote_side = Value::Object(output.clone());
    for (key, value) in known {
        output.insert(key, value);
    }
    let mut upload = Value::Object(output.clone());
    for conflict in conflicts {
        let value = remote_side.pointer(&conflict.display.path).cloned();
        set_pointer(&mut upload, &conflict.display.path, value);
    }
    if let Value::Object(fields) = upload {
        *output = fields;
    }
    Ok(())
}

fn set_pointer(root: &mut Value, path: &str, value: Option<Value>) {
    let segments: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
        .collect();
    let Some((last, parents)) = segments.split_last() else {
        return;
    };
    let mut current = root;
    for segment in parents {
        if !current.is_object() {
            *current = Value::Object(Map::new());
        }
        current = current
            .as_object_mut()
            .unwrap()
            .entry(segment.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    if let Value::Object(fields) = current {
        match value {
            Some(value) => {
                fields.insert(last.clone(), value);
            }
            None => {
                fields.remove(last);
            }
        }
    }
}

type Fields = Map<String, Value>;

fn merge_document(
    local: &Fields,
    previous: &SyncState,
    remote: Option<&Fetched>,
    choices: &BTreeMap<String, Choice>,
) -> (Fields, Fields, Vec<OpenConflict>) {
    let Some(remote) = remote else { return (local.clone(), local.clone(), Vec::new()); };
    let shared = previous.observed.as_ref().filter(|old| {
        old.document_id == remote.document.document_id && old.revision <= remote.document.revision
    });
    let mut local = local.clone();
    let mut remote_settings = remote.document.settings.clone();
    let mut baseline_settings = shared.map(|old| old.settings.clone());
    let providers_active = local.contains_key("providers")
        || remote_settings.contains_key("providers")
        || baseline_settings.as_ref().is_some_and(|old| old.contains_key("providers"));
    if providers_active {
        for fields in [&mut local, &mut remote_settings] {
            fields.remove("endpoint");
            fields.remove("api_key");
            fields.remove("model");
        }
        if let Some(old) = baseline_settings.as_mut() {
            old.remove("endpoint");
            old.remove("api_key");
            old.remove("model");
        }
    }
    let mut merge = Merge {
        prior_conflicts: if shared.is_some() { &previous.conflicts } else { &[] },
        choices,
        conflicts: Vec::new(),
    };
    // Preserve future fields this application doesn't know how to edit. Nested
    // provider_params fields are editable and retain their deletion semantics.
    for (key, value) in &remote_settings {
        if !local.contains_key(key) {
            local.insert(key.clone(), value.clone());
        }
    }
    let (effective, output) = merge.object(
        "",
        &local,
        &remote_settings,
        baseline_settings.as_ref(),
        shared.is_some(),
    );
    (effective, output, merge.conflicts)
}

struct Merge<'a> {
    prior_conflicts: &'a [OpenConflict],
    choices: &'a BTreeMap<String, Choice>,
    conflicts: Vec<OpenConflict>,
}

impl Merge<'_> {
    fn object(
        &mut self,
        path: &str,
        local: &Fields,
        remote: &Fields,
        baseline: Option<&Fields>,
        shared: bool,
    ) -> (Fields, Fields) {
        let keys: BTreeSet<_> = local.keys().chain(remote.keys()).collect();
        let mut effective = Fields::new();
        let mut output = Fields::new();
        for key in keys {
            let pointer = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            let (device, server) = self.value(
                &pointer,
                local.get(key),
                remote.get(key),
                baseline.and_then(|fields| fields.get(key)),
                shared,
            );
            if let Some(device) = device {
                effective.insert(key.clone(), device);
            }
            if let Some(server) = server {
                output.insert(key.clone(), server);
            }
        }
        (effective, output)
    }

    fn value(
        &mut self,
        path: &str,
        local: Option<&Value>,
        remote: Option<&Value>,
        baseline: Option<&Value>,
        shared: bool,
    ) -> (Option<Value>, Option<Value>) {
        let paired = |value: Option<&Value>| (value.cloned(), value.cloned());
        if local == remote {
            return paired(local);
        }
        let previous = self.prior_conflicts.iter().find(|item| item.display.path == path);
        let pending_children = self.prior_conflicts.iter().any(|item| {
            item.display.path.strip_prefix(path).is_some_and(|tail| tail.starts_with('/'))
        });
        let (baseline, shared) = previous.map_or((baseline, shared), |item| {
            (item.original.as_ref(), item.had_baseline)
        });
        if previous.is_none() && !pending_children && shared {
            if local == baseline {
                return paired(remote);
            }
            if remote == baseline {
                return paired(local);
            }
        }
        if previous.is_none() && baseline.is_none_or(Value::is_object) {
            if let (Some(Value::Object(local)), Some(Value::Object(remote))) = (local, remote) {
                let (effective, output) = self.object(path, local, remote, baseline.and_then(Value::as_object), shared);
                return (Some(Value::Object(effective)), Some(Value::Object(output)));
            }
        }
        // Resolve only the displayed alternatives. A newer remote update needs
        // to be shown again, including after a failed conditional write.
        if let Some(item) = previous {
            if item.display.local.as_ref() == local && item.display.remote.as_ref() == remote {
                match self.choices.get(path) {
                    Some(Choice::Local) => return paired(local),
                    Some(Choice::Remote) => return paired(remote),
                    None => {}
                }
            }
        }
        self.conflicts.push(OpenConflict {
            display: Conflict { path: path.to_owned(), local: local.cloned(), remote: remote.cloned() },
            original: baseline.cloned(),
            had_baseline: shared && !pending_children,
        });
        (local.cloned(), remote.cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields(value: Value) -> Fields {
        value.as_object().unwrap().clone()
    }

    fn fetched(settings: Value, revision: u64) -> Fetched {
        Fetched {
            document: Document {
                schema_version: DOCUMENT_SCHEMA,
                document_id: "shared-document".to_owned(),
                revision,
                settings: fields(settings),
            },
            etag: Some(format!("\"revision-{revision}\"")),
        }
    }

    fn baseline(settings: Value) -> SyncState {
        let fetch = fetched(settings, 1);
        SyncState { observed: Some(fetch.document), etag: fetch.etag, ..SyncState::default() }
    }

    #[test]
    fn normalizes_resource_urls_and_rejects_embedded_credentials() {
        assert_eq!(
            endpoint("https://example.invalid/dav/my%20folder").unwrap().as_str(),
            "https://example.invalid/dav/my%20folder/settings.json",
        );
        assert_eq!(
            endpoint("https://example.invalid/dav/settings.json").unwrap().as_str(),
            "https://example.invalid/dav/settings.json",
        );
        assert!(endpoint("http://127.0.0.1:17171/dav/").is_ok());
        for input in [
            "https://alice:secret@example.invalid/dav/",
            "https://example.invalid/dav/?token=secret",
            "http://example.invalid/dav/",
        ] {
            assert!(endpoint(input).is_err());
        }
    }

    #[test]
    fn validators_reject_weak_missing_and_multiple_etags() {
        for bad in ["W/\"weak\"", "", "*", "\"a\", \"b\""] {
            assert!(strong_etag(&reqwest::header::HeaderValue::from_str(bad).unwrap()).is_none());
        }
        assert_eq!(
            strong_etag(&reqwest::header::HeaderValue::from_static("\"revision-1\"")),
            Some("\"revision-1\"".to_owned()),
        );
    }

    #[test]
    fn no_baseline_preserves_both_alternatives_including_keys() {
        let local = fields(json!({"api_key":"local","language":"auto"}));
        let remote = fetched(json!({"api_key":"remote","language":"auto","future_flag":true}), 4);
        let (effective, server, conflicts) = merge_document(&local, &SyncState::default(), Some(&remote), &BTreeMap::new());
        assert_eq!(effective["api_key"], "local");
        assert_eq!(server["api_key"], "remote");
        assert_eq!(server["future_flag"], true);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].display.path, "/api_key");
    }

    #[test]
    fn two_devices_can_edit_different_nested_provider_fields() {
        let previous = baseline(json!({"provider_params":{"nested":{"a":1,"b":1},"remove":true}}));
        let local = fields(json!({"provider_params":{"nested":{"a":2,"b":1}}}));
        let remote = fetched(json!({"provider_params":{"nested":{"a":1,"b":3},"remove":true}}), 2);
        let (effective, server, conflicts) = merge_document(&local, &previous, Some(&remote), &BTreeMap::new());
        assert_eq!(effective, fields(json!({"provider_params":{"nested":{"a":2,"b":3}}})));
        assert_eq!(effective, server);
        assert!(conflicts.is_empty());
    }

    fn provider_with(models: Value) -> Value {
        json!({
            "id": "p-1",
            "name": "供应商一",
            "endpoint": "https://real.example/v1",
            "api_key": "sk-real",
            "created_at": 1,
            "models": models,
        })
    }

    #[test]
    fn providers_merge_by_id_when_both_sides_add_different_models() {
        let base = json!({
            "providers": {"p-1": provider_with(json!({"m-a": {"id": "m-a", "added_at": 1}}))},
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["providers"]["p-1"]["models"]["m-b"] = json!({"id": "m-b", "added_at": 2});
        let mut remote = base;
        remote["providers"]["p-1"]["models"]["m-c"] = json!({"id": "m-c", "added_at": 3});
        let remote = fetched(remote, 2);
        let (effective, output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        assert!(conflicts.is_empty(), "不同模型应合并，不产生冲突");
        for side in [&effective, &output] {
            let models = side["providers"]["p-1"]["models"].as_object().unwrap();
            let mut ids: Vec<&str> = models.keys().map(String::as_str).collect();
            ids.sort();
            assert_eq!(ids, ["m-a", "m-b", "m-c"]);
            assert_eq!(side["default_model"], json!(["p-1", "m-a"]));
        }
    }

    #[test]
    fn deleting_a_model_wins_over_unchanged_remote() {
        let base = json!({
            "providers": {"p-1": provider_with(json!({
                "m-a": {"id": "m-a", "added_at": 1},
                "m-b": {"id": "m-b", "added_at": 2},
            }))},
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["providers"]["p-1"]["models"].as_object_mut().unwrap().remove("m-a");
        local["default_model"] = json!(["p-1", "m-b"]);
        let remote = fetched(base, 2);
        let (effective, output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        assert!(conflicts.is_empty());
        for side in [&effective, &output] {
            let models = side["providers"]["p-1"]["models"].as_object().unwrap();
            assert!(!models.contains_key("m-a"), "本机删除不应被未变的远端复活");
            assert!(models.contains_key("m-b"));
            assert_eq!(side["default_model"], json!(["p-1", "m-b"]));
        }
    }

    #[test]
    fn deleting_a_provider_with_remote_edit_opens_conflict_at_provider_path() {
        let base = json!({
            "providers": {
                "p-1": provider_with(json!({"m-a": {"id": "m-a", "added_at": 1}})),
                "p-2": {
                    "id": "p-2", "name": "供应商二", "endpoint": "https://two.example/v1",
                    "api_key": "sk-two", "created_at": 2,
                    "models": {"m-c": {"id": "m-c", "added_at": 1}},
                },
            },
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["providers"].as_object_mut().unwrap().remove("p-1");
        local["default_model"] = json!(["p-2", "m-c"]);
        let mut remote = base;
        remote["providers"]["p-1"]["name"] = json!("远端改名");
        let remote = fetched(remote, 2);
        let (effective, output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].display.path, "/providers/p-1");
        assert_eq!(conflicts[0].display.local, None);
        assert_eq!(conflicts[0].display.remote, Some(remote.document.settings["providers"]["p-1"].clone()));
        assert_eq!(output["providers"]["p-1"]["name"], "远端改名");
        assert!(effective["providers"].get("p-1").is_none());
        assert_eq!(effective["default_model"], json!(["p-2", "m-c"]));
    }

    #[test]
    fn concurrent_default_model_changes_conflict_as_whole_pair() {
        let base = json!({
            "providers": {
                "p-1": provider_with(json!({
                    "m-a": {"id": "m-a", "added_at": 1},
                    "m-b": {"id": "m-b", "added_at": 2},
                })),
                "p-2": {
                    "id": "p-2", "name": "供应商二", "endpoint": "https://two.example/v1",
                    "api_key": "sk-two", "created_at": 2,
                    "models": {"m-c": {"id": "m-c", "added_at": 1}},
                },
            },
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["default_model"] = json!(["p-1", "m-b"]);
        let mut remote = base;
        remote["default_model"] = json!(["p-2", "m-c"]);
        let remote = fetched(remote, 2);
        let (effective, output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].display.path, "/default_model");
        assert_eq!(conflicts[0].display.local, Some(json!(["p-1", "m-b"])));
        assert_eq!(conflicts[0].display.remote, Some(json!(["p-2", "m-c"])));
        assert_eq!(effective["default_model"], json!(["p-1", "m-b"]));
        assert_eq!(output["default_model"], json!(["p-2", "m-c"]));
    }

    #[test]
    fn mirror_fields_are_excluded_and_recomputed_when_providers_exist() {
        let base = json!({
            "endpoint": "https://real.example/v1",
            "api_key": "sk-real",
            "model": "m-a",
            "providers": {"p-1": provider_with(json!({
                "m-a": {"id": "m-a", "added_at": 1},
                "m-b": {"id": "m-b", "added_at": 2},
            }))},
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["endpoint"] = json!("https://LOCAL");
        local["default_model"] = json!(["p-1", "m-b"]);
        let mut remote = base;
        remote["endpoint"] = json!("https://REMOTE");
        let remote = fetched(remote, 2);
        let (merged, mut output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        let effective = decode_settings(&merged).unwrap();
        assert_eq!(effective.endpoint, "https://real.example/v1");
        assert_eq!(effective.api_key, "sk-real");
        assert_eq!(effective.model, "m-b");
        assert_eq!(effective.default_model, Some(crate::settings::ModelRef {
            provider_id: "p-1".into(),
            model_id: "m-b".into(),
        }));
        let known = serde_json::to_value(&effective).unwrap();
        for (key, value) in known.as_object().unwrap() {
            output.insert(key.clone(), value.clone());
        }
        assert_eq!(output["endpoint"], "https://real.example/v1");
        assert_eq!(output["api_key"], "sk-real");
        assert_eq!(output["model"], "m-b");
        assert_eq!(output["default_model"], json!(["p-1", "m-b"]));
        assert!(conflicts.iter().all(|item| {
            !matches!(item.display.path.as_str(), "/endpoint" | "/api_key" | "/model")
        }));
        assert!(conflicts.is_empty(), "远端旧客户端只改镜像字段不应产生冲突");
    }

    #[test]
    fn old_documents_without_providers_keep_scalar_merge_behavior() {
        let base = json!({"endpoint": "https://C", "api_key": "sk", "model": "m"});
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["endpoint"] = json!("https://A");
        let mut remote = base;
        remote["endpoint"] = json!("https://B");
        let remote = fetched(remote, 2);
        let (effective, output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].display.path, "/endpoint");
        assert_eq!(conflicts[0].display.local, Some(json!("https://A")));
        assert_eq!(conflicts[0].display.remote, Some(json!("https://B")));
        assert_eq!(effective["endpoint"], "https://A");
        assert_eq!(output["endpoint"], "https://B");
        assert!(effective.get("providers").is_none());
        assert!(output.get("providers").is_none());
    }

    #[test]
    fn normalized_upload_preserves_remote_side_of_open_conflicts() {
        let base = json!({
            "providers": {
                "p-1": provider_with(json!({
                    "m-a": {"id": "m-a", "added_at": 1},
                    "m-b": {"id": "m-b", "added_at": 2},
                })),
                "p-2": {
                    "id": "p-2", "name": "供应商二", "endpoint": "https://two.example/v1",
                    "api_key": "sk-two", "created_at": 2,
                    "models": {"m-c": {"id": "m-c", "added_at": 1}},
                },
            },
            "default_model": ["p-1", "m-a"],
        });
        let previous = baseline(base.clone());
        let mut local = base.clone();
        local["providers"]["p-1"]["name"] = json!("本机名");
        local["default_model"] = json!(["p-1", "m-b"]);
        local["language"] = json!("日本語");
        let mut remote = base;
        remote["providers"]["p-1"]["name"] = json!("远端名");
        remote["default_model"] = json!(["p-2", "m-c"]);
        let remote = fetched(remote, 2);
        let (merged, mut output, conflicts) =
            merge_document(&fields(local), &previous, Some(&remote), &BTreeMap::new());
        let effective = decode_settings(&merged).unwrap();
        write_back_effective(&mut output, &effective, &conflicts).unwrap();
        let mut paths: Vec<&str> = conflicts.iter().map(|item| item.display.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, ["/default_model", "/providers/p-1/name"]);
        assert_eq!(output["providers"]["p-1"]["name"], "远端名");
        assert_eq!(output["default_model"], json!(["p-2", "m-c"]));
        assert_eq!(output["endpoint"], "https://real.example/v1");
        assert_eq!(output["api_key"], "sk-real");
        assert_eq!(output["model"], "m-b");
        assert_eq!(output["language"], "日本語");
        assert_eq!(effective.providers[0].name, "本机名");
        assert_eq!(effective.default_model, Some(crate::settings::ModelRef {
            provider_id: "p-1".into(),
            model_id: "m-b".into(),
        }));
    }

    #[test]
    fn conflicting_deletion_remains_pending_after_an_unrelated_upload() {
        let previous = baseline(json!({"provider_params":{"gone":1,"other":1},"language":"auto"}));
        let local = fields(json!({"provider_params":{"other":1},"language":"日本語"}));
        let remote = fetched(json!({"provider_params":{"gone":2,"other":3},"language":"auto"}), 2);
        let (effective, server, conflicts) = merge_document(&local, &previous, Some(&remote), &BTreeMap::new());
        assert!(effective["provider_params"].get("gone").is_none());
        assert_eq!(server["provider_params"]["gone"], 2);
        assert_eq!(server["language"], "日本語");
        assert_eq!(effective["provider_params"]["other"], 3);
        assert_eq!(conflicts.len(), 1);
        let remote = fetched(Value::Object(server), 3);
        let (_, state) = finish(Settings::default(), Some(fetched(Value::Object(remote.document.settings.clone()), 3)), conflicts, None, None);
        let (_, server, conflicts) = merge_document(&effective, &state, Some(&remote), &BTreeMap::new());
        assert_eq!(server["provider_params"]["gone"], 2);
        assert_eq!(conflicts[0].original, Some(json!(1)));
        let choices = BTreeMap::from([("/provider_params/gone".to_owned(), Choice::Local)]);
        let (effective, server, conflicts) = merge_document(&effective, &state, Some(&remote), &choices);
        assert_eq!(effective, server);
        assert!(server["provider_params"].get("gone").is_none());
        assert!(conflicts.is_empty());
    }

    #[test]
    fn stale_choice_cannot_replace_a_newer_conflicting_value() {
        let previous = baseline(json!({"quick_hotkey":"Ctrl+F1"}));
        let local = fields(json!({"quick_hotkey":"Ctrl+F2"}));
        let fetched_once = fetched(json!({"quick_hotkey":"Ctrl+F3"}), 2);
        let (_, _, conflicts) = merge_document(&local, &previous, Some(&fetched_once), &BTreeMap::new());
        let (_, state) = finish(Settings::default(), Some(fetched_once), conflicts, None, None);
        let choice = BTreeMap::from([("/quick_hotkey".to_owned(), Choice::Remote)]);
        let fetched_again = fetched(json!({"quick_hotkey":"Ctrl+F4"}), 3);
        let (effective, server, conflicts) = merge_document(&local, &state, Some(&fetched_again), &choice);
        assert_eq!(effective["quick_hotkey"], "Ctrl+F2");
        assert_eq!(server["quick_hotkey"], "Ctrl+F4");
        assert_eq!(conflicts.len(), 1);
    }

    #[test]
    #[ignore = "需要访问本机 HTTP 回环端口"]
    fn retries_concurrent_updates_and_reads_back_a_lost_put_response() {
        use std::io::{BufRead, BufReader, Read};
        use std::net::TcpListener;

        let initial = Settings::default();
        let local = Settings { model: "new-local-model".to_owned(), ..initial.clone() };
        let external = Settings { language: "English".to_owned(), ..initial.clone() };
        let first = fetched(serde_json::to_value(&initial).unwrap(), 1);
        let second = fetched(serde_json::to_value(&external).unwrap(), 2);
        let previous = baseline(serde_json::to_value(&initial).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut committed = None;
            for index in 0..5 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut method = String::new();
                reader.read_line(&mut method).unwrap();
                let mut headers = BTreeMap::new();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" { break; }
                    let (key, value) = header.split_once(':').unwrap();
                    headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut body = vec![0; headers.get("content-length").map_or(0, |size| size.parse().unwrap())];
                reader.read_exact(&mut body).unwrap();
                if method.starts_with("MKCOL ") {
                    assert!(method.contains(" /dav/ "));
                    socket.write_all(b"HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
                    continue;
                }
                assert!(method.contains(" /dav/settings.json "));
                assert_eq!(headers["authorization"], "Basic dGVzdGVyOmZha2U=");

                if index == 1 || index == 3 {
                    assert!(method.starts_with("PUT "));
                    let tag = if index == 1 { "\"revision-1\"" } else { "\"revision-2\"" };
                    assert_eq!(headers["if-match"], tag);
                    let updated: Document = serde_json::from_slice(&body).unwrap();
                    assert_eq!(updated.settings["model"], "new-local-model");
                    if index == 1 {
                        socket.write_all(b"HTTP/1.1 412 Precondition Failed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
                    } else {
                        assert_eq!(updated.settings["language"], "English");
                        assert_eq!(updated.revision, 3);
                        committed = Some(updated);
                    }
                    continue;
                }
                assert!(method.starts_with("GET "));
                let document = match index {
                    0 => &first.document,
                    2 => &second.document,
                    _ => committed.as_ref().unwrap(),
                };
                let body = serde_json::to_vec(document).unwrap();
                write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nETag: \"revision-{}\"\r\nContent-Length: {}\r\n\r\n", document.revision, body.len()).unwrap();
                socket.write_all(&body).unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let result = runtime.block_on(sync_remote(
            Url::parse(&format!("http://{address}/dav/settings.json")).unwrap(),
            "tester", "fake", &previous, &local, &BTreeMap::new(),
        ));
        let (outcome, state) = result.unwrap();
        server.join().unwrap();
        assert_eq!(outcome.settings.language, "English");
        assert_eq!(outcome.settings.model, "new-local-model");
        assert_eq!(state.etag.as_deref(), Some("\"revision-3\""));
        assert!(state.conflicts.is_empty());
    }

    #[test]
    fn a_missing_collection_is_created_before_the_first_upload() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let log = seen.clone();
        let done = finished.clone();
        let server = std::thread::spawn(move || {
            let mut stored: Option<Vec<u8>> = None;
            listener.set_nonblocking(true).unwrap();
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let (mut socket, _) = match listener.accept() {
                    Ok(item) => item,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                };
                socket.set_nonblocking(false).unwrap();
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let Ok(read) = socket.read(&mut chunk) else { return };
                    if read == 0 { break; }
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buffer[..end]).to_lowercase();
                        let length = head.lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if buffer.len() < end + 4 + length { continue; }
                        let line = head.lines().next().unwrap_or("").to_owned();
                        log.lock().unwrap().push(line.clone());
                        let body = buffer[end + 4..end + 4 + length].to_vec();
                        if line.starts_with("mkcol ") {
                            let _ = socket.write_all(b"HTTP/1.1 201 Created\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                        } else if line.starts_with("put ") {
                            stored = Some(body);
                            let _ = socket.write_all(b"HTTP/1.1 201 Created\r\nConnection: close\r\nETag: \"one\"\r\nContent-Length: 0\r\n\r\n");
                        } else {
                            match &stored {
                                Some(bytes) => {
                                    let reply = format!("HTTP/1.1 200 OK\r\nConnection: close\r\nETag: \"one\"\r\nContent-Length: {}\r\n\r\n", bytes.len());
                                    let _ = socket.write_all(reply.as_bytes());
                                    let _ = socket.write_all(bytes);
                                }
                                None => { let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"); }
                            }
                        }
                        let _ = socket.flush();
                        break;
                    }
                }
            }
        });
        let settings = Settings::default();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let result = runtime.block_on(sync_remote(
            Url::parse(&format!("http://{address}/dav/settings.json")).unwrap(),
            "", "", &SyncState::default(), &settings, &BTreeMap::new(),
        ));
        let (outcome, _) = result.expect("目录能建出来就该同步成功");
        finished.store(true, std::sync::atomic::Ordering::SeqCst);
        server.join().unwrap();
        assert_eq!(outcome.settings, settings);
        let lines = seen.lock().unwrap().clone();
        let collection = lines.iter().position(|line| line.starts_with("mkcol /dav/"));
        let upload = lines.iter().position(|line| line.starts_with("put /dav/settings.json"));
        assert!(lines[0].starts_with("get /dav/settings.json"), "{lines:?}");
        assert!(collection.is_some() && upload.is_some(), "{lines:?}");
        assert!(collection.unwrap() < upload.unwrap(), "先建目录再上传：{lines:?}");
    }

    #[test]
    #[ignore = "需要当前 Windows 用户的 DPAPI 凭据存储"]
    fn persists_dpapi_protected_password_and_conflict_state() {
        let name = format!("aitool-dav-test-{}", document_id().unwrap());
        let path = std::env::temp_dir().join(format!("{name}.json"));
        let mut device = Device::default();
        let url = "https://example.invalid/dav/".to_owned();
        device.configure(Config { url, username: "tester".to_owned(), enabled: true }, Some("fake WebDAV password")).unwrap();
        let state = baseline(json!({"api_key":"fake model key from the server"}));
        let local = fields(json!({"api_key":"fake local model key"}));
        let remote = fetched(json!({"api_key":"fake updated model key"}), 2);
        let (_, _, conflicts) = merge_document(&local, &state, Some(&remote), &BTreeMap::new());
        let (_, state) = finish(Settings::default(), Some(remote), conflicts, None, None);
        device.set_state(state);
        device.save_at(&path).unwrap();
        let serialized = fs::read_to_string(&path).unwrap();
        let recovered = Device::load_at(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert!(!serialized.contains("fake"));
        assert_eq!(dpapi(&recovered.protected_password, false).unwrap(), b"fake WebDAV password");
        let conflict = &recovered.conflicts()[0];
        assert_eq!(conflict.path, "/api_key");
        assert_eq!(conflict.remote, Some(json!("fake updated model key")));
    }
}
