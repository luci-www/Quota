//! Grok CLI 额度（移植自 QuotaPanel `provider_grok.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, now, parse_flex_time};
use serde_json::Value;

static GROK: GrokProvider = GrokProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "grok",
    name: "Grok CLI",
    description: "provider.grok.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "OAuth Access Token",
        "provider.grok.keyHint",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub struct GrokProvider;

impl Provider for GrokProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/v1/billing?format=credits",
            ctx.endpoints
                .base("https://cli-chat-proxy.grok.com")
                .trim_end_matches('/')
        );
        let value = get_json(
            &url,
            &[
                ("Authorization", auth.as_str()),
                ("X-XAI-Token-Auth", "xai-grok-cli"),
            ],
            &[key],
        )?;
        parse_grok(&value)
    }
}

pub fn parse_grok(value: &Value) -> Result<Snapshot, ProviderError> {
    let config = value.get("config").cloned().unwrap_or(Value::Null);
    let period = config.get("currentPeriod").cloned().unwrap_or(Value::Null);
    let period_type = period
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if period_type.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.grok.returned-no-subscription-period"),
        ));
    }
    let percent = clamp_percent(
        config
            .get("creditUsagePercent")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    );
    let status = Status::normalize(percent);
    Ok(Snapshot {
        provider: "grok".into(),
        plan: "Grok CLI".into(),
        status,
        windows: vec![QuotaWindow {
            key: "period".into(),
            label: text("quota.window.current-period"),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: String::new(),
            reset_at: period
                .get("end")
                .and_then(Value::as_str)
                .and_then(parse_flex_time),
            minutes: 0,
        }],
        updated_at: now(),
        ..Default::default()
    })
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&GROK);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_period_and_percent() {
        let snap = parse_grok(&json!({
            "config": {"creditUsagePercent": 42.5, "currentPeriod": {"type": "monthly", "start": "2026-01-01", "end": "2026-02-01T00:00:00Z"}}
        }))
        .unwrap();
        assert_eq!(snap.plan, "Grok CLI");
        assert_eq!(snap.status, Status::Ok);
        assert_eq!(snap.windows[0].key, "period");
        assert_eq!(snap.windows[0].used_percent, 42.5);
        assert!(snap.windows[0].reset_at.is_some());

        let err = parse_grok(&json!({"config": {"creditUsagePercent": 10}})).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }
}
