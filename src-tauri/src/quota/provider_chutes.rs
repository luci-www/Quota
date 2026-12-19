//! Chutes 额度（移植自 QuotaPanel `provider_chutes.go`）：`subscription_usage` 优先，缺窗口时回退 `quotas` + `quota_usage/{id}`。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{
    as_text, clamp_percent, field, format_f64, now, parse_flex_time, percent_from_used,
};
use serde_json::{Map, Value};

static CHUTES: ChutesProvider = ChutesProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "chutes",
    name: "Chutes",
    description: "provider.chutes.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.chutes.keyHint",
    )],
    key_optional: false,
    docs_url: "https://chutes.ai",
};

pub struct ChutesProvider;

fn is_auth(error: &ProviderError) -> bool {
    matches!(
        error.code,
        ErrorCode::AuthExpired | ErrorCode::PermissionDenied
    )
}

fn as_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn text_value(value: Option<&Value>) -> String {
    as_text(value.unwrap_or(&Value::Null))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 数字：JSON 数字或去掉 `,` `$` `%` 的字符串。
fn loose_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let cleaned: String = s
                .chars()
                .filter(|c| !matches!(c, ',' | '$' | '%'))
                .collect();
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
            }
        }
        _ => None,
    }
}

fn first_number(object: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(v) = loose_number(field(object, &[key])) {
            return Some(v);
        }
    }
    None
}

fn reset_text(object: &Value) -> Option<i64> {
    for key in [
        "reset_at",
        "resets_at",
        "reset_time",
        "next_reset_at",
        "renews_at",
        "renewal_at",
        "period_end",
        "current_period_end",
        "expires_at",
        "window_end",
        "end_time",
    ] {
        let raw = text_value(field(object, &[key]));
        if !raw.is_empty() {
            if let Some(ts) = parse_flex_time(&raw) {
                return Some(ts);
            }
        }
    }
    None
}

fn window_minutes(object: &Value) -> f64 {
    let specs: [(&[&str], f64); 4] = [
        (
            &["window_minutes", "period_minutes", "duration_minutes"],
            1.0,
        ),
        (&["window_hours", "period_hours", "duration_hours"], 60.0),
        (&["window_days", "period_days", "duration_days"], 1440.0),
        (
            &["window_seconds", "period_seconds", "duration_seconds"],
            1.0 / 60.0,
        ),
    ];
    for (keys, multiplier) in specs {
        if let Some(value) = first_number(object, keys) {
            if value > 0.0 {
                return value * multiplier;
            }
        }
    }
    let raw =
        text_value(field(object, &["window", "period", "interval", "duration"])).to_lowercase();
    if raw.is_empty() {
        return 0.0;
    }
    let number_text: String = raw
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let Ok(number) = number_text.parse::<f64>() else {
        return 0.0;
    };
    if number <= 0.0 {
        return 0.0;
    }
    let unit = raw[number_text.len()..].trim();
    if unit.starts_with("min") {
        number
    } else if unit.starts_with("hour") || unit.starts_with("hr") || unit == "h" {
        number * 60.0
    } else if unit.starts_with("day") || unit == "d" {
        number * 1440.0
    } else if unit.starts_with("month") || unit == "mo" {
        number * 43200.0
    } else {
        0.0
    }
}

