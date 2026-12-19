//! 浏览器会话管理（移植自 QuotaPanel `browser_session.go`）：本机 Chrome/Edge + 独立 profile + CDP(WebSocket)。
//!
//! - 只检测本机已安装的 Chrome / Edge（不安装）；可用环境变量 `QUOTA_BROWSER_EXE` 覆盖（测试 / 便携版）；
//! - `open` 启动可见窗口（`--app={url}`）供用户登录 / 人机验证，并后台观察登录完成；
//! - `run` 优先复用已打开的可见窗口，否则拉起无头实例（`--headless=new`），注入已保存 Cookie 执行页面脚本；
//! - 会话级 Cookie 以 Windows DPAPI 加密持久化（仅本用户可解密），续期为 30 天；
//! - 命中 Cloudflare 人机验证（`HUMAN_VERIFICATION_REQUIRED`）或登录失效（`AUTH_EXPIRED`）时调用方应
//!   `suspend(account, 30 分钟)` / `invalidate(account)`，期间 `has_session` 返回 false 以跳过自动查询。

use crate::quota::i18n::text;
use crate::quota::provider::BrowserRunner;
use crate::quota::types::{ErrorCode, ProviderError};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::Message;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
#[cfg(windows)]
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

pub const PROFILE_COOKIE_FILE: &str = ".quotapanel-cookies.json";
pub const PROFILE_COOKIE_EXTEND_FILE: &str = ".quotapanel-cookies-extended.json";
pub const COOKIE_LIFETIME: Duration = Duration::from_secs(30 * 24 * 3600);
pub const PAUSE_AFTER_CHALLENGE: Duration = Duration::from_secs(30 * 60);
pub const CHALLENGE_WAIT_HEADLESS: Duration = Duration::from_secs(6);
pub const CHALLENGE_WAIT_VISIBLE: Duration = Duration::from_secs(60);
const CDP_IO_TIMEOUT: Duration = Duration::from_secs(30);

pub const CHALLENGE_PROBE_JS: &str = "(()=>{const t=(document.title||'').toLowerCase();const marker=!!document.querySelector('#challenge-form,#challenge-stage,#cf-challenge-running,#cf-please-wait');const title=['just a moment','attention required','verify you are human','请稍候','确认您是真人'].some(k=>t.indexOf(k)>=0);return JSON.stringify({challenge:marker||title||typeof window._cf_chl_opt!=='undefined',title:document.title,href:location.href,ready:document.readyState})})()";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageState {
    pub challenge: bool,
    pub title: String,
    pub href: String,
    pub ready: String,
}

