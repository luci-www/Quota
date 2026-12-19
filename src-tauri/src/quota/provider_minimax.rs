//! MiniMax Token Plan 额度（移植自 QuotaPanel `provider_minimax.go`）：国际 / 国内区域依次探测。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, now};
use serde_json::Value;

static MINIMAX: MinimaxProvider = MinimaxProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "minimax",
    name: "MiniMax Token Plan",
    description: "provider.minimax.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.minimax.keyHint",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub struct MinimaxProvider;

/// 区域探测判定：2049 无效 Key（可能来自另一区域）、1004 登录失败。
pub fn is_auth_status(code: i64) -> bool {
    code == 2049 || code == 1004
}

pub fn weekly_allowance(boost: f64) -> f64 {
    if boost <= 0.0 {
        100.0
    } else {
        boost / 10.0
    }
}

fn parse_at(value: &Value) -> Result<Snapshot, (ProviderError, Option<i64>)> {
    let base_resp = value.get("base_resp").cloned().unwrap_or(Value::Null);
    let status_code = base_resp
        .get("status_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if status_code != 0 {
        let msg = base_resp
            .get("status_msg")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Err((
            ProviderError::with_detail(ErrorCode::ApiError, format!("MiniMax: {msg}")),
            Some(status_code),
        ));
    }
    let mut snap = Snapshot {
        provider: "minimax".into(),
        plan: "Token Plan".into(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    let models = value
        .get("model_remains")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for model in models {
        if model.get("model_name").and_then(Value::as_str) != Some("general") {
            continue;
        }
        let num = |key: &str| model.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let int = |key: &str| model.get(key).and_then(Value::as_i64).unwrap_or(0);
        let weekly_boost = num("weekly_boost_permille");
        let rows = [
            (
                "session",
                "quota.window.rolling",
                num("current_interval_remaining_percent"),
                100.0,
                int("current_interval_status"),
                int("end_time"),
            ),
            (
                "weekly",
                "quota.window.weekly",
                num("current_weekly_remaining_percent"),
                weekly_allowance(weekly_boost),
                int("current_weekly_status"),
                int("weekly_end_time"),
            ),
        ];
        for (key, label_key, remaining, allowance, state, end_ms) in rows {
            let mut percent = (allowance - remaining) / allowance * 100.0;
            if state == 3 {
                percent = 0.0;
            } else if remaining < 0.0 || remaining > allowance {
                return Err((
                    ProviderError::with_detail(
                        ErrorCode::InvalidResponse,
                        text("error.minimax.returned-invalid-remaining-quota"),
                    ),
                    None,
                ));
            }
            percent = clamp_percent(percent);
            let window_status = WindowStatus::normalize(false, percent);
            if window_status == WindowStatus::Exceeded {
                snap.status = Status::Exceeded;
            } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
                snap.status = Status::Warning;
            }
            let mut label = text(label_key);
            if state == 3 {
                label.push_str(&text("quota.field.unlimited-paren"));
            }
            snap.windows.push(QuotaWindow {
                key: key.into(),
                label,
                used_percent: percent,
                status: window_status,
                detail: String::new(),
                reset_at: (end_ms > 0).then(|| end_ms / 1000),
                minutes: 0,
            });
        }
    }
    if snap.windows.is_empty() {
        return Err((
            ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.minimax.returned-no-token-plan-usage"),
            ),
            None,
        ));
    }
    Ok(snap)
}

pub fn parse_minimax(value: &Value) -> Result<Snapshot, ProviderError> {
    parse_at(value).map_err(|(e, _)| e)
}

impl Provider for MinimaxProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let override_base = ctx
            .endpoints
            .base_url
            .as_deref()
            .map(|s| s.trim_end_matches('/').to_string());
        let endpoints: Vec<String> = match override_base {
            Some(base) => vec![format!("{base}/v1/token_plan/remains")],
            None => vec![
                "https://www.minimax.io/v1/token_plan/remains".into(),
                "https://www.minimax.cn/v1/token_plan/remains".into(),
            ],
        };
        let mut auth_error: Option<ProviderError> = None;
        for endpoint in endpoints {
            match get_json(&endpoint, &[("Authorization", auth.as_str())], &[key]) {
                Ok(value) => match parse_at(&value) {
                    Ok(snap) => return Ok(snap),
                    Err((err, Some(code))) if is_auth_status(code) => {
                        if auth_error.is_none() {
                            auth_error = Some(err);
                        }
                    }
                    Err((err, _)) => return Err(err),
                },
                Err(err) => return Err(err),
            }
        }
        Err(auth_error.unwrap_or_else(|| ProviderError::new(ErrorCode::AuthExpired)))
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&MINIMAX);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn allowance_and_auth_status() {
        assert_eq!(weekly_allowance(0.0), 100.0);
        assert_eq!(weekly_allowance(1500.0), 150.0);
        assert!(is_auth_status(2049));
        assert!(is_auth_status(1004));
        assert!(!is_auth_status(1001));
    }

    #[test]
    fn parses_general_model_windows() {
        let body = json!({
            "base_resp": {"status_code": 0, "status_msg": ""},
            "model_remains": [
                {"model_name": "other", "current_interval_remaining_percent": 10},
                {"model_name": "general", "weekly_boost_permille": 1500,
                 "current_interval_remaining_percent": 20, "current_interval_status": 1, "end_time": 1767225600000i64,
                 "current_weekly_remaining_percent": 150, "current_weekly_status": 3, "weekly_end_time": 1767312000000i64}
            ]
        });
        let snap = parse_minimax(&body).unwrap();
        assert_eq!(snap.plan, "Token Plan");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "session");
        assert_eq!(snap.windows[0].used_percent, 80.0);
        assert_eq!(snap.windows[0].status, WindowStatus::Warning);
        assert_eq!(snap.windows[0].reset_at, Some(1_767_225_600));
        assert_eq!(snap.windows[1].key, "weekly");
        assert_eq!(snap.windows[1].used_percent, 0.0, "state 3 = unlimited");
        assert!(snap.windows[1].label.ends_with("（不限量）"));
        assert_eq!(snap.status, Status::Warning);

        let bad = parse_minimax(&json!({"base_resp": {"status_code": 0}, "model_remains": [{"model_name": "general", "current_interval_remaining_percent": 120}]})).unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidResponse);
        let api = parse_minimax(
            &json!({"base_resp": {"status_code": 2049, "status_msg": "invalid api key"}}),
        )
        .unwrap_err();
        assert_eq!(api.code, ErrorCode::ApiError);
    }

    #[test]
    fn auth_rejection_on_endpoint_returns_api_error() {
        let server = MockServer::start(vec![(
            "/v1/token_plan/remains",
            MockResponse::json(
                r#"{"base_resp":{"status_code":2049,"status_msg":"invalid api key"}}"#,
            ),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "mm-key".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        assert_eq!(MINIMAX.query(&ctx).unwrap_err().code, ErrorCode::ApiError);
    }
}
