//! DevPass（LLM Gateway）额度（移植自 QuotaPanel `provider_devpass.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{now, parse_flex_time, parse_unsigned_money, percent_from_used};
use serde_json::Value;

static DEVPASS: DevPassProvider = DevPassProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "devpass",
    name: "DevPass",
    description: "provider.devpass.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.devpass.keyHint",
    )],
    key_optional: false,
    docs_url: "https://llmgateway.io",
};

pub struct DevPassProvider;

impl Provider for DevPassProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/v1/key",
            ctx.endpoints
                .base("https://api.llmgateway.io")
                .trim_end_matches('/')
        );
        let value = match get_json(&url, &[("Authorization", auth.as_str())], &[key]) {
            Ok(v) => v,
            Err(e) if e.code == ErrorCode::AuthExpired => {
                return Err(ProviderError::with_detail(
                    e.code,
                    text("error.devpass.key-invalid-disabled"),
                ));
            }
            Err(e) if e.code == ErrorCode::PermissionDenied => {
                return Err(ProviderError::with_detail(
                    e.code,
                    text("error.devpass.requires-regular-gateway-api-key"),
                ));
            }
            Err(e) => return Err(e),
        };
        parse_devpass(&value)
    }
}

/// 严格解析必填金额字段：缺失 → `response-missing`，非法 → `not-valid-amount`（均为 INVALID_RESPONSE）。
fn required_money(data: &Value, field: &str) -> Result<f64, ProviderError> {
    let Some(value) = data.get(field) else {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            format!("{} {field}", text("error.devpass.response-missing")),
        ));
    };
    if value.is_null() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            format!("{} {field}", text("error.devpass.response-missing")),
        ));
    }
    let raw = match value {
        Value::String(s) => s.clone(),
        other => crate::quota::util::as_text(other).unwrap_or_default(),
    };
    parse_unsigned_money(&raw).ok_or_else(|| {
        ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            format!("{} {field}", text("error.devpass.not-valid-amount")),
        )
    })
}

fn plan_label(plan: &str) -> &'static str {
    match plan {
        "none" => "DevPass Pay as you go",
        "lite" => "DevPass Lite",
        "pro" => "DevPass Pro",
        "max" => "DevPass Max",
        _ => "DevPass",
    }
}

