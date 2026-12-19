//! 火山引擎（火山方舟）Agent Plan / Coding Plan 额度：官方 `GetAFPUsage` 接口（Access Key 签名）。
//!
//! 文档：POST https://ark.cn-beijing.volcengineapi.com/?Action=GetAFPUsage&Version=2024-01-01
//! 鉴权：火山引擎签名方法 V4（HMAC-SHA256），需要 Access Key ID / Secret Access Key。

use crate::quota::http::post_json_raw;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, now};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub static VOLCENGINE: VolcengineProvider = VolcengineProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "volcengine",
    name: "火山引擎",
    description: "provider.volcengine.description",
    credential: CredentialKind::ApiKey,
    fields: &[
        FieldSpec::secret(
            "ACCESS_KEY_ID",
            "provider.volcengine.accessKeyId",
            "provider.volcengine.accessKeyIdHint",
        ),
        FieldSpec::secret(
            "SECRET_ACCESS_KEY",
            "provider.volcengine.secretAccessKey",
            "provider.volcengine.secretAccessKeyHint",
        ),
    ],
    key_optional: false,
    docs_url: "https://console.volcengine.com/ark/region:cn-beijing/coding-plan",
};

pub struct VolcengineProvider;

const ACTION: &str = "GetAFPUsage";
const VERSION: &str = "2024-01-01";
const HOST: &str = "ark.cn-beijing.volcengineapi.com";
const REGION: &str = "cn-beijing";
const SERVICE: &str = "ark";
const QUERY: &str = "Action=GetAFPUsage&Version=2024-01-01";