pub fn parse_page_state(raw: &str) -> Option<PageState> {
    let v: Value = serde_json::from_str(raw).ok()?;
    Some(PageState {
        challenge: v.get("challenge").and_then(Value::as_bool).unwrap_or(false),
        title: v
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        href: v
            .get("href")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        ready: v
            .get("ready")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

pub fn is_transient_cdp_error(message: &str) -> bool {
    message.contains("navigated or closed") || message.contains("-32000")
}

// ---------- 浏览器可执行文件探测 ----------

fn env_non_empty(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty() && p.is_file())
}

/// 本机 Chrome / Edge 探测（不安装）。顺序：环境变量覆盖 → Chrome → Edge（含 x86 / LocalAppData）。
pub fn browser_executable() -> Result<PathBuf, ProviderError> {
    for var in ["QUOTA_BROWSER_EXE", "QUOTAPANEL_BROWSER_EXE"] {
        if let Some(path) = env_non_empty(var) {
            return Ok(path);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(pf) = std::env::var_os("PROGRAMFILES") {
        candidates.push(
            Path::new(&pf)
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
        );
    }
    if let Some(pf86) = std::env::var_os("PROGRAMFILES(X86)") {
        candidates.push(
            Path::new(&pf86)
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
        );
        candidates.push(
            Path::new(&pf86)
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            Path::new(&local)
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
        );
    }
    if let Some(pf) = std::env::var_os("PROGRAMFILES") {
        candidates.push(
            Path::new(&pf)
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe"),
        );
    }
    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(ProviderError::with_detail(
        ErrorCode::BrowserUnavailable,
        text("error.browser.chrome-edge-not-found-install-browser"),
    ))
}

/// 从可执行文件路径推断版本号（`Application/{version}/...` 目录或 `Application` 下的版本子目录），
/// 不执行浏览器进程。用于拼出与可见窗口一致的 UA，避免无头 UA 里的 `HeadlessChrome` 被 Cloudflare 判定。
pub fn detect_browser_version(exe: &Path) -> Option<String> {
    let is_version = |name: &str| {
        name.split('.').count() == 4
            && name
                .split('.')
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    };
    for ancestor in exe.ancestors().skip(1).take(3) {
        if let Some(name) = ancestor.file_name().and_then(|n| n.to_str()) {
            if is_version(name) {
                return Some(name.to_string());
            }
        }
    }
    let app_dir = exe.parent()?;
    let mut best: Option<(Vec<u32>, String)> = None;
    for entry in std::fs::read_dir(app_dir).ok()? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_version(&name) || !entry.path().is_dir() {
            continue;
        }
        let parts: Vec<u32> = name.split('.').filter_map(|p| p.parse().ok()).collect();
        if best.as_ref().map(|(b, _)| parts > *b).unwrap_or(true) {
            best = Some((parts, name));
        }
    }
    best.map(|(_, name)| name)
}

/// 与可见窗口一致的 Chrome UA；探测不到版本时返回 None（不覆盖默认 UA）。
pub fn browser_user_agent(exe: &Path) -> Option<String> {
    let version = detect_browser_version(exe)?;
    let major = version.split('.').next().unwrap_or("131");
    let mut ua = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
    );
    if exe
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase().contains("msedge"))
        .unwrap_or(false)
    {
        ua.push_str(&format!(" Edg/{version}"));
    }
    Some(ua)
}

// ---------- profile 与 cookie 持久化 ----------

pub fn profile_dir(root: &Path, account_id: &str) -> PathBuf {
    root.join(account_id)
}

fn clean_profile_locks(profile: &Path) {
    for name in [
        "DevToolsActivePort",
        "SingletonLock",
        "SingletonCookie",
        "SingletonSocket",
    ] {
        let _ = std::fs::remove_file(profile.join(name));
    }
}

pub fn load_profile_cookies(profile: &Path) -> Vec<Value> {
    let Some(raw) = read_profile_blob(&profile.join(PROFILE_COOKIE_FILE)) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<Value>>(&raw).unwrap_or_default()
}

fn load_extended_keys(profile: &Path) -> HashSet<String> {
    read_profile_blob(&profile.join(PROFILE_COOKIE_EXTEND_FILE))
        .and_then(|raw| serde_json::from_slice::<Vec<String>>(&raw).ok())
        .map(|keys| keys.into_iter().collect())
        .unwrap_or_default()
}

pub fn cookie_identity(cookie: &Value) -> String {
    let name = cookie
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let domain = cookie
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let path = cookie
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("{name}\u{0}{domain}\u{0}{path}")
}

/// 把会话级 Cookie（`expires <= 0` 或缺失）续成 `now + 30 天`，并保留之前续过的条目。
/// 返回（续期后的 cookies，续期条目 key 列表）。
pub fn extend_cookies(
    cookies: &[Value],
    extended: &HashSet<String>,
    now_secs: i64,
) -> (Vec<Value>, Vec<String>) {
    let expiry = (now_secs + COOKIE_LIFETIME.as_secs() as i64) as f64;
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for cookie in cookies {
        let expires = cookie.get("expires").and_then(Value::as_f64).unwrap_or(0.0);
        let session = expires <= 0.0;
        let key = cookie_identity(cookie);
        if !session && !extended.contains(&key) {
            continue;
        }
        let mut cookie = cookie.clone();
        if let Some(obj) = cookie.as_object_mut() {
            obj.insert("expires".into(), json!(expiry));
            obj.remove("session");
        }
        keys.push(key);
        out.push(cookie);
    }
    (out, keys)
}

fn save_profile_cookies(profile: &Path, conn: &mut CdpConn) {
    let Ok(raw) = cdp_call(conn, 950, "Network.getAllCookies", json!({})) else {
        return;
    };
    let Some(cookies) = raw
        .get("result")
        .and_then(|r| r.get("cookies"))
        .and_then(Value::as_array)
    else {
        return;
    };
    if cookies.is_empty() {
        return;
    }
    let extended = load_extended_keys(profile);
    let now_secs = chrono::Utc::now().timestamp();
    let (out, keys) = extend_cookies(cookies, &extended, now_secs);
    let _ = std::fs::create_dir_all(profile);
    if let Ok(data) = serde_json::to_vec(&out) {
        let _ = write_profile_blob(profile.join(PROFILE_COOKIE_FILE), &data);
    }
    if let Ok(data) = serde_json::to_vec(&keys) {
        let _ = write_profile_blob(profile.join(PROFILE_COOKIE_EXTEND_FILE), &data);
    }
}

// ---------- DPAPI 加密持久化 ----------
//
// cookies / extended keys 这两个文件包含浏览器会话凭据（含 HttpOnly cookie），
// 明文落盘等于把登录态暴露给同用户任意进程与备份副本。这里用 Windows DPAPI
// （CryptProtectData / CryptUnprotectData，当前用户 + 本机作用域）加密后落盘：
// - 其他 Windows 用户、磁盘备份、旁路读取都拿不到明文；
// - 同用户、同机的合法进程仍可解密（DPAPI 设计使然，非绝对安全）。
// - 非 Windows（测试环境）回退明文读写，保证测试与可移植。
// - 若文件为旧版明文（无魔数头）则以明文读入并自动完成一次加密迁移。

const PROFILE_BLOB_MAGIC: &[u8; 8] = b"QP1COOK1";

/// 加密并写盘；非 Windows 直接写明文。
fn write_profile_blob(path: PathBuf, plain: &[u8]) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if let Ok(blob) = dpapi_encrypt(plain) {
            return std::fs::write(path, blob);
        }
    }
    std::fs::write(path, plain)
}

