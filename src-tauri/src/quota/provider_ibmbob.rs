//! IBM Bob 额度（移植自 QuotaPanel `provider_ibmbob.go`）。

use crate::quota::http::get_raw;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::redact::redact_detail;
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{
    as_f64, field, format_amount, parse_flex_time, percent_from_used, time_text, truncate,
};
use serde_json::Value;

static IBMB0B: IbmBobProvider = IbmBobProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "ibmbob",
    name: "IBM Bob",
    description: "provider.ibmbob.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.ibmbob.keyHint",
    )],
    key_optional: false,
    docs_url: "https://bob.ibm.com",
};

pub struct IbmBobProvider;

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let value_of = |b: u8| {
        alphabet
            .iter()
            .position(|c| *c == b)
            .map(|p| p as u8)
            .or_else(|| (b == b'=').then_some(0))
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let vals = [
            value_of(chunk[0])?,
            value_of(chunk[1])?,
            value_of(chunk[2])?,
            value_of(chunk[3])?,
        ];
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if chunk[2] != b'=' {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if chunk[3] != b'=' {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Some(out)
}

/// 三段式 base64url JSON 载荷 → JWT。
pub fn is_jwt(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let payload = parts[1].replace('-', "+").replace('_', "/");
    let mut payload = payload;
    let remainder = payload.len() % 4;
    if remainder != 0 {
        payload.push_str(&"=".repeat(4 - remainder));
    }
    match decode_base64(&payload) {
        Some(bytes) => serde_json::from_slice::<Value>(&bytes)
            .map(|v| v.is_object())
            .unwrap_or(false),
        None => false,
    }
}

pub fn authorization(token: &str) -> String {
    if is_jwt(token) {
        format!("Bearer {token}")
    } else {
        format!("Apikey {token}")
    }
}

/// 严格校验 region_domain，避免把凭据发往任意主机：仅 https、无端口/路径/查询串，主机必须是 `bob.ibm.com` 或其子域。
pub fn regional_base(region_domain: &str) -> Result<String, ProviderError> {
    let domain = region_domain.trim();
    if domain.is_empty() {
        return Ok("https://api.us-east.bob.ibm.com".into());
    }
    let lower = domain.to_ascii_lowercase();
    let host = if lower.starts_with("api.") {
        lower.clone()
    } else {
        format!("api.{lower}")
    };
    if host
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.ibmbob.untrusted-region"),
        ));
    }
    let normalized = host.trim_end_matches('.');
    if normalized != "bob.ibm.com" && !normalized.ends_with(".bob.ibm.com") {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.ibmbob.untrusted-region"),
        ));
    }
    Ok(format!("https://{host}"))
}

fn list(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter(|i| i.is_object()).cloned().collect())
        .unwrap_or_default()
}

fn earlier(candidate: &str, current: &str) -> bool {
    match (parse_flex_time(candidate), parse_flex_time(current)) {
        (Some(c), Some(cur)) => c < cur,
        (Some(_), None) => true,
        _ => false,
    }
}

fn auth_error(error: ProviderError) -> ProviderError {
    if matches!(
        error.code,
        ErrorCode::AuthExpired | ErrorCode::PermissionDenied
    ) {
        return ProviderError::with_detail(error.code, text("error.ibmbob.key-invalid"));
    }
    error
}

fn bob_get(url: &str, headers: &[(&str, &str)], key: &str) -> Result<Value, ProviderError> {
    let response = get_raw(url, headers, crate::quota::provider::DEFAULT_TIMEOUT)?;
    if !response.is_success() {
        return Err(auth_error(response.error(&[key])));
    }
    serde_json::from_str(&response.body).map_err(|_| {
        ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.ibmbob.failed-to-parse-ibm-bob-response"),
        )
    })
}

fn amount_with_suffix(value: f64) -> String {
    format!(
        "{}{}",
        format_amount(value),
        text("quota.field.bobcoins-used")
    )
}

