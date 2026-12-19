//! 阿里云 Coding Plan 额度（移植自 QuotaPanel `provider_alibaba_coding.go`）：国际站优先，可重试时回退国内站。

use crate::quota::http::{expect_json, post_json_raw};
use crate::quota::i18n::{text, tr_args};
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::types::{
    CredentialKind, ErrorCode, FieldSpec, ProviderError, QuotaWindow, Snapshot, Status,
    WindowStatus,
};
use crate::quota::util::{as_text, field, now, parse_flex_time, percent_from_used, truncate};
use serde_json::{json, Value};

static ALIBABA: AlibabaCodingProvider = AlibabaCodingProvider;

pub const INFO: ProviderInfo = ProviderInfo {
    id: "alibaba-coding",
    name: "provider.alibaba-coding.name",
    description: "provider.alibaba-coding.description",
    credential: CredentialKind::ApiKey,
    fields: &[FieldSpec::secret(
        "API_KEY",
        "API Key",
        "provider.alibaba-coding.keyHint",
    )],
    key_optional: false,
    docs_url: "https://bailian.console.aliyun.com",
};

pub struct AlibabaCodingProvider;

const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";

#[derive(Clone)]
pub struct Region {
    pub base: String,
    pub region_id: &'static str,
    pub commodity: &'static str,
    pub referer: String,
}

pub fn regions(intl_base: &str, cn_base: &str) -> (Region, Region) {
    let intl_base = if intl_base.trim().is_empty() {
        "https://modelstudio.console.alibabacloud.com"
    } else {
        intl_base.trim().trim_end_matches('/')
    };
    let cn_base = if cn_base.trim().is_empty() {
        "https://bailian.console.aliyun.com"
    } else {
        cn_base.trim().trim_end_matches('/')
    };
    let intl = Region {
        base: intl_base.to_string(),
        region_id: "ap-southeast-1",
        commodity: "sfm_codingplan_public_intl",
        referer: format!("{intl_base}/ap-southeast-1/?tab=coding-plan"),
    };
    let cn = Region {
        base: cn_base.to_string(),
        region_id: "cn-beijing",
        commodity: "sfm_codingplan_public_cn",
        referer: format!("{cn_base}/cn-beijing/?tab=model"),
    };
    (intl, cn)
}

fn quota_url(region: &Region) -> String {
    format!(
        "{}/data/api.json?action=zeldaEasy.broadscope-bailian.codingPlan.queryCodingPlanInstanceInfoV2&product=broadscope-bailian&api=queryCodingPlanInstanceInfoV2&currentRegionId={}",
        region.base, region.region_id
    )
}

#[derive(Debug)]
struct Failure {
    error: ProviderError,
    retryable: bool,
}

fn fail(detail: String, retryable: bool) -> Failure {
    Failure {
        error: ProviderError::with_detail(ErrorCode::ApiError, detail),
        retryable,
    }
}

fn business_failure(container: &Value, code: i64) -> Failure {
    let mut message = field(
        container,
        &["statusMessage", "status_msg", "message", "msg"],
    )
    .and_then(as_text)
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
    let lower = message.to_lowercase();
    if code == 401 || code == 403 || lower.contains("api key") || lower.contains("unauthorized") {
        return fail(text("error.alibaba-coding.key-invalid-region"), false);
    }
    if lower.contains("needlogin")
        || lower.contains("log in")
        || lower.contains("login")
        || lower.contains("console session")
    {
        return fail(text("error.alibaba-coding.use-console-cookie"), false);
    }
    if lower.contains("not found")
        || lower.contains("no such")
        || lower.contains("region")
        || lower.contains("commodity")
    {
        if message.is_empty() {
            message = tr_args("error.alibaba-coding.business-code", &[code.to_string()]);
        }
        return fail(
            format!(
                "{}{}",
                text("error.alibaba-coding.no-subscription-region-prefix"),
                truncate(&message, 160)
            ),
            true,
        );
    }
    if message.is_empty() {
        message = tr_args("error.alibaba-coding.business-code", &[code.to_string()]);
    }
    fail(
        format!(
            "{}{}",
            text("error.alibaba-coding.query-failed-prefix"),
            truncate(&message, 160)
        ),
        false,
    )
}