impl Provider for VolcengineProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let ak = ctx.field("ACCESS_KEY_ID");
        let sk = ctx.field("SECRET_ACCESS_KEY");
        let url = match ctx.endpoints.base_url.as_deref() {
            Some(base) => format!("{}/?{QUERY}", base.trim_end_matches('/')),
            None => format!("https://{HOST}/?{QUERY}"),
        };
        let host = reqwest::Url::parse(&url)
            .ok()
            .and_then(|u| {
                let h = u.host_str()?.to_string();
                Some(match u.port() {
                    Some(port) => format!("{h}:{port}"),
                    None => h,
                })
            })
            .unwrap_or_else(|| HOST.to_string());
        let body = "{}";
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let body_hash = hex(&Sha256::digest(body.as_bytes()));
        let auth = authorization(ak, sk, &host, &date, &body_hash);
        let headers = [
            ("Content-Type", "application/json"),
            ("Host", host.as_str()),
            ("X-Date", date.as_str()),
            ("X-Content-Sha256", body_hash.as_str()),
            ("Authorization", auth.as_str()),
        ];
        let response = post_json_raw(&url, &headers, &serde_json::json!({}), ctx.timeout)?;
        if !response.is_success() {
            return Err(response.error(&[sk, ak]));
        }
        let value: Value = serde_json::from_str(&response.body)
            .map_err(|_| ProviderError::new(ErrorCode::InvalidResponse))?;
        parse_afp_usage(&value)
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..32].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = block[i] ^ 0x36;
        opad[i] = block[i] ^ 0x5c;
    }
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn authorization(ak: &str, sk: &str, host: &str, date: &str, body_hash: &str) -> String {
    let signed_headers = "content-type;host;x-content-sha256;x-date";
    let canonical_headers = format!(
        "content-type:application/json\nhost:{host}\nx-content-sha256:{body_hash}\nx-date:{date}\n"
    );
    let canonical_request =
        format!("POST\n/\n{QUERY}\n{canonical_headers}\n{signed_headers}\n{body_hash}");
    let canonical_hash = hex(&Sha256::digest(canonical_request.as_bytes()));
    let short_date = &date[..8.min(date.len())];
    let scope = format!("{short_date}/{REGION}/{SERVICE}/request");
    let string_to_sign = format!("HMAC-SHA256\n{date}\n{scope}\n{canonical_hash}");
    let k_date = hmac_sha256(sk.as_bytes(), short_date.as_bytes());
    let k_region = hmac_sha256(&k_date, REGION.as_bytes());
    let k_service = hmac_sha256(&k_region, SERVICE.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"request");
    let signature = hex(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    format!(
        "HMAC-SHA256 Credential={ak}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    )
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', "").parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

fn window(value: &Value, key: &str, label: &str, minutes: u64, snap: &mut Snapshot) -> bool {
    let item = &value["Result"][key];
    let (Some(quota), Some(used)) = (number(item.get("Quota")), number(item.get("Used"))) else {
        return false;
    };
    if quota <= 0.0 {
        return false;
    }
    let percent = clamp_percent(used / quota * 100.0);
    let status = WindowStatus::normalize(false, percent);
    if status == WindowStatus::Exceeded {
        snap.status = Status::Exceeded;
    } else if status == WindowStatus::Warning && snap.status == Status::Ok {
        snap.status = Status::Warning;
    }
    let reset_at = item
        .get("ResetTime")
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0)
        .map(|ms| ms / 1000);
    snap.windows.push(QuotaWindow {
        key: key.to_string(),
        label: text(label),
        used_percent: percent,
        status,
        detail: format!("{:.0} / {:.0} AFP", used, quota),
        reset_at,
        minutes,
    });
    true
}

pub fn parse_afp_usage(value: &Value) -> Result<Snapshot, ProviderError> {
    if value.get("Result").and_then(Value::as_object).is_none() {
        let message = value
            .pointer("/ResponseMetadata/Error/Message")
            .and_then(Value::as_str)
            .or_else(|| value.get("message").and_then(Value::as_str))
            .unwrap_or_default();
        return Err(ProviderError::with_detail(
            if message.is_empty() {
                ErrorCode::ApiError
            } else if message.to_ascii_lowercase().contains("access") || message.contains("签名")
            {
                ErrorCode::AuthExpired
            } else {
                ErrorCode::ApiError
            },
            if message.is_empty() {
                text("error.volcengine.no-quota-data")
            } else {
                message.to_string()
            },
        ));
    }
    let plan_type = value
        .pointer("/Result/PlanType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut snap = Snapshot {
        provider: "volcengine".into(),
        plan: if plan_type.is_empty() {
            "火山引擎 Agent Plan".into()
        } else {
            format!("火山引擎 Agent Plan · {plan_type}")
        },
        status: Status::Ok,
        updated_at: now(),
        quota_source: "火山引擎 GetAFPUsage".into(),
        ..Default::default()
    };
    let _ = window(value, "AFPFiveHour", "quota.window.5h", 300, &mut snap)
        | window(value, "AFPDaily", "quota.window.daily", 1440, &mut snap)
        | window(value, "AFPWeekly", "quota.window.weekly", 10080, &mut snap)
        | window(
            value,
            "AFPMonthly",
            "quota.window.monthly",
            43200,
            &mut snap,
        );
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::ApiError,
            text("error.volcengine.no-quota-data"),
        ));
    }
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_afp_windows_and_plan() {
        let value = json!({
            "ResponseMetadata": {"Action": "GetAFPUsage", "Version": "2024-01-01"},
            "Result": {
                "PlanType": "Large",
                "AFPFiveHour": {"Quota": "50.0", "Used": "12.5", "ResetTime": 1778806800000i64},
                "AFPDaily": {"Quota": "100.0", "Used": "22.5", "ResetTime": 1778803200000i64},
                "AFPWeekly": {"Quota": "500.0", "Used": "150.0", "ResetTime": 1779062400000i64},
                "AFPMonthly": {"Quota": "2000.0", "Used": "850.5", "ResetTime": 1780531200000i64}
            }
        });
        let snap = parse_afp_usage(&value).expect("parsed");
        assert_eq!(snap.provider, "volcengine");
        assert!(snap.plan.contains("Large"));
        assert_eq!(snap.windows.len(), 4);
        assert_eq!(snap.windows[0].key, "AFPFiveHour");
        assert!((snap.windows[0].used_percent - 25.0).abs() < 0.01);
        assert_eq!(snap.windows[0].detail, "12 / 50 AFP");
        assert_eq!(snap.windows[0].reset_at, Some(1778806800));
        assert_eq!(snap.windows[0].minutes, 300);
        assert_eq!(snap.status, Status::Ok);
    }

    #[test]
    fn signature_is_deterministic_and_well_formed() {
        let a = authorization(
            "AKLTtest",
            "secret",
            "ark.cn-beijing.volcengineapi.com",
            "20261219T060000Z",
            "hash",
        );
        let b = authorization(
            "AKLTtest",
            "secret",
            "ark.cn-beijing.volcengineapi.com",
            "20261219T060000Z",
            "hash",
        );
        assert_eq!(a, b);
        assert!(a.starts_with("HMAC-SHA256 Credential=AKLTtest/20261219/cn-beijing/ark/request, SignedHeaders=content-type;host;x-content-sha256;x-date, Signature="));
        assert_eq!(a.rsplit("Signature=").next().unwrap().len(), 64);
    }

    #[test]
    fn error_response_reports_missing_quota() {
        let value = json!({"ResponseMetadata": {"Error": {"Code": "AccessDenied", "Message": "signature mismatch"}}});
        let err = parse_afp_usage(&value).unwrap_err();
        assert!(matches!(
            err.code,
            ErrorCode::ApiError | ErrorCode::AuthExpired
        ));
    }
}