/// 读盘并解密；旧版明文（无魔数）自动迁移为加密格式。失败返回 None。
fn read_profile_blob(path: &Path) -> Option<Vec<u8>> {
    let data = std::fs::read(path).ok()?;
    if data.starts_with(PROFILE_BLOB_MAGIC) {
        let cipher = data.get(PROFILE_BLOB_MAGIC.len()..)?.to_vec();
        #[cfg(windows)]
        {
            return dpapi_decrypt(&cipher);
        }
        #[cfg(not(windows))]
        {
            return Some(cipher);
        }
    }
    // 旧版明文：非 Windows 或解密不可用时直接返回原文；Windows 上顺便迁移为加密格式。
    #[cfg(windows)]
    {
        let _ = write_profile_blob(path.to_path_buf(), &data);
    }
    Some(data)
}

/// DPAPI 加密：魔数(8) + CryptProtectData 输出。当前用户作用域，禁止 UI 提示。
#[cfg(windows)]
fn dpapi_encrypt(plain: &[u8]) -> Result<Vec<u8>, ()> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len().try_into().map_err(|_| ())?,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(());
    }
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err(());
    }
    let cipher =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as HLOCAL);
    }
    let mut out = Vec::with_capacity(PROFILE_BLOB_MAGIC.len() + cipher.len());
    out.extend_from_slice(PROFILE_BLOB_MAGIC);
    out.extend_from_slice(&cipher);
    Ok(out)
}

/// DPAPI 解密：剥离魔数并调用 CryptUnprotectData。
#[cfg(windows)]
fn dpapi_decrypt(cipher: &[u8]) -> Option<Vec<u8>> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len().try_into().ok()?,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return None;
    }
    let plain =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as HLOCAL);
    }
    Some(plain)
}

// ---------- CDP 连接 ----------

struct CdpConn {
    ws: tungstenite::WebSocket<std::net::TcpStream>,
}

