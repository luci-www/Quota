//! OpenCode Go 额度（移植自 QuotaPanel `provider_opencode.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::{text_args, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status, WindowStatus,
};
use crate::quota::util::{clamp_percent, normalize_window_status, now, parse_flex_time};
use serde_json::Value;

static OPENCODE: OpencodeProvider = OpencodeProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "opencode",
    name: "OpenCode Go",
    description: "provider.opencode.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret("API_KEY", "API Key", "sk-...")],
    key_optional: false,
    docs_url: "https://opencode.ai",
};

pub struct OpencodeProvider;

pub fn opencode_summary(monthly_percent: f64) -> String {
    if monthly_percent >= 100.0 {
        text_args("quota.summary.monthly-quota-exhausted", &[])
    } else if monthly_percent >= 80.0 {
        tr_args(
            "quota.summary.monthly-quota-low",
            &[format!("{monthly_percent:.0}")],
        )
    } else {
        tr_args(
            "quota.summary.quota-sufficient",
            &[format!("{:.0}", 100.0 - monthly_percent)],
        )
    }
}

fn window_status(status: &WindowStatus) -> Status {
    match status {
        WindowStatus::Exceeded | WindowStatus::RateLimited => Status::Exceeded,
        WindowStatus::Warning => Status::Warning,
        WindowStatus::Ok => Status::Ok,
    }
}

pub fn parse_opencode(value: &Value) -> Result<Snapshot, ProviderError> {
    let usage = value.get("usage").cloned().unwrap_or(Value::Null);
    let read = |key: &str| -> (String, f64, Option<i64>) {
        let w = usage.get(key).cloned().unwrap_or(Value::Null);
        let status = w
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let percent = w.get("percent").and_then(Value::as_f64).unwrap_or(0.0);
        let reset = w
            .get("resetsAt")
            .and_then(Value::as_str)
            .and_then(parse_flex_time);
        (status, percent, reset)
    };
    let (rolling_status, rolling_percent_raw, rolling_reset) = read("rolling");
    let (weekly_status, weekly_percent_raw, weekly_reset) = read("weekly");
    let (monthly_status, monthly_percent_raw, monthly_reset) = read("monthly");
    let monthly_percent = clamp_percent(monthly_percent_raw);
    // 月度额度用尽后滚动与每周一并按 100% 展示，避免「月度已超限、滚动却是 0%」的矛盾。
    let (rolling_percent, weekly_percent) = if monthly_percent_raw >= 100.0 {
        (100.0, 100.0)
    } else {
        (
            clamp_percent(rolling_percent_raw),
            clamp_percent(weekly_percent_raw),
        )
    };
    let monthly_window_status = normalize_window_status(&monthly_status, monthly_percent);
    let windows = vec![
        QuotaWindow {
            key: "rolling".into(),
            label: crate::quota::i18n::text("quota.window.rolling-5h"),
            used_percent: rolling_percent,
            status: normalize_window_status(&rolling_status, rolling_percent),
            detail: String::new(),
            reset_at: rolling_reset,
            minutes: 0,
        },
        QuotaWindow {
            key: "weekly".into(),
            label: crate::quota::i18n::text("quota.window.weekly"),
            used_percent: weekly_percent,
            status: normalize_window_status(&weekly_status, weekly_percent),
            detail: String::new(),
            reset_at: weekly_reset,
            minutes: 0,
        },
        QuotaWindow {
            key: "monthly".into(),
            label: crate::quota::i18n::text("quota.window.monthly"),
            used_percent: monthly_percent,
            status: monthly_window_status,
            detail: String::new(),
            reset_at: monthly_reset,
            minutes: 0,
        },
    ];
    Ok(Snapshot {
        provider: "opencode".into(),
        plan: "OpenCode Go".into(),
        status: window_status(&monthly_window_status),
        windows,
        summary: opencode_summary(monthly_percent),
        updated_at: now(),
        ..Default::default()
    })
}

impl Provider for OpencodeProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/zen/go/v1/usage",
            ctx.endpoints
                .base("https://opencode.ai")
                .trim_end_matches('/')
        );
        let value = get_json(
            &url,
            &[
                ("Authorization", auth.as_str()),
                ("User-Agent", "QuotaPanel-Quota/1.0"),
            ],
            &[key],
        )?;
        parse_opencode(&value)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&OPENCODE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summary_tiers() {
        assert_eq!(
            opencode_summary(100.0),
            "月度额度已用尽，等待重置后可继续使用"
        );
        assert_eq!(opencode_summary(80.0), "月度额度已用 80%，余量偏低");
        assert_eq!(opencode_summary(25.0), "额度充足，月度剩余 75%");
    }

    #[test]
    fn monthly_exhausted_forces_other_windows_to_100() {
        let body = json!({"usage": {
            "rolling": {"status": "ok", "percent": 10, "resetsAt": "2026-01-01T05:00:00Z"},
            "weekly": {"status": "ok", "percent": 20, "resetsAt": "2026-01-05T00:00:00Z"},
            "monthly": {"status": "exceeded", "percent": 105, "resetsAt": "2026-02-01T00:00:00Z"}
        }});
        let snap = parse_opencode(&body).unwrap();
        assert_eq!(snap.plan, "OpenCode Go");
        assert_eq!(snap.windows[0].used_percent, 100.0);
        assert_eq!(snap.windows[0].status, WindowStatus::Exceeded);
        assert_eq!(snap.windows[1].used_percent, 100.0);
        assert_eq!(snap.windows[2].used_percent, 100.0);
        assert_eq!(snap.status, Status::Exceeded);
        assert_eq!(snap.summary, "月度额度已用尽，等待重置后可继续使用");
        assert!(snap.windows[2].reset_at.is_some());

        let ok = parse_opencode(&json!({"usage": {"rolling": {"percent": 5}, "weekly": {"percent": 6}, "monthly": {"percent": 7}}})).unwrap();
        assert_eq!(ok.windows[0].used_percent, 5.0);
        assert_eq!(ok.status, Status::Ok);
        assert_eq!(ok.summary, "额度充足，月度剩余 93%");
    }
}
