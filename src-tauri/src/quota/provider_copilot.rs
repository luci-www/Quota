//! GitHub Copilot 额度（移植自 QuotaPanel `provider_copilot.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::clamp_percent;
use serde_json::Value;

pub struct CopilotProvider;

static COPILOT: CopilotProvider = CopilotProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "copilot",
    name: "GitHub Copilot",
    description: "provider.copilot.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "provider.copilot.keyLabel",
        "ghu_...",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

impl Provider for CopilotProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }

    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        query_with_base(ctx, ctx.endpoints.base("https://api.github.com"))
    }
}

pub fn query_with_base(ctx: &QueryContext<'_>, base: &str) -> Result<Snapshot, ProviderError> {
    let key = ctx.field("API_KEY");
    let auth = format!("token {key}");
    let value = get_json(
        &format!("{}/copilot_internal/user", base.trim_end_matches('/')),
        &[
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("X-GitHub-Api-Version", "2025-04-01"),
            ("User-Agent", "QuotaPanel/1.0"),
        ],
        &[key],
    )?;
    parse_copilot(&value)
}

pub fn parse_copilot(value: &Value) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "copilot".into(),
        plan: value
            .get("copilot_plan")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        status: Status::Ok,
        updated_at: crate::quota::util::now(),
        ..Default::default()
    };
    let reset_raw = value
        .get("quota_reset_date")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reset_at = crate::quota::util::parse_flex_time(reset_raw);
    let candidates = [
        ("premium_interactions", "quota.field.premium-requests"),
        ("premium_requests", "quota.field.premium-requests"),
        ("chat", "quota.field.chat"),
        ("completions", "quota.field.completions"),
    ];
    let snapshots = value.get("quota_snapshots");
    for (key, label_key) in candidates {
        let Some(entry) = snapshots.and_then(|s| s.get(key)) else {
            continue;
        };
        if key == "premium_requests" && !snap.windows.is_empty() {
            continue;
        }
        let entitlement = entry
            .get("entitlement")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let remaining = entry
            .get("remaining")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let unlimited = entry
            .get("unlimited")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if unlimited || entitlement < 0.0 || remaining < 0.0 {
            snap.stats.push(Stat {
                label: text(label_key),
                value: text("quota.field.unlimited"),
                muted: true,
            });
            continue;
        }
        if entitlement == 0.0 {
            continue;
        }
        let used = entitlement - remaining;
        let mut percent = used / entitlement * 100.0;
        if let Some(pr) = entry.get("percent_remaining").and_then(Value::as_f64) {
            percent = 100.0 - pr;
        }
        percent = clamp_percent(percent);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        snap.windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status: window_status,
            detail: format!("{used:.0} / {entitlement:.0}"),
            reset_at,
            minutes: 0,
        });
    }
    if snap.windows.is_empty() && snap.stats.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.copilot.returned-no-recognizable-usage"),
        ));
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&COPILOT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn parses_snapshots_with_table() {
        let body = json!({
            "copilot_plan": "individual_pro",
            "quota_reset_date": "2026-01-01T00:00:00Z",
            "quota_snapshots": {
                "premium_interactions": {"entitlement": 300, "remaining": 150, "percent_remaining": 50.0, "unlimited": false},
                "chat": {"entitlement": 100, "remaining": 85, "unlimited": false},
                "completions": {"entitlement": -1, "remaining": -1, "unlimited": true}
            }
        });
        let snap = parse_copilot(&body).unwrap();
        assert_eq!(snap.plan, "individual_pro");
        assert_eq!(snap.status, Status::Ok);
        assert_eq!(snap.windows.len(), 2);
        let premium = &snap.windows[0];
        assert_eq!(premium.key, "premium_interactions");
        assert_eq!(premium.used_percent, 50.0);
        assert_eq!(premium.detail, "150 / 300");
        assert!(premium.reset_at.is_some());
        let chat = &snap.windows[1];
        assert_eq!(chat.used_percent, 15.0);
        assert_eq!(chat.status, WindowStatus::Ok);
        assert_eq!(snap.stats.len(), 1);
        assert_eq!(snap.stats[0].value, text("quota.field.unlimited"));

        let warning = parse_copilot(&json!({
            "quota_snapshots": {"chat": {"entitlement": 10, "remaining": 1, "unlimited": false}}
        }))
        .unwrap();
        assert_eq!(warning.status, Status::Warning);
        assert_eq!(warning.windows[0].used_percent, 90.0);

        let empty = parse_copilot(&json!({"quota_snapshots": {}})).unwrap_err();
        assert_eq!(empty.code, ErrorCode::InvalidResponse);
    }

    #[test]
    fn requests_github_copilot_endpoint_with_token_header() {
        let server = MockServer::start(vec![(
            "/copilot_internal/user",
            MockResponse::json(
                r#"{"copilot_plan":"pro","quota_snapshots":{"chat":{"entitlement":100,"remaining":40}}}"#,
            ),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "ghu_secret".into());
        let endpoints = crate::quota::provider::Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let snap = COPILOT.query(&ctx).unwrap();
        assert_eq!(snap.windows[0].used_percent, 60.0);
        let req = &server.requests()[0];
        assert_eq!(req.header("Authorization"), Some("token ghu_secret"));
        assert_eq!(req.header("X-GitHub-Api-Version"), Some("2025-04-01"));
    }
}
