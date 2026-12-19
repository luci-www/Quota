//! Factory Droid 额度（移植自 QuotaPanel `provider_factory.go`）。

use crate::quota::http::get_raw;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::redact::redact_detail;
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{
    as_f64, as_text, clamp_percent, field, normalize_cookie_header, now, parse_flex_time,
    percent_from_used,
};
use serde_json::Value;
use std::time::Duration;

static FACTORY: FactoryProvider = FactoryProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "factory",
    name: "Factory Droid",
    description: "provider.factory.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.factory.keyHint",
    )],
    key_optional: false,
    docs_url: "https://factory.ai",
};

pub struct FactoryProvider;

/// 认证头：兼容 `fk-` Key、`cookie:` 前缀与 `bearer ` 前缀三种写法。
pub fn auth_headers(raw: &str) -> Result<Vec<(&'static str, String)>, ProviderError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text("error.factory.enter-factory-api-key"),
        ));
    }
    let mut headers: Vec<(&'static str, String)> = vec![
        ("Accept", "application/json".into()),
        ("Content-Type", "application/json".into()),
        ("Origin", "https://app.factory.ai".into()),
        ("Referer", "https://app.factory.ai/".into()),
        ("x-factory-client", "web-app".into()),
    ];
    let lowered = key.to_lowercase();
    if key.starts_with("fk-") {
        headers.push(("Authorization", format!("Bearer {key}")));
    } else if lowered.starts_with("cookie:") {
        let cookie = normalize_cookie_header(key);
        if cookie.is_empty() {
            return Err(ProviderError::with_detail(
                ErrorCode::NotConfigured,
                text("error.factory.cookie-incomplete-paste-full-cookie"),
            ));
        }
        headers.push(("Cookie", cookie));
    } else if lowered.starts_with("bearer ") {
        headers.push(("Authorization", key.to_string()));
    } else {
        headers.push(("Authorization", format!("Bearer {key}")));
    }
    Ok(headers)
}

fn trimmed(value: Option<&Value>) -> String {
    value
        .and_then(as_text)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn plan_name(auth: &Value) -> String {
    let organization = field(auth, &["organization"]);
    let subscription = organization.and_then(|o| field(o, &["subscription"]));
    let orb = subscription.and_then(|s| field(s, &["orbSubscription"]));
    let plan = orb.and_then(|o| field(o, &["plan"]));
    let name = trimmed(plan.and_then(|p| field(p, &["name"])));
    if !name.is_empty() {
        return name;
    }
    let tier = trimmed(subscription.and_then(|s| field(s, &["factoryTier"])));
    if !tier.is_empty() {
        return tier;
    }
    trimmed(organization.and_then(|o| field(o, &["name"])))
}

pub fn user_id(auth: &Value) -> String {
    let profile = field(auth, &["userProfile"]);
    let id = trimmed(profile.and_then(|p| field(p, &["id"])));
    if !id.is_empty() {
        return id;
    }
    trimmed(field(auth, &["userId"]))
}

pub fn factory_bool(value: Option<&Value>) -> Option<bool> {
    match value {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => Some(s.trim().eq_ignore_ascii_case("true")),
        _ => None,
    }
}

fn reset_of(window: &Value, now_secs: i64) -> Option<i64> {
    if let Some(seconds) = window.get("secondsRemaining").and_then(as_f64) {
        if seconds > 0.0 {
            return Some(now_secs + seconds as i64);
        }
    }
    let raw = match window.get("windowEnd") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => as_text(other).unwrap_or_default(),
        None => String::new(),
    };
    parse_flex_time(&raw)
}

fn pool_windows(
    pool: &Value,
    key_prefix: &str,
    label_prefix: &str,
    now_secs: i64,
) -> Vec<QuotaWindow> {
    let specs = [
        ("five-hour", "quota.window.5h"),
        ("weekly", "quota.window.weekly"),
        ("monthly", "quota.window.monthly"),
    ];
    let mut windows = Vec::new();
    for (key, label_key) in specs {
        let Some(window) = field(pool, &[key]).filter(|w| w.is_object()) else {
            continue;
        };
        let Some(mut percent) = field(window, &["usedPercent"]).and_then(as_f64) else {
            continue;
        };
        let reset_at = reset_of(window, now_secs);
        if let Some(reset) = reset_at {
            if reset < now_secs {
                percent = 0.0;
            }
        }
        percent = clamp_percent(percent);
        windows.push(QuotaWindow {
            key: format!("{key_prefix}{key}"),
            label: format!("{label_prefix}{}", text(label_key)),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: String::new(),
            reset_at,
            minutes: 0,
        });
    }
    windows
}

fn pool_has_data(pool: &Value) -> bool {
    for key in ["five-hour", "weekly", "monthly"] {
        let Some(window) = field(pool, &[key]).filter(|w| w.is_object()) else {
            continue;
        };
        if let Some(percent) = field(window, &["usedPercent"]).and_then(as_f64) {
            if percent > 0.0 {
                return true;
            }
        }
        if field(window, &["windowEnd"]).is_some() || field(window, &["secondsRemaining"]).is_some()
        {
            return true;
        }
    }
    false
}

