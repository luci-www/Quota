//! Cline Pass 额度（移植自 QuotaPanel `provider_clinepass.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{as_f64, clamp_percent, now, parse_flex_time};
use serde_json::Value;

static CLINEPASS: ClinePassProvider = ClinePassProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "clinepass",
    name: "Cline Pass",
    description: "provider.clinepass.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.clinepass.keyHint",
    )],
    key_optional: false,
    docs_url: "https://cline.bot",
};

pub struct ClinePassProvider;

impl Provider for ClinePassProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/api/v1/users/me/plan/usage-limits",
            ctx.endpoints
                .base("https://api.cline.bot")
                .trim_end_matches('/')
        );
        let value = get_json(&url, &[("Authorization", auth.as_str())], &[key])?;
        parse_clinepass(&value)
    }
}

pub fn clinepass_window(kind: &str) -> Option<(&'static str, String)> {
    match kind {
        "five_hour" => Some(("five-hour", text("quota.window.5h"))),
        "weekly" => Some(("weekly", text("quota.window.weekly"))),
        "monthly" => Some(("monthly", text("quota.window.monthly"))),
        _ => None,
    }
}

pub fn parse_clinepass(value: &Value) -> Result<Snapshot, ProviderError> {
    let success = value
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !success {
        return Err(ProviderError::with_detail(
            ErrorCode::ApiError,
            text("error.clinepass.cline-pass-returned-success-false-cannot"),
        ));
    }
    let mut snap = Snapshot {
        provider: "clinepass".into(),
        plan: "Cline Pass".into(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let limits = value
        .get("data")
        .and_then(|d| d.get("limits"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for limit in limits {
        let kind = limit
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some((key, label)) = clinepass_window(kind) else {
            continue;
        };
        let Some(percent_raw) = limit.get("percentUsed").and_then(as_f64) else {
            continue;
        };
        let percent = clamp_percent(percent_raw);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        snap.windows.push(QuotaWindow {
            key: key.into(),
            label,
            used_percent: percent,
            status: window_status,
            detail: String::new(),
            reset_at: limit
                .get("resetsAt")
                .and_then(Value::as_str)
                .and_then(parse_flex_time),
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.clinepass.cline-pass-returned-no-quota-windows"),
        ));
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&CLINEPASS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn parses_limits_and_rejects_success_false() {
        let body = json!({"success": true, "data": {"limits": [
            {"type": "five_hour", "percentUsed": "82.4", "resetsAt": "2026-01-01T05:00:00Z"},
            {"type": "weekly", "percentUsed": 10, "resetsAt": "2026-01-05T00:00:00Z"},
            {"type": "monthly", "percentUsed": null},
            {"type": "other", "percentUsed": 1}
        ]}});
        let snap = parse_clinepass(&body).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "five-hour");
        assert_eq!(snap.windows[0].used_percent, 82.4);
        assert_eq!(snap.status, Status::Warning);
        assert!(snap.windows[0].reset_at.is_some());

        let err = parse_clinepass(&json!({"success": false})).unwrap_err();
        assert_eq!(err.code, ErrorCode::ApiError);
    }

    #[test]
    fn unauthorized_maps_to_auth_expired_with_detail() {
        let server = MockServer::start(vec![(
            "/api/v1/users/me/plan/usage-limits",
            MockResponse::with_status(401, r#"{"error":"unauthorized"}"#),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "cp-key".into());
        let endpoints = crate::quota::provider::Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let err = CLINEPASS.query(&ctx).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
    }
}
