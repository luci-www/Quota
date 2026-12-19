//! Qwen Cloud Token Plan 额度（移植自 QuotaPanel `provider_qwencloud.go`）：控制台 Cookie + 数据网关表单接口。

use crate::quota::http::{get_raw, post_form_raw};
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{
    clamp_percent, field, format_amount, normalize_cookie_header, now, parse_flex_time,
};
use serde_json::{json, Value};
use std::time::Duration;

static QWEN_CLOUD: QwenCloudProvider = QwenCloudProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "qwen-cloud",
    name: "Qwen Cloud Token Plan",
    description: "provider.qwen-cloud.description",
    credential: CredentialKind::Cookie,
    fields: &[FieldSpec::secret(
        "COOKIE",
        "provider.qwen-cloud.keyLabel",
        "provider.qwen-cloud.keyHint",
    )
    .multiline()],
    key_optional: false,
    docs_url: "https://home.qwencloud.com",
};

pub struct QwenCloudProvider;

const DASHBOARD_PATH: &str = "/billing/subscription/token-plan-individual";
const USER_INFO_PATH: &str = "/tool/user/info.json";
const USAGE_API: &str = "zeldaHttp.apikeyMgr./tokenplan/personal/api/v2/usage";
const SUBSCRIPTION_API: &str = "zeldaHttp.apikeyMgr./tokenplan/personal/api/v2/subscription";
const QUOTA_CONFIG_API: &str = "zeldaHttp.apikeyMgr./tokenplan/personal/api/v2/quota-config";
const CONSOLE_ACTION: &str = "IntlBroadScopeAspnGateway";
const CONSOLE_PRODUCT: &str = "sfm_bailian";
const REGION: &str = "ap-southeast-1";
const LANGUAGE: &str = "en-US";
const TOKEN_PLAN_COMMODITY: &str = "sfm_tokenplansolo_public_intl";

pub fn cookie_value(cookie: &str, name: &str) -> String {
    for part in cookie.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((key, value)) = part.split_once('=') {
            if key.trim().eq_ignore_ascii_case(name) {
                return value.trim().to_string();
            }
        }
    }
    String::new()
}

pub fn has_login_ticket(cookie: &str) -> bool {
    [
        "login_aliyunid_ticket",
        "qwen_sso_ticket",
        "login_qwencloud_ticket",
    ]
    .iter()
    .any(|name| !cookie_value(cookie, name).is_empty())
}

fn looks_like_login_page(html: &str) -> bool {
    let lowered = html.to_lowercase();
    [
        "signin.aliyun.com",
        "passport.alibabacloud.com",
        "login.qwencloud.com",
    ]
    .iter()
    .any(|marker| lowered.contains(marker))
}

/// 手工扫描 `(?i)sec[_-]?token["']?\s*[:=]\s*["']([^"']+)["']`。
pub fn extract_sec_token(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes_lower = lower.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("sec") {
        let start = search_from + rel;
        search_from = start + 3;
        let mut i = start + 3;
        if i < bytes_lower.len() && (bytes_lower[i] == b'_' || bytes_lower[i] == b'-') {
            i += 1;
        }
        if !lower[i..].starts_with("token") {
            continue;
        }
        i += 5;
        // 可选引号
        if i < bytes_lower.len() && (bytes_lower[i] == b'"' || bytes_lower[i] == b'\'') {
            i += 1;
        }
        while i < bytes_lower.len() && bytes_lower[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes_lower.len() || (bytes_lower[i] != b':' && bytes_lower[i] != b'=') {
            continue;
        }
        i += 1;
        while i < bytes_lower.len() && bytes_lower[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes_lower.len() || (bytes_lower[i] != b'"' && bytes_lower[i] != b'\'') {
            continue;
        }
        let quote = bytes_lower[i];
        i += 1;
        let content_start = i;
        while i < bytes_lower.len() && bytes_lower[i] != quote {
            i += 1;
        }
        if i <= bytes_lower.len() {
            let token = html[content_start..i].trim();
            if !token.is_empty() {
                return token.to_string();
            }
        }
    }
    String::new()
}

/// 深度 ≤5 递归展开内嵌 JSON 字符串（对齐 `qwenCloudExpand`）。
pub fn expand(value: &Value, depth: usize) -> Value {
    if depth > 5 {
        return value.clone();
    }
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return expand(&parsed, depth + 1);
                }
            }
            value.clone()
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), expand(v, depth + 1)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| expand(v, depth + 1)).collect()),
        _ => value.clone(),
    }
}