pub fn parse_devpass(value: &Value) -> Result<Snapshot, ProviderError> {
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let plan = data
        .get("devPlan")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if !matches!(plan.as_str(), "none" | "lite" | "pro" | "max") {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.devpass.returned-unknown-plan-cannot-parse"),
        ));
    }
    let usage = required_money(&data, "usage")?;
    let limit_present = data.get("limit").map(|v| !v.is_null()).unwrap_or(false);
    let key_limit = if limit_present {
        required_money(&data, "limit")?
    } else {
        0.0
    };
    let mut snap = Snapshot {
        provider: "devpass".into(),
        plan: plan_label(&plan).into(),
        status: Status::Ok,
        stats: vec![Stat {
            label: text("quota.field.all-time-spend"),
            value: format!("${usage:.2}"),
            muted: false,
        }],
        updated_at: now(),
        ..Default::default()
    };
    if limit_present {
        snap.stats.push(Stat {
            label: text("quota.field.key-spend-limit"),
            value: format!("${key_limit:.2}"),
            muted: false,
        });
    }
    if plan == "none" {
        return Ok(snap);
    }
    let used = required_money(&data, "devPlanCreditsUsed")?;
    let limit = required_money(&data, "devPlanCreditsLimit")?;
    let remaining = required_money(&data, "devPlanCreditsRemaining")?;
    let weekly_used = required_money(&data, "devPlanPremiumCreditsUsed")?;
    let weekly_limit = required_money(&data, "devPlanPremiumWeeklyLimit")?;
    if limit > 0.0 {
        let percent = percent_from_used(used, limit);
        snap.windows.push(QuotaWindow {
            key: "cycle".into(),
            label: text("quota.window.cycle-quota"),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: format!("${used:.2} / ${limit:.2}"),
            reset_at: None,
            minutes: 0,
        });
    }
    if weekly_limit > 0.0 {
        let percent = percent_from_used(weekly_used, weekly_limit);
        snap.windows.push(QuotaWindow {
            key: "weekly".into(),
            label: text("quota.window.weekly-premium"),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: format!("${weekly_used:.2} / ${weekly_limit:.2}"),
            reset_at: data
                .get("devPlanPremiumWeekResetsAt")
                .and_then(Value::as_str)
                .and_then(parse_flex_time),
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.devpass.returned-no-quota-windows"),
        ));
    }
    snap.stats.push(Stat {
        label: text("quota.field.cycle-remaining"),
        value: format!("${remaining:.2}"),
        muted: false,
    });
    snap.stats.push(Stat {
        label: text("quota.field.weekly-premium-used"),
        value: format!("${weekly_used:.2} / ${weekly_limit:.2}"),
        muted: false,
    });
    for window in &snap.windows {
        if window.status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window.status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&DEVPASS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn full_data(plan: &str) -> Value {
        json!({"data": {
            "usage": "1.50", "limit": "100", "devPlan": plan,
            "devPlanCreditsUsed": "25", "devPlanCreditsLimit": "100", "devPlanCreditsRemaining": "75.00",
            "devPlanPremiumCreditsUsed": "9", "devPlanPremiumWeeklyLimit": "10",
            "devPlanPremiumWeekResetsAt": "2026-01-08T00:00:00Z"
        }})
    }

    #[test]
    fn parses_full_devpass_plan() {
        let snap = parse_devpass(&full_data("pro")).unwrap();
        assert_eq!(snap.plan, "DevPass Pro");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "cycle");
        assert_eq!(snap.windows[0].used_percent, 25.0);
        assert_eq!(snap.windows[0].detail, "$25.00 / $100.00");
        assert_eq!(snap.windows[1].key, "weekly");
        assert_eq!(snap.windows[1].label, "每周高级额度");
        assert_eq!(snap.windows[1].used_percent, 90.0);
        assert!(snap.windows[1].reset_at.is_some());
        assert_eq!(snap.stats[0].value, "$1.50");
        assert_eq!(snap.stats[1].value, "$100.00");
        assert_eq!(snap.stats[2].value, "$75.00");
        assert_eq!(snap.stats[3].value, "$9.00 / $10.00");
        assert_eq!(snap.status, Status::Warning);
    }

    #[test]
    fn none_plan_returns_only_spend_and_strict_money_rejects_bad_values() {
        let snap = parse_devpass(&json!({"data": {"usage": "0", "devPlan": "none"}})).unwrap();
        assert_eq!(snap.plan, "DevPass Pay as you go");
        assert!(snap.windows.is_empty());
        assert_eq!(snap.stats.len(), 1);

        let bad = parse_devpass(&json!({"data": {"usage": "1e3", "devPlan": "none"}})).unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidResponse);
        let missing = parse_devpass(&json!({"data": {"devPlan": "none"}})).unwrap_err();
        assert!(missing.detail.contains("usage"));
        let unknown =
            parse_devpass(&json!({"data": {"usage": "1", "devPlan": "enterprise"}})).unwrap_err();
        assert_eq!(unknown.code, ErrorCode::InvalidResponse);
        let limited = parse_devpass(&json!({"data": {"usage": "1", "devPlan": "lite", "devPlanCreditsUsed": "1", "devPlanCreditsLimit": "0", "devPlanCreditsRemaining": "0", "devPlanPremiumCreditsUsed": "0", "devPlanPremiumWeeklyLimit": "0"}})).unwrap_err();
        assert_eq!(limited.code, ErrorCode::InvalidResponse);
    }
}
