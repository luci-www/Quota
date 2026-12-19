//! Warp 请求额度（移植自 QuotaPanel `provider_warp.go`，GraphQL `GetRequestLimitInfo`）。

use crate::quota::http::{expect_json, post_json_raw};
use crate::quota::i18n::{text, text_args, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{as_f64, as_text, now, parse_flex_time, percent_from_used, truncate};
use serde_json::{json, Value};

static WARP: WarpProvider = WarpProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "warp",
    name: "Warp",
    description: "provider.warp.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.warp.keyHint",
    )],
    key_optional: false,
    docs_url: "https://www.warp.dev",
};

pub struct WarpProvider;

pub const WARP_QUERY: &str = r#"query GetRequestLimitInfo($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        requestLimitInfo {
          isUnlimited
          nextRefreshTime
          requestLimit
          requestsUsedSinceLastRefresh
        }
        bonusGrants {
          requestCreditsGranted
          requestCreditsRemaining
          expiration
        }
        workspaces {
          bonusGrantsInfo {
            grants {
              requestCreditsGranted
              requestCreditsRemaining
              expiration
            }
          }
        }
      }
    }
  }
}"#;

/// 兼容布尔、数字与字符串三种形态；非法值报错（对齐 Go `warpBool.UnmarshalJSON`）。
pub fn warp_bool(value: Option<&Value>) -> Result<bool, ProviderError> {
    let invalid = || {
        ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.warp.invalid-boolean-value"),
        )
    };
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(v) if v == 0.0 => Ok(false),
            Some(v) if v == 1.0 => Ok(true),
            _ => Err(invalid()),
        },
        Some(Value::String(s)) => match s.trim().trim_matches('"').to_ascii_lowercase().as_str() {
            "" | "null" | "false" | "0" | "no" => Ok(false),
            "true" | "1" | "yes" => Ok(true),
            _ => Err(invalid()),
        },
        _ => Err(invalid()),
    }
}

fn flex(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(v) => as_f64(v),
    }
}

fn sum_grants(user: &Value, target: &mut Vec<Value>) {
    if let Some(list) = user.get("bonusGrants").and_then(Value::as_array) {
        target.extend(list.iter().cloned());
    }
    if let Some(workspaces) = user.get("workspaces").and_then(Value::as_array) {
        for ws in workspaces {
            if let Some(grants) = ws
                .get("bonusGrantsInfo")
                .and_then(|g| g.get("grants"))
                .and_then(Value::as_array)
            {
                target.extend(grants.iter().cloned());
            }
        }
    }
}