fn lookup_keys(value: &Value, keys: &[&str]) -> Option<Value> {
    field(value, keys).cloned()
}

fn number(value: &Value) -> Option<f64> {
    crate::quota::util::as_f64(value)
}

fn string_value(value: &Value) -> String {
    crate::quota::util::as_text(value)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn find_usage_object(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if [
                "per5HourPercentage",
                "per1WeekPercentage",
                "per1MonthPercentage",
            ]
            .iter()
            .any(|k| field(value, &[k]).is_some())
            {
                return Some(value.clone());
            }
            for item in map.values() {
                if let Some(found) = find_usage_object(item) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_usage_object),
        _ => None,
    }
}

pub fn find_string(value: &Value, keys: &[&str]) -> String {
    match value {
        Value::Object(map) => {
            for key in keys {
                if let Some(raw) = field(value, &[key]) {
                    let s = string_value(&raw);
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
            for item in map.values() {
                let found = find_string(item, keys);
                if !found.is_empty() {
                    return found;
                }
            }
            String::new()
        }
        Value::Array(items) => {
            for item in items {
                let found = find_string(item, keys);
                if !found.is_empty() {
                    return found;
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

pub fn find_deep(value: &Value, key: &str) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = field(value, &[key]) {
                return Some(found.clone());
            }
            for item in map.values() {
                if let Some(found) = find_deep(item, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|item| find_deep(item, key)),
        _ => None,
    }
}

pub fn windows_from_usage(usage: &Value) -> Vec<QuotaWindow> {
    let mut windows = Vec::new();
    for (key, label_key, percent_key, reset_key) in [
        (
            "five-hour",
            "quota.window.5h",
            "per5HourPercentage",
            "per5HourResetTime",
        ),
        (
            "weekly",
            "quota.window.weekly",
            "per1WeekPercentage",
            "per1WeekResetTime",
        ),
        (
            "monthly",
            "quota.window.monthly",
            "per1MonthPercentage",
            "per1MonthResetTime",
        ),
    ] {
        let Some(raw) = lookup_keys(usage, &[percent_key]) else {
            continue;
        };
        let Some(ratio) = number(&raw) else {
            continue;
        };
        let percent = clamp_percent(ratio * 100.0);
        let reset_at = lookup_keys(usage, &[reset_key])
            .map(|v| string_value(&v))
            .map(|s| parse_flex_time(&s))
            .unwrap_or(None);
        windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: String::new(),
            reset_at,
            minutes: 0,
        });
    }
    windows
}

pub fn plan_from_subscription(raw: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    let expanded = expand(&parsed, 0);
    let code = find_string(
        &expanded,
        &["specCode", "spec_code", "planName", "plan_name"],
    )
    .to_lowercase();
    match code.as_str() {
        "lite" | "standard" | "pro" | "max" => {
            let mut chars = code.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => code.clone(),
            }
        }
        _ => code,
    }
}

#[derive(Default)]
pub struct Totals {
    five_hour: Option<f64>,
    weekly: Option<f64>,
    monthly: Option<f64>,
}

pub fn read_quota_totals(raw: &str, plan_code: &str) -> Totals {
    let code = plan_code.trim().to_lowercase();
    if code.is_empty() {
        return Totals::default();
    }
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return Totals::default();
    };
    let expanded = expand(&parsed, 0);
    let Some(plan) = find_deep(&expanded, &code).filter(|v| v.is_object()) else {
        return Totals::default();
    };
    let read = |keys: &[&str]| -> Option<f64> {
        for key in keys {
            if let Some(v) = lookup_keys(&plan, &[key]) {
                if let Some(n) = number(&v) {
                    return Some(n);
                }
            }
        }
        None
    };
    Totals {
        five_hour: read(&["five_hour", "fiveHour"]),
        weekly: read(&["weekly"]),
        monthly: read(&["monthly"]),
    }
}

pub fn apply_totals(windows: &mut [QuotaWindow], totals: &Totals) {
    for window in windows.iter_mut() {
        let total = match window.key.as_str() {
            "five-hour" => totals.five_hour,
            "weekly" => totals.weekly,
            "monthly" => totals.monthly,
            _ => None,
        };
        let Some(total) = total.filter(|t| *t > 0.0) else {
            continue;
        };
        let used = total * window.used_percent / 100.0;
        window.detail = format!(
            "{} / {} credits used",
            format_amount(used),
            format_amount(total)
        );
    }
}

fn host_of(base: &str) -> String {
    let without = base.split("://").nth(1).unwrap_or(base);
    without
        .split(['/', ':'])
        .next()
        .unwrap_or(without)
        .to_string()
}

fn trace_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn map_auth(error: ProviderError, secrets: &[&str]) -> ProviderError {
    if matches!(
        error.code,
        ErrorCode::AuthExpired | ErrorCode::PermissionDenied
    ) {
        ProviderError::with_detail(error.code, text("error.qwencloud.cookie-expired"))
    } else {
        ProviderError::with_detail(
            error.code,
            format!(
                "{} {}",
                text("error.qwencloud.qwen-cloud-query-failed"),
                crate::quota::util::truncate(
                    &crate::quota::redact::redact_detail(&error.detail, secrets),
                    300
                )
            ),
        )
    }
}

struct Options {
    dashboard: String,
    data: String,
}

fn resolve_sec_token(
    opts: &Options,
    cookie: &str,
    timeout: Duration,
) -> Result<String, ProviderError> {
    let expired = || {
        ProviderError::with_detail(
            ErrorCode::AuthExpired,
            text("error.qwencloud.cookie-expired"),
        )
    };
    if let Ok(response) = get_raw(
        &format!("{}{DASHBOARD_PATH}", opts.dashboard),
        &[
            ("Accept", "text/html,application/xhtml+xml"),
            ("Cookie", cookie),
        ],
        timeout,
    ) {
        if response.is_success() {
            if looks_like_login_page(&response.body) {
                return Err(expired());
            }
            let token = extract_sec_token(&response.body);
            if !token.is_empty() {
                return Ok(token);
            }
        }
    }
    if let Ok(response) = get_raw(
        &format!("{}{USER_INFO_PATH}", opts.dashboard),
        &[
            ("Accept", "application/json, text/plain, */*"),
            ("Cookie", cookie),
        ],
        timeout,
    ) {
        if response.is_success() {
            if let Ok(parsed) = serde_json::from_str::<Value>(&response.body) {
                let expanded = expand(&parsed, 0);
                let token =
                    find_string(&expanded, &["secToken", "sec_token", "csrfToken", "token"]);
                if !token.is_empty() {
                    return Ok(token);
                }
            }
        }
    }
    let token = cookie_value(cookie, "sec_token");
    if !token.is_empty() {
        return Ok(token);
    }
    Err(expired())
}

fn api_headers(opts: &Options, cookie: &str) -> Vec<(&'static str, String)> {
    let mut headers: Vec<(&'static str, String)> = vec![
        ("Content-Type", "application/x-www-form-urlencoded".into()),
        ("Accept", "application/json, text/plain, */*".into()),
        ("Cookie", cookie.to_string()),
        ("Origin", opts.dashboard.clone()),
        ("Referer", format!("{}{DASHBOARD_PATH}", opts.dashboard)),
        ("X-Requested-With", "XMLHttpRequest".into()),
    ];
    let mut csrf = cookie_value(cookie, "login_aliyunid_csrf");
    if csrf.is_empty() {
        csrf = cookie_value(cookie, "csrf");
    }
    if !csrf.is_empty() {
        headers.push(("x-xsrf-token", csrf.clone()));
        headers.push(("x-csrf-token", csrf));
    }
    headers
}

fn post_api(
    opts: &Options,
    cookie: &str,
    sec_token: &str,
    api: &str,
    extra: Value,
    timeout: Duration,
) -> Result<String, ProviderError> {
    let mut data = extra.as_object().cloned().unwrap_or_default();
    let mut cornerstone = json!({
        "feTraceId": trace_id(),
        "feURL": format!("{}{DASHBOARD_PATH}", opts.dashboard),
        "protocol": "V2",
        "console": "ONE_CONSOLE",
        "productCode": "p_efm",
        "domain": host_of(&opts.dashboard),
        "consoleSite": "QWENCLOUD",
        "userNickName": "",
        "userPrincipalName": "",
        "xsp_lang": LANGUAGE,
    });
    let anonymous = cookie_value(cookie, "cna");
    if !anonymous.is_empty() {
        cornerstone["X-Anonymous-Id"] = Value::String(anonymous);
    }
    data.insert("cornerstoneParam".into(), cornerstone);
    let params = json!({"Api": api, "V": "1.0", "Data": Value::Object(data)}).to_string();
    let form: Vec<(&str, &str)> = vec![
        ("product", CONSOLE_PRODUCT),
        ("action", CONSOLE_ACTION),
        ("sec_token", sec_token),
        ("region", REGION),
        ("language", LANGUAGE),
        ("params", params.as_str()),
    ];
    let url = format!(
        "{}/data/api.json?action={CONSOLE_ACTION}&product={CONSOLE_PRODUCT}&api={api}&_v=undefined",
        opts.data
    );
    let headers = api_headers(opts, cookie);
    let refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let response = post_form_raw(&url, &refs, &form, timeout)?;
    if !response.is_success() {
        return Err(map_auth(
            response.error(&[cookie, sec_token]),
            &[cookie, sec_token],
        ));
    }
    Ok(response.body)
}

impl Provider for QwenCloudProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let cookie = normalize_cookie_header(ctx.field("COOKIE"));
        if cookie.is_empty() || !has_login_ticket(&cookie) {
            return Err(ProviderError::with_detail(
                ErrorCode::NotConfigured,
                text("error.qwencloud.cookie-incomplete"),
            ));
        }
        let timeout = ctx.timeout.max(Duration::from_secs(30));
        let (dashboard, data) = match &ctx.endpoints.base_url {
            Some(base) => {
                let base = base.trim_end_matches('/').to_string();
                (base.clone(), base)
            }
            None => (
                "https://home.qwencloud.com".to_string(),
                "https://cs-data.qwencloud.com".to_string(),
            ),
        };
        let opts = Options { dashboard, data };
        let sec_token = resolve_sec_token(&opts, &cookie, timeout)?;
        let usage_raw = post_api(&opts, &cookie, &sec_token, USAGE_API, json!({}), timeout)?;
        let parsed: Value = serde_json::from_str(&usage_raw).map_err(|_| {
            ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.qwencloud.failed-to-parse-qwen-cloud-response"),
            )
        })?;
        let expanded = expand(&parsed, 0);
        let Some(usage) = find_usage_object(&expanded) else {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.qwencloud.no-quota"),
            ));
        };
        let mut windows = windows_from_usage(&usage);
        if windows.is_empty() {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.qwencloud.no-quota"),
            ));
        }
        let mut plan = String::new();
        if let Ok(raw) = post_api(
            &opts,
            &cookie,
            &sec_token,
            SUBSCRIPTION_API,
            json!({"commodityCode": TOKEN_PLAN_COMMODITY}),
            timeout,
        ) {
            plan = plan_from_subscription(&raw);
        }
        let totals = post_api(
            &opts,
            &cookie,
            &sec_token,
            QUOTA_CONFIG_API,
            json!({}),
            timeout,
        )
        .map(|raw| read_quota_totals(&raw, &plan))
        .unwrap_or_default();
        if plan.is_empty() {
            plan = "Qwen Cloud Token Plan".into();
        }
        apply_totals(&mut windows, &totals);
        let mut status = Status::Ok;
        for window in &windows {
            if window.status == WindowStatus::Exceeded {
                status = Status::Exceeded;
            } else if window.status == WindowStatus::Warning && status == Status::Ok {
                status = Status::Warning;
            }
        }
        Ok(Snapshot {
            provider: "qwen-cloud".into(),
            plan,
            status,
            windows,
            updated_at: now(),
            ..Default::default()
        })
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&QWEN_CLOUD);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn cookie_helpers_and_ticket_check() {
        let cookie =
            normalize_cookie_header("login_aliyunid_ticket=abc; login_aliyunid_csrf=xyz; cna=1");
        assert!(has_login_ticket(&cookie));
        assert_eq!(cookie_value(&cookie, "login_aliyunid_csrf"), "xyz");
        assert_eq!(cookie_value(&cookie, "cna"), "1");
        assert!(!has_login_ticket("foo=bar; baz=1"));
    }

    #[test]
    fn extracts_sec_token_in_several_forms() {
        assert_eq!(
            extract_sec_token(r#"<script>window.go={sec_token:"abc-123"};</script>"#),
            "abc-123"
        );
        assert_eq!(extract_sec_token("var x = 'sec-token': 'zzz';"), "zzz");
        assert_eq!(extract_sec_token(r#"secToken = "q1""#), "q1");
        assert_eq!(extract_sec_token("no token here"), "");
        assert_eq!(
            extract_sec_token(r#"sec_token:'first' sec_token:"second""#),
            "first"
        );
    }

    #[test]
    fn expand_json_strings_and_find_usage_object() {
        let inner = json!({"data": {"per5HourPercentage": 0.42, "per5HourResetTime": "2026-01-01T05:00:00Z"}}).to_string();
        let outer = json!({"DataV2": {"data": inner}});
        let expanded = expand(&outer, 0);
        let usage = find_usage_object(&expanded).unwrap();
        let windows = windows_from_usage(&usage);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].key, "five-hour");
        assert!((windows[0].used_percent - 42.0).abs() < 1e-9);
        assert!(windows[0].reset_at.is_some());
        assert!(find_string(&expanded, &["secToken"]).is_empty());
    }

    #[test]
    fn plan_names_and_totals() {
        assert_eq!(
            plan_from_subscription(r#"{"data":{"specCode":"pro"}}"#),
            "Pro"
        );
        assert_eq!(
            plan_from_subscription(r#"{"data":{"plan_name":"lite"}}"#),
            "Lite"
        );
        assert_eq!(plan_from_subscription("not json"), "");
        let config = json!({"DataV2": {"data": json!({"standard": {"five_hour": 100, "fiveHour": 999, "weekly": 200, "monthly": "300"}}).to_string()}}).to_string();
        let totals = read_quota_totals(&config, "Standard");
        let mut windows = windows_from_usage(
            &json!({"per5HourPercentage": 0.5, "per1WeekPercentage": 0.25, "per1MonthPercentage": 1.0}),
        );
        apply_totals(&mut windows, &totals);
        assert_eq!(windows[0].detail, "50 / 100 credits used");
        assert_eq!(windows[1].detail, "50 / 200 credits used");
        assert_eq!(windows[2].detail, "300 / 300 credits used");
    }

    #[test]
    fn full_flow_with_dashboard_and_gateway() {
        let server = MockServer::start(vec![
            (
                "/billing/subscription/token-plan-individual",
                MockResponse {
                    status: 200,
                    body: r#"<html><script>var o={sec_token:"tok-1"}</script></html>"#.into(),
                    headers: vec![("Content-Type".into(), "text/html".into())],
                },
            ),
            (
                "/data/api.json",
                MockResponse::json(
                    r#"{"DataV2":{"data":"{\"per5HourPercentage\":0.9,\"per5HourResetTime\":\"2026-01-01T05:00:00Z\"}"}}"#,
                ),
            ),
        ]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert(
            "COOKIE".into(),
            "login_aliyunid_ticket=t; login_aliyunid_csrf=c".into(),
        );
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let snap = QWEN_CLOUD.query(&ctx).unwrap();
        assert_eq!(snap.plan, "Qwen Cloud Token Plan");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].used_percent, 90.0);
        assert_eq!(snap.status, Status::Warning);
        let reqs = server.requests();
        assert!(reqs[0]
            .header("Cookie")
            .unwrap()
            .contains("login_aliyunid_ticket=t"));
        assert_eq!(reqs[1].header("x-xsrf-token"), Some("c"));
        assert_eq!(reqs[1].header("X-Requested-With"), Some("XMLHttpRequest"));
    }

    #[test]
    fn login_page_means_cookie_expired() {
        let server = MockServer::start(vec![(
            "/billing/subscription/token-plan-individual",
            MockResponse {
                status: 200,
                body: "<html>redirect signin.aliyun.com/login</html>".into(),
                headers: vec![],
            },
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("COOKIE".into(), "qwen_sso_ticket=t".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let err = QWEN_CLOUD.query(&ctx).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
        assert_eq!(err.detail, text("error.qwencloud.cookie-expired"));
    }
}
