//! OpenRouter 额度查询（M1-02 首个真实 provider，从 QuotaPanel `provider_openrouter.go` 移植）。
//!
//! 接口：
//! - `GET {base}/api/v1/key`（Header `Authorization: Bearer <key>`）→ `data{ label, limit?, limit_remaining?, usage, usage_daily, usage_monthly }`
//! - `GET {base}/api/v1/credits`（同上鉴权）→ `data{ total_credits, total_usage }`（失败忽略，不影响主流程）
//!
//! 语义对齐 QuotaPanel：
//! - `limit` 非空：`remaining = limit_remaining ?? (limit - usage)`；`percent = usage / limit * 100`（`limit > 0`）；
//!   窗口 key `key-limit`，detail `$usage / $limit`；balances 增加「Key 剩余额度」。
//! - `limit` 为空：`summary = quota.field.no-usage-limit`。
//! - 凭据接口成功且 `total_credits > 0`：balances 增加「可用余额」= `max(0, total_credits - total_usage)`。

use crate::quota::http::get_json;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::*;
use serde_json::Value;

/// OpenRouter 官方基地址（测试可通过 `Endpoints.base_url` 覆盖）。
const DEFAULT_BASE: &str = "https://openrouter.ai";
const PROVIDER_ID: &str = "openrouter";

pub struct OpenRouterProvider;

/// 静态实例，供 `provider::builtin()` 注册。
pub static OPENROUTER: OpenRouterProvider = OpenRouterProvider;

/// 字段规格（常量提升为 `'static` 切片；敏感字段 API_KEY 只存 Windows 凭据管理器）。
const FIELDS: &[FieldSpec] = &[FieldSpec::secret(
    "API_KEY",
    "quota.field.api-key",
    "sk-or-...",
)];

