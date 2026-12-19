//! Devin / Windsurf 额度（移植自 QuotaPanel `provider_devin.go`）。

use crate::quota::http::{expect_json, post_json_raw};
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{as_f64, clamp_percent, now};
use serde_json::{json, Value};

static DEVIN: DevinProvider = DevinProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "devin",
    name: "Devin / Windsurf",
    description: "provider.devin.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "Devin API Key",
        "provider.devin.keyHint",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub struct DevinProvider;

impl Provider for DevinProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let url = format!(
            "{}/exa.seat_management_pb.SeatManagementService/GetUserStatus",
            ctx.endpoints
                .base("https://server.codeium.com")
                .trim_end_matches('/')
        );
        let body = json!({"metadata": {
            "apiKey": key, "ideName": "devin", "ideVersion": "1.108.2",
            "extensionName": "devin", "extensionVersion": "1.108.2", "locale": "en"
        }});
        let resp = post_json_raw(
            &url,
            &[
                ("Content-Type", "application/json"),
                ("Connect-Protocol-Version", "1"),
            ],
            &body,
            ctx.timeout,
        )?;
        let value = expect_json(resp, &[key])?;
        parse_devin(&value)
    }
}

fn devin_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(as_f64)
}

pub fn parse_devin(value: &Value) -> Result<Snapshot, ProviderError> {
    let plan = value
        .get("userStatus")
        .and_then(|u| u.get("planStatus"))
        .cloned()
        .unwrap_or(Value::Null);
    let plan_info = plan.get("planInfo").cloned().unwrap_or(Value::Null);
    let plan_name = plan_info
        .get("planName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let hide_daily = plan_info
        .get("hideDailyQuota")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut snap = Snapshot {
        provider: "devin".into(),
        plan: plan_name,
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let daily_remaining = plan.get("dailyQuotaRemainingPercent").cloned();
    let weekly_remaining = plan.get("weeklyQuotaRemainingPercent").cloned();
    let daily_reset = devin_number(plan.get("dailyQuotaResetAtUnix"));
    let weekly_reset = devin_number(plan.get("weeklyQuotaResetAtUnix"));

    let add = |snap: &mut Snapshot,
               key: &str,
               label: String,
               remaining: Option<&Value>,
               reset: Option<f64>| {
        let Some(remaining) = devin_number(remaining) else {
            return;
        };
        let percent = clamp_percent(100.0 - remaining);
        let status = WindowStatus::normalize(false, percent);
        if status == WindowStatus::Exceeded
            || (status == WindowStatus::Warning && snap.status == Status::Ok)
        {
            snap.status = if status == WindowStatus::Exceeded {
                Status::Exceeded
            } else {
                Status::Warning
            };
        }
        snap.windows.push(QuotaWindow {
            key: key.into(),
            label,
            used_percent: percent,
            status,
            detail: String::new(),
            reset_at: reset.filter(|s| *s > 0.0).map(|s| s as i64),
            minutes: 0,
        });
    };
    if !hide_daily {
        add(
            &mut snap,
            "daily",
            text("quota.window.daily"),
            daily_remaining.as_ref(),
            daily_reset,
        );
    }
    let weekly_present = weekly_remaining
        .as_ref()
        .map(|v| !v.is_null())
        .unwrap_or(false);
    if weekly_present {
        add(
            &mut snap,
            "weekly",
            text("quota.window.weekly"),
            weekly_remaining.as_ref(),
            weekly_reset,
        );
    } else if hide_daily {
        add(
            &mut snap,
            "weekly",
            text("quota.window.weekly"),
            daily_remaining.as_ref(),
            weekly_reset,
        );
    }
    if let Some(micros) = devin_number(plan.get("overageBalanceMicros")) {
        snap.balances.push(Stat {
            label: text("quota.field.overage-balance"),
            value: format!("${:.2}", micros.max(0.0) / 1_000_000.0),
            muted: false,
        });
    }
    if snap.windows.is_empty() && snap.balances.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.devin.returned-no-recognizable-quota"),
        ));
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&DEVIN);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_remaining_percent_to_used_percent() {
        let body = json!({"userStatus": {"planStatus": {
            "planInfo": {"planName": "Pro", "hideDailyQuota": false},
            "dailyQuotaRemainingPercent": 70,
            "weeklyQuotaRemainingPercent": "25",
            "dailyQuotaResetAtUnix": "1767225600",
            "weeklyQuotaResetAtUnix": 1767312000,
            "overageBalanceMicros": "-5000000"
        }}});
        let snap = parse_devin(&body).unwrap();
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "daily");
        assert_eq!(snap.windows[0].used_percent, 30.0);
        assert_eq!(snap.windows[0].reset_at, Some(1_767_225_600));
        assert_eq!(snap.windows[1].used_percent, 75.0);
        assert_eq!(snap.status, Status::Ok);
        assert_eq!(snap.balances[0].value, "$0.00");
    }

    #[test]
    fn hides_daily_and_falls_back_to_daily_remaining_for_weekly() {
        let body = json!({"userStatus": {"planStatus": {
            "planInfo": {"planName": "Free", "hideDailyQuota": true},
            "dailyQuotaRemainingPercent": 5,
            "dailyQuotaResetAtUnix": 1767225600,
            "weeklyQuotaResetAtUnix": 1767312000
        }}});
        let snap = parse_devin(&body).unwrap();
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].key, "weekly");
        assert_eq!(snap.windows[0].used_percent, 95.0);
        assert_eq!(snap.windows[0].reset_at, Some(1_767_312_000));
        assert_eq!(snap.status, Status::Warning);

        let err =
            parse_devin(&json!({"userStatus": {"planStatus": {"planInfo": {}}}})).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }
}