fn business_error(payload: &Value) -> Option<Failure> {
    let mut containers = vec![payload.clone()];
    for key in ["data", "successResponse", "success_response"] {
        if let Some(nested) = payload.get(key).filter(|v| v.is_object()) {
            containers.push(nested.clone());
        }
    }
    for container in &containers {
        if let Some(code) =
            field(container, &["statusCode", "status_code"]).and_then(|v| as_text(v))
        {
            if let Ok(code) = code.trim().parse::<f64>() {
                let code = code as i64;
                if code != 0 && code != 200 {
                    return Some(business_failure(container, code));
                }
            }
        }
        let raw = field(container, &["code", "status"])
            .and_then(as_text)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !raw.is_empty() {
            let lower = raw.to_lowercase();
            if lower.contains("needlogin") || lower == "console_need_login" {
                return Some(fail(text("error.alibaba-coding.use-console-cookie"), false));
            }
            if let Ok(numeric) = raw.parse::<i64>() {
                if numeric != 0 && numeric != 200 {
                    return Some(business_failure(container, numeric));
                }
            }
        }
    }
    None
}

fn find_array(value: &Value, keys: &[&str]) -> Option<Vec<Value>> {
    let object = value.as_object()?;
    if let Some(found) = field(value, keys) {
        if let Some(list) = found.as_array() {
            return Some(list.clone());
        }
    }
    for child in object.values() {
        if let Some(nested) = find_array(child, keys) {
            return Some(nested);
        }
    }
    None
}

fn has_quota_keys(object: &Value) -> bool {
    let Some(map) = object.as_object() else {
        return false;
    };
    [
        "per5HourUsedQuota",
        "per5HourTotalQuota",
        "perWeekUsedQuota",
        "perWeekTotalQuota",
        "perBillMonthUsedQuota",
        "perBillMonthTotalQuota",
    ]
    .iter()
    .any(|k| map.contains_key(*k))
}

fn find_object_with_quota(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if has_quota_keys(value) {
                return Some(value.clone());
            }
            for child in map.values() {
                if let Some(found) = find_object_with_quota(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_object_with_quota),
        _ => None,
    }
}

fn to_bool(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => Some(n.as_f64().map(|v| v != 0.0).unwrap_or(false)),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "active" | "valid" => Some(true),
            "false" | "0" | "no" | "inactive" | "invalid" | "expired" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn active_score(instance: &Value, now_secs: i64) -> i32 {
    let status = field(instance, &["status", "instanceStatus"])
        .and_then(as_text)
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    match status.as_str() {
        "VALID" | "ACTIVE" => return 3,
        "EXPIRED" | "INVALID" | "INACTIVE" | "DISABLED" | "TERMINATED" | "STOPPED" => return -1,
        _ => {}
    }
    if let Some(active) = to_bool(field(instance, &["isActive", "active"])) {
        return if active { 3 } else { -1 };
    }
    let raw = field(
        instance,
        &["endTime", "periodEndTime", "expireTime", "expirationTime"],
    )
    .and_then(as_text)
    .unwrap_or_default();
    if let Some(expiry) = parse_flex_time(&raw) {
        if expiry > now_secs {
            return 1;
        }
    }
    0
}

fn pick_instance(instances: &[Value], now_secs: i64) -> Option<Value> {
    let first = instances.first()?;
    let mut best = first;
    let mut best_score = -2;
    for instance in instances {
        let score = active_score(instance, now_secs);
        if score > best_score {
            best = instance;
            best_score = score;
        }
    }
    if best_score > 0 {
        Some(best.clone())
    } else {
        Some(first.clone())
    }
}

fn find_quota_info(instance: Option<&Value>, root: &Value) -> Option<Value> {
    if let Some(instance) = instance {
        for key in ["codingPlanQuotaInfo", "coding_plan_quota_info"] {
            if let Some(q) = instance.get(key).filter(|v| v.is_object()) {
                return Some(q.clone());
            }
        }
        if has_quota_keys(instance) {
            return Some(instance.clone());
        }
    }
    for key in ["codingPlanQuotaInfo", "coding_plan_quota_info"] {
        if let Some(q) = root.get(key).filter(|v| v.is_object()) {
            return Some(q.clone());
        }
    }
    if has_quota_keys(root) {
        return Some(root.clone());
    }
    find_object_with_quota(root)
}

fn plan_name(value: &Value) -> String {
    for key in [
        "planName",
        "plan_name",
        "instanceName",
        "instance_name",
        "packageName",
        "package_name",
    ] {
        if let Some(text) = value.get(key).and_then(as_text) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Some(map) = value.as_object() {
        for child in map.values() {
            if child.is_object() {
                let found = plan_name(child);
                if !found.is_empty() {
                    return found;
                }
            }
        }
    }
    String::new()
}

fn numeric(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s
            .trim()
            .replace(',', "")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite()),
        _ => None,
    }
}

