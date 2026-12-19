//! Command Goat（Command Code）额度（移植自 QuotaPanel `provider_commandcode.go`）。

use crate::quota::http::get_json;
use crate::quota::i18n::{text, text_args, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, FieldSpec, ProviderError, QuotaWindow, Snapshot, Stat, Status, WindowStatus,
};
use crate::quota::util::{clamp_percent, fmt_flex_time, now, parse_flex_time};
use serde_json::Value;

static COMMANDCODE: CommandCodeProvider = CommandCodeProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "commandcode",
    name: "Command Goat",
    description: "provider.commandcode.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret("API_KEY", "API Key", "user_...")],
    key_optional: false,
    docs_url: "https://commandcode.ai/docs/resources/usage-limits",
};

pub struct CommandCodeProvider;

/// 套餐 ID → (展示名, 月度额度)。
pub fn lookup_plan(plan_id: &str) -> Option<(&'static str, f64, String)> {
    if plan_id.is_empty() {
        return None;
    }
    let normalized = plan_id.to_ascii_lowercase().replace('_', "-");
    let known = match normalized.as_str() {
        "individual-go" => Some(("Go", 10.0)),
        "individual-goat" => Some(("GOAT", 70.0)),
        "individual-pro-v1" | "individual-pro" => Some(("Pro", 80.0)),
        "individual-provider" => Some(("Provider", 0.0)),
        "individual-max-10x" => Some(("Max 10x", 150.0)),
        "individual-max-20x" => Some(("Max 20x", 300.0)),
        "individual-max" => Some(("Max", 150.0)),
        "individual-ultra" => Some(("Ultra", 300.0)),
        "teams-pro" => Some(("Teams Pro", 40.0)),
        "teams-enterprise" => Some(("Enterprise", 0.0)),
        _ => None,
    };
    match known {
        Some((name, monthly)) => Some((name, monthly, name.to_string())),
        None => Some(("", 0.0, plan_id.to_string())),
    }
}

impl Provider for CommandCodeProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let base = ctx
            .endpoints
            .base("https://api.commandcode.ai")
            .trim_end_matches('/')
            .to_string();
        let auth = format!("Bearer {key}");
        let headers = [
            ("Authorization", auth.as_str()),
            ("x-api-key", key),
            ("User-Agent", "QuotaPanel-Quota/1.0"),
        ];
        let whoami = get_json(&format!("{base}/alpha/whoami?limits=1"), &headers, &[key])
            .map_err(|e| wrap(e, "error.commandcode.failed-to-get-account-information"))?;
        let org_id = whoami
            .get("org")
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let org_query = if org_id.is_empty() {
            String::new()
        } else {
            format!("?orgId={org_id}")
        };
        let credits = get_json(
            &format!("{base}/alpha/billing/credits{org_query}"),
            &headers,
            &[key],
        )
        .map_err(|e| wrap(e, "error.commandcode.failed-to-get-quota-information"))?;
        let subs = get_json(
            &format!("{base}/alpha/billing/subscriptions{org_query}"),
            &headers,
            &[key],
        )
        .map_err(|e| wrap(e, "error.commandcode.failed-to-get-plan-information"))?;
        let period_start = subs
            .get("data")
            .and_then(|d| d.get("currentPeriodStart"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut query = Vec::new();
        if !org_id.is_empty() {
            query.push(format!("orgId={org_id}"));
        }
        if !period_start.is_empty() {
            query.push(format!("since={period_start}"));
        }
        let summary_url = if query.is_empty() {
            format!("{base}/alpha/usage/summary")
        } else {
            format!("{base}/alpha/usage/summary?{}", query.join("&"))
        };
        let summary = get_json(&summary_url, &headers, &[key])
            .map_err(|e| wrap(e, "error.commandcode.failed-to-get-usage-summary"))?;
        parse_commandcode(&whoami, &credits, &subs, &summary)
    }
}

/// 包装错误：保留错误码，说明取供应商专属文案。
fn wrap(error: ProviderError, key: &str) -> ProviderError {
    ProviderError::with_detail(error.code, text(key))
}

