//! Kimi Coding Plan 额度（移植自 QuotaPanel `provider_kimicode.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::{text, tr, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{as_text, clamp_percent, now, parse_flex_time};
use serde_json::Value;

static KIMI_CODE: KimiCodeProvider = KimiCodeProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "kimi-code",
    name: "Kimi Coding Plan",
    description: "provider.kimi-code.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "Coding Plan Key",
        "provider.kimi-code.keyHint",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub struct KimiCodeProvider;

impl Provider for KimiCodeProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let url = format!(
            "{}/coding/v1/usages",
            ctx.endpoints
                .base("https://api.kimi.com")
                .trim_end_matches('/')
        );
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let value = get_json(&url, &[("Authorization", auth.as_str())], &[key])?;
        parse_kimi_code(&value)
    }
}

fn decimal(value: Option<&Value>) -> f64 {
    value
        .and_then(as_text)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

pub fn kimi_window_label(duration: i64, unit: &str) -> String {
    let mut minutes = duration;
    match unit {
        "TIME_UNIT_SECOND" => minutes /= 60,
        "TIME_UNIT_HOUR" => minutes *= 60,
        "TIME_UNIT_MINUTE" => {}
        _ => return text("quota.window.rolling"),
    }
    if minutes > 0 && minutes % 60 == 0 {
        tr_args("quota.field.hours", &[(minutes / 60).to_string()])
    } else if minutes > 0 {
        tr_args("quota.field.minutes", &[minutes.to_string()])
    } else {
        text("quota.window.rolling")
    }
}

pub fn parse_kimi_code(value: &Value) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "kimi-code".into(),
        plan: "Kimi Coding Plan".into(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let mut add = |key: String, label: String, used: f64, limit: f64, reset: &str| {
        if limit <= 0.0 || used.is_nan() || used < 0.0 {
            return;
        }
        let percent = clamp_percent(used / limit * 100.0);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        snap.windows.push(QuotaWindow {
            key,
            label,
            used_percent: percent,
            status: window_status,
            detail: format!("{used:.0} / {limit:.0}"),
            reset_at: parse_flex_time(reset),
            minutes: 0,
        });
    };
    if let Some(limits) = value.get("limits").and_then(Value::as_array) {
        for (i, w) in limits.iter().enumerate() {
            let detail = w.get("detail").cloned().unwrap_or(Value::Null);
            let limit = decimal(detail.get("limit"));
            let remaining = decimal(detail.get("remaining"));
            let window = w.get("window").cloned().unwrap_or(Value::Null);
            let duration = window.get("duration").and_then(Value::as_i64).unwrap_or(0);
            let unit = window
                .get("timeUnit")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let label = kimi_window_label(duration, unit);
            let reset = detail
                .get("resetTime")
                .and_then(as_text)
                .unwrap_or_default();
            add(
                format!("window-{i}"),
                label,
                (limit - remaining).max(0.0),
                limit,
                &reset,
            );
        }
    }
    let usage = value.get("usage").cloned().unwrap_or(Value::Null);
    let used = decimal(usage.get("used"));
    let limit = decimal(usage.get("limit"));
    let reset = usage.get("resetTime").and_then(as_text).unwrap_or_default();
    add(
        "weekly".into(),
        tr("quota.window.weekly").unwrap_or_else(|| "每周".into()),
        used,
        limit,
        &reset,
    );
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.kimicode.kimi-returned-no-coding-plan-usage"),
        ));
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&KIMI_CODE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn window_label_table() {
        assert_eq!(kimi_window_label(18000, "TIME_UNIT_SECOND"), "5 小时");
        assert_eq!(kimi_window_label(30, "TIME_UNIT_MINUTE"), "30 分钟");
        assert_eq!(kimi_window_label(2, "TIME_UNIT_HOUR"), "2 小时");
        assert_eq!(kimi_window_label(1, "TIME_UNIT_DAY"), "滚动窗口");
        assert_eq!(kimi_window_label(0, "TIME_UNIT_MINUTE"), "滚动窗口");
    }

    #[test]
    fn parses_limits_and_weekly_usage() {
        let body = json!({
            "usage": {"limit": "1000", "used": "250", "resetTime": "2026-01-05T00:00:00Z"},
            "limits": [
                {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                 "detail": {"limit": "100", "remaining": "20", "resetTime": "2026-01-01T05:00:00Z"}},
                {"window": {"duration": 7, "timeUnit": "TIME_UNIT_DAY"},
                 "detail": {"limit": "0", "remaining": "0", "resetTime": ""}}
            ]
        });
        let snap = parse_kimi_code(&body).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "window-0");
        assert_eq!(snap.windows[0].label, "5 小时");
        assert_eq!(snap.windows[0].used_percent, 80.0);
        assert_eq!(snap.windows[0].detail, "80 / 100");
        assert_eq!(snap.windows[0].status, WindowStatus::Warning);
        assert_eq!(snap.windows[1].key, "weekly");
        assert_eq!(snap.windows[1].used_percent, 25.0);
        assert_eq!(snap.status, Status::Warning);

        let err = parse_kimi_code(&json!({})).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }
}
