use crate::{
    providers::Source,
    settings::{self, Account, Shared},
};
use std::collections::BTreeMap;
use tauri::{AppHandle, Manager, State, Url, WebviewUrl, WebviewWindowBuilder};
pub mod openai;

const AGENT:&str="Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";
struct Site {
    dashboard: &'static str,
    usage: &'static str,
    domains: &'static [&'static str],
}
fn site(id: &str) -> Result<Site, String> {
    match id {
        "mimo" => Ok(Site {
            dashboard: "https://platform.xiaomimimo.com/console/usage",
            usage: "https://platform.xiaomimimo.com/api/v1/balance",
            domains: &["xiaomimimo.com", "xiaomi.com", "mi.com"],
        }),
        "workbuddy" => Ok(Site {
            dashboard: "https://www.workbuddy.cn/profile/plans-usage",
            usage: "https://www.workbuddy.cn/billing/meter/get-user-resource-summary",
            domains: &[
                "workbuddy.cn",
                "qq.com",
                "tencent.com",
                "weixin.com",
                "codebuddy.cn",
                // 腾讯滑块验证码（ca.turing.captcha.qcloud.com）等静态资源
                "qcloud.com",
            ],
        }),
        "deepseek" => Ok(Site {
            dashboard: "https://platform.deepseek.com/usage",
            usage: "https://platform.deepseek.com/api/v0/users/get_user_summary",
            domains: &["deepseek.com", "accounts.google.com"],
        }),
        _ => Err("该平台需要手动授权".into()),
    }
}
fn allowed(url: &Url, domains: &[&str]) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            domains
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        })
}
#[tauri::command]
pub async fn start_login(app: AppHandle, provider: String) -> Result<(), String> {
    if provider == "openai" {
        return openai::start(&app);
    }
    let site = site(&provider)?;
    let label = format!("login-{provider}");
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.show();
        return window.set_focus().map_err(|_| "无法打开登录页".into());
    }
    // 使用本应用的独立临时会话，不访问浏览器已有资料。远端页面不具备桌面 IPC 权限。
    let dir = tempfile::tempdir().map_err(|_| "无法创建隔离会话")?;
    let domains = site.domains;
    let login = WebviewWindowBuilder::new(
        &app,
        label,
        WebviewUrl::External(site.dashboard.parse().map_err(|_| "登录地址无效")?),
    )
    .title(format!("Quota · {provider}"))
    .inner_size(980., 720.)
    .center()
    .incognito(true)
    .data_directory(dir.path().to_owned())
    .user_agent(AGENT)
    .devtools(false)
    .on_navigation(move |url| allowed(url, domains))
    // WorkBuddy 等平台的第三方登录（微信/QQ/企业微信）会在 window.open 弹窗里完成，
    // 只放行同站点白名单内的弹窗，其余一律拒绝。
    .on_new_window(move |url, _| {
        if allowed(&url, domains) {
            tauri::webview::NewWindowResponse::Allow
        } else {
            tauri::webview::NewWindowResponse::Deny
        }
    })
    .build()
    .map_err(|_| "无法创建独立登录窗口")?;
    let dir = std::sync::Mutex::new(Some(dir));
    login.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            dir.lock().unwrap().take();
        }
    });
    Ok(())
}
/// 解析 DeepSeek 平台 localStorage["userToken"]：可能是纯字符串令牌，也可能是
/// `{"value":"<token>","__version":"0"}`（或二次 JSON 字符串）包装。
pub(crate) fn parse_deepseek_token(raw: &str) -> Option<String> {
    let mut current = raw.trim().to_string();
    for _ in 0..3 {
        if current.is_empty() {
            return None;
        }
        if current.starts_with('{') {
            let v: serde_json::Value = serde_json::from_str(&current).ok()?;
            current = v["value"].as_str()?.trim().to_string();
        } else if current.starts_with('"') && current.ends_with('"') && current.len() >= 2 {
            current = serde_json::from_str::<String>(&current)
                .ok()?
                .trim()
                .to_string();
        } else {
            break;
        }
    }
    (!current.is_empty() && !current.contains(char::is_whitespace)).then_some(current)
}