pub fn limit_windows(billing: &Value, now_secs: i64) -> Vec<QuotaWindow> {
    let Some(limits) = field(billing, &["limits"]).filter(|l| l.is_object()) else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    if let Some(standard) = field(limits, &["standard"]).filter(|s| s.is_object()) {
        windows.extend(pool_windows(standard, "", "", now_secs));
    }
    if let Some(core) = field(limits, &["core"]).filter(|c| c.is_object()) {
        if pool_has_data(core) {
            windows.extend(pool_windows(core, "core-", "Core ", now_secs));
        }
    }
    windows
}

fn usage_percent(object: &Value) -> Option<f64> {
    let used = field(object, &["userTokens"]).and_then(as_f64);
    let limit = field(object, &["totalAllowance"]).and_then(as_f64);
    if let Some(ratio) = field(object, &["usedRatio"]).and_then(as_f64) {
        let contradictory = ratio == 0.0
            && used.map(|u| u > 0.0).unwrap_or(false)
            && limit.map(|l| l > 0.0).unwrap_or(false);
        if !contradictory {
            if (0.0..=1.0).contains(&ratio) {
                return Some(clamp_percent(ratio * 100.0));
            }
            if ratio > 1.0 {
                return Some(clamp_percent(ratio));
            }
        }
    }
    match (used, limit) {
        (Some(u), Some(l)) if l > 0.0 => Some(percent_from_used(u, l)),
        _ => None,
    }
}

fn usage_detail(object: &Value) -> String {
    let used = field(object, &["userTokens"]).and_then(as_f64);
    let limit = field(object, &["totalAllowance"]).and_then(as_f64);
    match (used, limit) {
        (Some(u), Some(l)) if l > 0.0 => format!(
            "{} / {} tokens",
            crate::quota::util::format_amount(u),
            crate::quota::util::format_amount(l)
        ),
        _ => String::new(),
    }
}

pub fn usage_windows(usage: &Value) -> Vec<QuotaWindow> {
    let reset_at = field(usage, &["endDate"])
        .and_then(as_text)
        .and_then(|s| parse_flex_time(&s));
    let mut windows = Vec::new();
    for (key, label_key, object_key) in [
        ("standard", "quota.field.standard-tokens", "standard"),
        ("premium", "quota.field.premium-tokens", "premium"),
    ] {
        let Some(object) = field(usage, &[object_key]).filter(|o| o.is_object()) else {
            continue;
        };
        let Some(percent) = usage_percent(object) else {
            continue;
        };
        windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: usage_detail(object),
            reset_at,
            minutes: 0,
        });
    }
    windows
}

fn auth_error(error: ProviderError) -> ProviderError {
    if matches!(
        error.code,
        ErrorCode::AuthExpired | ErrorCode::PermissionDenied
    ) {
        return ProviderError::with_detail(error.code, text("error.factory.key-invalid"));
    }
    let message = format!(
        "{} {}",
        text("error.factory.query-failed"),
        crate::quota::util::truncate(&redact_detail(&error.detail, &[]), 300)
    );
    ProviderError::with_detail(error.code, message)
}

