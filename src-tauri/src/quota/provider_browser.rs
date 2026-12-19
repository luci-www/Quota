//! 浏览器会话类供应商（移植自 QuotaPanel `provider_browser.go`）：claude-web / codex-web / cursor-web。
//! 通过 `ctx.browser`（`BrowserRunner`）在已登录页面上下文里执行脚本，不导出 Cookie 或访问令牌。

use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, now, parse_flex_time};
use serde_json::Value;

pub const READ_BODY_SCRIPT: &str = "const __cf=r=>r.headers.get('cf-mitigated')||'';const __read=async r=>{const __t=await r.text();try{return JSON.parse(__t)}catch(e){return null}};";

const EMPTY_FIELDS: &[FieldSpec] = &[];

/// 调浏览器执行脚本并解包 `{status, cf, body}`；返回 body（JSON 值）。
pub fn browser_fetch(
    ctx: &QueryContext<'_>,
    url: &str,
    script: &str,
) -> Result<Value, ProviderError> {
    let Some(browser) = ctx.browser else {
        return Err(ProviderError::with_detail(
            ErrorCode::BrowserUnavailable,
            text("error.browser.query-unavailable"),
        ));
    };
    let raw = browser.run(&ctx.account.id, url, script)?;
    let value: Value = serde_json::from_str(&raw).map_err(|_| {
        ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.invalid-quota-response-format"),
        )
    })?;
    let status = value.get("status").and_then(Value::as_i64).unwrap_or(0);
    let mitigated = value.get("cf").and_then(Value::as_str).unwrap_or_default();
    if mitigated.eq_ignore_ascii_case("challenge") {
        return Err(ProviderError::with_detail(
            ErrorCode::HumanVerificationRequired,
            text("error.browser.human-verification-required"),
        ));
    }
    if status == 401 || status == 403 {
        return Err(ProviderError::with_detail(
            ErrorCode::AuthExpired,
            text("error.login-expired"),
        ));
    }
    if !(200..=299).contains(&status) {
        return Err(ProviderError::with_detail(
            ErrorCode::from_status(status as u16),
            text("error.browser.quota-query-failed-http").replace("%d", &status.to_string()),
        ));
    }
    match value.get("body") {
        None | Some(Value::Null) => Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.quota-endpoint-returned-no-data"),
        )),
        Some(body) => Ok(body.clone()),
    }
}

// ---------- claude-web ----------

pub struct ClaudeWebProvider;
static CLAUDE_WEB: ClaudeWebProvider = ClaudeWebProvider;

pub const CLAUDE_INFO: ProviderInfo = ProviderInfo {
    id: "claude-web",
    name: "provider.claude-web.name",
    description: "provider.claude-web.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://github.com/f-is-h/Usage4Claude",
};

pub const CLAUDE_LOGIN_URL: &str = "https://claude.ai/settings/usage";

pub fn claude_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const o=await fetch('/api/organizations',{{credentials:'include',cache:'no-store'}});if(!o.ok)return JSON.stringify({{status:o.status,cf:__cf(o),body:null}});const orgs=await __read(o);const id=Array.isArray(orgs)&&orgs[0]&&(orgs[0].uuid||orgs[0].id);if(!id)return JSON.stringify({{status:404,body:null}});const r=await fetch('/api/organizations/'+encodeURIComponent(id)+'/usage',{{credentials:'include',cache:'no-store'}});return JSON.stringify({{status:r.status,cf:__cf(r),body:await __read(r)}})}})()"
    )
}

pub fn parse_claude(body: &Value) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "claude-web".into(),
        plan: text("provider.claude-web.name"),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    for (key, label_key) in [
        ("five_hour", "quota.window.5h"),
        ("seven_day", "quota.window.weekly"),
        ("seven_day_opus", "quota.window.opus-weekly"),
        ("seven_day_sonnet", "quota.window.sonnet-weekly"),
    ] {
        let Some(entry) = body.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        let percent = entry
            .get("utilization")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        let reset = entry
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(parse_flex_time);
        snap.windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status: window_status,
            detail: String::new(),
            reset_at: reset,
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.claude-returned-no-quota-windows-check"),
        ));
    }
    Ok(snap)
}

impl Provider for ClaudeWebProvider {
    fn info(&self) -> ProviderInfo {
        CLAUDE_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, CLAUDE_LOGIN_URL, &claude_script())?;
        parse_claude(&body)
    }
}

// ---------- codex-web ----------

pub struct CodexWebProvider;
static CODEX_WEB: CodexWebProvider = CodexWebProvider;

pub const CODEX_INFO: ProviderInfo = ProviderInfo {
    id: "codex-web",
    name: "ChatGPT / Codex",
    description: "provider.codex-web.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub const CODEX_LOGIN_URL: &str = "https://chatgpt.com/";

pub fn codex_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const s=await fetch('/api/auth/session',{{credentials:'include',cache:'no-store'}});if(!s.ok)return JSON.stringify({{status:s.status,cf:__cf(s),body:null}});const session=await __read(s);if(!session||!session.accessToken)return JSON.stringify({{status:401,body:null}});const r=await fetch('/backend-api/wham/usage',{{credentials:'include',cache:'no-store',headers:{{Authorization:'Bearer '+session.accessToken}}}});return JSON.stringify({{status:r.status,cf:__cf(r),body:await __read(r)}})}})()"
    )
}

