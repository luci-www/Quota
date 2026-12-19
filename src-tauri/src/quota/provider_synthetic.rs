//! Synthetic 额度（移植自 QuotaPanel `provider_synthetic.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::{text, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{as_f64, as_text, clamp_percent, now, parse_flex_time, percent_from_used};
use serde_json::Value;

static SYNTHETIC: SyntheticProvider = SyntheticProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "synthetic",
    name: "Synthetic",
    description: "provider.synthetic.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.synthetic.keyHint",
    )],
    key_optional: false,
    docs_url: "https://synthetic.new",
};

pub struct SyntheticProvider;

fn flex(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(v) => as_f64(v),
    }
}

fn first_flex(q: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(v) = flex(q.get(*key)) {
            return Some(v);
        }
    }
    None
}

fn synthetic_percent(value: f64, percentage_points: bool) -> f64 {
    let value = if !percentage_points && value <= 1.0 {
        value * 100.0
    } else {
        value
    };
    clamp_percent(value)
}

pub fn quota_percent(q: &Value, percentage_points: bool) -> Option<f64> {
    if !q.is_object() {
        return None;
    }
    if let Some(value) = first_flex(
        q,
        &["percentUsed", "usedPercent", "usagePercent", "percent"],
    ) {
        return Some(synthetic_percent(value, percentage_points));
    }
    if let Some(pr) = flex(q.get("percentRemaining")) {
        return Some(clamp_percent(
            100.0 - synthetic_percent(pr, percentage_points),
        ));
    }
    let mut limit = first_flex(q, &["limit", "max", "total"]);
    let mut used = first_flex(q, &["used", "usage", "requests"]);
    let remaining = flex(q.get("remaining"));
    if limit.is_none() && used.is_some() && remaining.is_some() {
        limit = Some(used.unwrap() + remaining.unwrap());
    }
    if used.is_none() && limit.is_some() && remaining.is_some() {
        used = Some(limit.unwrap() - remaining.unwrap());
    }
    let (limit, used) = (limit?, used?);
    if limit <= 0.0 {
        return None;
    }
    Some(percent_from_used(used, limit))
}

fn reset_value(q: &Value) -> Option<i64> {
    for key in [
        "resetsAt",
        "resetAt",
        "renewsAt",
        "renewAt",
        "nextRegenAt",
        "expiresAt",
        "periodEnd",
    ] {
        if let Some(raw) = q.get(key).and_then(as_text) {
            if let Some(parsed) = parse_flex_time(&raw) {
                return Some(parsed);
            }
        }
    }
    None
}

fn window_meta(q: &Value) -> (String, String) {
    let pick = |key: &str| {
        q.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
    };
    let mut name = pick("label");
    if name.is_empty() {
        name = pick("name");
    }
    if name.is_empty() {
        name = pick("type");
    }
    if name.is_empty() {
        name = pick("title");
    }
    let minutes = flex(q.get("windowMinutes")).unwrap_or(0.0);
    if minutes > 0.0 {
        return if minutes == 300.0 {
            ("five-hour".into(), text("quota.window.5h"))
        } else if minutes == 7.0 * 24.0 * 60.0 {
            ("weekly".into(), text("quota.window.weekly"))
        } else if minutes == 30.0 * 24.0 * 60.0 {
            ("monthly".into(), text("quota.window.monthly"))
        } else if minutes < 24.0 * 60.0 {
            (
                "hourly".into(),
                tr_args(
                    "quota.field.hours-rounded",
                    &[format!("{}", minutes / 60.0)],
                ),
            )
        } else if minutes < 7.0 * 24.0 * 60.0 {
            ("weekly".into(), text("quota.window.weekly"))
        } else {
            ("monthly".into(), text("quota.window.monthly"))
        };
    }
    if name.contains("5 hour") || name.contains("five") || name.contains("滚动") {
        ("five-hour".into(), text("quota.window.5h"))
    } else if name.contains("week") || name.contains("周") {
        ("weekly".into(), text("quota.window.weekly"))
    } else if name.contains("month") || name.contains("月") {
        ("monthly".into(), text("quota.window.monthly"))
    } else if name.contains("hour") || name.contains("小时") {
        ("hourly".into(), text("quota.window.hourly"))
    } else {
        ("quota".into(), text("quota.window.quota"))
    }
}

fn make_window(key: &str, label: &str, percent: f64, q: &Value) -> QuotaWindow {
    QuotaWindow {
        key: key.into(),
        label: label.into(),
        used_percent: percent,
        status: WindowStatus::normalize(false, percent),
        detail: String::new(),
        reset_at: reset_value(q),
        minutes: 0,
    }
}

fn trimmed_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn synthetic_plan(resp: &Value) -> String {
    let name = trimmed_str(resp, "planName");
    if !name.is_empty() {
        return name;
    }
    let plan = trimmed_str(resp, "plan");
    if !plan.is_empty() {
        return plan;
    }
    if let Some(data) = resp.get("data").filter(|d| d.is_object()) {
        let n = trimmed_str(data, "planName");
        if !n.is_empty() {
            return n;
        }
        let p = trimmed_str(data, "plan");
        if !p.is_empty() {
            return p;
        }
    }
    "Synthetic".into()
}

