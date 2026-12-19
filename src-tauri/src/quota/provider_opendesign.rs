//! OpenDesign Cloud 额度（移植自 QuotaPanel `provider_opendesign.go`）。
//! 凭据格式：`工作区ID|Control Key`（可只填 Control Key，自动发现当前工作区）。

use crate::quota::http::get_json;
use crate::quota::i18n::{text, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status,
    WindowStatus,
};
use crate::quota::util::{as_text, format_thousands, now, parse_flex_time};
use serde_json::Value;

static OPENDESIGN: OpenDesignProvider = OpenDesignProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "opendesign",
    name: "OpenDesign",
    description: "provider.opendesign.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "Control Key",
        "provider.opendesign.keyHint",
    )],
    key_optional: false,
    docs_url: "https://open-design.ai/help/billing/",
};

pub struct OpenDesignProvider;

#[derive(Debug, PartialEq)]
pub struct Credential {
    pub workspace_id: String,
    pub token: String,
}

/// 校验工作区 ID：`[A-Za-z0-9_-]{1,128}`。
pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn parse_credential(raw: &str) -> Result<Credential, ProviderError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text("error.opendesign.control-key-cannot-be-empty"),
        ));
    }
    let (workspace, mut token) = match raw.find('|') {
        Some(i) => (raw[..i].trim().to_string(), raw[i + 1..].trim().to_string()),
        None => (String::new(), raw.to_string()),
    };
    if token.to_ascii_lowercase().starts_with("bearer ") {
        token = token[7..].trim().to_string();
    }
    if token.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text("error.opendesign.control-key-cannot-be-empty"),
        ));
    }
    if token.to_ascii_lowercase().starts_with("sk-amr") {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text("error.opendesign.inference-api-keys-cannot-query"),
        ));
    }
    if !workspace.is_empty() && !valid_id(&workspace) {
        return Err(ProviderError::with_detail(
            ErrorCode::NotConfigured,
            text("error.opendesign.invalid-workspace-id-format"),
        ));
    }
    Ok(Credential {
        workspace_id: workspace,
        token,
    })
}

fn headers(token: &str, workspace: &str) -> Vec<(&'static str, String)> {
    let mut out = vec![
        ("Authorization", format!("Bearer {token}")),
        ("Accept", "application/json".into()),
        ("User-Agent", "QuotaPanel-Quota/1.0".into()),
    ];
    if !workspace.is_empty() {
        out.push(("x-vela-workspace-id", workspace.to_string()));
    }
    out
}

fn header_refs<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    headers.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn map_error(error: ProviderError, key: &str, secrets: &[&str]) -> ProviderError {
    let detail = match error.code {
        ErrorCode::AuthExpired | ErrorCode::PermissionDenied => {
            text("error.opendesign.control-key-invalid-has-no-access").to_string()
        }
        ErrorCode::HttpError if error.detail.starts_with("HTTP 404") => {
            text("error.opendesign.workspace-does-not-exist-account-has").to_string()
        }
        _ => crate::quota::redact::redact_detail(&error.detail, secrets),
    };
    let _ = key;
    ProviderError::with_detail(error.code, detail)
}

fn discover_workspace(base: &str, token: &str) -> Result<String, ProviderError> {
    let h = headers(token, "");
    let refs = header_refs(&h);
    if let Ok(current) = get_json(&format!("{base}/workspaces/current"), &refs, &[token]) {
        for key in ["activeWorkspaceId", "workspaceId"] {
            let id = current
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if valid_id(&id) {
                return Ok(id);
            }
        }
    }
    let list = match get_json(&format!("{base}/workspaces"), &refs, &[token]) {
        Ok(v) => v,
        Err(e) => {
            let mapped = map_error(
                e,
                "error.opendesign.could-not-read-workspace-automatically-enter",
                &[token],
            );
            return Err(ProviderError::with_detail(
                mapped.code,
                format!(
                    "{} {}",
                    text("error.opendesign.could-not-read-workspace-automatically-enter"),
                    mapped.detail
                ),
            ));
        }
    };
    if let Some(items) = list.get("items").and_then(Value::as_array) {
        for item in items {
            let id = item
                .get("workspaceId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if valid_id(&id) {
                return Ok(id);
            }
        }
    }
    Err(ProviderError::with_detail(
        ErrorCode::InvalidResponse,
        text("error.opendesign.no-usable-workspace-found-enter-as"),
    ))
}

/// 金额字段（字符串或数字，null 为空串）。
fn amount_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => as_text(other)
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
    }
}