fn num(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

fn opt_num(value: &Value) -> Option<f64> {
    value.as_f64()
}

fn window_status(status: Status) -> WindowStatus {
    match status {
        Status::Ok => WindowStatus::Ok,
        Status::Warning => WindowStatus::Warning,
        Status::Exceeded => WindowStatus::Exceeded,
    }
}

fn stat(label: &str, value: String) -> Stat {
    Stat {
        label: label.to_string(),
        value,
        muted: false,
    }
}

impl Provider for OpenRouterProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: PROVIDER_ID,
            name: "OpenRouter",
            description: "quota.provider.openrouter.description",
            credential: CredentialKind::ApiKey,
            fields: FIELDS,
            key_optional: false,
            docs_url: "https://openrouter.ai/docs/api-reference/limits",
        }
    }

    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let key = ctx.field("API_KEY");
        if key.is_empty() {
            return Err(ProviderError::new(ErrorCode::NotConfigured));
        }
        let base = ctx.endpoints.base(DEFAULT_BASE);
        let authorization = format!("Bearer {key}");
        let headers = [("Authorization", authorization.as_str())];
        let secrets = [key];

        let key_response = get_json(&format!("{base}/api/v1/key"), &headers, &secrets)?;
        let data = &key_response["data"];
        if !data.is_object() {
            return Err(ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                "缺少 data 对象",
            ));
        }

        let usage = num(&data["usage"]);
        let label = data["label"].as_str().unwrap_or_default().to_string();
        let mut snapshot = Snapshot {
            account_id: ctx.account.id.clone(),
            provider: PROVIDER_ID.to_string(),
            account_name: label,
            plan: "quota.plan.api-key-usage".to_string(),
            status: Status::Ok,
            stats: vec![
                stat("quota.field.total-usage", format!("${usage:.2}")),
                stat(
                    "quota.field.today",
                    format!("${:.2}", num(&data["usage_daily"])),
                ),
                stat(
                    "quota.field.month",
                    format!("${:.2}", num(&data["usage_monthly"])),
                ),
            ],
            quota_source: PROVIDER_ID.to_string(),
            updated_at: chrono::Utc::now().timestamp(),
            ..Default::default()
        };

        match opt_num(&data["limit"]) {
            Some(limit) => {
                let remaining = opt_num(&data["limit_remaining"]).unwrap_or(limit - usage);
                let percent = if limit > 0.0 {
                    usage / limit * 100.0
                } else {
                    0.0
                };
                let status = Status::normalize(percent);
                snapshot.status = status;
                snapshot.windows.push(QuotaWindow {
                    key: "key-limit".to_string(),
                    label: "quota.window.key-limit".to_string(),
                    used_percent: percent,
                    status: window_status(status),
                    detail: format!("${usage:.2} / ${limit:.2}"),
                    reset_at: None,
                    minutes: 0,
                });
                snapshot.balances.push(stat(
                    "quota.field.key-remaining",
                    format!("${remaining:.2}"),
                ));
            }
            None => {
                snapshot.summary = "quota.field.no-usage-limit".to_string();
            }
        }

        // 额度（credits）接口失败不影响主流程。
        if let Ok(credits) = get_json(&format!("{base}/api/v1/credits"), &headers, &secrets) {
            let total = num(&credits["data"]["total_credits"]);
            let used = num(&credits["data"]["total_usage"]);
            if total > 0.0 {
                let available = (total - used).max(0.0);
                snapshot.balances.push(stat(
                    "quota.field.available-balance",
                    format!("${available:.2}"),
                ));
            }
        }

        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};

    struct Fixture {
        _server: MockServer,
        account: Account,
        fields: Fields,
        endpoints: Endpoints,
    }

    /// 搭一个指向本地 Mock 的查询环境。
    fn fixture(routes: Vec<(&str, MockResponse)>, api_key: &str) -> Fixture {
        let server = MockServer::start(routes);
        let account = Account {
            id: "acc-openrouter-1".to_string(),
            name: "主账号".to_string(),
            provider: PROVIDER_ID.to_string(),
            revision: "rev1".to_string(),
            ..Default::default()
        };
        let mut fields = Fields::new();
        if !api_key.is_empty() {
            fields.insert("API_KEY".to_string(), api_key.to_string());
        }
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        Fixture {
            _server: server,
            account,
            fields,
            endpoints,
        }
    }

    fn run(fixture: &Fixture) -> Result<Snapshot, ProviderError> {
        let ctx = QueryContext::simple(&fixture.account, &fixture.fields, &fixture.endpoints);
        OPENROUTER.query(&ctx)
    }

    #[test]
    fn parses_key_limit_and_credits_and_sends_bearer_header() {
        let fx = fixture(
            vec![
                (
                    "/api/v1/key",
                    MockResponse::json(
                        r#"{"data":{"label":"team-a","limit":10,"limit_remaining":7.5,"usage":2.5,"usage_daily":0.5,"usage_monthly":2.5}}"#,
                    ),
                ),
                (
                    "/api/v1/credits",
                    MockResponse::json(r#"{"data":{"total_credits":20,"total_usage":2.5}}"#),
                ),
            ],
            "sk-or-test-key",
        );
        let snap = run(&fx).expect("snapshot");
        assert_eq!(snap.account_id, "acc-openrouter-1");
        assert_eq!(snap.provider, "openrouter");
        assert_eq!(snap.account_name, "team-a");
        assert_eq!(snap.plan, "quota.plan.api-key-usage");
        assert_eq!(snap.status, Status::Ok);

        assert_eq!(snap.windows.len(), 1);
        let w = &snap.windows[0];
        assert_eq!(w.key, "key-limit");
        assert_eq!(w.label, "quota.window.key-limit");
        assert!((w.used_percent - 25.0).abs() < 1e-9);
        assert_eq!(w.status, WindowStatus::Ok);
        assert_eq!(w.detail, "$2.50 / $10.00");
        assert_eq!(w.reset_at, None);
        assert_eq!(w.minutes, 0);

        let labels: Vec<&str> = snap.stats.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "quota.field.total-usage",
                "quota.field.today",
                "quota.field.month"
            ]
        );
        assert_eq!(snap.stats[0].value, "$2.50");
        assert_eq!(snap.stats[1].value, "$0.50");
        assert_eq!(snap.stats[2].value, "$2.50");

        let balances: Vec<(&str, &str)> = snap
            .balances
            .iter()
            .map(|s| (s.label.as_str(), s.value.as_str()))
            .collect();
        assert_eq!(
            balances,
            [
                ("quota.field.key-remaining", "$7.50"),
                ("quota.field.available-balance", "$17.50")
            ]
        );

        // 请求记录：两次 GET，均带 Bearer 头。
        let requests = fx._server.requests();
        assert_eq!(requests.len(), 2);
        for req in &requests {
            assert_eq!(req.method, "GET");
            assert_eq!(req.header("authorization"), Some("Bearer sk-or-test-key"));
        }
        let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["/api/v1/key", "/api/v1/credits"]);
    }

    #[test]
    fn no_limit_uses_summary_and_ignores_credits_failure() {
        let fx = fixture(
            vec![
                (
                    "/api/v1/key",
                    MockResponse::json(
                        r#"{"data":{"label":"x","limit":null,"usage":1.234,"usage_daily":0.005,"usage_monthly":3}}"#,
                    ),
                ),
                (
                    "/api/v1/credits",
                    MockResponse::with_status(500, r#"{"error":"boom"}"#),
                ),
            ],
            "sk-or-test",
        );
        let snap = run(&fx).expect("snapshot");
        assert!(snap.windows.is_empty());
        assert!(
            snap.balances.is_empty(),
            "credits failure must not add balances"
        );
        assert_eq!(snap.summary, "quota.field.no-usage-limit");
        assert_eq!(snap.status, Status::Ok);
        assert_eq!(snap.stats[0].value, "$1.23");
        assert_eq!(snap.stats[1].value, "$0.01");
        assert_eq!(snap.stats[2].value, "$3.00");
        // 没有 limit 时不产生「Key 剩余额度」。
        assert!(!snap
            .balances
            .iter()
            .any(|b| b.label == "quota.field.key-remaining"));
    }

    #[test]
    fn limit_remaining_falls_back_to_limit_minus_usage() {
        let fx = fixture(
            vec![
                (
                    "/api/v1/key",
                    MockResponse::json(
                        r#"{"data":{"label":"y","limit":20,"limit_remaining":null,"usage":4,"usage_daily":0,"usage_monthly":4}}"#,
                    ),
                ),
                (
                    "/api/v1/credits",
                    MockResponse::json(r#"{"data":{"total_credits":0,"total_usage":0}}"#),
                ),
            ],
            "sk-or-test",
        );
        let snap = run(&fx).expect("snapshot");
        assert_eq!(snap.balances.len(), 1, "total_credits=0 adds no balance");
        assert_eq!(snap.balances[0].label, "quota.field.key-remaining");
        assert_eq!(snap.balances[0].value, "$16.00");
        assert!((snap.windows[0].used_percent - 20.0).abs() < 1e-9);
    }

    #[test]
    fn thresholds_map_to_warning_and_exceeded() {
        let cases = [
            (40.0, Status::Ok, WindowStatus::Ok),
            (85.0, Status::Warning, WindowStatus::Warning),
            (100.0, Status::Exceeded, WindowStatus::Exceeded),
            (130.0, Status::Exceeded, WindowStatus::Exceeded),
        ];
        for (usage, expected_status, expected_window) in cases {
            let fx = fixture(
                vec![
                    (
                        "/api/v1/key",
                        MockResponse::json(&format!(
                            r#"{{"data":{{"label":"z","limit":100,"limit_remaining":{},"usage":{usage},"usage_daily":0,"usage_monthly":{usage}}}}}"#,
                            100.0 - usage
                        )),
                    ),
                    (
                        "/api/v1/credits",
                        MockResponse::json(r#"{"data":{"total_credits":0,"total_usage":0}}"#),
                    ),
                ],
                "sk-or-test",
            );
            let snap = run(&fx).expect("snapshot");
            assert_eq!(snap.status, expected_status, "usage {usage}");
            assert_eq!(snap.windows[0].status, expected_window, "usage {usage}");
        }
    }

    #[test]
    fn missing_key_is_not_configured_without_any_request() {
        let fx = fixture(vec![], "");
        let err = run(&fx).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotConfigured);
        assert!(fx._server.requests().is_empty());
        let ctx = QueryContext::simple(&fx.account, &fx.fields, &fx.endpoints);
        assert_eq!(OPENROUTER.info().fields[0].name, "API_KEY");
        assert!(ctx.require(&OPENROUTER.info()).is_err());
    }

    #[test]
    fn upstream_errors_map_codes_and_redact_key() {
        let cases = [
            (401, ErrorCode::AuthExpired),
            (403, ErrorCode::PermissionDenied),
            (429, ErrorCode::RateLimited),
            (502, ErrorCode::ServerError),
            (400, ErrorCode::HttpError),
        ];
        for (status, expected) in cases {
            let fx = fixture(
                vec![(
                    "/api/v1/key",
                    MockResponse::with_status(
                        status,
                        r#"{"error":{"message":"invalid credential sk-or-leak-999"}}"#,
                    ),
                )],
                "sk-or-leak-999",
            );
            let err = run(&fx).unwrap_err();
            assert_eq!(err.code, expected, "status {status}");
            assert!(
                !err.detail.contains("sk-or-leak-999"),
                "key leaked in detail: {}",
                err.detail
            );
            assert!(err.detail.contains("HTTP"), "detail = {}", err.detail);
        }
    }

    #[test]
    fn invalid_payload_is_invalid_response() {
        let cases = [r#"{"data":null}"#, r#"{}"#, r#"{"data":[]}"#];
        for body in cases {
            let fx = fixture(
                vec![("/api/v1/key", MockResponse::json(body))],
                "sk-or-test",
            );
            let err = run(&fx).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidResponse, "body {body}");
        }
        // 非 JSON 响应
        let fx = fixture(
            vec![("/api/v1/key", MockResponse::with_status(200, "not json"))],
            "sk-or-test",
        );
        assert_eq!(run(&fx).unwrap_err().code, ErrorCode::InvalidResponse);
    }

    #[test]
    fn provider_info_declares_secret_api_key_field() {
        let info = OPENROUTER.info();
        assert_eq!(info.id, "openrouter");
        assert_eq!(info.credential, CredentialKind::ApiKey);
        assert!(!info.key_optional);
        assert_eq!(info.secret_fields().count(), 1);
        assert_eq!(info.public_fields().count(), 0);
        let field = info.field("API_KEY").unwrap();
        assert!(field.secret && field.required && !field.multiline);
        assert_eq!(info.field("MISSING"), None);
    }
}