fn arrays(payload: &Value) -> Vec<Vec<Value>> {
    ["quotas", "limits", "usage"]
        .iter()
        .map(|k| {
            payload
                .get(*k)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

fn first_payload_field<'a>(payloads: &'a [&Value], path: &[&str]) -> Option<&'a Value> {
    for payload in payloads {
        let mut cursor: Option<&Value> = Some(payload);
        for key in path {
            cursor = cursor.and_then(|c| c.get(*key));
        }
        if let Some(v) = cursor.filter(|v| v.is_object()) {
            return Some(v);
        }
    }
    None
}

pub fn parse_synthetic(resp: &Value) -> Result<Snapshot, ProviderError> {
    let mut payloads: Vec<&Value> = vec![resp];
    if let Some(data) = resp.get("data").filter(|d| d.is_object()) {
        payloads.push(data);
    }
    let mut snap = Snapshot {
        provider: "synthetic".into(),
        plan: synthetic_plan(resp),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    if let Some(q) = first_payload_field(&payloads, &["planWeeklyLimit"]) {
        if let Some(percent) = quota_percent(q, true) {
            snap.windows.push(make_window(
                "weekly",
                &text("quota.window.weekly"),
                percent,
                q,
            ));
        }
    }
    if snap.windows.is_empty() {
        for (key, label, path) in [
            (
                "five-hour",
                text("quota.window.5h"),
                vec!["rollingFiveHourLimit"],
            ),
            (
                "weekly",
                text("quota.window.weekly"),
                vec!["weeklyTokenLimit"],
            ),
            (
                "hourly",
                text("quota.window.hourly"),
                vec!["search", "hourly"],
            ),
        ] {
            if let Some(q) = first_payload_field(&payloads, &path) {
                if let Some(percent) = quota_percent(q, false) {
                    snap.windows.push(make_window(key, &label, percent, q));
                }
            }
        }
    }
    if snap.windows.is_empty() {
        'outer: for payload in &payloads {
            for list in arrays(payload) {
                for q in &list {
                    if let Some(percent) = quota_percent(q, false) {
                        let (key, label) = window_meta(q);
                        snap.windows.push(make_window(&key, &label, percent, q));
                    }
                }
                if !snap.windows.is_empty() {
                    break 'outer;
                }
            }
        }
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.synthetic.returned-no-quota-data"),
        ));
    }
    for window in &snap.windows {
        if window.status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window.status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
    }
    Ok(snap)
}

impl Provider for SyntheticProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/v2/quotas",
            ctx.endpoints
                .base("https://api.synthetic.new")
                .trim_end_matches('/')
        );
        let value = match get_json(&url, &[("Authorization", auth.as_str())], &[key]) {
            Ok(v) => v,
            Err(e) if matches!(e.code, ErrorCode::AuthExpired | ErrorCode::PermissionDenied) => {
                return Err(ProviderError::with_detail(
                    e.code,
                    text("error.synthetic.key-invalid-expired"),
                ));
            }
            Err(e) => return Err(e),
        };
        parse_synthetic(&value)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&SYNTHETIC);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn percent_rules_and_plan_weekly_limit_points() {
        // percentagePoints=true 时 0.5 不乘 100
        assert_eq!(quota_percent(&json!({"percentUsed": 0.5}), true), Some(0.5));
        assert_eq!(
            quota_percent(&json!({"percentUsed": 0.5}), false),
            Some(50.0)
        );
        assert_eq!(
            quota_percent(&json!({"percentRemaining": 0.25}), false),
            Some(75.0)
        );
        assert_eq!(
            quota_percent(&json!({"used": 20, "remaining": 30}), false),
            Some(40.0)
        );
        assert_eq!(
            quota_percent(&json!({"limit": 100, "remaining": 30}), false),
            Some(70.0)
        );
        assert_eq!(quota_percent(&json!({"limit": 0, "used": 1}), false), None);
        assert_eq!(quota_percent(&json!({}), false), None);
    }

    #[test]
    fn window_meta_table() {
        assert_eq!(window_meta(&json!({"windowMinutes": 300})).0, "five-hour");
        assert_eq!(window_meta(&json!({"windowMinutes": 10080})).0, "weekly");
        assert_eq!(window_meta(&json!({"windowMinutes": 43200})).0, "monthly");
        assert_eq!(
            window_meta(&json!({"windowMinutes": 120})),
            ("hourly".into(), "2 小时".into())
        );
        assert_eq!(window_meta(&json!({"label": "Weekly tokens"})).0, "weekly");
        assert_eq!(window_meta(&json!({"name": "月度"})).0, "monthly");
        assert_eq!(window_meta(&json!({"type": "hourly"})).0, "hourly");
        assert_eq!(window_meta(&json!({"title": "Other"})).0, "quota");
    }

    #[test]
    fn prefers_plan_weekly_limit_then_named_limits_then_lists() {
        let body = json!({"planName": "Pro", "planWeeklyLimit": {"percentUsed": 0.4}, "weeklyTokenLimit": {"percentUsed": 0.9}});
        let snap = parse_synthetic(&body).unwrap();
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].key, "weekly");
        assert_eq!(snap.windows[0].used_percent, 0.4);

        let body = json!({"data": {"rollingFiveHourLimit": {"used": 80, "limit": 100, "resetsAt": "2026-01-01T05:00:00Z"}, "search": {"hourly": {"percent": 0.2}}}});
        let snap = parse_synthetic(&body).unwrap();
        assert_eq!(snap.plan, "Synthetic");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "five-hour");
        assert_eq!(snap.windows[0].used_percent, 80.0);
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.windows[1].key, "hourly");
        assert_eq!(snap.windows[1].used_percent, 20.0);
        assert_eq!(snap.status, Status::Warning);

        let body = json!({"quotas": [{"label": "Monthly", "percentUsed": 101}]});
        let snap = parse_synthetic(&body).unwrap();
        assert_eq!(snap.windows[0].key, "monthly");
        assert_eq!(snap.windows[0].used_percent, 100.0);
        assert_eq!(snap.status, Status::Exceeded);

        assert_eq!(
            parse_synthetic(&json!({})).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
    }
}