fn factory_get(
    url: &str,
    headers: &[(&'static str, String)],
    key: &str,
    timeout: Duration,
) -> Result<Value, ProviderError> {
    let refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let response = get_raw(url, &refs, timeout).map_err(|e| {
        if e.code == ErrorCode::NetworkError || e.code == ErrorCode::NetworkTimeout {
            e
        } else {
            auth_error(e)
        }
    })?;
    if !response.is_success() {
        return Err(auth_error(response.error(&[key])));
    }
    serde_json::from_str(&response.body).map_err(|_| {
        ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.factory.failed-to-parse-factory-response"),
        )
    })
}

impl Provider for FactoryProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let base = ctx
            .endpoints
            .base("https://api.factory.ai")
            .trim_end_matches('/')
            .to_string();
        let timeout = ctx.timeout.max(Duration::from_secs(30));
        let headers = auth_headers(key)?;
        let auth = factory_get(&format!("{base}/api/app/auth/me"), &headers, key, timeout)?;
        let mut plan = plan_name(&auth);
        let user = user_id(&auth);
        let now_secs = now();
        let mut stats = Vec::new();
        let mut windows = Vec::new();
        if let Ok(billing) = factory_get(
            &format!("{base}/api/billing/limits"),
            &headers,
            key,
            timeout,
        ) {
            if factory_bool(field(&billing, &["usesTokenRateLimitsBilling"])) == Some(true) {
                windows = limit_windows(&billing, now_secs);
            }
            if let Some(cents) = field(&billing, &["extraUsageBalanceCents"]).and_then(as_f64) {
                stats.push(Stat {
                    label: text("quota.field.extra-usage-balance"),
                    value: format!("${:.2}", cents / 100.0),
                    muted: false,
                });
            }
        }
        if windows.is_empty() {
            let mut usage_url = format!("{base}/api/organization/subscription/usage?useCache=true");
            if !user.is_empty() {
                usage_url.push_str(&format!("&userId={user}"));
            }
            let usage = factory_get(&usage_url, &headers, key, timeout)?;
            let usage_data = field(&usage, &["usage"])
                .filter(|u| u.is_object())
                .unwrap_or(&usage);
            windows = usage_windows(usage_data);
        }
        if windows.is_empty() {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.factory.returned-no-quota-windows"),
            ));
        }
        if plan.is_empty() {
            plan = "Factory".into();
        }
        let mut status = Status::Ok;
        for window in &windows {
            if window.status == WindowStatus::Exceeded {
                status = Status::Exceeded;
            } else if window.status == WindowStatus::Warning && status == Status::Ok {
                status = Status::Warning;
            }
        }
        Ok(Snapshot {
            provider: "factory".into(),
            plan,
            status,
            windows,
            stats,
            updated_at: now_secs,
            ..Default::default()
        })
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&FACTORY);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auth_headers_handle_key_cookie_and_bearer() {
        let h = auth_headers("fk-abc").unwrap();
        assert!(h
            .iter()
            .any(|(k, v)| *k == "Authorization" && v == "Bearer fk-abc"));
        let h = auth_headers("Cookie: a=1;\n b=2").unwrap();
        assert!(h.iter().any(|(k, v)| *k == "Cookie" && v == "a=1; b=2"));
        let h = auth_headers("Bearer xyz").unwrap();
        assert!(h
            .iter()
            .any(|(k, v)| *k == "Authorization" && v == "Bearer xyz"));
        let h = auth_headers("plain").unwrap();
        assert!(h
            .iter()
            .any(|(k, v)| *k == "Authorization" && v == "Bearer plain"));
        assert!(auth_headers("  ").is_err());
        assert!(auth_headers("cookie:  ").is_err());
    }

    #[test]
    fn limit_windows_maps_standard_and_non_empty_core() {
        let billing = json!({
            "usesTokenRateLimitsBilling": true,
            "extraUsageBalanceCents": 1234,
            "limits": {
                "standard": {
                    "five-hour": {"usedPercent": 120, "windowEnd": "2999-01-01T00:00:00Z"},
                    "weekly": {"usedPercent": 40, "secondsRemaining": 3600},
                    "monthly": {"usedPercent": 10}
                },
                "core": {
                    "five-hour": {"usedPercent": 0, "windowEnd": "2999-01-01T00:00:00Z"},
                    "weekly": {"usedPercent": 85},
                    "monthly": {"usedPercent": 0}
                },
                "coreEmpty": {}
            }
        });
        let now_secs = 1_700_000_000;
        let windows = limit_windows(&billing, now_secs);
        assert_eq!(windows.len(), 6);
        assert_eq!(windows[0].key, "five-hour");
        assert_eq!(windows[0].used_percent, 100.0);
        assert_eq!(windows[1].key, "weekly");
        assert_eq!(windows[1].reset_at, Some(now_secs + 3600));
        assert_eq!(windows[3].key, "core-five-hour");
        assert_eq!(windows[3].label, "Core 5 小时");
        assert_eq!(windows[4].key, "core-weekly");
        assert_eq!(windows[4].used_percent, 85.0);
        assert_eq!(windows[5].key, "core-monthly");
        assert_eq!(windows[5].used_percent, 0.0);
        // 已过期的窗口归零
        let expired = json!({"limits": {"standard": {"five-hour": {"usedPercent": 66, "windowEnd": "2020-01-01T00:00:00Z"}}}});
        assert_eq!(limit_windows(&expired, now_secs)[0].used_percent, 0.0);
    }

    #[test]
    fn usage_windows_from_legacy_endpoint() {
        let usage = json!({
            "endDate": "2999-01-01T00:00:00Z",
            "standard": {"userTokens": 250, "totalAllowance": 1000, "usedRatio": 0},
            "premium": {"usedRatio": 0.85},
            "extra": {}
        });
        let windows = usage_windows(&usage);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].key, "standard");
        assert_eq!(
            windows[0].used_percent, 25.0,
            "usedRatio=0 contradiction falls back to tokens"
        );
        assert_eq!(windows[0].detail, "250 / 1000 tokens");
        assert_eq!(windows[1].used_percent, 85.0);
        assert_eq!(windows[1].label, "高级 Token");
        assert!(windows[1].detail.is_empty());
    }

    #[test]
    fn plan_and_user_id_resolution() {
        let auth = json!({
            "organization": {"subscription": {"orbSubscription": {"plan": {"name": "Pro Plan"}}, "factoryTier": "tier"}},
            "userProfile": {"id": "u1"}, "userId": "u2"
        });
        assert_eq!(plan_name(&auth), "Pro Plan");
        assert_eq!(user_id(&auth), "u1");
        let auth2 = json!({"organization": {"subscription": {"factoryTier": "Factory Basic"}}, "userId": "u2"});
        assert_eq!(plan_name(&auth2), "Factory Basic");
        assert_eq!(user_id(&auth2), "u2");
    }
}