fn quota_label(object: &Value) -> String {
    for key in [
        "label",
        "name",
        "title",
        "type",
        "quota_type",
        "period",
        "window",
        "window_name",
    ] {
        let value = text_value(field(object, &[key]));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

struct ParsedQuota {
    label: String,
    unit: String,
    used: f64,
    limit: f64,
    has_used: bool,
    has_limit: bool,
    percent: f64,
    minutes: f64,
    reset: Option<i64>,
}

fn parse_quota(object: &Value) -> Option<ParsedQuota> {
    let label = quota_label(object);
    let unit = text_value(field(object, &["unit", "units", "currency", "quota_unit"]));
    let minutes = window_minutes(object);
    let reset = reset_text(object);

    let mut limit = first_number(
        object,
        &[
            "limit",
            "cap",
            "max",
            "maximum",
            "quota",
            "quota_limit",
            "monthly_cap",
            "monthly_limit",
            "request_limit",
            "token_limit",
            "hard_limit",
            "total",
        ],
    );
    let mut used = first_number(
        object,
        &[
            "used",
            "usage",
            "used_amount",
            "consumed",
            "consumed_amount",
            "current",
            "current_usage",
            "requests",
            "request_count",
            "tokens",
            "token_usage",
            "monthly_usage",
        ],
    );
    let remaining = first_number(
        object,
        &[
            "remaining",
            "available",
            "balance",
            "left",
            "remaining_amount",
            "available_amount",
        ],
    );
    if limit.is_none() && used.is_some() && remaining.is_some() {
        limit = Some(used.unwrap() + remaining.unwrap());
    }
    if used.is_none() && limit.is_some() && remaining.is_some() {
        used = Some(limit.unwrap() - remaining.unwrap());
    }
    let (used_v, limit_v) = (used.unwrap_or(0.0), limit.unwrap_or(0.0));
    let percent_used = first_number(
        object,
        &[
            "percent_used",
            "usage_percent",
            "used_percent",
            "utilization",
            "utilization_percent",
        ],
    );
    let percent_remaining = first_number(object, &["percent_remaining", "remaining_percent"]);
    let normalize = |v: f64| {
        clamp_percent(if (0.0..=1.0).contains(&v) {
            v * 100.0
        } else {
            v
        })
    };
    let percent = if let Some(p) = percent_used {
        normalize(p)
    } else if let Some(p) = percent_remaining {
        clamp_percent(100.0 - normalize(p))
    } else if limit.is_some() && used.is_some() && limit_v > 0.0 {
        percent_from_used(used_v, limit_v)
    } else {
        return None;
    };
    Some(ParsedQuota {
        label,
        unit,
        used: used_v,
        limit: limit_v,
        has_used: used.is_some(),
        has_limit: limit.is_some(),
        percent,
        minutes,
        reset,
    })
}

fn detail(parsed: &ParsedQuota, unit: &str) -> String {
    if !parsed.has_used || !parsed.has_limit || parsed.limit <= 0.0 {
        return String::new();
    }
    format!(
        "{} / {} {}",
        format_f64(parsed.used),
        format_f64(parsed.limit),
        unit
    )
}

fn slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
        } else if matches!(ch, ' ' | '-' | '_') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn make_window(
    parsed: &ParsedQuota,
    key: &str,
    label: &str,
    unit: &str,
    reset: Option<i64>,
) -> QuotaWindow {
    QuotaWindow {
        key: key.into(),
        label: label.into(),
        used_percent: parsed.percent,
        status: WindowStatus::normalize(false, parsed.percent),
        detail: detail(parsed, unit),
        reset_at: reset,
        minutes: 0,
    }
}

fn usage_windows(usage: &Value, subscription: Option<&Value>) -> Vec<QuotaWindow> {
    let period_end = subscription.and_then(reset_text);
    let mut windows = Vec::new();
    if let Some(rolling) = as_object(usage.get("rolling_window")) {
        let rolling_value = Value::Object(rolling.clone());
        if let Some(parsed) = parse_quota(&rolling_value) {
            let unit = if parsed.unit.is_empty() {
                "requests"
            } else {
                parsed.unit.as_str()
            };
            let reset = parsed.reset.or(period_end);
            let mut window =
                make_window(&parsed, "four-hour", &text("quota.window.4h"), unit, reset);
            // 原生窗口头带默认单位（requests）
            if detail(&parsed, unit).is_empty()
                && parsed.has_used
                && parsed.has_limit
                && parsed.unit.is_empty()
            {
                window.detail = detail(&parsed, "requests");
            }
            windows.push(window);
        }
    }
    if let Some(monthly) = as_object(usage.get("monthly")) {
        let monthly_value = Value::Object(monthly.clone());
        if let Some(parsed) = parse_quota(&monthly_value) {
            let unit = if parsed.unit.is_empty() {
                "credits"
            } else {
                parsed.unit.as_str()
            };
            let reset = parsed.reset.or(period_end);
            let mut window = make_window(
                &parsed,
                "monthly",
                &text("quota.window.monthly"),
                unit,
                reset,
            );
            if detail(&parsed, unit).is_empty()
                && parsed.has_used
                && parsed.has_limit
                && parsed.unit.is_empty()
            {
                window.detail = detail(&parsed, "credits");
            }
            windows.push(window);
        }
    }
    windows
}

fn quota_list(raw: &Value) -> Vec<Value> {
    let objects =
        |list: &[Value]| -> Vec<Value> { list.iter().filter(|v| v.is_object()).cloned().collect() };
    if let Some(list) = raw.as_array() {
        return objects(list);
    }
    let Some(root) = raw.as_object() else {
        return Vec::new();
    };
    let root_value = Value::Object(root.clone());
    for key in ["quotas", "quota", "data", "entries", "limits", "usage"] {
        let Some(value) = field(&root_value, &[key]) else {
            continue;
        };
        if let Some(list) = value.as_array() {
            return objects(list);
        }
        if let Some(nested) = value
            .as_object()
            .and_then(|o| o.get("quotas"))
            .and_then(Value::as_array)
        {
            return objects(nested);
        }
    }
    Vec::new()
}

fn quota_id(definition: &Value) -> String {
    for key in ["chute_id", "chuteId", "id"] {
        let value = text_value(field(definition, &[key]));
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn quota_usage_object(raw: &Value) -> Option<Value> {
    let object = raw.as_object()?;
    for key in ["data", "result"] {
        if let Some(nested) = object.get(key).filter(|v| v.is_object()) {
            return Some(nested.clone());
        }
    }
    Some(raw.clone())
}

fn fallback_window(quota: &Value) -> Option<QuotaWindow> {
    let parsed = parse_quota(quota)?;
    let mut label = if parsed.label.is_empty() {
        text("quota.window.quota")
    } else {
        parsed.label.clone()
    };
    let lower = format!("{} {}", label, parsed.unit).to_lowercase();
    let key;
    if lower.contains("rolling")
        || lower.contains("4h")
        || lower.contains("4-hour")
        || lower.contains("four hour")
        || parsed.minutes == 240.0
    {
        key = "four-hour".to_string();
        label = text("quota.window.4h");
    } else if lower.contains("month")
        || lower.contains("billing")
        || lower.contains("subscription")
        || parsed.minutes >= 40320.0
    {
        key = "monthly".to_string();
        label = text("quota.window.monthly");
    } else {
        key = format!("quota-{}", slug(&parsed.label));
    }
    let key = if key == "quota-" {
        format!("quota-{}", parsed.percent as i64)
    } else {
        key
    };
    let unit = if parsed.unit.is_empty() {
        "credits"
    } else {
        parsed.unit.as_str()
    };
    Some(make_window(&parsed, &key, &label, unit, parsed.reset))
}

fn plan_name(usage: &Value) -> String {
    let subscription = usage.get("subscription").filter(|v| v.is_object());
    for object in [subscription, Some(usage)].into_iter().flatten() {
        for key in [
            "plan_name",
            "plan",
            "tier",
            "subscription_plan",
            "subscription_tier",
        ] {
            let value = text_value(field(object, &[key]));
            if !value.is_empty() {
                return value;
            }
        }
    }
    String::new()
}

const AUTH_DETAIL: &str = "error.chutes.key-invalid-expired";

impl Provider for ChutesProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let base = ctx
            .endpoints
            .base("https://api.chutes.ai")
            .trim_end_matches('/')
            .to_string();
        let auth = format!("Bearer {key}");
        let headers = [
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
        ];
        let usage = match get_json(
            &format!("{base}/users/me/subscription_usage"),
            &headers,
            &[key],
        ) {
            Ok(v) => v,
            Err(e) if is_auth(&e) => {
                return Err(ProviderError::with_detail(e.code, text(AUTH_DETAIL)))
            }
            Err(e) => {
                return Err(ProviderError::with_detail(
                    e.code,
                    format!(
                        "{} {}",
                        text("error.chutes.query-failed"),
                        crate::quota::util::truncate(&e.detail, 300)
                    ),
                ))
            }
        };
        let mut plan = plan_name(&usage);
        let subscription = usage.get("subscription").cloned();
        let mut windows = usage_windows(&usage, subscription.as_ref());
        if windows.is_empty() {
            windows = fallback_windows(&base, &headers, key)?;
        }
        if windows.is_empty() {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.chutes.returned-no-quota-windows"),
            ));
        }
        if plan.is_empty() {
            plan = "Chutes".into();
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
            provider: "chutes".into(),
            plan,
            status,
            windows,
            updated_at: now(),
            ..Default::default()
        })
    }
}