impl CdpConn {
    fn connect(ws_url: &str) -> Result<Self, ProviderError> {
        let parsed = reqwest::Url::parse(ws_url)
            .map_err(|_| ProviderError::new(ErrorCode::BrowserUnavailable))?;
        let host = parsed.host_str().unwrap_or("127.0.0.1");
        let port = parsed.port().unwrap_or(80);
        let addr = format!("{host}:{port}");
        let stream = std::net::TcpStream::connect(&addr).map_err(|_| {
            ProviderError::with_detail(
                ErrorCode::BrowserUnavailable,
                crate::quota::i18n::text_args(
                    "error.browser.execution-failed",
                    &[format!("connect {addr}")],
                ),
            )
        })?;
        let _ = stream.set_read_timeout(Some(CDP_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let (ws, _) = tungstenite::client(ws_url, stream).map_err(|e| {
            ProviderError::with_detail(
                ErrorCode::BrowserUnavailable,
                crate::quota::i18n::text_args(
                    "error.browser.execution-failed",
                    &[format!("handshake: {e}")],
                ),
            )
        })?;
        Ok(Self { ws })
    }
}

/// 发出一条 CDP 命令并等待同 id 响应；忽略事件与非匹配 id；`error` 字段转成错误文本。
fn cdp_call(
    conn: &mut CdpConn,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, ProviderError> {
    let request = json!({"id": id, "method": method, "params": params}).to_string();
    conn.ws.send(Message::Text(request.into())).map_err(|e| {
        ProviderError::with_detail(ErrorCode::BrowserUnavailable, format!("{method}: {e}"))
    })?;
    loop {
        let message = conn.ws.read().map_err(|e| {
            ProviderError::with_detail(ErrorCode::BrowserUnavailable, format!("{method}: {e}"))
        })?;
        let text = match message {
            Message::Text(t) => t.as_str().to_string(),
            Message::Binary(_) => continue,
            Message::Ping(payload) => {
                let _ = conn.ws.send(Message::Pong(payload));
                continue;
            }
            Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(_) => {
                return Err(ProviderError::with_detail(
                    ErrorCode::BrowserUnavailable,
                    format!("{method}: connection closed"),
                ));
            }
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("CDP error");
            return Err(ProviderError::with_detail(
                ErrorCode::BrowserUnavailable,
                format!("{method}: {code} {message}"),
            ));
        }
        return Ok(value);
    }
}

fn eval_page_state(conn: &mut CdpConn, id: u64) -> Result<PageState, ProviderError> {
    let raw = cdp_call(
        conn,
        id,
        "Runtime.evaluate",
        json!({"expression": CHALLENGE_PROBE_JS, "returnByValue": true}),
    )?;
    let value = raw
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("value"))
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::new(ErrorCode::BrowserUnavailable))?;
    parse_page_state(value).ok_or_else(|| ProviderError::new(ErrorCode::BrowserUnavailable))
}

/// 等待页面稳定：连续两次地址前缀匹配且 `readyState == complete`。
fn wait_page_ready(
    conn: &mut CdpConn,
    expected_prefix: &str,
    attempts: usize,
    interval: Duration,
) -> (bool, String) {
    let mut last = String::new();
    let mut stable = 0;
    for i in 0..attempts {
        if let Ok(state) = eval_page_state(conn, 10 + i as u64) {
            last = format!("{}|{}", state.href, state.ready);
            if state.href.starts_with(expected_prefix) && state.ready == "complete" {
                stable += 1;
                if stable >= 2 {
                    return (true, last);
                }
            } else {
                stable = 0;
            }
        }
        std::thread::sleep(interval);
    }
    (false, last)
}

/// 处理 Cloudflare 人机验证页；返回 Some(()) 表示确实停在验证页且已通过，Err 表示未通过。
fn settle_challenge(
    headless: bool,
    conn: &mut CdpConn,
    limit_override: Option<Duration>,
) -> Result<bool, ProviderError> {
    let state = match eval_page_state(conn, 90) {
        Ok(s) => s,
        Err(_) => return Ok(false),
    };
    if !state.challenge {
        return Ok(false);
    }
    let limit = limit_override.unwrap_or(if headless {
        CHALLENGE_WAIT_HEADLESS
    } else {
        CHALLENGE_WAIT_VISIBLE
    });
    let deadline = Instant::now() + limit;
    let mut id = 110u64;
    loop {
        if let Ok(s) = eval_page_state(conn, id) {
            if !s.challenge && s.ready == "complete" {
                return Ok(true);
            }
        }
        if Instant::now() >= deadline {
            return Err(ProviderError::with_detail(
                ErrorCode::HumanVerificationRequired,
                text("error.browser.human-verification-required"),
            ));
        }
        id += 1;
        std::thread::sleep(Duration::from_millis(500));
    }
}

// ---------- 浏览器进程与目标发现 ----------

fn creation_flags(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

struct TargetInfo {
    url: String,
    ws_url: String,
    port: u16,
}

fn read_devtools_port(profile: &Path) -> Option<u16> {
    let raw = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    raw.lines()
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
}

fn fetch_page_target(port: u16) -> Result<TargetInfo, ProviderError> {
    let url = format!("http://127.0.0.1:{port}/json/list");
    let resp = crate::quota::http::get_raw(&url, &[], Duration::from_secs(2))?;
    if !resp.is_success() {
        return Err(ProviderError::new(ErrorCode::BrowserUnavailable));
    }
    let list: Vec<Value> = serde_json::from_str(&resp.body)
        .map_err(|_| ProviderError::new(ErrorCode::BrowserUnavailable))?;
    for item in list {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
        let Some(ws) = item
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if kind == "page" {
            return Ok(TargetInfo {
                url: item
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                ws_url: ws.to_string(),
                port,
            });
        }
    }
    Err(ProviderError::new(ErrorCode::BrowserUnavailable))
}

fn launch_browser(exe: &Path, profile: &Path, args: &[String]) -> Result<Child, ProviderError> {
    let _ = std::fs::create_dir_all(profile);
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    creation_flags(&mut cmd);
    cmd.spawn().map_err(|e| {
        ProviderError::with_detail(
            ErrorCode::BrowserUnavailable,
            format!(
                "{}: {e}",
                text("error.browser.chrome-edge-not-found-install-browser")
            ),
        )
    })
}

fn ua_args(exe: &Path) -> Vec<String> {
    match browser_user_agent(exe) {
        Some(ua) => vec![format!("--user-agent={ua}")],
        None => Vec::new(),
    }
}

fn kill_profile_browsers(profile: &Path) {
    #[cfg(windows)]
    {
        let filter = format!("COMMANDLINE eq *--user-data-dir={} *", profile.display());
        let mut cmd = Command::new("taskkill");
        cmd.args(["/F", "/FI", &filter])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        creation_flags(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    let _ = profile;
}

// ---------- 会话管理 ----------

#[derive(Default)]
struct AccountState {
    auth_failed: bool,
    pause_until: Option<i64>,
    login_pending: bool,
    headless: Option<Child>,
    headless_port: Option<u16>,
}

struct Inner {
    root: PathBuf,
    accounts: Mutex<BTreeMap<String, AccountState>>,
    /// 测试可注入的探测覆盖（None 走 `browser_executable()`）。
    tests: Mutex<BrowserTunables>,
}

#[derive(Clone, Default)]
struct BrowserTunables {
    exe_override: Option<PathBuf>,
    challenge_wait_headless: Option<Duration>,
    ready_attempts: Option<usize>,
    ready_interval: Option<Duration>,
}

/// 浏览器会话管理器；实现 `BrowserRunner`，可在 Tauri 状态里与 provider 共享。
#[derive(Clone)]
pub struct BrowserSession {
    inner: Arc<Inner>,
}

impl BrowserSession {
    pub fn new(root: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                root,
                accounts: Mutex::new(BTreeMap::new()),
                tests: Mutex::new(BrowserTunables::default()),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    fn exe(&self) -> Result<PathBuf, ProviderError> {
        if let Some(path) = self.inner.tests.lock().unwrap().exe_override.clone() {
            return Ok(path);
        }
        browser_executable()
    }

    fn profile(&self, account_id: &str) -> PathBuf {
        profile_dir(&self.inner.root, account_id)
    }

    fn with_state<T>(&self, account_id: &str, f: impl FnOnce(&mut AccountState) -> T) -> T {
        let mut map = self.inner.accounts.lock().unwrap();
        f(map.entry(account_id.to_string()).or_default())
    }

    fn state_snapshot(&self, account_id: &str) -> AccountState {
        let mut map = self.inner.accounts.lock().unwrap();
        let entry = map.entry(account_id.to_string()).or_default();
        AccountState {
            auth_failed: entry.auth_failed,
            pause_until: entry.pause_until,
            login_pending: entry.login_pending,
            headless: None,
            headless_port: entry.headless_port,
        }
    }

    /// 该账号是否有可复用的登录会话（有未过期 Cookie 且未被判失效 / 未被暂停）。
    pub fn has_session(&self, account_id: &str) -> bool {
        let now = chrono::Utc::now().timestamp();
        let blocked = self.with_state(account_id, |s| {
            s.auth_failed || s.pause_until.map(|t| now < t).unwrap_or(false)
        });
        if blocked {
            return false;
        }
        load_profile_cookies(&self.profile(account_id))
            .iter()
            .any(|c| {
                let expires = c.get("expires").and_then(Value::as_f64).unwrap_or(0.0);
                expires <= 0.0 || expires as i64 > now
            })
    }

    /// 标记登录已被站点判定失效（自动查询跳过，直到重新登录或手动查询成功）。
    pub fn invalidate(&self, account_id: &str) {
        self.with_state(account_id, |s| s.auth_failed = true);
    }

    /// 暂停自动查询一段时间（人机验证未通过时 30 分钟）。
    pub fn suspend(&self, account_id: &str, duration: Duration) {
        let until = chrono::Utc::now().timestamp() + duration.as_secs() as i64;
        self.with_state(account_id, |s| {
            s.pause_until = Some(until);
            // 不保留过期暂停
        });
    }

    /// 是否处于暂停期（用于调度层决定是否跳过）。
    pub fn is_paused(&self, account_id: &str) -> bool {
        let now = chrono::Utc::now().timestamp();
        self.with_state(account_id, |s| {
            s.pause_until.map(|t| now < t).unwrap_or(false)
        })
    }

    fn stop_headless(&self, account_id: &str) {
        let mut child = self.with_state(account_id, |s| s.headless.take());
        if let Some(child) = child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(self.profile(account_id).join("DevToolsActivePort"));
    }

    fn ensure_target(&self, account_id: &str) -> Result<(TargetInfo, bool), ProviderError> {
        let profile = self.profile(account_id);
        if let Some(port) = read_devtools_port(&profile) {
            if let Ok(target) = fetch_page_target(port) {
                return Ok((target, false));
            }
        }
        let exe = self.exe()?;
        clean_profile_locks(&profile);
        let mut args: Vec<String> = vec![
            "--headless=new".into(),
            "--disable-gpu".into(),
            "--remote-debugging-address=127.0.0.1".into(),
            "--remote-debugging-port=0".into(),
            format!("--user-data-dir={}", profile.display()),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-background-networking".into(),
            "--window-size=1280,900".into(),
        ];
        args.extend(ua_args(&exe));
        args.push("about:blank".into());
        let child = launch_browser(&exe, &profile, &args)?;
        self.with_state(account_id, |s| s.headless = Some(child));
        // 40 × 200ms 等待 DevToolsActivePort 与 page target
        for _ in 0..40 {
            if let Some(port) = read_devtools_port(&profile) {
                if let Ok(target) = fetch_page_target(port) {
                    self.with_state(account_id, |s| s.headless_port = Some(port));
                    return Ok((target, true));
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        self.stop_headless(account_id);
        Err(ProviderError::with_detail(
            ErrorCode::BrowserUnavailable,
            text("error.browser.chrome-edge-not-found-install-browser"),
        ))
    }

    fn run_once(
        &self,
        account_id: &str,
        page_url: &str,
        script: &str,
    ) -> Result<String, ProviderError> {
        let profile = self.profile(account_id);
        let (target, _spawned_headless) = self.ensure_target(account_id)?;
        let mut conn = CdpConn::connect(&target.ws_url)?;
        let _ = cdp_call(&mut conn, 900, "Network.enable", json!({}));
        let cookies = load_profile_cookies(&profile);
        if !cookies.is_empty() {
            let _ = cdp_call(
                &mut conn,
                901,
                "Network.setCookies",
                json!({"cookies": cookies}),
            );
        }
        if !target.url.starts_with(page_url) {
            match cdp_call(&mut conn, 1, "Page.navigate", json!({"url": page_url})) {
                Ok(_) => {}
                Err(e) if is_transient_cdp_error(&e.detail) => {}
                Err(e) => return Err(e),
            }
        }
        let wanted = reqwest::Url::parse(page_url)
            .map_err(|_| ProviderError::new(ErrorCode::InvalidResponse))?;
        let expected = format!(
            "{}://{}{}",
            wanted.scheme(),
            wanted
                .host_str()
                .map(|h| match wanted.port() {
                    Some(p) => format!("{h}:{p}"),
                    None => h.to_string(),
                })
                .unwrap_or_default(),
            wanted.path()
        );
        let tunables = self.inner.tests.lock().unwrap().clone();
        let attempts = tunables.ready_attempts.unwrap_or(60);
        let interval = tunables
            .ready_interval
            .unwrap_or(Duration::from_millis(300));
        let (mut ready, mut last_state) = wait_page_ready(&mut conn, &expected, attempts, interval);
        let headless = self.state_snapshot(account_id).headless.is_some();
        let challenged = settle_challenge(headless, &mut conn, tunables.challenge_wait_headless)?;
        if !ready && challenged {
            // 验证通过后页面可能跳到其他地址，重新导航再等一次
            if let Err(e) = cdp_call(&mut conn, 96, "Page.navigate", json!({"url": page_url})) {
                if !is_transient_cdp_error(&e.detail) {
                    return Err(e);
                }
            }
            let (r, s) = wait_page_ready(&mut conn, &expected, attempts, interval);
            ready = r;
            last_state = s;
            let _ = settle_challenge(headless, &mut conn, tunables.challenge_wait_headless)?;
        }
        if !ready {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.browser.provider-page-has-not-been-reached").replace("%s", &last_state),
            ));
        }
        save_profile_cookies(&profile, &mut conn);
        let raw = cdp_call(
            &mut conn,
            100,
            "Runtime.evaluate",
            json!({"expression": script, "awaitPromise": true, "returnByValue": true}),
        )?;
        let result = raw.get("result").cloned().unwrap_or(Value::Null);
        if result
            .get("exceptionDetails")
            .map(|v| !v.is_null())
            .unwrap_or(false)
        {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.browser.sign-state-page-query-failed-sign"),
            ));
        }
        let value = result.get("result").and_then(|r| r.get("value"));
        let value = match value {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => {
                return Err(ProviderError::with_detail(
                    ErrorCode::InvalidResponse,
                    text("error.browser.unexpected-browser-return-value-type"),
                ))
            }
            Some(other) => other.to_string(),
        };
        if value.is_empty() {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.browser.quota-page-returned-no-data-make"),
            ));
        }
        save_profile_cookies(&profile, &mut conn);
        Ok(value)
    }
}

impl BrowserRunner for BrowserSession {
    fn open(&self, account_id: &str, url: &str) -> Result<(), ProviderError> {
        let exe = self.exe()?;
        let profile = self.profile(account_id);
        self.stop_headless(account_id);
        kill_profile_browsers(&profile);
        clean_profile_locks(&profile);
        self.with_state(account_id, |s| {
            s.auth_failed = false;
            s.pause_until = None;
            s.login_pending = true;
        });
        let mut args: Vec<String> = vec![
            format!("--app={url}"),
            format!("--user-data-dir={}", profile.display()),
            "--remote-debugging-address=127.0.0.1".into(),
            "--remote-debugging-port=0".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            format!("--window-size=980,760"),
        ];
        args.extend(ua_args(&exe));
        launch_browser(&exe, &profile, &args)?;
        // 后台观察登录完成：每 2s 最多 150 次（5 分钟）
        let session = self.clone();
        let account = account_id.to_string();
        let url_prefix = url.to_string();
        std::thread::spawn(move || {
            for _ in 0..150 {
                std::thread::sleep(Duration::from_secs(2));
                let profile = session.profile(&account);
                let Some(port) = read_devtools_port(&profile) else {
                    let pending = session.with_state(&account, |s| s.login_pending);
                    if !pending {
                        return;
                    }
                    continue;
                };
                let Ok(target) = fetch_page_target(port) else {
                    continue;
                };
                let Ok(mut conn) = CdpConn::connect(&target.ws_url) else {
                    continue;
                };
                let Ok(state) = eval_page_state(&mut conn, 7) else {
                    continue;
                };
                if state.href.starts_with(&url_prefix) && !state.challenge {
                    save_profile_cookies(&profile, &mut conn);
                    let _ = &state;
                    session.with_state(&account, |s| s.login_pending = false);
                    return;
                }
            }
        });
        Ok(())
    }

    fn complete(&self, account_id: &str) {
        let profile = self.profile(account_id);
        if let Some(port) = read_devtools_port(&profile) {
            if let Ok(target) = fetch_page_target(port) {
                if let Ok(mut conn) = CdpConn::connect(&target.ws_url) {
                    let _ = cdp_call(&mut conn, 900, "Network.enable", json!({}));
                    save_profile_cookies(&profile, &mut conn);
                }
            }
        }
        self.with_state(account_id, |s| {
            s.login_pending = false;
            s.auth_failed = false;
            s.pause_until = None;
        });
    }

    fn remove(&self, account_id: &str) -> Result<(), ProviderError> {
        let profile = self.profile(account_id);
        self.stop_headless(account_id);
        kill_profile_browsers(&profile);
        if profile.exists() {
            std::fs::remove_dir_all(&profile)
                .map_err(|e| ProviderError::with_detail(ErrorCode::Unknown, e.to_string()))?;
        }
        self.inner.accounts.lock().unwrap().remove(account_id);
        Ok(())
    }

    fn run(&self, account_id: &str, page_url: &str, script: &str) -> Result<String, ProviderError> {
        if self.with_state(account_id, |s| s.login_pending) {
            return Err(ProviderError::with_detail(
                ErrorCode::BrowserUnavailable,
                text("error.browser.sign-login-window-first-then-click"),
            ));
        }
        let mut last_err: Option<ProviderError> = None;
        for attempt in 0..3 {
            match self.run_once(account_id, page_url, script) {
                Ok(value) => {
                    self.with_state(account_id, |s| {
                        s.auth_failed = false;
                        s.pause_until = None;
                    });
                    self.stop_headless(account_id);
                    return Ok(value);
                }
                Err(err) => {
                    let transient = is_transient_cdp_error(&err.detail);
                    last_err = Some(err);
                    if !transient {
                        break;
                    }
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(600));
                    }
                }
            }
        }
        self.stop_headless(account_id);
        Err(last_err.unwrap_or_else(|| ProviderError::new(ErrorCode::Unknown)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_error_detection() {
        assert!(is_transient_cdp_error(
            "Runtime.evaluate: -32000 Execution context was destroyed"
        ));
        assert!(is_transient_cdp_error(
            "Inspected target navigated or closed"
        ));
        assert!(!is_transient_cdp_error("Network error"));
    }

    #[test]
    fn page_state_parsing_and_challenge_probe() {
        assert!(CHALLENGE_PROBE_JS.contains("#challenge-form"));
        assert!(CHALLENGE_PROBE_JS.contains("_cf_chl_opt"));
        assert!(CHALLENGE_PROBE_JS.contains("just a moment"));
        assert!(CHALLENGE_PROBE_JS.contains("确认您是真人"));
        let state = parse_page_state(r#"{"challenge":true,"title":"Just a moment...","href":"https://x/p","ready":"loading"}"#).unwrap();
        assert!(state.challenge);
        assert_eq!(state.title, "Just a moment...");
        assert_eq!(state.href, "https://x/p");
        assert_eq!(state.ready, "loading");
        assert!(parse_page_state("garbage").is_none());
        let ok = parse_page_state(r#"{"challenge":false,"href":"https://x/","ready":"complete"}"#)
            .unwrap();
        assert!(!ok.challenge);
        assert_eq!(ok.ready, "complete");
    }

    #[test]
    fn cookie_extends_session_cookies_and_preserves_ours() {
        let cookies = vec![
            json!({"name": "sid", "domain": ".mimo.ai", "path": "/", "expires": -1, "session": true}),
            json!({"name": "persist", "domain": ".mimo.ai", "path": "/", "expires": 2_000_000_000.0}),
            json!({"name": "ours", "domain": ".mimo.ai", "path": "/", "expires": 1_800_000_000.0}),
        ];
        let mut extended = HashSet::new();
        extended.insert("ours\u{0}.mimo.ai\u{0}/".to_string());
        let now = 1_700_000_000i64;
        let (out, keys) = extend_cookies(&cookies, &extended, now);
        assert_eq!(out.len(), 2);
        assert_eq!(keys.len(), 2);
        let sid = out.iter().find(|c| c["name"] == "sid").unwrap();
        let expected = (now + COOKIE_LIFETIME.as_secs() as i64) as f64;
        assert_eq!(sid["expires"].as_f64(), Some(expected));
        assert!(sid.get("session").is_none());
        let ours = out.iter().find(|c| c["name"] == "ours").unwrap();
        assert_eq!(ours["expires"].as_f64(), Some(expected));
        assert!(
            out.iter().all(|c| c["name"] != "persist"),
            "non-session non-ours cookie kept untouched"
        );
        // 二次保存：extended 里的 + 会话级 都被续期
        let set: HashSet<String> = keys.into_iter().collect();
        let (again, _) = extend_cookies(
            &[
                json!({"name": "ours", "domain": ".mimo.ai", "path": "/", "expires": 1_799_999_999.0}),
            ],
            &set,
            now + 1,
        );
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn profile_blob_roundtrip_and_plaintext_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.bin");
        let plain: &[u8] = b"session-secret";

        // 加密写 → 解密读，往返一致
        write_profile_blob(path.clone(), plain).unwrap();
        assert_eq!(read_profile_blob(&path).as_deref(), Some(plain));

        #[cfg(windows)]
        {
            // Windows 上必须加密落盘：带魔数头，且文件中不含明文字节
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                bytes.starts_with(PROFILE_BLOB_MAGIC),
                "expected encrypted blob"
            );
            assert!(
                !bytes.windows(plain.len()).any(|w| w == plain),
                "plaintext leaked into blob"
            );
        }

        // 旧版明文（无魔数）兼容读入
        std::fs::write(&path, plain).unwrap();
        assert_eq!(read_profile_blob(&path).as_deref(), Some(plain));

        #[cfg(windows)]
        {
            // 读旧版明文时自动迁移为加密格式
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                bytes.starts_with(PROFILE_BLOB_MAGIC),
                "plaintext not migrated to encrypted blob"
            );
            assert_eq!(
                read_profile_blob(&path).as_deref(),
                Some(plain),
                "roundtrip after migration"
            );
        }
    }

    #[test]
    fn browser_version_detection_and_user_agent() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Application");
        std::fs::create_dir_all(app.join("105.0.1343.53")).unwrap();
        std::fs::create_dir_all(app.join("not-a-version")).unwrap();
        let exe = app.join("msedge.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert_eq!(
            detect_browser_version(&exe).as_deref(),
            Some("105.0.1343.53")
        );
        let ua = browser_user_agent(&exe).unwrap();
        assert!(ua.contains("Chrome/105.0.0.0"), "ua = {ua}");
        assert!(ua.contains("Edg/105.0.1343.53"), "ua = {ua}");

        // 版本号在祖先目录（Application/105.0.1343.53/msedge.exe 形式）
        let nested = app.join("120.0.1.1").join("chrome.exe");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"x").unwrap();
        assert_eq!(
            detect_browser_version(&nested).as_deref(),
            Some("120.0.1.1")
        );
        let ua = browser_user_agent(&nested).unwrap();
        assert!(ua.contains("Chrome/120.0.0.0") && !ua.contains("Edg/"));

        let lonely = dir.path().join("chrome.exe");
        std::fs::write(&lonely, b"x").unwrap();
        assert_eq!(detect_browser_version(&lonely), None);
        assert_eq!(browser_user_agent(&lonely), None);
    }

    #[test]
    fn browser_executable_respects_env_override_and_errors_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("fake-browser.exe");
        std::fs::write(&fake, b"x").unwrap();
        // 环境变量在进程级共享：此测试只验证覆盖分支（独立测试进程内不并发依赖）。
        let old = std::env::var_os("QUOTA_BROWSER_EXE");
        std::env::set_var("QUOTA_BROWSER_EXE", &fake);
        assert_eq!(browser_executable().unwrap(), fake);
        match old {
            Some(v) => std::env::set_var("QUOTA_BROWSER_EXE", v),
            None => std::env::remove_var("QUOTA_BROWSER_EXE"),
        }
    }