/// 从 profile 响应与团队额度响应组装快照（与网络分离，便于单测）。
pub fn build_snapshot(
    profile: &Value,
    team_fetcher: &mut dyn FnMut(&str, &str, &str, &Value) -> Result<Value, ProviderError>,
) -> Result<Snapshot, ProviderError> {
    let instances = list(field(profile, &["instances"]));
    if instances.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::ApiError,
            text("error.ibmbob.no-subscription"),
        ));
    }
    let mut total_used = 0.0;
    let mut limit_sum = 0.0;
    let mut all_limits = true;
    let mut reset_raw = String::new();
    let mut stats = Vec::new();
    let mut plan_names: Vec<String> = Vec::new();
    let mut team_count = 0usize;

    for instance in &instances {
        let user_id = time_text(field(instance, &["user_id"]));
        if user_id.is_empty() {
            continue;
        }
        let region = time_text(field(instance, &["region_domain"]));
        let regional = regional_base(&region)?;
        let instance_id = time_text(field(instance, &["instance_id"]));
        let mut instance_name = time_text(field(instance, &["instance_name"]));
        if instance_name.is_empty() {
            instance_name = time_text(field(instance, &["name"]));
        }
        if instance_name.is_empty() {
            instance_name = instance_id.clone();
        }
        let plan = time_text(field(instance, &["plan_name"]));
        if !plan.is_empty() && !plan_names.contains(&plan) {
            plan_names.push(plan);
        }
        let refresh = time_text(field(instance, &["refresh_at"]));
        if !refresh.is_empty() && (reset_raw.is_empty() || earlier(&refresh, &reset_raw)) {
            reset_raw = refresh;
        }
        for team in list(field(instance, &["teams"])) {
            let team_id = time_text(field(&team, &["id"]));
            if team_id.is_empty() {
                continue;
            }
            let budget = team_fetcher(&regional, &instance_id, &team_id, &team)?;
            let mut used = field(&budget, &["usage"]).and_then(as_f64);
            if used.is_none() {
                used = field(&team, &["usage"]).and_then(as_f64);
            }
            let used = used.unwrap_or(0.0).max(0.0);
            let mut limit = field(&budget, &["budget_limit"]).and_then(as_f64);
            if limit.is_none() {
                limit = field(&team, &["budget_limit"]).and_then(as_f64);
            }
            let limit = limit.filter(|l| *l >= 0.0);

            team_count += 1;
            total_used += used;
            match limit {
                Some(l) => limit_sum += l,
                None => all_limits = false,
            }
            let mut team_name = time_text(field(&team, &["name"]));
            if team_name.is_empty() {
                team_name = team_id.clone();
            }
            let label = if !instance_name.is_empty() && instance_name != team_name {
                format!("{instance_name} · {team_name}")
            } else {
                team_name
            };
            let value = match limit {
                Some(l) => format!("{} / {} Bobcoins", format_amount(used), format_amount(l)),
                None => amount_with_suffix(used),
            };
            stats.push(Stat {
                label,
                value,
                muted: false,
            });
        }
    }
    if team_count == 0 {
        return Err(ProviderError::with_detail(
            ErrorCode::ApiError,
            text("error.ibmbob.no-subscription"),
        ));
    }
    let (percent, detail) = match (all_limits, limit_sum) {
        (true, s) if s > 0.0 => (
            percent_from_used(total_used, s),
            format!(
                "{} / {} Bobcoins",
                format_amount(total_used),
                format_amount(s)
            ),
        ),
        _ => (0.0, amount_with_suffix(total_used)),
    };
    plan_names.sort();
    let plan = if plan_names.is_empty() {
        "IBM Bob".to_string()
    } else {
        plan_names.join(", ")
    };
    let status = WindowStatus::normalize(false, percent);
    Ok(Snapshot {
        provider: "ibmbob".into(),
        plan,
        status: if status == WindowStatus::Exceeded {
            Status::Exceeded
        } else if status == WindowStatus::Warning {
            Status::Warning
        } else {
            Status::Ok
        },
        windows: vec![QuotaWindow {
            key: "monthly".into(),
            label: text("quota.window.monthly-bobcoins"),
            used_percent: percent,
            status,
            detail,
            reset_at: parse_flex_time(&reset_raw),
            minutes: 0,
        }],
        stats,
        updated_at: crate::quota::util::now(),
        ..Default::default()
    })
}

