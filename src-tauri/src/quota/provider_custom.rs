//! 自定义 JSON 映射额度源（移植自 QuotaPanel `provider_custom.go`）。
//!
//! 配置 JSON（整份作为敏感字段 `CONFIG` 存入凭据管理器）：
//! `{ url, method: GET|POST, auth: bearer|token|query|none, token, query_key, headers, currency, unit_divisor, plan,
//!    balances: [{label, path, subtract_path, format: money|int|raw}], stats: [...], windows: [{label, used_path, limit_path, reset_path}] }`
//! 路径使用点号 + 下标：`data.items[0].total`。

use crate::quota::http::{expect_json, get_raw, post_json_raw};
use crate::quota::i18n::text_args;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::redact::redact_detail;
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{clamp_percent, format_f64, now, parse_flex_time, percent_from_used};
use serde::{Deserialize, Serialize};
use serde_json::Value;

static CUSTOM: CustomProvider = CustomProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "custom",
    name: "Custom API",
    description: "provider.custom.description",
    credential: CredentialKind::Custom,
    fields: &[FieldSpec::secret(
        "CONFIG",
        "provider.custom.keyLabel",
        "provider.custom.keyHint",
    )
    .multiline()],
    key_optional: false,
    docs_url: "",
};

pub struct CustomProvider;

fn default_method() -> String {
    "GET".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomEntry {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub subtract_path: String,
    #[serde(default)]
    pub format: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomWindow {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub used_path: String,
    #[serde(default)]
    pub limit_path: String,
    #[serde(default)]
    pub reset_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub query_key: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub unit_divisor: f64,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub balances: Vec<CustomEntry>,
    #[serde(default)]
    pub stats: Vec<CustomEntry>,
    #[serde(default)]
    pub windows: Vec<CustomWindow>,
}

/// 解析并规范化配置（对齐 `parseCustomConfig`）。
pub fn parse_config(raw: &str) -> Result<CustomConfig, ProviderError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            crate::quota::i18n::text("error.custom.config-empty"),
        ));
    }
    if !raw.starts_with('{') {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            crate::quota::i18n::text("error.custom.config-not-json"),
        ));
    }
    let mut cfg: CustomConfig = serde_json::from_str(raw).map_err(|_| {
        ProviderError::with_detail(
            ErrorCode::NotConfigured,
            crate::quota::i18n::text("error.custom.config-parse-failed"),
        )
    })?;
    cfg.url = cfg.url.trim().to_string();
    if cfg.url.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            crate::quota::i18n::text("error.custom.need-url"),
        ));
    }
    if !cfg.url.starts_with("http://") && !cfg.url.starts_with("https://") {
        cfg.url = format!("https://{}", cfg.url);
    }
    cfg.url = cfg.url.trim_end_matches('/').to_string();
    if cfg.method.is_empty() {
        cfg.method = "GET".into();
    }
    cfg.method = cfg.method.to_uppercase();
    if cfg.method != "GET" && cfg.method != "POST" {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text_args("error.custom.bad-method", &[cfg.method.clone()]),
        ));
    }
    match cfg.auth.as_str() {
        "" => cfg.auth = "bearer".into(),
        "bearer" | "token" | "query" | "none" => {}
        other => {
            return Err(ProviderError::with_detail(
                ErrorCode::NotConfigured,
                text_args("error.custom.bad-auth", &[other.to_string()]),
            ))
        }
    }
    if cfg.auth != "none" && cfg.token.trim().is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            crate::quota::i18n::text("error.custom.need-token"),
        ));
    }
    if cfg.auth == "query" && cfg.query_key.trim().is_empty() {
        cfg.query_key = "key".into();
    }
    if !(cfg.unit_divisor > 0.0) {
        cfg.unit_divisor = 1.0;
    }
    if cfg.currency.trim().is_empty() {
        cfg.currency = "$".into();
    }
    Ok(cfg)
}

fn split_index_segment(seg: &str) -> (String, i64, bool) {
    if let Some(i) = seg.find('[') {
        if !seg.ends_with(']') {
            return (seg.to_string(), 0, false);
        }
        let name = seg[..i].to_string();
        let inner = &seg[i + 1..seg.len() - 1];
        return match inner.trim().parse::<i64>() {
            Ok(index) => (name, index, true),
            Err(_) => (seg.to_string(), 0, false),
        };
    }
    (seg.to_string(), 0, false)
}