/// 在登录窗口页面的 localStorage 中读取指定键（仅 Windows WebView2 实现）。
#[cfg(target_os = "windows")]
fn read_local_storage(window: &tauri::WebviewWindow, key: &str) -> Result<String, String> {
    use std::sync::mpsc;
    use std::time::Duration;
    let key_js = serde_json::to_string(key).map_err(|_| "读取登录会话失败")?;
    let script = format!("(function(){{try{{return String(localStorage.getItem({key_js})||'');}}catch(e){{return '';}}}})()");
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let sender = tx.clone();
    window
        .with_webview(move |webview| {
            let result = (|| -> Result<(), String> {
                let controller = webview.controller();
                let core = unsafe { controller.CoreWebView2() }
                    .map_err(|_| "无法访问登录窗口".to_string())?;
                let wide: Vec<u16> = script.encode_utf16().chain(std::iter::once(0)).collect();
                let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(
                    move |_error, json| {
                        let raw = serde_json::from_str::<String>(&json)
                            .unwrap_or_else(|_| json.trim_matches('"').to_string());
                        let _ = sender.send(Ok(raw));
                        Ok(())
                    },
                ));
                unsafe { core.ExecuteScript(windows_core::PCWSTR(wide.as_ptr()), &handler) }
                    .map_err(|_| "无法读取登录窗口会话".to_string())
            })();
            if let Err(e) = result {
                let _ = tx.send(Err(e));
            }
        })
        .map_err(|_| "无法读取登录窗口会话".to_string())?;
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| "读取登录窗口会话超时".to_string())?
}
#[cfg(not(target_os = "windows"))]
fn read_local_storage(_window: &tauri::WebviewWindow, _key: &str) -> Result<String, String> {
    Err("仅支持 Windows".into())
}

#[tauri::command]
pub fn cancel_login(app: AppHandle, provider: String) {
    if provider == "openai" {
        if let Some(window) = openai::pending(&app) {
            let _ = window.destroy();
        }
        return;
    }
    if site(&provider).is_ok() {
        if let Some(w) = app.get_webview_window(&format!("login-{provider}")) {
            let _ = w.destroy();
        }
    }
}

#[tauri::command]
pub async fn finish_login(
    app: AppHandle,
    store: State<'_, Shared>,
    account_id: Option<String>,
    provider: String,
    name: String,
    pinned: Option<bool>,
) -> Result<(), String> {
    if provider == "openai" {
        let window = openai::pending(&app).ok_or("请重新打开登录窗口")?;
        let profile = window
            .label()
            .trim_start_matches("login-openai-")
            .to_owned();
        let check = window.clone();
        tauri::async_runtime::spawn_blocking(move || openai::verify(&check))
            .await
            .map_err(|_| "验证线程已中断")?
            .map_err(|_| match openai::blocked_host() {
                Some(host) => {
                    format!("会话验证未通过，请检查登录或手动填写（授权窗口无法访问 {host}）")
                }
                None => "会话验证未通过，请检查登录或手动填写".into(),
            })?;
        if app.get_webview_window(window.label()).is_none() {
            return Err("登录已取消".into());
        }
        settings::save_connection(
            app,
            store,
            account_id,
            provider,
            name,
            BTreeMap::from([("OPENAI_PROFILE".into(), profile)]),
            pinned,
        )?;
        let _ = window.destroy();
        return Ok(());
    }
    let site = site(&provider)?;
    let label = format!("login-{provider}");
    let window = app.get_webview_window(&label).ok_or("请重新打开登录窗口")?;
    let destination: Url = site.usage.parse().map_err(|_| "登录地址无效")?;
    let page = window.url().map_err(|_| "登录页不可用")?;
    // 登录过程可能短暂停留在第三方 SSO 页面，只要求仍在白名单域名内；
    // 会话是否有效由随后的余额接口验证决定。
    if !allowed(&page, site.domains) {
        return Err("请先在独立窗口完成平台登录".into());
    }
    // 仅在用户点击完成后使用本次登录的同源会话验证余额。只把验证结果返回面板。
    // 同时收集接口路径、用量页与站点根路径的 Cookie，避免会话 Cookie 的 Path
    // 不覆盖接口路径导致漏带。
    let dashboard = site.dashboard.parse::<Url>().map_err(|_| "登录地址无效")?;
    let root = format!(
        "{}://{}",
        dashboard.scheme(),
        dashboard.host_str().unwrap_or_default()
    )
    .parse::<Url>()
    .map_err(|_| "登录地址无效")?;
    let mut pairs: Vec<(String, String)> = Vec::new();
    for target in [&destination, &dashboard, &root] {
        let cookies = window
            .cookies_for_url(target.clone())
            .map_err(|_| "无法获取本次会话")?;
        for c in cookies {
            if !pairs.iter().any(|(name, _)| name == c.name()) {
                pairs.push((c.name().to_string(), c.value().to_string()));
            }
        }
    }
    let cookie = pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");
    if cookie.is_empty() {
        return Err("未获取到平台登录凭据，请在独立登录窗口中完成登录（支持微信/QQ/手机号），再回来点“验证并保存”".into());
    }
    let mut fields = BTreeMap::from([("COOKIE".into(), cookie)]);
    if provider == "workbuddy" {
        fields.insert("USER_AGENT".into(), AGENT.into());
    }
    if provider == "mimo" {
        fields.insert("API_PLATFORM_PH".into(), String::new());
    }
    if provider == "deepseek" {
        // DeepSeek 平台接口鉴权用的是登录页 localStorage["userToken"]（Authorization: Bearer），
        // 仅带 Cookie 会被服务端以 {"code":40002,"msg":"Missing Token"} 拒绝。
        // 切换网页登录不能保留旧账号的手动密钥，避免验证与保存时使用不同来源。
        let raw = read_local_storage(&window, "userToken")
            .map_err(|e| format!("未能读取平台登录令牌（{e}），请确认已登录后重试"))?;
        let token = parse_deepseek_token(&raw).ok_or_else(|| {
            "未找到平台登录令牌（localStorage.userToken），请确认已在独立窗口登录并停留在用量信息页".to_string()
        })?;
        fields.insert("AUTH".into(), token);
        fields.insert("API_KEY".into(), String::new());
    }
    let check = fields.clone();
    let kind = provider.clone();
    let verified = tauri::async_runtime::spawn_blocking(move || Source::verify(&kind, check))
        .await
        .map_err(|_| "验证线程已中断".to_string())?;
    if let Err(code) = verified {
        return Err(match code {
            "AUTH_EXPIRED" => {
                "登录会话无效或已过期，请在独立登录窗口中重新登录后再点“验证并保存”".to_string()
            }
            "NOT_CONFIGURED" => "未获取到平台登录凭据，请先在独立登录窗口中完成登录".to_string(),
            other => format!("会话验证未通过（{other}），请检查登录或手动填写"),
        });
    }
    if app.get_webview_window(&label).is_none() {
        return Err("登录已取消".into());
    }
    settings::save_connection(
        app.clone(),
        store,
        account_id,
        provider,
        name,
        fields,
        pinned,
    )?;
    let _ = window.destroy();
    Ok(())
}