pub fn parse_warp(response: &Value) -> Result<Snapshot, ProviderError> {
    if let Some(errors) = response.get("errors").and_then(Value::as_array) {
        if let Some(first) = errors.first() {
            let message = first
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let lower = message.to_lowercase();
            if lower.contains("unauthorized") || lower.contains("authentication") {
                return Err(ProviderError::with_detail(
                    ErrorCode::AuthExpired,
                    text("error.warp.api-key-invalid-expired"),
                ));
            }
            let message = if message.is_empty() {
                text("error.warp.graphql-failed")
            } else {
                message
            };
            return Err(ProviderError::with_detail(
                ErrorCode::ApiError,
                text_args("error.warp.query-failed", &[truncate(&message, 200)]),
            ));
        }
    }
    let user_node = response
        .get("data")
        .and_then(|d| d.get("user"))
        .cloned()
        .unwrap_or(Value::Null);
    let type_name = user_node
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !type_name.is_empty() && type_name != "UserOutput" {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.warp.returned-unexpected-user-type-cannot"),
        ));
    }
    let user = user_node.get("user").cloned().unwrap_or(Value::Null);
    let Some(info) = user.get("requestLimitInfo").filter(|v| v.is_object()) else {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.warp.returned-no-request-quota-information"),
        ));
    };
    let is_unlimited = warp_bool(info.get("isUnlimited"))?;
    let mut snap = Snapshot {
        provider: "warp".into(),
        plan: "Warp".into(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    if is_unlimited {
        snap.stats.push(Stat {
            label: text("quota.field.request-quota"),
            value: text("quota.field.unlimited"),
            muted: false,
        });
    } else if let Some(limit) = flex(info.get("requestLimit")).filter(|l| *l > 0.0) {
        let used = flex(info.get("requestsUsedSinceLastRefresh")).unwrap_or(0.0);
        let percent = percent_from_used(used, limit);
        let reset_raw = info
            .get("nextRefreshTime")
            .and_then(as_text)
            .unwrap_or_default();
        snap.windows.push(QuotaWindow {
            key: "monthly".into(),
            label: text("quota.window.monthly-requests"),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: format!("{used:.0} / {limit:.0}"),
            reset_at: parse_flex_time(&reset_raw),
            minutes: 0,
        });
    }
    let mut grants = Vec::new();
    sum_grants(&user, &mut grants);
    let mut granted = 0.0;
    let mut remaining = 0.0;
    for grant in &grants {
        if let Some(v) = flex(grant.get("requestCreditsGranted")) {
            granted += v;
        }
        if let Some(v) = flex(grant.get("requestCreditsRemaining")) {
            remaining += v;
        }
    }
    if !grants.is_empty() && (granted > 0.0 || remaining > 0.0) {
        snap.stats.push(Stat {
            label: text("quota.field.bonus-grants"),
            value: tr_args(
                "quota.field.remaining",
                &[format!("{remaining:.0}"), format!("{granted:.0}")],
            ),
            muted: false,
        });
    }
    if snap.windows.is_empty() && !is_unlimited {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.warp.returned-no-displayable-request-quota"),
        ));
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

impl Provider for WarpProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/graphql/v2?op=GetRequestLimitInfo",
            ctx.endpoints
                .base("https://app.warp.dev")
                .trim_end_matches('/')
        );
        let os_name = "windows";
        let body = json!({
            "query": WARP_QUERY,
            "operationName": "GetRequestLimitInfo",
            "variables": {"requestContext": {
                "clientContext": {},
                "osContext": {"category": os_name, "name": os_name, "version": "1.0"}
            }}
        });
        let response = post_json_raw(
            &url,
            &[
                ("Authorization", auth.as_str()),
                ("Accept", "application/json"),
                ("User-Agent", "Warp/1.0"),
                ("x-warp-client-id", "warp-app"),
                ("x-warp-os-category", os_name),
                ("x-warp-os-name", os_name),
                ("x-warp-os-version", "1.0"),
            ],
            &body,
            ctx.timeout,
        )?;
        if matches!(response.status, 401 | 403) {
            return Err(ProviderError::with_detail(
                response.error(&[key]).code,
                text("error.warp.api-key-invalid-expired"),
            ));
        }
        let value = expect_json(response, &[key])?;
        parse_warp(&value)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&WARP);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bool_forms_and_invalid_values() {
        assert_eq!(warp_bool(None).unwrap(), false);
        assert_eq!(warp_bool(Some(&json!(null))).unwrap(), false);
        assert_eq!(warp_bool(Some(&json!(true))).unwrap(), true);
        assert_eq!(warp_bool(Some(&json!(1))).unwrap(), true);
        assert_eq!(warp_bool(Some(&json!(0))).unwrap(), false);
        assert_eq!(warp_bool(Some(&json!("YES"))).unwrap(), true);
        assert_eq!(warp_bool(Some(&json!("no"))).unwrap(), false);
        assert_eq!(
            warp_bool(Some(&json!("maybe"))).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
        assert_eq!(
            warp_bool(Some(&json!(2))).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn parses_limit_windows_and_grants() {
        let body = json!({"data": {"user": {"__typename": "UserOutput", "user": {
            "requestLimitInfo": {"isUnlimited": false, "requestLimit": 1000, "requestsUsedSinceLastRefresh": 900, "nextRefreshTime": "2026-02-01T00:00:00Z"},
            "bonusGrants": [{"requestCreditsGranted": 50, "requestCreditsRemaining": 20}],
            "workspaces": [{"bonusGrantsInfo": {"grants": [{"requestCreditsGranted": "100", "requestCreditsRemaining": 80}]}}]
        }}}});
        let snap = parse_warp(&body).unwrap();
        assert_eq!(snap.plan, "Warp");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].key, "monthly");
        assert_eq!(snap.windows[0].label, "月度请求");
        assert_eq!(snap.windows[0].used_percent, 90.0);
        assert_eq!(snap.windows[0].detail, "900 / 1000");
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.status, Status::Warning);
        assert_eq!(snap.stats[0].label, "赠送额度");
        assert_eq!(snap.stats[0].value, "剩余 100 / 150");

        let unlimited = json!({"data": {"user": {"__typename": "UserOutput", "user": {"requestLimitInfo": {"isUnlimited": "true"}}}}});
        let snap = parse_warp(&unlimited).unwrap();
        assert!(snap.windows.is_empty());
        assert_eq!(snap.stats[0].value, "不限量");

        let errors = json!({"errors": [{"message": "Unauthorized: bad token"}]});
        assert_eq!(
            parse_warp(&errors).unwrap_err().code,
            ErrorCode::AuthExpired
        );
        let other = parse_warp(&json!({"errors": [{"message": "boom"}]})).unwrap_err();
        assert_eq!(other.code, ErrorCode::ApiError);
        assert!(other.detail.contains("boom"));
        assert_eq!(
            parse_warp(&json!({"data": {"user": {"__typename": "Other"}}}))
                .unwrap_err()
                .code,
            ErrorCode::InvalidResponse
        );
        assert_eq!(
            parse_warp(&json!({"data": {"user": {"user": {}}}}))
                .unwrap_err()
                .code,
            ErrorCode::InvalidResponse
        );
        assert_eq!(
            parse_warp(
                &json!({"data": {"user": {"user": {"requestLimitInfo": {"isUnlimited": false}}}}})
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidResponse
        );
    }
}