pub fn windows_from_quota(quota: &Value) -> Vec<QuotaWindow> {
    let specs: [(&str, &str, &[&str], &[&str], &[&str]); 3] = [
        (
            "five-hour",
            "quota.window.5h",
            &["per5HourUsedQuota", "perFiveHourUsedQuota"],
            &["per5HourTotalQuota", "perFiveHourTotalQuota"],
            &[
                "per5HourQuotaNextRefreshTime",
                "perFiveHourQuotaNextRefreshTime",
            ],
        ),
        (
            "weekly",
            "quota.window.weekly",
            &["perWeekUsedQuota"],
            &["perWeekTotalQuota"],
            &["perWeekQuotaNextRefreshTime"],
        ),
        (
            "monthly",
            "quota.window.monthly",
            &["perBillMonthUsedQuota", "perMonthUsedQuota"],
            &["perBillMonthTotalQuota", "perMonthTotalQuota"],
            &[
                "perBillMonthQuotaNextRefreshTime",
                "perMonthQuotaNextRefreshTime",
            ],
        ),
    ];
    let mut windows = Vec::new();
    for (key, label_key, used_keys, total_keys, reset_keys) in specs {
        let used = numeric(field(quota, used_keys));
        let total = numeric(field(quota, total_keys));
        let (Some(used), Some(total)) = (used, total) else {
            continue;
        };
        if total <= 0.0 {
            continue;
        }
        let percent = percent_from_used(used, total);
        let reset_raw = field(quota, reset_keys)
            .and_then(as_text)
            .unwrap_or_default();
        windows.push(QuotaWindow {
            key: key.into(),
            label: text(label_key),
            used_percent: percent,
            status: WindowStatus::normalize(false, percent),
            detail: format!("{used:.0} / {total:.0}"),
            reset_at: parse_flex_time(&reset_raw),
            minutes: 0,
        });
    }
    windows
}

fn parse_payload(payload: &Value, now_secs: i64) -> Result<Snapshot, Failure> {
    if let Some(failure) = business_error(payload) {
        return Err(failure);
    }
    let instances: Vec<Value> = find_array(
        payload,
        &["codingPlanInstanceInfos", "coding_plan_instance_infos"],
    )
    .map(|list| list.into_iter().filter(|v| v.is_object()).collect())
    .unwrap_or_default();
    let instance = pick_instance(&instances, now_secs);
    let Some(quota) = find_quota_info(instance.as_ref(), payload) else {
        return Err(Failure {
            error: ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.alibaba-coding.no-quota-data"),
            ),
            retryable: false,
        });
    };
    let mut plan = instance.as_ref().map(plan_name).unwrap_or_default();
    if plan.is_empty() {
        plan = plan_name(payload);
    }
    if plan.is_empty() {
        plan = "Coding Plan".into();
    }
    let windows = windows_from_quota(&quota);
    if windows.is_empty() {
        return Err(Failure {
            error: ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.alibaba-coding.no-displayable-windows"),
            ),
            retryable: false,
        });
    }
    let mut status = Status::Ok;
    for w in &windows {
        if w.status == WindowStatus::Exceeded {
            status = Status::Exceeded;
        } else if w.status == WindowStatus::Warning && status == Status::Ok {
            status = Status::Warning;
        }
    }
    Ok(Snapshot {
        provider: "alibaba-coding".into(),
        plan,
        status,
        windows,
        updated_at: now_secs,
        ..Default::default()
    })
}

fn fetch_region(ctx: &QueryContext<'_>, key: &str, region: &Region) -> Result<Snapshot, Failure> {
    let body = json!({"queryCodingPlanInstanceInfoRequest": {"commodityCode": region.commodity}});
    let auth = format!("Bearer {key}");
    let headers: Vec<(&str, &str)> = vec![
        ("Authorization", auth.as_str()),
        ("x-api-key", key),
        ("X-DashScope-API-Key", key),
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
        ("User-Agent", BROWSER_UA),
        ("Origin", region.base.as_str()),
        ("Referer", region.referer.as_str()),
    ];
    let response =
        post_json_raw(&quota_url(region), &headers, &body, ctx.timeout).map_err(|e| Failure {
            error: ProviderError::with_detail(
                e.code,
                text("error.alibaba-coding.query-failed-prefix"),
            ),
            retryable: false,
        })?;
    match response.status {
        401 | 403 => {
            return Err(fail(text("error.alibaba-coding.key-invalid-region"), false));
        }
        404 => {
            return Err(fail(
                text("error.alibaba-coding.no-subscription-region"),
                true,
            ));
        }
        s if !(200..=299).contains(&s) => {
            return Err(fail(
                format!(
                    "{}HTTP {}: {}",
                    text("error.alibaba-coding.query-failed-prefix"),
                    s,
                    truncate(
                        &crate::quota::redact::redact_detail(&response.body, &[key]),
                        280
                    )
                ),
                false,
            ));
        }
        _ => {}
    }
    let payload = expect_json(response, &[key]).map_err(|e| Failure {
        error: ProviderError::with_detail(e.code, text("error.alibaba-coding.query-failed-prefix")),
        retryable: false,
    })?;
    parse_payload(&payload, now())
}