fn fallback_windows(
    base: &str,
    headers: &[(&str, &str)],
    key: &str,
) -> Result<Vec<QuotaWindow>, ProviderError> {
    let raw = match get_json(&format!("{base}/users/me/quotas"), headers, &[key]) {
        Ok(v) => v,
        Err(e) if is_auth(&e) => return Err(ProviderError::with_detail(e.code, text(AUTH_DETAIL))),
        Err(_) => {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.chutes.returned-no-quota-windows"),
            ))
        }
    };
    let definitions = quota_list(&raw);
    let mut windows: Vec<QuotaWindow> = Vec::new();
    for definition in definitions {
        let id = quota_id(&definition);
        let mut merged = definition.as_object().cloned().unwrap_or_default();
        if !id.is_empty() {
            if let Ok(usage_raw) = get_json(
                &format!("{base}/users/me/quota_usage/{id}"),
                headers,
                &[key],
            ) {
                if let Some(usage) =
                    quota_usage_object(&usage_raw).and_then(|v| v.as_object().cloned())
                {
                    for (k, v) in usage {
                        merged.insert(k, v);
                    }
                }
            }
        }
        let merged_value = Value::Object(merged);
        let Some(window) = fallback_window(&merged_value) else {
            continue;
        };
        if windows.iter().any(|w| w.key == window.key) {
            continue;
        }
        windows.push(window);
        if windows.len() >= 8 {
            break;
        }
    }
    Ok(windows)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&CHUTES);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn parses_rolling_and_monthly_with_default_units() {
        let usage = json!({
            "plan_name": "Pro",
            "subscription": {"period_end": "2026-02-01T00:00:00Z"},
            "rolling_window": {"used": "1,200", "limit": "5000"},
            "monthly": {"used": 30, "cap": 100, "unit": "USD"}
        });
        let windows = usage_windows(&usage, usage.get("subscription"));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].key, "four-hour");
        assert_eq!(windows[0].label, "4 小时");
        assert_eq!(windows[0].used_percent, 24.0);
        assert_eq!(windows[0].detail, "1200 / 5000 requests");
        assert!(
            windows[0].reset_at.is_some(),
            "falls back to subscription period_end"
        );
        assert_eq!(windows[1].key, "monthly");
        assert_eq!(windows[1].label, "月度");
        assert_eq!(windows[1].used_percent, 30.0);
        assert_eq!(windows[1].detail, "30 / 100 USD");
        assert_eq!(plan_name(&usage), "Pro");
    }

    #[test]
    fn fallback_window_labels_and_units() {
        let rolling =
            fallback_window(&json!({"label": "Rolling 4h", "percent_remaining": 0.75})).unwrap();
        assert_eq!(rolling.key, "four-hour");
        assert_eq!(rolling.used_percent, 25.0);
        let monthly =
            fallback_window(&json!({"name": "Monthly", "used": 5, "remaining": 45})).unwrap();
        assert_eq!(monthly.key, "monthly");
        assert_eq!(monthly.used_percent, 10.0);
        assert_eq!(monthly.detail, "5 / 50 credits");
        let custom = fallback_window(&json!({"label": "GPU Time", "used": 1, "limit": 4})).unwrap();
        assert_eq!(custom.key, "quota-gpu-time");
        assert_eq!(custom.label, "GPU Time");
        let only_percent = fallback_window(&json!({"percent_used": 42})).unwrap();
        assert_eq!(only_percent.key, "quota-42");
        assert_eq!(only_percent.detail, "");
        assert!(fallback_window(&json!({"label": "nothing"})).is_none());
    }

    #[test]
    fn window_minutes_variants() {
        assert_eq!(window_minutes(&json!({"window_hours": 4})), 240.0);
        assert_eq!(window_minutes(&json!({"window_days": 1})), 1440.0);
        assert_eq!(window_minutes(&json!({"window_seconds": 600})), 10.0);
        assert_eq!(window_minutes(&json!({"window": "4 hours"})), 240.0);
        assert_eq!(window_minutes(&json!({"window": "30min"})), 30.0);
        assert_eq!(window_minutes(&json!({"window": "bad"})), 0.0);
    }

    #[test]
    fn fallback_endpoint_flow_merges_quota_usage() {
        let server = MockServer::start(vec![
            (
                "/users/me/subscription_usage",
                MockResponse::json(r#"{"plan":"Starter"}"#),
            ),
            (
                "/users/me/quotas",
                MockResponse::json(
                    r#"{"quotas":[{"id":"q1","label":"Rolling 4h","limit":100},{"id":"q2","label":"Monthly","limit":100}]}"#,
                ),
            ),
            (
                "/users/me/quota_usage/q1",
                MockResponse::json(r#"{"data":{"used":20}}"#),
            ),
            (
                "/users/me/quota_usage/q2",
                MockResponse::json(r#"{"used":80}"#),
            ),
        ]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "ch-key".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let snap = CHUTES.query(&ctx).unwrap();
        assert_eq!(snap.plan, "Starter");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "four-hour");
        assert_eq!(snap.windows[0].used_percent, 20.0);
        assert_eq!(snap.windows[1].key, "monthly");
        assert_eq!(snap.windows[1].used_percent, 80.0);
        assert_eq!(snap.status, Status::Warning);
    }
}