impl Provider for IbmBobProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let profile_base = ctx
            .endpoints
            .base("https://api.us-east.bob.ibm.com")
            .trim_end_matches('/')
            .to_string();
        let auth = authorization(key);
        let headers = [
            ("Accept", "application/json"),
            ("Content-Type", "application/json"),
            ("Authorization", auth.as_str()),
            ("User-Agent", "QuotaPanel"),
        ];
        let profile =
            bob_get(&format!("{profile_base}/admin/v1/profile"), &headers, key).map_err(|e| {
                if e.code == ErrorCode::InvalidResponse {
                    e
                } else if matches!(e.code, ErrorCode::AuthExpired | ErrorCode::PermissionDenied) {
                    auth_error(e)
                } else {
                    ProviderError::with_detail(
                        e.code,
                        format!(
                            "{} {}",
                            text("error.ibmbob.ibm-bob-query-failed"),
                            truncate(&redact_detail(&e.detail, &[key]), 300)
                        ),
                    )
                }
            })?;
        let mut fetcher = |regional: &str,
                           instance_id: &str,
                           team_id: &str,
                           _team: &Value|
         -> Result<Value, ProviderError> {
            let user_id = profile
                .get("instances")
                .and_then(Value::as_array)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|i| time_text(field(i, &["instance_id"])) == instance_id)
                })
                .map(|i| time_text(field(i, &["user_id"])))
                .unwrap_or_default();
            let endpoint = format!("{regional}/admin/v1/teams/{team_id}/users/{user_id}");
            let team_auth = authorization(key);
            let team_headers = [
                ("Accept", "application/json"),
                ("Content-Type", "application/json"),
                ("Authorization", team_auth.as_str()),
                ("User-Agent", "QuotaPanel"),
                ("x-instance-id", instance_id),
                ("x-team-id", team_id),
            ];
            bob_get(&endpoint, &team_headers, key).map_err(|e| {
                if matches!(e.code, ErrorCode::AuthExpired | ErrorCode::PermissionDenied) {
                    auth_error(e)
                } else if e.code == ErrorCode::InvalidResponse {
                    ProviderError::with_detail(
                        ErrorCode::InvalidResponse,
                        text("error.ibmbob.failed-to-parse-ibm-bob-team"),
                    )
                } else {
                    ProviderError::with_detail(
                        e.code,
                        format!(
                            "{} {}",
                            text("error.ibmbob.ibm-bob-team-quota-query-failed"),
                            truncate(&redact_detail(&e.detail, &[key]), 300)
                        ),
                    )
                }
            })
        };
        build_snapshot(&profile, &mut fetcher)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&IBMB0B);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jwt_detection_and_authorization() {
        // {"sub":"x"} 的 base64url
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.sig";
        assert!(is_jwt(jwt));
        assert_eq!(authorization(jwt), format!("Bearer {jwt}"));
        assert!(!is_jwt("ibm-key"));
        assert_eq!(authorization("ibm-key"), "Apikey ibm-key");
        assert!(!is_jwt("a.!!!.c"));
        // base64 载荷非 JSON 对象
        assert!(!is_jwt("a.aGVsbG8.c"));
    }

    #[test]
    fn regional_base_is_strict() {
        assert_eq!(
            regional_base("").unwrap(),
            "https://api.us-east.bob.ibm.com"
        );
        assert_eq!(
            regional_base("us-east.bob.ibm.com").unwrap(),
            "https://api.us-east.bob.ibm.com"
        );
        assert_eq!(
            regional_base("api.eu.bob.ibm.com").unwrap(),
            "https://api.eu.bob.ibm.com"
        );
        assert!(regional_base("evil.com").is_err());
        assert!(regional_base("bob.ibm.com.evil.com").is_err());
        assert!(regional_base("bob.ibm.com/path").is_err());
        assert!(regional_base("user@bob.ibm.com").is_err());
        assert!(regional_base("bob.ibm.com:8443").is_err());
    }

    #[test]
    fn aggregates_teams_and_prefers_budget_response() {
        let profile = json!({"instances": [{
            "user_id": "u1", "region_domain": "us-east.bob.ibm.com", "instance_id": "inst1",
            "instance_name": "Prod", "plan_name": "Enterprise", "refresh_at": "2026-02-01T00:00:00Z",
            "teams": [
                {"id": "t1", "name": "Alpha", "usage": 1, "budget_limit": 100},
                {"id": "t2", "name": "Beta", "usage": 5}
            ]
        }]});
        let mut fetcher = |regional: &str,
                           instance_id: &str,
                           team_id: &str,
                           _: &Value|
         -> Result<Value, ProviderError> {
            assert_eq!(regional, "https://api.us-east.bob.ibm.com");
            assert_eq!(instance_id, "inst1");
            Ok(match team_id {
                "t1" => json!({"usage": 30, "budget_limit": 100}),
                _ => json!({"usage": 50, "budget_limit": 100}),
            })
        };
        let snap = build_snapshot(&profile, &mut fetcher).unwrap();
        assert_eq!(snap.plan, "Enterprise");
        assert_eq!(snap.windows[0].key, "monthly");
        assert!((snap.windows[0].used_percent - 40.0).abs() < 1e-9);
        assert_eq!(snap.windows[0].detail, "80 / 200 Bobcoins");
        assert_eq!(snap.windows[0].label, "月度 Bobcoins");
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.stats.len(), 2);
        assert_eq!(snap.stats[0].label, "Prod · Alpha");
        assert_eq!(snap.stats[0].value, "30 / 100 Bobcoins");
        assert_eq!(snap.stats[1].label, "Prod · Beta");
        assert_eq!(snap.stats[1].value, "50 / 100 Bobcoins");
        assert_eq!(snap.status, Status::Ok);
    }

    #[test]
    fn missing_limit_uses_used_suffix_and_no_subscription_errors() {
        let profile = json!({"instances": [{"user_id": "u1", "instance_id": "i", "teams": [{"id": "t", "name": "T", "usage": "7.5"}]}]});
        let mut fetcher =
            |_: &str, _: &str, _: &str, team: &Value| -> Result<Value, ProviderError> {
                let _ = team;
                Ok(json!({}))
            };
        let snap = build_snapshot(&profile, &mut fetcher).unwrap();
        assert_eq!(snap.windows[0].used_percent, 0.0);
        assert_eq!(snap.windows[0].detail, "7.50 Bobcoins 已用");
        assert_eq!(snap.stats[0].value, "7.50 Bobcoins 已用");
        assert_eq!(snap.plan, "IBM Bob");

        let mut no_fetch = |_: &str, _: &str, _: &str, _: &Value| Ok(json!({}));
        let err = build_snapshot(&json!({"instances": []}), &mut no_fetch).unwrap_err();
        assert_eq!(err.detail, text("error.ibmbob.no-subscription"));
    }
}
