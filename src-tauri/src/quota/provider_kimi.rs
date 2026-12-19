//! Kimi API 余额（移植自 QuotaPanel `provider_kimi.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, Snapshot, Stat, Status,
};
use crate::quota::util::now;
use serde_json::Value;

static KIMI: KimiProvider = KimiProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "kimi",
    name: "Kimi API",
    description: "provider.kimi.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret("API_KEY", "API Key", "sk-...")],
    key_optional: false,
    docs_url: "https://platform.kimi.com/docs/api/balance",
};

pub struct KimiProvider;

impl Provider for KimiProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/v1/users/me/balance",
            ctx.endpoints
                .base("https://api.moonshot.cn")
                .trim_end_matches('/')
        );
        let value = get_json(&url, &[("Authorization", auth.as_str())], &[key])?;
        parse_kimi(&value)
    }
}

pub fn parse_kimi(value: &Value) -> Result<Snapshot, ProviderError> {
    let ok = value
        .get("status")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !ok {
        return Err(ProviderError::with_detail(
            ErrorCode::ApiError,
            text("error.kimi.balance-query-failed"),
        ));
    }
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let number = |key: &str| data.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let available = number("available_balance");
    let voucher = number("voucher_balance");
    let cash = number("cash_balance");
    Ok(Snapshot {
        provider: "kimi".into(),
        plan: text("quota.plan.api-balance"),
        status: if available <= 0.0 {
            Status::Exceeded
        } else {
            Status::Ok
        },
        balances: vec![Stat {
            label: text("quota.field.available-balance"),
            value: format!("¥{available:.2}"),
            muted: false,
        }],
        stats: vec![
            Stat {
                label: text("quota.field.voucher"),
                value: format!("¥{voucher:.2}"),
                muted: false,
            },
            Stat {
                label: text("quota.field.cash"),
                value: format!("¥{cash:.2}"),
                muted: false,
            },
        ],
        balance: Some(available),
        currency: "CNY".into(),
        updated_at: now(),
        ..Default::default()
    })
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&KIMI);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_balance_and_exceeded() {
        let snap = parse_kimi(&json!({
            "status": true,
            "data": {"available_balance": 12.345, "voucher_balance": 3.0, "cash_balance": 9.345}
        }))
        .unwrap();
        assert_eq!(snap.plan, "API 余额");
        assert_eq!(snap.status, Status::Ok);
        assert_eq!(snap.balances[0].value, "¥12.35");
        assert_eq!(snap.stats[0].value, "¥3.00");
        assert_eq!(snap.stats[1].value, "¥9.35");

        let zero = parse_kimi(&json!({"status": true, "data": {"available_balance": 0}})).unwrap();
        assert_eq!(zero.status, Status::Exceeded);
        let failed = parse_kimi(&json!({"status": false})).unwrap_err();
        assert_eq!(failed.code, ErrorCode::ApiError);
    }
}