fn credits(value: &Value) -> Option<f64> {
    let text = amount_text(Some(value));
    if text.is_empty() {
        return None;
    }
    text.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn usd_value(v: f64) -> String {
    if v > 0.0 && v < 0.01 {
        "<$0.01".into()
    } else {
        format!("${v:.2}")
    }
}

fn usd(v: &str) -> String {
    match v.trim().parse::<f64>() {
        Ok(n) if n.is_finite() => format!("${n:.2}"),
        _ => format!("${}", v.trim()),
    }
}

fn window_detail(
    used: f64,
    limit: f64,
    credits_per_usd: f64,
    used_text: &str,
    limit_text: &str,
) -> String {
    if credits_per_usd > 0.0 {
        format!(
            "{} / {}",
            usd_value(used / credits_per_usd),
            usd_value(limit / credits_per_usd)
        )
    } else {
        format!(
            "{} / {} credits",
            format_thousands(used_text),
            format_thousands(limit_text)
        )
    }
}

pub fn window_meta(seconds: i64) -> (String, String) {
    if seconds == 5 * 3600 {
        ("five-hour".into(), text("quota.window.5h"))
    } else if seconds == 7 * 24 * 3600 {
        ("weekly".into(), text("quota.window.weekly"))
    } else if seconds > 0 && seconds % (24 * 3600) == 0 {
        (
            format!("window-{seconds}s"),
            tr_args("quota.field.days", &[(seconds / 86400).to_string()]),
        )
    } else if seconds > 0 && seconds % 3600 == 0 {
        (
            format!("window-{seconds}s"),
            tr_args("quota.field.hours", &[(seconds / 3600).to_string()]),
        )
    } else if seconds > 0 && seconds % 60 == 0 {
        (
            format!("window-{seconds}s"),
            tr_args("quota.field.minutes", &[(seconds / 60).to_string()]),
        )
    } else {
        (
            format!("window-{seconds}s"),
            text("quota.window.quota-window"),
        )
    }
}

pub fn tier_label(tier: &str) -> String {
    match tier.trim().to_ascii_lowercase().as_str() {
        "go" => "Go".into(),
        "plus" => "Go Plus".into(),
        "pro" => "Go Pro".into(),
        "max" => "Go Max".into(),
        "free" => "Free".into(),
        _ => "OpenDesign".into(),
    }
}

fn funding_label(funding: &str) -> String {
    match funding {
        "coding_plan" => text("quota.window.design-coding-plan"),
        "wallet" => text("quota.field.wallet-balance"),
        "gateway" => text("quota.window.gateway"),
        _ => funding.to_string(),
    }
}

pub fn summary(windows: &[QuotaWindow], eligible: bool, has_plan: bool) -> String {
    if windows.is_empty() {
        if has_plan && !eligible {
            return text("error.opendesign.no-active-plan");
        }
        return text("error.opendesign.no-quota-windows");
    }
    let worst = windows
        .iter()
        .map(|w| w.used_percent)
        .fold(0.0_f64, f64::max);
    if worst >= 100.0 {
        text("quota.summary.quota-windows-exhausted")
    } else if worst >= 80.0 {
        tr_args("quota.summary.quota-low", &[format!("{worst:.0}")])
    } else {
        tr_args(
            "quota.summary.quota-sufficient-at-most",
            &[format!("{worst:.0}")],
        )
    }
}

impl Provider for OpenDesignProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let raw_key = ctx.field("API_KEY");
        let cred = parse_credential(raw_key)?;
        let base = ctx
            .endpoints
            .base("https://amr-api.open-design.ai/api/v1")
            .trim_end_matches('/')
            .to_string();
        let workspace = if cred.workspace_id.is_empty() {
            discover_workspace(&base, &cred.token)?
        } else {
            cred.workspace_id.clone()
        };
        let h = headers(&cred.token, &workspace);
        let refs = header_refs(&h);
        let secrets: [&str; 2] = [raw_key, cred.token.as_str()];
        let preflight = get_json(
            &format!("{base}/workspaces/{workspace}/billing/preflight"),
            &refs,
            &secrets,
        )
        .map_err(|e| {
            map_error(
                e,
                "error.opendesign.control-key-invalid-has-no-access",
                &secrets,
            )
        })?;
        let preflight_workspace = preflight
            .get("workspaceId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !preflight_workspace.is_empty() && preflight_workspace != workspace {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.opendesign.quota-response-workspace-does-not-match"),
            ));
        }
        let plan = preflight
            .get("codingPlan")
            .filter(|p| p.is_object())
            .cloned();
        if let Some(plan) = &plan {
            let plan_ws = plan
                .get("workspaceId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !plan_ws.is_empty() && plan_ws != workspace {
                return Err(ProviderError::with_detail(
                    ErrorCode::InvalidResponse,
                    text("error.opendesign.quota-response-workspace-does-not-match"),
                ));
            }
        }

        let mut balance = amount_text(preflight.get("balanceUsd"));
        let summary_value = get_json(&format!("{base}/billing/summary"), &refs, &secrets).ok();
        let mut credits_per_usd = 0.0;
        if let Some(summary) = &summary_value {
            let b = amount_text(summary.get("balanceUsd"));
            if !b.is_empty() {
                balance = b;
            }
            if let Some(rate) = summary.get("creditsPerUsd").and_then(credits) {
                if rate > 0.0 {
                    credits_per_usd = rate;
                }
            }
        }
        if let Ok(wallet) = get_json(
            &format!("{base}/workspaces/{workspace}/wallet/balance"),
            &refs,
            &secrets,
        ) {
            let wallet_ws = wallet
                .get("workspaceId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let b = amount_text(wallet.get("balanceUsd"));
            if (wallet_ws.is_empty() || wallet_ws == workspace) && !b.is_empty() {
                balance = b;
            }
        }

        let mut tier = String::new();
        if let Some(plan) = &plan {
            tier = plan
                .get("tier")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
        }
        if tier.is_empty() {
            if let Some(summary) = &summary_value {
                tier = summary
                    .get("membershipTier")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
            }
        }
        let mut snap = Snapshot {
            provider: "opendesign".into(),
            plan: tier_label(&tier),
            status: Status::Ok,
            updated_at: now(),
            ..Default::default()
        };
        if let Some(plan) = &plan {
            let mut windows: Vec<Value> = plan
                .get("windows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            windows.sort_by_key(|w| {
                w.get("durationSeconds")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
            });
            for w in windows {
                let (Some(used), Some(limit)) = (
                    w.get("usedCredits").and_then(credits),
                    w.get("limitCredits").and_then(credits),
                ) else {
                    continue;
                };
                if limit <= 0.0 {
                    continue;
                }
                let percent = ((used / limit * 100.0).clamp(0.0, 100.0) * 10.0).round() / 10.0;
                let seconds = w
                    .get("durationSeconds")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let (key, label) = window_meta(seconds);
                let window_status = WindowStatus::normalize(false, percent);
                if window_status == WindowStatus::Exceeded {
                    snap.status = Status::Exceeded;
                } else if window_status == WindowStatus::Warning && snap.status == Status::Ok {
                    snap.status = Status::Warning;
                }
                let used_text = amount_text(w.get("usedCredits"));
                let limit_text = amount_text(w.get("limitCredits"));
                let reset_at = w
                    .get("resetsAt")
                    .and_then(Value::as_str)
                    .and_then(parse_flex_time);
                snap.windows.push(QuotaWindow {
                    key,
                    label,
                    used_percent: percent,
                    status: window_status,
                    detail: window_detail(used, limit, credits_per_usd, &used_text, &limit_text),
                    reset_at,
                    minutes: 0,
                });
            }
        }
        if !balance.is_empty() {
            snap.balances.push(Stat {
                label: text("quota.field.wallet-balance"),
                value: usd(&balance),
                muted: false,
            });
        }
        let funding = preflight
            .get("funding")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !funding.is_empty() {
            snap.stats.push(Stat {
                label: text("quota.field.funding-source"),
                value: funding_label(funding),
                muted: false,
            });
        }
        let eligible = plan
            .as_ref()
            .and_then(|p| p.get("eligible"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        snap.summary = summary(&snap.windows, eligible, plan.is_some());
        Ok(snap)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&OPENDESIGN);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn credential_parsing_rules() {
        let c = parse_credential(" ws_1 | vela_ctrl_x ").unwrap();
        assert_eq!(c.workspace_id, "ws_1");
        assert_eq!(c.token, "vela_ctrl_x");
        let c = parse_credential("Bearer vela_ctrl_x").unwrap();
        assert_eq!(c.workspace_id, "");
        assert_eq!(c.token, "vela_ctrl_x");
        assert_eq!(
            parse_credential("").unwrap_err().code,
            ErrorCode::NotConfigured
        );
        assert_eq!(
            parse_credential("ws|  ").unwrap_err().detail,
            text("error.opendesign.control-key-cannot-be-empty")
        );
        assert_eq!(
            parse_credential("sk-amr_123").unwrap_err().detail,
            text("error.opendesign.inference-api-keys-cannot-query")
        );
        assert_eq!(
            parse_credential("bad id|tok").unwrap_err().detail,
            text("error.opendesign.invalid-workspace-id-format")
        );
    }

    #[test]
    fn window_meta_and_tier_labels() {
        assert_eq!(window_meta(18000), ("five-hour".into(), "5 小时".into()));
        assert_eq!(window_meta(604800), ("weekly".into(), "每周".into()));
        assert_eq!(window_meta(86400), ("window-86400s".into(), "1 天".into()));
        assert_eq!(window_meta(7200), ("window-7200s".into(), "2 小时".into()));
        assert_eq!(window_meta(1800), ("window-1800s".into(), "30 分钟".into()));
        assert_eq!(window_meta(-5), ("window--5s".into(), "额度窗口".into()));
        assert_eq!(tier_label("Pro"), "Go Pro");
        assert_eq!(tier_label("plus"), "Go Plus");
        assert_eq!(tier_label(""), "OpenDesign");
        assert_eq!(usd_value(0.005), "<$0.01");
        assert_eq!(usd_value(1.236), "$1.24");
        assert_eq!(format_thousands("12345"), "12,345");
        assert_eq!(
            window_detail(1000.0, 2000.0, 0.0, "1000", "2000"),
            "1,000 / 2,000 credits"
        );
        assert_eq!(window_detail(50.0, 100.0, 50.0, "", ""), "$1.00 / $2.00");
    }

    #[test]
    fn full_preflight_flow_with_credits_to_usd() {
        let server = MockServer::start(vec![
            (
                "/billing/summary",
                MockResponse::json(
                    r#"{"balanceUsd":"12.5","creditsPerUsd":"50","membershipTier":"max"}"#,
                ),
            ),
            (
                "/workspaces/ws_1/wallet/balance",
                MockResponse::json(r#"{"workspaceId":"ws_1","balanceUsd":20}"#),
            ),
            (
                "/workspaces/ws_1/billing/preflight",
                MockResponse::json(
                    r#"{
                "workspaceId":"ws_1","balanceUsd":"10","funding":"coding_plan",
                "codingPlan":{"workspaceId":"ws_1","eligible":true,"tier":"go","windows":[
                    {"policyId":"w","durationSeconds":604800,"usedCredits":"500","limitCredits":"1000","remainingCredits":"500","resetsAt":"2026-01-08T00:00:00Z"},
                    {"policyId":"w","durationSeconds":18000,"usedCredits":25,"limitCredits":50}
                ]}
            }"#,
                ),
            ),
        ]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "ws_1|vela_ctrl_x".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let snap = OPENDESIGN.query(&ctx).unwrap();
        assert_eq!(snap.plan, "Go");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(
            snap.windows[0].key, "five-hour",
            "sorted by duration ascending"
        );
        assert_eq!(snap.windows[0].used_percent, 50.0);
        assert_eq!(snap.windows[0].detail, "$0.50 / $1.00");
        assert_eq!(snap.windows[1].key, "weekly");
        assert!(snap.windows[1].reset_at.is_some());
        assert_eq!(snap.balances[0].value, "$20.00");
        assert_eq!(snap.stats[0].value, text("quota.window.design-coding-plan"));
        assert_eq!(snap.summary, "额度充足，最高已用 50%");
        assert_eq!(snap.status, Status::Ok);
        let reqs = server.requests();
        assert!(reqs
            .iter()
            .all(|r| r.header("x-vela-workspace-id") == Some("ws_1")));
    }

    #[test]
    fn workspace_mismatch_and_summary_without_windows() {
        let server = MockServer::start(vec![(
            "/workspaces/ws_1/billing/preflight",
            MockResponse::json(
                r#"{"workspaceId":"other","codingPlan":{"eligible":false,"windows":[]}}"#,
            ),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "ws_1|tok".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        assert_eq!(
            OPENDESIGN.query(&ctx).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
        assert_eq!(
            summary(&[], false, true),
            text("error.opendesign.no-active-plan")
        );
        assert_eq!(
            summary(&[], false, false),
            text("error.opendesign.no-quota-windows")
        );
        let exhausted = vec![QuotaWindow {
            used_percent: 100.0,
            ..Default::default()
        }];
        assert_eq!(
            summary(&exhausted, true, true),
            text("quota.summary.quota-windows-exhausted")
        );
        let _ = json!({});
    }
}