impl Provider for AlibabaCodingProvider {
    fn info(&self) -> ProviderInfo {
        INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        ctx.require(&INFO)?;
        let key = ctx.field("API_KEY");
        let (intl, cn) = match ctx.endpoints.base_url.as_deref() {
            Some(base) => regions(base, base),
            None => regions("", ""),
        };
        match fetch_region(ctx, key, &intl) {
            Ok(snap) => Ok(snap),
            Err(failure) if failure.retryable => fetch_region(ctx, key, &cn).map_err(|f| f.error),
            Err(failure) => Err(failure.error),
        }
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&ALIBABA);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::provider::Endpoints;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{Account, Fields};
    use serde_json::json;

    #[test]
    fn regions_and_quota_windows() {
        let (intl, cn) = regions("", "");
        assert_eq!(intl.region_id, "ap-southeast-1");
        assert_eq!(intl.commodity, "sfm_codingplan_public_intl");
        assert_eq!(cn.commodity, "sfm_codingplan_public_cn");
        let quota = json!({
            "per5_hour_used_quota": "1,000", "per5_hour_total_quota": 2000, "per5HourQuotaNextRefreshTime": "2026-01-01T05:00:00Z",
            "perWeekUsedQuota": 0, "perWeekTotalQuota": "0",
            "perMonthUsedQuota": 95, "perMonthTotalQuota": 100, "perMonthQuotaNextRefreshTime": 1767225600000i64
        });
        let windows = windows_from_quota(&quota);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].key, "five-hour");
        assert_eq!(windows[0].used_percent, 50.0);
        assert_eq!(windows[0].detail, "1000 / 2000");
        assert!(windows[0].reset_at.is_some());
        assert_eq!(windows[1].key, "monthly");
        assert_eq!(windows[1].used_percent, 95.0);
        assert_eq!(windows[1].status, WindowStatus::Warning);
    }

    #[test]
    fn picks_active_instance_and_reports_business_errors() {
        let payload = json!({"data": {"codingPlanInstanceInfos": [
            {"status": "EXPIRED", "planName": "old"},
            {"status": "VALID", "planName": "Pro", "codingPlanQuotaInfo": {"per5HourUsedQuota": 10, "per5HourTotalQuota": 100}}
        ]}});
        let snap = parse_payload(&payload, 1_700_000_000).unwrap();
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows[0].used_percent, 10.0);
        let implicit = parse_payload(
            &json!({"codingPlanQuotaInfo": {"perWeekUsedQuota": 1, "perWeekTotalQuota": 4}}),
            0,
        )
        .unwrap();
        assert_eq!(implicit.plan, "Coding Plan");
        let login =
            business_error(&json!({"statusCode": 400, "statusMessage": "needLogin"})).unwrap();
        assert_eq!(
            login.error.detail,
            text("error.alibaba-coding.use-console-cookie")
        );
        assert!(!login.retryable);
        let region =
            business_error(&json!({"code": 500, "message": "commodity not found"})).unwrap();
        assert!(region.retryable);
        assert!(business_error(&json!({"code": "200", "statusCode": 0})).is_none());
    }

    #[test]
    fn retries_cn_region_after_intl_404() {
        let server = MockServer::start(vec![(
            "/data/api.json",
            MockResponse::with_status(404, r#"{"message":"no subscription in region"}"#),
        )]);
        let account = Account::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "sk-ali".into());
        let endpoints = Endpoints {
            base_url: Some(server.base_url()),
        };
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        let err = ALIBABA.query(&ctx).unwrap_err();
        assert!(err.detail.contains("没有可用"), "detail = {}", err.detail);
        // intl + cn 各打一次
        assert_eq!(server.requests().len(), 2);
    }
}