pub fn parse_codex(body: &Value) -> Result<Snapshot, ProviderError> {
    let plan = body
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_uppercase();
    let mut snap = Snapshot {
        provider: "codex-web".into(),
        plan,
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let rate = body.get("rate_limit").cloned().unwrap_or(Value::Null);
    for (i, key) in ["primary_window", "secondary_window"].iter().enumerate() {
        let Some(window) = rate.get(*key).filter(|v| v.is_object()) else {
            continue;
        };
        let (wkey, label_key) = if i == 1 {
            ("weekly", "quota.window.weekly")
        } else {
            ("five-hour", "quota.window.5h")
        };
        let percent = window
            .get("used_percent")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        let reset_at = window
            .get("reset_at")
            .and_then(Value::as_i64)
            .filter(|v| *v > 0);
        snap.windows.push(QuotaWindow {
            key: wkey.into(),
            label: text(label_key),
            used_percent: percent,
            status: window_status,
            detail: String::new(),
            reset_at,
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.codex-returned-no-quota-windows-check"),
        ));
    }
    Ok(snap)
}

impl Provider for CodexWebProvider {
    fn info(&self) -> ProviderInfo {
        CODEX_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, CODEX_LOGIN_URL, &codex_script())?;
        parse_codex(&body)
    }
}

// ---------- cursor-web ----------

pub struct CursorWebProvider;
static CURSOR_WEB: CursorWebProvider = CursorWebProvider;

pub const CURSOR_INFO: ProviderInfo = ProviderInfo {
    id: "cursor-web",
    name: "Cursor",
    description: "provider.cursor-web.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub const CURSOR_LOGIN_URL: &str = "https://cursor.com/dashboard";

pub fn cursor_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const r=await fetch('/api/usage-summary',{{credentials:'include',cache:'no-store'}});return JSON.stringify({{status:r.status,cf:__cf(r),body:await __read(r)}})}})()"
    )
}

pub fn parse_cursor(body: &Value) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "cursor-web".into(),
        plan: text("quota.plan.cursor-subscription"),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let reset = body
        .get("billingCycleEnd")
        .and_then(Value::as_str)
        .and_then(parse_flex_time);
    let candidates = [
        body.get("planUsage")
            .and_then(|p| p.get("totalPercentUsed"))
            .and_then(Value::as_f64),
        body.get("individualUsage")
            .and_then(|u| u.get("plan"))
            .and_then(|p| p.get("totalPercentUsed"))
            .and_then(Value::as_f64),
    ];
    if let Some(raw) = candidates.into_iter().flatten().next() {
        let percent = clamp_percent(raw);
        let window_status = WindowStatus::normalize(false, percent);
        snap.status = match window_status {
            WindowStatus::Exceeded | WindowStatus::RateLimited => Status::Exceeded,
            WindowStatus::Warning => Status::Warning,
            WindowStatus::Ok => Status::Ok,
        };
        snap.windows.push(QuotaWindow {
            key: "period".into(),
            label: text("quota.window.current-period"),
            used_percent: percent,
            status: window_status,
            detail: String::new(),
            reset_at: reset,
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.cursor-returned-no-recognizable-quota-data"),
        ));
    }
    Ok(snap)
}