#[tauri::command]
pub async fn test_connection(
    app: AppHandle,
    store: State<'_, Shared>,
    account_id: Option<String>,
    provider: String,
    fields: BTreeMap<String, String>,
) -> Result<(), String> {
    if !settings::is_known_provider(&provider) {
        return Err("NOT_CONFIGURED".into());
    }
    let previous = store
        .snapshot()
        .accounts
        .into_iter()
        .find(|a| Some(&a.id) == account_id.as_ref() && a.provider == provider);
    tauri::async_runtime::spawn_blocking(move || {
        let mut input = previous.as_ref().map(Account::values).unwrap_or_default();
        if provider == "openai" {
            if let Some(profile) = input.remove("OPENAI_PROFILE") {
                if fields.get("OPENAI_PROFILE") == Some(&profile) {
                    return openai::refresh(&app, &profile)
                        .map(|_| ())
                        .map_err(String::from);
                }
            }
        }
        input.extend(fields);
        input.retain(|_, v| !v.trim().is_empty());
        Source::verify(&provider, input).map_err(String::from)
    })
    .await
    .map_err(|_| "NETWORK_ERROR")?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbuddy_login_allows_tencent_sso_and_captcha_domains() {
        let s = site("workbuddy").unwrap();
        for url in [
            "https://www.workbuddy.cn/login?platform=usercenter",
            "https://sso.codebuddy.cn/login",
            "https://account.tencent.com/oauth2/authorize",
            "https://graph.qq.com/oauth2.0/authorize",
            "https://open.weixin.qq.com/connect/qrconnect",
            "https://login.work.weixin.qq.com/wwlogin/sso/login",
            "https://ca.turing.captcha.qcloud.com/",
        ] {
            assert!(allowed(&url.parse().unwrap(), s.domains), "{url}");
        }
        for url in [
            "https://evil.example.com",
            "http://www.workbuddy.cn/login",
            "https://workbuddy.cn.evil.com/",
        ] {
            assert!(!allowed(&url.parse().unwrap(), s.domains), "{url}");
        }
    }
    #[test]
    fn only_trusted_first_party_navigation() {
        let d = site("mimo").unwrap().domains;
        assert!(allowed(
            &"https://account.xiaomi.com/login".parse().unwrap(),
            d
        ));
        for url in [
            "http://platform.xiaomimimo.com",
            "https://xiaomi.com.invalid",
            "https://tauri.localhost",
            "https://localhost:1420",
            "https://xiaomi.com@unrelated.invalid",
        ] {
            assert!(!allowed(&url.parse().unwrap(), d))
        }
        assert!(site("arbitrary").is_err());
    }
    #[test]
    fn deepseek_token_accepts_raw_and_wrapped_values() {
        assert_eq!(
            parse_deepseek_token("eyJhbGciOi.abc.def").as_deref(),
            Some("eyJhbGciOi.abc.def")
        );
        assert_eq!(
            parse_deepseek_token(r#"{"value":"eyJhbGciOi.abc.def","__version":"0"}"#).as_deref(),
            Some("eyJhbGciOi.abc.def")
        );
        assert_eq!(
            parse_deepseek_token(r#""{\"value\":\"tok123\",\"__version\":\"0\"}""#).as_deref(),
            Some("tok123")
        );
        assert_eq!(parse_deepseek_token(""), None);
        assert_eq!(parse_deepseek_token("   "), None);
        assert_eq!(parse_deepseek_token("{}"), None);
        assert_eq!(parse_deepseek_token("a b"), None);
    }
}