pub fn parse_commandcode(
    whoami: &Value,
    credits: &Value,
    subs: &Value,
    summary: &Value,
) -> Result<Snapshot, ProviderError> {
    let mut snap = Snapshot {
        provider: "commandcode".into(),
        updated_at: now(),
        ..Default::default()
    };
    if let Some(user) = whoami.get("user").filter(|u| !u.is_null()) {
        let user_name = user
            .get("userName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let name = user
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let email = user
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let mut account_name = if user_name.is_empty() {
            name
        } else {
            user_name
        }
        .to_string();
        if !email.is_empty() {
            account_name = format!("{account_name} <{email}>");
        }
        snap.account_name = account_name;
    }
    if let Some(org) = whoami.get("org").filter(|o| !o.is_null()) {
        let login = org
            .get("login")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let name = org
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let org_name = if login.is_empty() { name } else { login };
        snap.account_name = text_args("quota.summary.organization", &[org_name.to_string()]);
    }

    let c_obj = credits.get("credits").cloned().unwrap_or(Value::Null);
    let c = |key: &str| c_obj.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let monthly_credits = c("monthlyCredits");
    let purchased = c("purchasedCredits");
    let free = c("freeCredits");
    let sub_data = subs.get("data").filter(|d| !d.is_null());
    let mut plan_id = c_obj
        .get("planId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut period_end = String::new();
    if let Some(data) = sub_data {
        let sub_plan = data
            .get("planId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !sub_plan.is_empty() {
            plan_id = sub_plan.to_string();
        }
        let start = data
            .get("currentPeriodStart")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let end = data
            .get("currentPeriodEnd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !start.is_empty() && !end.is_empty() {
            snap.summary = text_args(
                "quota.summary.billing-period",
                &[fmt_flex_time(start), fmt_flex_time(end)],
            );
        }
        period_end = end.to_string();
    }
    let plan = lookup_plan(&plan_id);
    let (plan_name, plan_monthly) = match &plan {
        Some((_, monthly, display)) => (display.clone(), *monthly),
        None => (String::new(), 0.0),
    };
    if let Some((_, _, display)) = &plan {
        snap.plan = display.clone();
    }

    let window_limits = credits.get("windowLimits").cloned().unwrap_or(Value::Null);
    for (key, label_key, field) in [
        ("rolling", "quota.window.rolling-5h", "fiveHour"),
        ("weekly", "quota.window.weekly", "weekly"),
    ] {
        let Some(win) = window_limits.get(field).filter(|w| !w.is_null()) else {
            continue;
        };
        let used = win.get("used").and_then(Value::as_f64).unwrap_or(0.0);
        let cap = win.get("cap").and_then(Value::as_f64).unwrap_or(0.0);
        let exceeded = win
            .get("exceeded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let percent = if cap > 0.0 {
            clamp_percent(used / cap * 100.0)
        } else {
            0.0
        };
        let status = if exceeded {
            WindowStatus::Exceeded
        } else {
            WindowStatus::normalize(false, percent)
        };
        let reset_ms = win.get("resetAt").and_then(Value::as_i64).unwrap_or(0);
        snap.windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status,
            detail: format!("${used:.2} / ${cap:.2}"),
            reset_at: (reset_ms > 0).then(|| reset_ms / 1000),
            minutes: 0,
        });
    }

    let available = monthly_credits + purchased + free;
    let has_monthly_allowance = plan_monthly > 0.0
        || (monthly_credits > 0.0 && plan_name != "Provider" && plan_name != "Enterprise");
    let total_monthly_credits = summary.get("totalMonthlyCredits").and_then(Value::as_f64);
    let period_basis = summary
        .get("periodBasis")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if has_monthly_allowance && total_monthly_credits.is_some() && period_basis == "billing-period"
    {
        let used = total_monthly_credits.unwrap_or(0.0);
        let monthly_total = used + monthly_credits;
        if monthly_total > 0.0 {
            let percent = clamp_percent(used / monthly_total * 100.0);
            let reset_at = if period_end.is_empty() {
                None
            } else {
                parse_flex_time(&period_end)
            };
            snap.windows.push(QuotaWindow {
                key: "monthly".into(),
                label: text("quota.window.monthly"),
                used_percent: percent,
                status: WindowStatus::normalize(false, percent),
                detail: format!("${used:.2} / ${monthly_total:.2}"),
                reset_at,
                minutes: 0,
            });
        }
        snap.balances.push(Stat {
            label: text("quota.field.current-monthly-allowance"),
            value: tr_args(
                "quota.summary.remaining-total-used",
                &[
                    format!("{monthly_credits:.2}"),
                    format!("{monthly_total:.2}"),
                    format!("{used:.2}"),
                ],
            ),
            muted: false,
        });
    } else if has_monthly_allowance {
        snap.balances.push(Stat {
            label: text("quota.field.monthly-allowance"),
            value: format!("${monthly_credits:.2}"),
            muted: false,
        });
    }
    snap.balances.push(Stat {
        label: text("quota.field.extra-credits"),
        value: format!("${purchased:.2}"),
        muted: true,
    });
    snap.balances.push(Stat {
        label: text("quota.field.granted-credits"),
        value: format!("${free:.2}"),
        muted: true,
    });
    snap.balances.push(Stat {
        label: text("quota.field.total-available"),
        value: format!("${available:.2}"),
        muted: false,
    });

    let num_i = |key: &str| summary.get(key).and_then(Value::as_i64).unwrap_or(0);
    let num_f = |key: &str| summary.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    snap.stats.push(Stat {
        label: text("quota.field.requests"),
        value: tr_args(
            "quota.summary.succeeded-failed",
            &[
                num_i("totalCount").to_string(),
                num_i("completedCount").to_string(),
                num_i("failedCount").to_string(),
            ],
        ),
        muted: false,
    });
    snap.stats.push(Stat {
        label: text("quota.field.success-rate"),
        value: format!("{:.0}%", num_f("successRate")),
        muted: false,
    });
    snap.stats.push(Stat {
        label: text("quota.field.spend"),
        value: format!("${:.4}", num_f("totalCost")),
        muted: false,
    });
    snap.stats.push(Stat {
        label: "Token".into(),
        value: tr_args(
            "quota.summary.input-output-total",
            &[
                num_i("totalTokensIn").to_string(),
                num_i("totalTokensOut").to_string(),
                num_i("totalTokens").to_string(),
            ],
        ),
        muted: false,
    });

    snap.summary = if snap.summary.is_empty() {
        tr_args(
            "quota.summary.total-available-value",
            &[format!("{available:.2}")],
        )
    } else {
        tr_args(
            "quota.summary.total-available",
            &[snap.summary.clone(), format!("{available:.2}")],
        )
    };
    let mut status = Status::Ok;
    for window in &snap.windows {
        if window.status == WindowStatus::Exceeded {
            status = Status::Exceeded;
        } else if window.status == WindowStatus::Warning && status == Status::Ok {
            status = Status::Warning;
        }
    }
    if available <= 0.0 && plan_monthly > 0.0 {
        status = Status::Exceeded;
    }
    snap.status = status;
    Ok(snap)
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&COMMANDCODE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_lookup_table() {
        assert_eq!(
            lookup_plan("individual_goat").map(|p| p.2),
            Some("GOAT".into())
        );
        assert_eq!(
            lookup_plan("individual-unknown").map(|p| (p.0, p.1)),
            Some(("", 0.0))
        );
        assert!(lookup_plan("").is_none());
    }

    #[test]
    fn parses_windows_balances_stats_and_org_account() {
        let whoami = json!({"user": {"userName": "neo", "email": "neo@example.com"}, "org": {"id": "org_1", "login": "Matrix"}});
        let credits = json!({
            "credits": {"monthlyCredits": 50, "purchasedCredits": 10, "freeCredits": 5, "planId": "individual_pro"},
            "windowLimits": {
                "fiveHour": {"used": 4, "cap": 20, "exceeded": false, "resetAt": 1767225600000u64},
                "weekly": {"used": 30, "cap": 30, "exceeded": true, "resetAt": 1767312000000u64}
            }
        });
        let subs = json!({"data": {"status": "active", "planId": "individual_pro", "currentPeriodStart": "2026-01-01T00:00:00Z", "currentPeriodEnd": "2026-02-01T00:00:00Z"}});
        let summary = json!({"totalCount": 10, "completedCount": 9, "failedCount": 1, "totalCost": 1.2345, "successRate": 90, "totalTokensIn": 100, "totalTokensOut": 50, "totalTokens": 150, "totalMonthlyCredits": 12.5, "periodBasis": "billing-period"});
        let snap = parse_commandcode(&whoami, &credits, &subs, &summary).unwrap();
        assert_eq!(snap.account_name, "Matrix（组织）");
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows.len(), 3);
        assert_eq!(snap.windows[0].used_percent, 20.0);
        assert_eq!(snap.windows[0].detail, "$4.00 / $20.00");
        assert_eq!(snap.windows[1].status, WindowStatus::Exceeded);
        assert_eq!(snap.windows[2].key, "monthly");
        assert!(
            (snap.windows[2].used_percent - 20.0).abs() < 1e-9,
            "12.5 / 62.5 = 20%"
        );
        assert_eq!(
            snap.balances
                .iter()
                .find(|b| b.label == "可用合计")
                .unwrap()
                .value,
            "$65.00"
        );
        assert_eq!(snap.stats[0].value, "10（成功 9 / 失败 1）");
        assert_eq!(snap.stats[1].value, "90%");
        assert_eq!(snap.stats[2].value, "$1.2345");
        assert!(
            snap.summary.contains("可用合计 $65.00"),
            "summary = {}",
            snap.summary
        );
        assert_eq!(snap.status, Status::Exceeded);

        // 无组织、Provider 套餐（无月度额度）：不出现 monthly 窗口，余额 <= 0 不标 exceeded。
        let whoami2 = json!({"user": {"name": "Trinity"}});
        let credits2 = json!({"credits": {"monthlyCredits": 0, "purchasedCredits": 0, "freeCredits": 0, "planId": "individual-provider"}});
        let subs2 = json!({});
        let summary2 = json!({"totalCount": 0, "completedCount": 0, "failedCount": 0, "successRate": 0, "totalCost": 0});
        let snap2 = parse_commandcode(&whoami2, &credits2, &subs2, &summary2).unwrap();
        assert_eq!(snap2.account_name, "Trinity");
        assert_eq!(snap2.plan, "Provider");
        assert!(snap2.windows.is_empty());
        assert_eq!(snap2.summary, "可用合计 $0.00");
        assert_eq!(snap2.status, Status::Ok);
    }
}
