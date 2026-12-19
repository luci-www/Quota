//! OpenAI API 组织近 30 天消耗（移植自 QuotaPanel `provider_openai.go`，ID 为 `openai-api` 以区别于 Quota 的 `openai`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{CredentialKind, FieldSpec, ProviderError, Snapshot, Stat, Status};
use crate::quota::util::now;
use serde_json::Value;

static OPENAI_API: OpenAiApiProvider = OpenAiApiProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "openai-api",
    name: "OpenAI API",
    description: "provider.openai-api.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret("API_KEY", "Admin API Key", "sk-admin-...")],
    key_optional: false,
    docs_url: "https://developers.openai.com/api/reference/resources/admin/subresources/organization/subresources/usage/methods/costs",
};

pub struct OpenAiApiProvider;

impl Provider for OpenAiApiProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let start = now() - 30 * 86_400;
        let url = format!(
            "{}/v1/organization/costs?start_time={start}&limit=30",
            ctx.endpoints
                .base("https://api.openai.com")
                .trim_end_matches('/')
        );
        let value = get_json(&url, &[("Authorization", auth.as_str())], &[key])?;
        parse_openai_api(&value)
    }
}

pub fn parse_openai_api(value: &Value) -> Result<Snapshot, ProviderError> {
    let mut total = 0.0;
    if let Some(days) = value.get("data").and_then(Value::as_array) {
        for day in days {
            if let Some(results) = day.get("results").and_then(Value::as_array) {
                for result in results {
                    let amount = result.get("amount");
                    let currency = amount
                        .and_then(|a| a.get("currency"))
                        .and_then(Value::as_str);
                    let amount_value = amount.and_then(|a| a.get("value")).and_then(Value::as_f64);
                    if currency == Some("usd") {
                        total += amount_value.unwrap_or(0.0);
                    }
                }
            }
        }
    }
    let has_more = value
        .get("has_more")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let summary = if has_more {
        text("quota.summary.more-cost-pages")
    } else {
        text("quota.summary.organization-api-spend")
    };
    Ok(Snapshot {
        provider: "openai-api".into(),
        plan: text("quota.plan.organization-api-spend"),
        status: Status::Ok,
        stats: vec![Stat {
            label: text("quota.field.last-30-days"),
            value: format!("${total:.2}"),
            muted: false,
        }],
        summary,
        balance: Some(total),
        currency: "USD".into(),
        updated_at: now(),
        ..Default::default()
    })
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&OPENAI_API);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sums_only_usd_amounts_and_switches_summary() {
        let body = json!({
            "data": [
                {"results": [{"amount": {"value": 1.25, "currency": "usd"}}, {"amount": {"value": 9.0, "currency": "eur"}}]},
                {"results": [{"amount": {"value": 2.5, "currency": "usd"}}]}
            ],
            "has_more": false
        });
        let snap = parse_openai_api(&body).unwrap();
        assert_eq!(snap.plan, "组织 API 费用");
        assert_eq!(snap.stats[0].label, text("quota.field.last-30-days"));
        assert_eq!(snap.stats[0].value, "$3.75");
        assert_eq!(snap.summary, text("quota.summary.organization-api-spend"));

        let more = parse_openai_api(&json!({"data": [], "has_more": true})).unwrap();
        assert_eq!(more.summary, text("quota.summary.more-cost-pages"));
    }
}