/// 按 `data.items[0].total` 形式的路径取值。
pub fn resolve_path(root: &Value, path: &str) -> Option<Value> {
    let mut current = root.clone();
    for seg in path.trim().split('.') {
        let seg = seg.trim();
        if seg.is_empty() {
            return None;
        }
        let (name, index, has_index) = split_index_segment(seg);
        if !name.is_empty() {
            current = current.as_object()?.get(&name)?.clone();
        }
        if has_index {
            let list = current.as_array()?;
            if index < 0 || index as usize >= list.len() {
                return None;
            }
            current = list[index as usize].clone();
        }
    }
    Some(current)
}

/// 数字或去掉 `$` / `€` 前缀的数字字符串。
pub fn custom_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let s = s.trim();
            let s = s
                .strip_prefix('$')
                .or_else(|| s.strip_prefix('€'))
                .unwrap_or(s);
            s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

/// 输出数值：money → `{currency}{:.2}`；int → 取整；其余 → 紧凑浮点。
pub fn format_value(v: f64, format: &str, currency: &str, divisor: f64) -> String {
    let v = v / divisor;
    match format {
        "money" => format!("{currency}{v:.2}"),
        "int" => format!("{v:.0}"),
        _ => format_f64(v),
    }
}

fn raw_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => n.as_f64().map(format_f64),
        _ => None,
    }
}

fn entry_error(key: &str, path: &str, label: &str) -> ProviderError {
    ProviderError::with_detail(
        ErrorCode::InvalidResponse,
        text_args(key, &[path.to_string(), label.to_string()]),
    )
}

fn redact_target(detail: String, target: &str, token: &str) -> String {
    let mut out = detail;
    if !token.is_empty() {
        out = out.replace(token, "***");
    }
    let redacted_url = match target.find(['?', '#']) {
        Some(i) => target[..i].to_string(),
        None => target.to_string(),
    };
    if redacted_url != target {
        out = out.replace(target, &format!("{redacted_url}/…"));
    }
    out
}

pub fn parse_custom_response(
    cfg: &CustomConfig,
    payload: &Value,
) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "custom".into(),
        plan: cfg.plan.trim().to_string(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    };
    for entry in &cfg.balances {
        let value = resolve_path(payload, &entry.path).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-found-balance",
                &entry.path,
                &entry.label,
            )
        })?;
        let mut num = custom_number(&value).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-number-balance",
                &entry.path,
                &entry.label,
            )
        })?;
        if !entry.subtract_path.is_empty() {
            let sub_value = resolve_path(payload, &entry.subtract_path).ok_or_else(|| {
                entry_error(
                    "error.custom.path-not-found-balance",
                    &entry.subtract_path,
                    &entry.label,
                )
            })?;
            let sub = custom_number(&sub_value).ok_or_else(|| {
                entry_error(
                    "error.custom.path-not-number-balance",
                    &entry.subtract_path,
                    &entry.label,
                )
            })?;
            num -= sub;
        }
        snap.balances.push(Stat {
            label: entry.label.trim().to_string(),
            value: format_value(num, &entry.format, &cfg.currency, cfg.unit_divisor),
            muted: false,
        });
    }
    for entry in &cfg.stats {
        let value = resolve_path(payload, &entry.path).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-found-stats",
                &entry.path,
                &entry.label,
            )
        })?;
        if let Some(num) = custom_number(&value) {
            snap.stats.push(Stat {
                label: entry.label.trim().to_string(),
                value: format_value(num, &entry.format, &cfg.currency, cfg.unit_divisor),
                muted: false,
            });
        } else if let Some(raw) = raw_string(&value) {
            snap.stats.push(Stat {
                label: entry.label.trim().to_string(),
                value: raw,
                muted: false,
            });
        } else {
            return Err(entry_error(
                "error.custom.bad-value-type-stats",
                &entry.path,
                &entry.label,
            ));
        }
    }
    let mut max_percent = 0.0_f64;
    for (i, w) in cfg.windows.iter().enumerate() {
        let used_v = resolve_path(payload, &w.used_path).ok_or_else(|| {
            entry_error("error.custom.path-not-found-window", &w.used_path, &w.label)
        })?;
        let limit_v = resolve_path(payload, &w.limit_path).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-found-window",
                &w.limit_path,
                &w.label,
            )
        })?;
        let used = custom_number(&used_v).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-number-window",
                &w.used_path,
                &w.label,
            )
        })?;
        let limit = custom_number(&limit_v).ok_or_else(|| {
            entry_error(
                "error.custom.path-not-number-window",
                &w.limit_path,
                &w.label,
            )
        })?;
        let mut window = QuotaWindow {
            key: format!("custom-{}", i + 1),
            label: w.label.trim().to_string(),
            status: WindowStatus::Ok,
            ..Default::default()
        };
        if limit > 0.0 {
            window.used_percent = percent_from_used(used, limit);
            window.status = WindowStatus::normalize(false, window.used_percent);
            window.detail = format!(
                "{} / {}",
                format_value(used, "money", &cfg.currency, cfg.unit_divisor),
                format_value(limit, "money", &cfg.currency, cfg.unit_divisor)
            );
        }
        if window.used_percent > max_percent {
            max_percent = window.used_percent;
        }
        if !w.reset_path.is_empty() {
            if let Some(v) = resolve_path(payload, &w.reset_path) {
                if let Some(s) = raw_string(&v) {
                    window.reset_at = parse_flex_time(&s);
                }
            }
        }
        snap.windows.push(window);
    }
    if !snap.windows.is_empty() {
        let max = clamp_percent(max_percent);
        snap.status = Status::normalize(max);
    }
    Ok(snap)
}

