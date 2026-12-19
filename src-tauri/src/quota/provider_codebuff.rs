//! Codebuff 额度（移植自 QuotaPanel `provider_codebuff.go`）。

use crate::quota::http::{expect_json, get_json, post_json_raw};
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{
    as_f64, first_string, now, parse_flex_time, percent_from_used, time_text,
};
use serde_json::{json, Value};

static CODEBUFF: CodebuffProvider = CodebuffProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "codebuff",
    name: "Codebuff",
    description: "provider.codebuff.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Token",
        "provider.codebuff.keyHint",
    )],
    key_optional: false,
    docs_url: "https://www.codebuff.com",
};

pub struct CodebuffProvider;

impl Provider for CodebuffProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let base = ctx
            .endpoints
            .base("https://www.codebuff.com")
            .trim_end_matches('/')
            .to_string();
        let headers = [("Authorization", format!("Bearer {key}"))];
        let header_refs: Vec<(&str, &str)> =
            headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let usage_resp = post_json_raw(
            &format!("{base}/api/v1/usage"),
            &header_refs,
            &json!({"fingerprintId": "quotapanel"}),
            ctx.timeout,
        )?;
        if matches!(usage_resp.status, 401 | 403) {
            return Err(ProviderError::with_detail(
                usage_resp.error(&[key]).code,
                text("error.codebuff.api-token-invalid-expired"),
            ));
        }
        let usage = expect_json(usage_resp, &[key])?;
        let subscription = get_json(
            &format!("{base}/api/user/subscription"),
            &header_refs,
            &[key],
        )
        .ok();
        parse_codebuff(&usage, subscription.as_ref())
    }
}

fn first_flex(object: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            if !value.is_null() {
                if let Some(v) = as_f64(value) {
                    return Some(v);
                }
            }
        }
    }
    None
}

pub fn parse_codebuff(
    usage: &Value,
    subscription: Option<&Value>,
) -> Result<Snapshot, ProviderError> {
    let mut used = first_flex(usage, &["usage", "used"]);
    let mut quota = first_flex(usage, &["quota", "limit"]);
    let remaining = first_flex(usage, &["remainingBalance", "remaining"]);
    if quota.is_none() && used.is_some() && remaining.is_some() {
        quota = Some(used.unwrap() + remaining.unwrap());
    }
    if used.is_none() && quota.is_some() && remaining.is_some() {
        used = Some(quota.unwrap() - remaining.unwrap());
    }
    let (Some(used), Some(quota)) = (used, quota) else {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.codebuff.returned-no-credit-quota"),
        ));
    };
    if quota <= 0.0 {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.codebuff.returned-no-credit-quota"),
        ));
    }
    let mut snap = Snapshot {
        provider: "codebuff".into(),
        plan: "Codebuff".into(),
        status: Status::Ok,
        windows: vec![QuotaWindow {
            key: "credits".into(),
            label: text("quota.window.credits"),
            used_percent: percent_from_used(used, quota),
            status: WindowStatus::Ok,
            detail: format!("{used:.0} / {quota:.0}"),
            reset_at: parse_flex_time(&time_text(usage.get("next_quota_reset"))),
            minutes: 0,
        }],
        updated_at: now(),
        ..Default::default()
    };
    snap.windows[0].status = WindowStatus::normalize(false, snap.windows[0].used_percent);
    if let Some(remaining) = remaining {
        snap.balances.push(Stat {
            label: text("quota.field.credits-remaining"),
            value: format!("{remaining:.0}"),
            muted: false,
        });
    }
    if let Some(sub) = subscription {
        let sub_obj = sub.get("subscription").cloned().unwrap_or(Value::Null);
        let s = |obj: &Value, key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let plan = first_string(&[
            &s(&sub_obj, "displayName"),
            &s(&sub_obj, "tier"),
            &s(sub, "displayName"),
            &s(sub, "tier"),
        ]);
        if !plan.is_empty() {
            snap.plan = plan;
        }
        let rate = sub.get("rateLimit").cloned().unwrap_or(Value::Null);
        let weekly_used = first_flex(&rate, &["weeklyUsed", "used"]);
        let weekly_limit = first_flex(&rate, &["weeklyLimit", "limit"]);
        if let (Some(wu), Some(wl)) = (weekly_used, weekly_limit) {
            if wl > 0.0 {
                let percent = percent_from_used(wu, wl);
                snap.windows.push(QuotaWindow {
                    key: "weekly".into(),
                    label: text("quota.window.weekly"),
                    used_percent: percent,
                    status: WindowStatus::normalize(false, percent),
                    detail: format!("{wu:.0} / {wl:.0}"),
                    reset_at: parse_flex_time(&time_text(rate.get("weeklyResetsAt"))),
                    minutes: 0,
                });
            }
        }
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

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&CODEBUFF);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};

    #[test]
    fn parses_usage_and_optional_subscription() {
        let usage = json!({"usage": 10, "quota": 100, "remainingBalance": 90, "next_quota_reset": "2026-01-05T00:00:00Z"});
        let sub = json!({"subscription": {"displayName": "Pro", "tier": "pro"}, "rateLimit": {"weeklyUsed": 50, "weeklyLimit": 100, "weeklyResetsAt": "2026-01-08T00:00:00Z"}});
        let snap = parse_codebuff(&usage, Some(&sub)).unwrap();
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].used_percent, 10.0);
        assert_eq!(snap.windows[0].detail, "10 / 100");
        assert_eq!(snap.balances[0].value, "90");
        assert_eq!(snap.windows[1].key, "weekly");
        assert_eq!(snap.windows[1].used_percent, 50.0);

        let derived = parse_codebuff(&json!({"used": "20", "remaining": 80}), None).unwrap();
        assert_eq!(derived.windows[0].used_percent, 20.0);
        let derived2 = parse_codebuff(&json!({"quota": 50, "remaining": 45}), None).unwrap();
        assert_eq!(derived2.windows[0].used_percent, 10.0);
        assert_eq!(
            parse_codebuff(&json!({"quota": 0, "used": 0}), None)
                .unwrap_err()
                .code,
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn posts_fingerprint_and_ignores_subscription_failure() {
        let server = MockServer::start(vec![
            (
                "/api/v1/usage",
                MockResponse::json(r#"{"used":5,"limit":10,"remaining":5}"#),
            ),
            (
                "/api/user/subscription",
                MockResponse::with_status(404, "{}"),
            ),
        ]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "cb-key".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let snap = CODEBUFF.query(&ctx).unwrap();
        assert_eq!(snap.windows[0].used_percent, 50.0);
        assert_eq!(
            server.requests()[0].header("Authorization"),
            Some("Bearer cb-key")
        );
    }
}