impl Provider for CursorWebProvider {
    fn info(&self) -> ProviderInfo {
        CURSOR_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, CURSOR_LOGIN_URL, &cursor_script())?;
        parse_cursor(&body)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&CLAUDE_WEB);
    registry.register(&CODEX_WEB);
    registry.register(&CURSOR_WEB);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::{BrowserRunner, Endpoints};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;
    use std::sync::Mutex;

    struct FakeBrowser {
        reply: Result<String, ProviderError>,
        last: Mutex<Option<(String, String, String)>>,
    }

    impl FakeBrowser {
        fn ok(value: Value) -> Self {
            Self {
                reply: Ok(value.to_string()),
                last: Mutex::new(None),
            }
        }
        fn err(error: ProviderError) -> Self {
            Self {
                reply: Err(error),
                last: Mutex::new(None),
            }
        }
    }

    impl BrowserRunner for FakeBrowser {
        fn open(&self, _: &str, _: &str) -> Result<(), ProviderError> {
            Ok(())
        }
        fn complete(&self, _: &str) {}
        fn remove(&self, _: &str) -> Result<(), ProviderError> {
            Ok(())
        }
        fn run(&self, account_id: &str, url: &str, script: &str) -> Result<String, ProviderError> {
            *self.last.lock().unwrap() =
                Some((account_id.to_string(), url.to_string(), script.to_string()));
            self.reply.clone()
        }
    }

    fn ctx_with<'a>(
        account: &'a Account,
        fields: &'a Fields,
        endpoints: &'a Endpoints,
        browser: &'a dyn BrowserRunner,
    ) -> QueryContext<'a> {
        let mut ctx = QueryContext::simple(account, fields, endpoints);
        ctx.browser = Some(browser);
        ctx
    }

    #[test]
    fn missing_browser_is_browser_unavailable() {
        let account = Account::default();
        let fields = Fields::new();
        let endpoints = Endpoints::default();
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let err = CLAUDE_WEB.query(&ctx).unwrap_err();
        assert_eq!(err.code, ErrorCode::BrowserUnavailable);
    }

    #[test]
    fn browser_fetch_maps_challenge_auth_and_http_errors() {
        let account = Account {
            id: "acc1".into(),
            ..Default::default()
        };
        let fields = Fields::new();
        let endpoints = Endpoints::default();
        let challenge = FakeBrowser::ok(json!({"status": 403, "cf": "challenge", "body": null}));
        let err = browser_fetch(
            &ctx_with(&account, &fields, &endpoints, &challenge),
            CURSOR_LOGIN_URL,
            "s",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::HumanVerificationRequired);

        let expired = FakeBrowser::ok(json!({"status": 401, "body": null}));
        let err = browser_fetch(
            &ctx_with(&account, &fields, &endpoints, &expired),
            CURSOR_LOGIN_URL,
            "s",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);

        let http = FakeBrowser::ok(json!({"status": 500, "body": null}));
        let err = browser_fetch(
            &ctx_with(&account, &fields, &endpoints, &http),
            CURSOR_LOGIN_URL,
            "s",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ServerError);
        assert!(err.detail.contains("500"));

        let empty = FakeBrowser::ok(json!({"status": 200, "body": null}));
        let err = browser_fetch(
            &ctx_with(&account, &fields, &endpoints, &empty),
            CURSOR_LOGIN_URL,
            "s",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);

        let bad = FakeBrowser {
            reply: Ok("not-json".into()),
            last: Mutex::new(None),
        };
        let err = browser_fetch(
            &ctx_with(&account, &fields, &endpoints, &bad),
            CURSOR_LOGIN_URL,
            "s",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }

    #[test]
    fn parses_claude_windows() {
        let body = json!({
            "five_hour": {"utilization": 80.0, "resets_at": "2026-01-01T05:00:00Z"},
            "seven_day": {"utilization": 10.0, "resets_at": null},
            "seven_day_opus": null
        });
        let snap = parse_claude(&body).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "five_hour");
        assert_eq!(snap.windows[0].label, "5 小时");
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.windows[1].key, "seven_day");
        assert_eq!(snap.status, Status::Warning);
        assert_eq!(
            parse_claude(&json!({})).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn parses_codex_and_cursor() {
        let snap = parse_codex(&json!({"plan_type": "plus", "rate_limit": {
            "primary_window": {"used_percent": 20, "reset_at": 1767225600},
            "secondary_window": {"used_percent": 100, "reset_at": 0}
        }}))
        .unwrap();
        assert_eq!(snap.plan, "PLUS");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[1].key, "weekly");
        assert_eq!(snap.windows[1].reset_at, None);
        assert_eq!(snap.status, Status::Exceeded);
        assert_eq!(
            parse_codex(&json!({})).unwrap_err().code,
            ErrorCode::InvalidResponse
        );

        let snap = parse_cursor(&json!({"planUsage": {"totalPercentUsed": 130}, "billingCycleEnd": "2026-02-01T00:00:00Z"})).unwrap();
        assert_eq!(snap.plan, "Cursor 订阅");
        assert_eq!(snap.windows[0].key, "period");
        assert_eq!(snap.windows[0].used_percent, 100.0);
        assert!(snap.windows[0].reset_at.is_some());
        let snap =
            parse_cursor(&json!({"individualUsage": {"plan": {"totalPercentUsed": 5}}})).unwrap();
        assert_eq!(snap.windows[0].used_percent, 5.0);
        assert_eq!(
            parse_cursor(&json!({})).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn query_passes_login_url_and_account_id_to_browser() {
        let browser = FakeBrowser::ok(json!({"status": 200, "body": {
            "planUsage": {"totalPercentUsed": 12}
        }}));
        let account = Account {
            id: "cursor-acc".into(),
            ..Default::default()
        };
        let fields = Fields::new();
        let endpoints = Endpoints::default();
        let snap = CURSOR_WEB
            .query(&ctx_with(&account, &fields, &endpoints, &browser))
            .unwrap();
        assert_eq!(snap.windows[0].used_percent, 12.0);
        let last = browser.last.lock().unwrap().clone().unwrap();
        assert_eq!(last.0, "cursor-acc");
        assert_eq!(last.1, "https://cursor.com/dashboard");
        assert!(last.2.contains("/api/usage-summary"));
    }
}