impl Provider for CustomProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let raw = ctx.field("CONFIG");
        let cfg = parse_config(raw)?;
        let mut target = cfg.url.clone();
        let mut headers: Vec<(String, String)> = vec![
            ("Accept".into(), "application/json".into()),
            ("User-Agent".into(), "QuotaPanel-Quota/1.0".into()),
        ];
        for (k, v) in &cfg.headers {
            let k = k.trim();
            if !k.is_empty() {
                headers.push((k.to_string(), v.clone()));
            }
        }
        match cfg.auth.as_str() {
            "bearer" => headers.push(("Authorization".into(), format!("Bearer {}", cfg.token))),
            "token" => headers.push(("Authorization".into(), cfg.token.clone())),
            "query" => {
                let sep = if target.contains('?') { '&' } else { '?' };
                target = format!(
                    "{target}{sep}{}={}",
                    url_encode(&cfg.query_key),
                    url_encode(&cfg.token)
                );
            }
            _ => {}
        }
        let header_refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let secrets: Vec<&str> = if cfg.token.is_empty() {
            vec![]
        } else {
            vec![cfg.token.as_str()]
        };
        let response = if cfg.method == "POST" {
            post_json_raw(&target, &header_refs, &Value::Null, ctx.timeout)
        } else {
            get_raw(&target, &header_refs, ctx.timeout)
        }
        .map_err(|e| {
            ProviderError::with_detail(e.code, redact_target(e.detail, &target, &cfg.token))
        })?;
        if !response.is_success() {
            let mut error = response.error(&secrets);
            error.detail = redact_target(error.detail, &target, &cfg.token);
            return Err(error);
        }
        let payload = expect_json(response, &secrets)
            .map_err(|e| ProviderError::with_detail(e.code, redact_detail(&e.detail, &secrets)))?;
        parse_custom_response(&cfg, &payload)
    }
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&CUSTOM);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn config_validation_table() {
        assert_eq!(
            parse_config("").unwrap_err().detail,
            crate::quota::i18n::text("error.custom.config-empty")
        );
        assert_eq!(
            parse_config("[1]").unwrap_err().detail,
            crate::quota::i18n::text("error.custom.config-not-json")
        );
        assert!(parse_config("{bad").unwrap_err().detail.contains("解析"));
        assert_eq!(
            parse_config("{}").unwrap_err().detail,
            crate::quota::i18n::text("error.custom.need-url")
        );
        let cfg = parse_config(r#"{"url":"api.example.com/v1/credits/","auth":"none"}"#).unwrap();
        assert_eq!(cfg.url, "https://api.example.com/v1/credits");
        assert_eq!(cfg.method, "GET");
        assert_eq!(cfg.currency, "$");
        assert_eq!(cfg.unit_divisor, 1.0);
        let cfg = parse_config(
            r#"{"url":"https://x","auth":"query","token":"t","query_key":"","unit_divisor":-1}"#,
        )
        .unwrap();
        assert_eq!(cfg.query_key, "key");
        assert_eq!(cfg.unit_divisor, 1.0);
        assert!(
            parse_config(r#"{"url":"https://x","auth":"none","method":"PUT"}"#)
                .unwrap_err()
                .detail
                .contains("PUT")
        );
        assert!(
            parse_config(r#"{"url":"https://x","auth":"weird","token":"t"}"#)
                .unwrap_err()
                .detail
                .contains("weird")
        );
        assert_eq!(
            parse_config(r#"{"url":"https://x"}"#).unwrap_err().detail,
            crate::quota::i18n::text("error.custom.need-token")
        );
    }

    #[test]
    fn json_path_and_formats() {
        let root = json!({"data": {"items": [{"total": 100}, {"total": 200}], "total_usage": 40, "flag": true}});
        assert_eq!(resolve_path(&root, "data.items[1].total"), Some(json!(200)));
        assert_eq!(resolve_path(&root, "data.items[0].total"), Some(json!(100)));
        assert_eq!(resolve_path(&root, "data.total_usage"), Some(json!(40)));
        assert_eq!(resolve_path(&root, "data.items[5].total"), None);
        assert_eq!(resolve_path(&root, "data.missing"), None);
        assert_eq!(resolve_path(&root, ""), None);
        assert_eq!(resolve_path(&root, "data.items[0].total.x"), None);
        assert_eq!(custom_number(&json!("$12.5")), Some(12.5));
        assert_eq!(custom_number(&json!("€3")), Some(3.0));
        assert_eq!(custom_number(&json!("10 USD")), None);
        assert_eq!(format_value(12.345, "money", "$", 1.0), "$12.35");
        assert_eq!(format_value(1234.9, "int", "$", 1.0), "1235");
        assert_eq!(format_value(2.5, "", "$", 1.0), "2.5");
        assert_eq!(format_value(1000000.0, "money", "¥", 500000.0), "¥2.00");
    }

    #[test]
    fn full_mapping_with_balances_stats_and_windows() {
        let cfg = parse_config(&json!({
            "url": "https://api.example.com/v1/credits", "auth": "none", "plan": "Pro",
            "balances": [{"label": "可用", "path": "data.total", "subtract_path": "data.used", "format": "money"}],
            "stats": [{"label": "请求", "path": "data.requests", "format": "int"}, {"label": "状态", "path": "data.status"}],
            "windows": [{"label": "5 小时", "used_path": "data.five.used", "limit_path": "data.five.limit", "reset_path": "data.five.reset_at"}]
        }).to_string()).unwrap();
        let payload = json!({"data": {"total": 100, "used": 40, "requests": 12, "status": "ok",
            "five": {"used": 90, "limit": 100, "reset_at": "2026-01-01T05:00:00Z"}}});
        let snap = parse_custom_response(&cfg, &payload).unwrap();
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.balances[0].value, "$60.00");
        assert_eq!(snap.stats[0].value, "12");
        assert_eq!(snap.stats[1].value, "ok");
        assert_eq!(snap.windows[0].key, "custom-1");
        assert_eq!(snap.windows[0].label, "5 小时");
        assert_eq!(snap.windows[0].used_percent, 90.0);
        assert_eq!(snap.windows[0].detail, "$90.00 / $100.00");
        assert!(snap.windows[0].reset_at.is_some());
        assert_eq!(snap.status, Status::Warning);

        let missing = parse_custom_response(&cfg, &json!({"data": {}})).unwrap_err();
        assert_eq!(missing.code, ErrorCode::InvalidResponse);
        assert!(missing.detail.contains("data.total"));
    }

    #[test]
    fn query_auth_appends_key_and_redacts_token_on_error() {
        let server = MockServer::start(vec![(
            "/v1/credits",
            MockResponse::with_status(401, r#"{"error":"bad key secret-tok"}"#),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert(
            "CONFIG".into(),
            json!({"url": format!("{}/v1/credits", server.base_url()), "auth": "query", "token": "secret-tok"}).to_string(),
        );
        let endpoints = Endpoints::default();
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let err = CUSTOM.query(&ctx).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
        assert!(
            !err.detail.contains("secret-tok"),
            "token leaked: {}",
            err.detail
        );
        assert!(server.requests()[0].path.contains("key=secret-tok"));
    }
}
