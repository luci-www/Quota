//! Z.ai Coding Plan 额度（移植自 QuotaPanel `provider_zai.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, now};
use serde_json::Value;

static ZAI: ZaiProvider = ZaiProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "zai",
    name: "Z.ai Coding Plan",
    description: "provider.zai.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.zai.keyHint",
    )],
    key_optional: false,
    docs_url: "https://github.com/deviffyy/OpenQuota",
};

pub struct ZaiProvider;

impl Provider for ZaiProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let auth = format!("Bearer {key}");
        let url = format!(
            "{}/api/monitor/usage/quota/limit",
            ctx.endpoints.base("https://api.z.ai").trim_end_matches('/')
        );
        let value = get_json(&url, &[("Authorization", auth.as_str())], &[key])?;
        parse_zai(&value)
    }
}

/// unit + count → (窗口 key, 标签)；无法识别的单位返回 None。
pub fn zai_window(unit: f64, count: f64) -> Option<(&'static str, String)> {
    if count <= 0.0 {
        return None;
    }
    let mut days = count;
    match unit as i64 {
        3 => days /= 24.0,
        4 => {}
        5 => days *= 30.0,
        6 => days *= 7.0,
        _ => return None,
    }
    if days >= 1.0 {
        Some(("weekly", text("quota.window.long-term")))
    } else {
        Some(("session", text("quota.window.rolling")))
    }
}

pub fn parse_zai(value: &Value) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "zai".into(),
        plan: "GLM Coding Plan".into(),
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
    for item in limits {
        let text_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
        let kind = if text_type.is_empty() {
            item.get("name").and_then(Value::as_str).unwrap_or_default()
        } else {
            text_type
        };
        if !matches!(kind, "TOKENS_LIMIT" | "TIME_LIMIT" | "CREDIT_LIMIT") {
            continue;
        }
        let num = |key: &str| item.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let unit = num("unit");
        let number = num("number");
        let usage = num("usage");
        let current = num("currentValue");
        let mut percent = num("percentage");
        let (key, label, detail) = if kind == "TIME_LIMIT" {
            if usage > 0.0 {
                percent = current / usage * 100.0;
            }
            (
                "search".to_string(),
                text("quota.field.web-search"),
                format!("{current:.0} / {usage:.0}"),
            )
        } else {
            let Some((key, label)) = zai_window(unit, number) else {
                continue;
            };
            let mut detail = String::new();
            if kind == "CREDIT_LIMIT" && usage > 0.0 {
                if percent <= 0.0 && current > 0.0 {
                    percent = current / usage * 100.0;
                }
                detail = format!("{current:.0} / {usage:.0}");
            }
            (key.to_string(), label, detail)
        };
        percent = clamp_percent(percent);
        let window_status = WindowStatus::normalize(false, percent);
        if window_status == WindowStatus::Exceeded {
            snap.status = Status::Exceeded;
        } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
            snap.status = Status::Warning;
        }
        let reset_ms = item
            .get("nextResetTime")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        snap.windows.push(QuotaWindow {
            key,
            label,
            used_percent: percent,
            status: window_status,
            detail,
            reset_at: (reset_ms > 0).then(|| reset_ms / 1000),
            minutes: 0,
        });
    }
    if snap.windows.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.zai.z-ai-returned-no-coding-plan"),
        ));
    }
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&ZAI);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn window_conversion_table() {
        assert_eq!(zai_window(3.0, 24.0).map(|(k, _)| k), Some("weekly"));
        assert_eq!(zai_window(3.0, 5.0).map(|(k, _)| k), Some("session"));
        assert_eq!(zai_window(4.0, 7.0).map(|(k, _)| k), Some("weekly"));
        assert_eq!(zai_window(5.0, 1.0).map(|(k, _)| k), Some("weekly"));
        assert_eq!(zai_window(6.0, 1.0).map(|(k, _)| k), Some("weekly"));
        assert!(zai_window(3.0, 0.0).is_none());
        assert!(zai_window(9.0, 5.0).is_none());
    }

    #[test]
    fn parses_token_time_and_credit_limits() {
        let body = json!({"data": {"limits": [
            {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 30, "nextResetTime": 1767225600000u64},
            {"type": "TIME_LIMIT", "currentValue": 5, "usage": 20, "nextResetTime": 0},
            {"name": "CREDIT_LIMIT", "unit": 5, "number": 1, "percentage": 0, "currentValue": 9, "usage": 10},
            {"type": "UNKNOWN"}
        ]}});
        let snap = parse_zai(&body).unwrap();
        assert_eq!(snap.windows.len(), 3);
        assert_eq!(snap.windows[0].key, "session");
        assert_eq!(snap.windows[0].used_percent, 30.0);
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.windows[1].key, "search");
        assert_eq!(snap.windows[1].used_percent, 25.0);
        assert_eq!(snap.windows[1].detail, "5 / 20");
        assert_eq!(snap.windows[2].key, "weekly");
        assert_eq!(snap.windows[2].used_percent, 90.0);
        assert_eq!(snap.windows[2].detail, "9 / 10");
        assert_eq!(snap.status, Status::Warning);
        assert!(parse_zai(&json!({"data": {"limits": []}})).is_err());
    }
}