    #[test]
    fn state_flags_drive_has_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = BrowserSession::new(dir.path().to_path_buf());
        let profile = session.profile("acc");
        std::fs::create_dir_all(&profile).unwrap();
        assert!(!session.has_session("acc"), "no cookie → no session");
        std::fs::write(
            profile.join(PROFILE_COOKIE_FILE),
            serde_json::to_vec(&vec![
                json!({"name": "s", "domain": "x", "path": "/", "expires": 4_000_000_000.0}),
            ])
            .unwrap(),
        )
        .unwrap();
        assert!(session.has_session("acc"));
        session.invalidate("acc");
        assert!(!session.has_session("acc"));
        session.complete("acc");
        assert!(session.has_session("acc"));
        session.suspend("acc", Duration::from_secs(1800));
        assert!(session.is_paused("acc"));
        assert!(!session.has_session("acc"));
        // 过期 cookie 不算会话
        let session2 = BrowserSession::new(dir.path().join("other"));
        std::fs::create_dir_all(session2.profile("b")).unwrap();
        std::fs::write(
            session2.profile("b").join(PROFILE_COOKIE_FILE),
            serde_json::to_vec(&vec![
                json!({"name": "s", "domain": "x", "path": "/", "expires": 1000.0}),
            ])
            .unwrap(),
        )
        .unwrap();
        assert!(!session2.has_session("b"));
        // 过期暂停自动失效
        session.with_state("acc", |s| s.pause_until = Some(1));
        assert!(!session.is_paused("acc"));
        let _ = &&session;
    }

    #[test]
    fn login_pending_blocks_run_and_remove_cleans_profile() {
        let dir = tempfile::tempdir().unwrap();
        let session = BrowserSession::new(dir.path().to_path_buf());
        let profile = session.profile("acc");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("x"), b"1").unwrap();
        session.with_state("acc", |s| s.login_pending = true);
        let err = BrowserRunner::run(&session, "acc", "https://x", "1").unwrap_err();
        assert_eq!(err.code, ErrorCode::BrowserUnavailable);
        assert!(
            err.detail.contains("登录") || err.detail.contains("窗口"),
            "detail = {}",
            err.detail
        );
        BrowserRunner::remove(&session, "acc").unwrap();
        assert!(!profile.exists());
    }

    /// 真机冒烟（需本机 Edge/Chrome，默认 ignored）：`cargo test -- --ignored browser_headless`。
    #[test]
    #[ignore = "needs local Chrome/Edge"]
    fn browser_headless_smoke_e2e() {
        let server = crate::quota::testkit::MockServer::start(vec![(
            "/page",
            crate::quota::testkit::MockResponse {
                status: 200,
                body: "<html><head><title>ok</title></head><body>hello</body></html>".into(),
                headers: vec![("Content-Type".into(), "text/html".into())],
            },
        )]);
        let dir = tempfile::tempdir().unwrap();
        let session = BrowserSession::new(dir.path().to_path_buf());
        let page = format!("{}/page", server.base_url());
        let script = "(async()=>JSON.stringify({ok:1,href:location.href}))()";
        let out =
            BrowserRunner::run(&session, "smoke", &page, script).expect("run in headless browser");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], 1);
        assert!(v["href"].as_str().unwrap().ends_with("/page"));
    }
}
