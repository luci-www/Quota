//! 国内平台浏览器会话供应商：TRAE CN、Qoder CN、豆包、豆包工作。
//! 与 claude-web / codex-web / cursor-web 相同，账号使用独立浏览器 profile 登录，
//! 查询时在已登录页面上下文里调用同源接口，不读取或导出 Cookie / 令牌。

use crate::quota::i18n::text;
use crate::quota::provider::{Provider, ProviderInfo, QueryContext};
use crate::quota::provider_browser::{browser_fetch, READ_BODY_SCRIPT};
use crate::quota::types::{
    CredentialKind, ErrorCode, ProviderError, QuotaWindow, Snapshot, Status, WindowStatus,
};
use crate::quota::util::{as_f64, format_amount, now, parse_flex_time, percent_from_used};
use serde_json::Value;

const EMPTY_FIELDS: &[crate::quota::types::FieldSpec] = &[];

fn new_snapshot(provider: &str, plan: impl Into<String>) -> Snapshot {
    Snapshot {
        provider: provider.into(),
        plan: plan.into(),
        status: Status::Ok,
        updated_at: now(),
        ..Default::default()
    }
}

fn push_window(
    snap: &mut Snapshot,
    key: impl Into<String>,
    label: impl Into<String>,
    used: f64,
    total: f64,
    unit: &str,
    reset_at: Option<i64>,
) {
    let percent = percent_from_used(used.max(0.0), total);
    let window_status = WindowStatus::normalize(false, percent);
    apply_status(snap, window_status);
    let suffix = if unit.trim().is_empty() {
        String::new()
    } else {
        format!(" {}", unit.trim())
    };
    snap.windows.push(QuotaWindow {
        key: key.into(),
        label: label.into(),
        used_percent: percent,
        status: window_status,
        detail: format!(
            "{} / {}{}",
            format_amount(used.max(0.0)),
            format_amount(total),
            suffix
        ),
        reset_at,
        minutes: 0,
    });
}

fn apply_status(snap: &mut Snapshot, window_status: WindowStatus) {
    match window_status {
        WindowStatus::Exceeded | WindowStatus::RateLimited => snap.status = Status::Exceeded,
        WindowStatus::Warning if snap.status == Status::Ok => snap.status = Status::Warning,
        _ => {}
    }
}

fn time_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => {
            if let Some(v) = n.as_i64() {
                if v > 0 {
                    return if v >= 1_000_000_000_000 {
                        Some(v / 1000)
                    } else {
                        Some(v)
                    };
                }
            }
            let f = n.as_f64()?;
            if f > 0.0 {
                let v = f as i64;
                return if v >= 1_000_000_000_000 {
                    Some(v / 1000)
                } else {
                    Some(v)
                };
            }
            None
        }
        Value::String(s) => parse_flex_time(s),
        _ => None,
    }
}

fn first_time(object: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(time_of))
}

fn text_field(object: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(v) = object.get(*key).and_then(Value::as_str) {
            let s = v.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    String::new()
}

// ---------- TRAE CN ----------

pub struct TraeCnProvider;
static TRAE_CN: TraeCnProvider = TraeCnProvider;

pub const TRAE_CN_INFO: ProviderInfo = ProviderInfo {
    id: "trae-cn",
    name: "TRAE CN",
    description: "provider.trae-cn.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://www.trae.cn/usage",
};

pub const TRAE_CN_LOGIN_URL: &str = "https://www.trae.cn/usage";

pub fn trae_cn_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const r=await fetch('/trae/api/v1/pay/web_user_ent_usage',{{method:'POST',credentials:'include',cache:'no-store',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{require_usage:true,req_source:1}})}});return JSON.stringify({{status:r.status,cf:__cf(r),body:await __read(r)}})}})()"
    )
}

fn trae_error_code(body: &Value) -> Option<i64> {
    for candidate in [
        body,
        body.get("data")
            .and_then(|v| v.get("data"))
            .unwrap_or(&Value::Null),
    ] {
        if let Some(code) = candidate.get("code").and_then(Value::as_i64) {
            return Some(code);
        }
    }
    body.get("code").and_then(Value::as_i64)
}

fn trae_plan_rank(product_type: i64) -> i32 {
    match product_type {
        0 => 0,
        8 => 1,
        1 => 2,
        4 => 3,
        6 => 4,
        100 => 5,
        _ => -1,
    }
}

fn trae_plan_name(product_type: i64) -> &'static str {
    match product_type {
        100 => "Express",
        6 => "Ultra",
        4 => "Pro+",
        1 => "Pro",
        8 => "Lite",
        0 => "Free",
        _ => "",
    }
}

/// 解析 TRAE CN 积分接口响应：
/// `user_entitlement_pack_list[].entitlement_base_info.quota.credits_limit`（-1 表示无限），
/// 已用为 `usage.credits_amount`。
pub fn parse_trae_cn(body: &Value) -> Result<Snapshot, ProviderError> {
    if let Some(code) = trae_error_code(body) {
        if code == 1001 {
            return Err(ProviderError::with_detail(
                ErrorCode::AuthExpired,
                text("error.login-expired"),
            ));
        }
        if code != 0 {
            let message = text_field(body, &["message", "msg"]);
            return Err(ProviderError::with_detail(
                ErrorCode::ServerError,
                if message.is_empty() {
                    format!("TRAE CN 返回错误码 {code}")
                } else {
                    format!("TRAE CN：{message}")
                },
            ));
        }
    }
    let root = body
        .get("data")
        .filter(|v| v.get("user_entitlement_pack_list").is_some())
        .unwrap_or(body);
    let packs = root
        .get("user_entitlement_pack_list")
        .and_then(Value::as_array)
        .or_else(|| {
            body.get("user_entitlement_pack_list")
                .and_then(Value::as_array)
        })
        .ok_or_else(|| {
            ProviderError::with_detail(
                ErrorCode::InvalidResponse,
                text("error.browser.trae-returned-no-quota-data"),
            )
        })?;
    if packs.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.trae-returned-no-quota-data"),
        ));
    }

    let mut limit = 0.0_f64;
    let mut used = 0.0_f64;
    let mut unlimited = false;
    let mut soonest: Option<i64> = None;
    let mut saw_limit = false;
    let mut best_plan_type: Option<i64> = None;
    let current = now();

    for pack in packs {
        let base = pack.get("entitlement_base_info").unwrap_or(&Value::Null);
        let Some(raw_limit) = base
            .get("quota")
            .and_then(|q| q.get("credits_limit"))
            .and_then(as_f64)
        else {
            continue;
        };
        saw_limit = true;
        let pack_used = pack
            .get("usage")
            .and_then(|u| u.get("credits_amount"))
            .and_then(as_f64)
            .unwrap_or(0.0)
            .max(0.0);
        let product_type = base
            .get("product_type")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        let rank = trae_plan_rank(product_type);
        if rank >= 0
            && best_plan_type
                .map(|p| rank > trae_plan_rank(p))
                .unwrap_or(true)
        {
            best_plan_type = Some(product_type);
        }
        if raw_limit < 0.0 {
            unlimited = true;
        } else {
            limit += raw_limit;
            used += pack_used;
        }
        let end = first_time(base, &["end_time", "expire_time"])
            .or_else(|| first_time(pack, &["end_time", "expire_time"]));
        let has_left = raw_limit < 0.0 || (raw_limit > 0.0 && pack_used < raw_limit);
        if let Some(end) = end.filter(|end| *end > current && has_left) {
            soonest = Some(soonest.map(|s| s.min(end)).unwrap_or(end));
        }
    }
    if !saw_limit {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.trae-returned-no-quota-data"),
        ));
    }
    let plan = best_plan_type.map(trae_plan_name).unwrap_or("").to_string();
    let mut snap = new_snapshot("trae-cn", plan);
    if unlimited {
        snap.unlimited = true;
        snap.windows.push(QuotaWindow {
            key: "credits".into(),
            label: text("quota.window.trae-credits"),
            used_percent: 0.0,
            status: WindowStatus::Ok,
            detail: "无限额度".into(),
            reset_at: soonest,
            minutes: 0,
        });
    } else {
        push_window(
            &mut snap,
            "credits",
            text("quota.window.trae-credits"),
            used,
            if limit > 0.0 { limit } else { 0.0 },
            "credits",
            soonest,
        );
        if limit <= 0.0 {
            // 免费或无额度包：没有可用积分时按用尽展示。
            snap.windows[0].used_percent = 100.0;
            snap.windows[0].status = WindowStatus::Exceeded;
            snap.status = Status::Exceeded;
            snap.windows[0].detail = "0 credits".into();
        }
    }
    Ok(snap)
}

impl Provider for TraeCnProvider {
    fn info(&self) -> ProviderInfo {
        TRAE_CN_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, TRAE_CN_LOGIN_URL, &trae_cn_script())?;
        parse_trae_cn(&body)
    }
}

// ---------- Qoder CN ----------

pub struct QoderCnProvider;
static QODER_CN: QoderCnProvider = QoderCnProvider;

pub const QODER_CN_INFO: ProviderInfo = ProviderInfo {
    id: "qoder-cn",
    name: "Qoder CN",
    description: "provider.qoder-cn.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://qoder.cn/account/usage",
};

pub const QODER_CN_LOGIN_URL: &str = "https://qoder.cn/account/usage";

pub fn qoder_cn_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const r=await fetch('/sash/api/v2/me/usage',{{credentials:'include',cache:'no-store'}});return JSON.stringify({{status:r.status,cf:__cf(r),body:await __read(r)}})}})()"
    )
}

fn qoder_pool(
    pool: &Value,
    key: &str,
    label: &str,
    unit_default: &str,
) -> Option<(String, String, f64, f64, String)> {
    let object = pool.as_object()?;
    let total = object
        .get("total")
        .or_else(|| object.get("cap"))
        .and_then(as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let used = object
        .get("used")
        .and_then(as_f64)
        .or_else(|| {
            object
                .get("remaining")
                .and_then(as_f64)
                .map(|remaining| (total - remaining).max(0.0))
        })
        .unwrap_or(0.0)
        .max(0.0);
    if total <= 0.0 && object.get("used").is_none() && object.get("remaining").is_none() {
        return None;
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(label)
        .to_string();
    let unit = object
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(unit_default)
        .to_string();
    Some((key.to_string(), name, used, total, unit))
}

/// 解析 Qoder CN `/sash/api/v2/me/usage` 响应：
/// `{displayMode:"qoder", qoderUsage:{userType, userQuota, addOnQuota, orgResourcePackage, expiresAt}}`，
/// 每个额度池含 `total|cap`、`used|remaining`、`unit`。
pub fn parse_qoder_cn(body: &Value) -> Result<Snapshot, ProviderError> {
    let display = body
        .get("displayMode")
        .and_then(Value::as_str)
        .unwrap_or("");
    let usage = body.get("qoderUsage").or_else(|| body.get("qoder_usage"));
    let Some(usage) = usage.filter(|v| v.is_object()) else {
        let msg = text_field(body, &["message", "msg", "code"]);
        if msg.to_ascii_lowercase().contains("unauth") || msg.to_ascii_lowercase().contains("login")
        {
            return Err(ProviderError::with_detail(
                ErrorCode::AuthExpired,
                text("error.login-expired"),
            ));
        }
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.qoder-returned-no-quota-data"),
        ));
    };
    let raw_type = text_field(usage, &["userType", "user_type"]);
    let plan = match raw_type.as_str() {
        "" => "Qoder CN".to_string(),
        "personal_standard" => "Free".to_string(),
        other => other.to_string(),
    };
    let mut snap = new_snapshot("qoder-cn", plan);
    if display == "enterprise" && snap.plan.is_empty() {
        snap.plan = "Enterprise".into();
    }
    let expires = first_time(usage, &["expiresAt", "expires_at"]);
    let mut added = false;
    let pools = [
        (
            "userQuota",
            "user_quota",
            "plan-credits",
            "quota.window.qoder-plan-credits",
            "Credits",
        ),
        (
            "addOnQuota",
            "add_on_quota",
            "addon-credits",
            "quota.window.qoder-addon-credits",
            "Add-on credits",
        ),
        (
            "orgResourcePackage",
            "org_resource_package",
            "shared-credits",
            "quota.window.qoder-shared-credits",
            "Shared credits",
        ),
    ];
    let mut zero_pool = false;
    for (camel, snake, key, label_key, fallback_label) in pools {
        let Some(pool) = usage.get(camel).or_else(|| usage.get(snake)) else {
            continue;
        };
        if pool.is_null() {
            continue;
        }
        let label = text(label_key);
        let label = if label == label_key {
            fallback_label.to_string()
        } else {
            label
        };
        let Some((_, name, used, total, unit)) = qoder_pool(pool, key, &label, "credits") else {
            continue;
        };
        if total <= 0.0 {
            zero_pool = true;
            continue;
        }
        let display_label = if name.trim().is_empty() { label } else { name };
        let reset = if key == "plan-credits" { expires } else { None };
        push_window(&mut snap, key, display_label, used, total, &unit, reset);
        added = true;
    }
    if !added && zero_pool {
        snap.status = Status::Exceeded;
        snap.windows.push(QuotaWindow {
            key: "plan-credits".into(),
            label: text("quota.window.qoder-plan-credits"),
            used_percent: 100.0,
            status: WindowStatus::Exceeded,
            detail: "0 credits".into(),
            reset_at: expires,
            minutes: 0,
        });
        added = true;
    }
    if usage.get("isQuotaExceeded").and_then(Value::as_bool) == Some(true)
        || usage.get("is_quota_exceeded").and_then(Value::as_bool) == Some(true)
    {
        snap.status = Status::Exceeded;
    }
    if !added {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.qoder-returned-no-quota-data"),
        ));
    }
    Ok(snap)
}

impl Provider for QoderCnProvider {
    fn info(&self) -> ProviderInfo {
        QODER_CN_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, QODER_CN_LOGIN_URL, &qoder_cn_script())?;
        parse_qoder_cn(&body)
    }
}

// ---------- 豆包 / 豆包工作 ----------

pub struct DoubaoProvider;
static DOUBAO: DoubaoProvider = DoubaoProvider;
pub struct DoubaoWorkProvider;
static DOUBAO_WORK: DoubaoWorkProvider = DoubaoWorkProvider;

pub const DOUBAO_INFO: ProviderInfo = ProviderInfo {
    id: "doubao",
    name: "豆包",
    description: "provider.doubao.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://www.doubao.com/chat/",
};

pub const DOUBAO_WORK_INFO: ProviderInfo = ProviderInfo {
    id: "doubao-work",
    name: "豆包工作",
    description: "provider.doubao-work.description",
    credential: CredentialKind::BrowserSession,
    fields: EMPTY_FIELDS,
    key_optional: true,
    docs_url: "https://www.doubao.com/work/",
};

pub const DOUBAO_LOGIN_URL: &str = "https://www.doubao.com/chat/";
pub const DOUBAO_WORK_LOGIN_URL: &str = "https://www.doubao.com/work/";

/// 同源调用豆包商业化订阅接口：额度余额明细 + 订阅总览。登录失效时接口仍返回 HTTP 200，
/// 通过业务码 710012001 或 login invalid 文案识别并映射成 401 交给统一错误处理。
pub fn doubao_script() -> String {
    format!(
        "(async()=>{{{READ_BODY_SCRIPT}const __post=p=>fetch(p,{{method:'POST',credentials:'include',cache:'no-store',headers:{{'Content-Type':'application/json'}},body:'{{}}'}});const r=await __post('/alice/commerce/sale/subscription/quota_balance/detail/');const b1=await __read(r);const __auth=b=>b&&(Number(b.code)===710012001||/login invalid|登录已过期/i.test(String(b.message||b.msg||'')));if(r.status===401||r.status===403||__auth(b1))return JSON.stringify({{status:401,cf:__cf(r),body:null}});if(!r.ok)return JSON.stringify({{status:r.status,cf:__cf(r),body:null}});let b2=null;try{{const r2=await __post('/alice/commerce/sale/subscription/overview/');if(r2.ok)b2=await __read(r2)}}catch(e){{}}return JSON.stringify({{status:200,cf:'',body:{{quota:b1,overview:b2}}}})}})()"
    )
}

fn contains_login_expired(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("code").and_then(Value::as_i64) == Some(710012001) {
                return true;
            }
            for key in ["message", "msg"] {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    let lower = s.to_ascii_lowercase();
                    if lower.contains("login invalid")
                        || s.contains("登录已过期")
                        || s.contains("请重新登录")
                    {
                        return true;
                    }
                }
            }
            map.values().any(contains_login_expired)
        }
        Value::Array(items) => items.iter().any(contains_login_expired),
        _ => false,
    }
}

#[derive(Clone)]
struct QuotaCandidate {
    label: String,
    used: f64,
    total: f64,
    unit: String,
    reset: Option<i64>,
    depth: usize,
}

fn numeric_of(object: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(v) = object.get(*key) {
            if let Some(n) = as_f64(v) {
                if n.is_finite() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn candidate_of(object: &Value, depth: usize) -> Option<QuotaCandidate> {
    let total = numeric_of(
        object,
        &[
            "total",
            "total_amount",
            "total_quota",
            "quota_total",
            "quota_limit",
            "total_count",
            "total_credits",
            "capacity",
            "limit",
            "allowance",
            "amount_total",
        ],
    );
    let used = numeric_of(
        object,
        &[
            "used",
            "used_amount",
            "used_quota",
            "used_count",
            "used_credits",
            "consumed",
            "consumed_amount",
            "usage_amount",
            "amount_used",
            "used_num",
        ],
    );
    let remaining = numeric_of(
        object,
        &[
            "remaining",
            "remaining_amount",
            "remaining_quota",
            "remain",
            "remain_amount",
            "remain_quota",
            "left",
            "left_amount",
            "balance",
            "available",
            "available_amount",
            "remaining_count",
        ],
    );
    let (total, used) = match (total, used, remaining) {
        (Some(t), Some(u), _) if t > 0.0 => (t, u.max(0.0)),
        (Some(t), None, Some(r)) if t > 0.0 => (t, (t - r).max(0.0)),
        (None, Some(u), Some(r)) if u + r > 0.0 => (u + r, u.max(0.0)),
        (Some(0.0), Some(u), _) => (0.0, u.max(0.0)),
        _ => return None,
    };
    let label = text_field(
        object,
        &[
            "name",
            "quota_name",
            "benefit_name",
            "title",
            "display_name",
            "plan_name",
            "subscription_name",
            "product_name",
            "sku_name",
            "description",
        ],
    );
    let label = if label.is_empty() || label.chars().count() > 40 {
        String::new()
    } else {
        label
    };
    let unit = text_field(object, &["unit", "quota_unit", "unit_name", "credits_unit"]);
    let reset = first_time(
        object,
        &[
            "reset_time",
            "reset_at",
            "next_reset_time",
            "expire_time",
            "expires_at",
            "end_time",
            "period_end",
            "expiration_time",
        ],
    );
    Some(QuotaCandidate {
        label,
        used,
        total,
        unit,
        reset,
        depth,
    })
}

fn collect_candidates(value: &Value, depth: usize, out: &mut Vec<QuotaCandidate>) -> bool {
    match value {
        Value::Object(map) => {
            let own = candidate_of(value, depth);
            let mut child_out = Vec::new();
            for child in map.values() {
                if child.is_object() || child.is_array() {
                    collect_candidates(child, depth + 1, &mut child_out);
                }
            }
            // 汇总对象和子项同时带额度字段时，只保留更细的子项，避免重复计数。
            if child_out.is_empty() {
                if let Some(candidate) = own {
                    out.push(candidate);
                    return true;
                }
                false
            } else {
                out.extend(child_out);
                true
            }
        }
        Value::Array(items) => {
            let mut any = false;
            for item in items {
                any |= collect_candidates(item, depth, out);
            }
            any
        }
        _ => false,
    }
}

fn doubao_plan_name(body: &Value) -> String {
    let mut stack = vec![body];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(map) => {
                for key in [
                    "plan_name",
                    "subscription_name",
                    "current_plan",
                    "membership_name",
                    "product_name",
                    "sku_name",
                    "level_name",
                    "plan_title",
                ] {
                    if let Some(s) = map.get(key).and_then(Value::as_str) {
                        let s = s.trim();
                        if !s.is_empty() && s.chars().count() <= 30 {
                            return s.to_string();
                        }
                    }
                }
                for child in map.values() {
                    if child.is_object() || child.is_array() {
                        stack.push(child);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    if item.is_object() || item.is_array() {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// 解析豆包 / 豆包工作响应（`{quota: quota_balance/detail 响应, overview: overview 响应}`）。
/// 豆包商业化额度接口字段随业务线变化，这里递归识别常见的 total/used/remaining 额度对象并生成窗口。
pub fn parse_doubao(provider: &str, body: &Value) -> Result<Snapshot, ProviderError> {
    if contains_login_expired(body) {
        return Err(ProviderError::with_detail(
            ErrorCode::AuthExpired,
            text("error.login-expired"),
        ));
    }
    let quota_body = body.get("quota").unwrap_or(body);
    let overview = body.get("overview").unwrap_or(&Value::Null);
    let mut candidates = Vec::new();
    let found = collect_candidates(quota_body, 0, &mut candidates);
    let mut candidates = if found { candidates } else { Vec::new() };
    if candidates.is_empty() && !overview.is_null() {
        collect_candidates(overview, 0, &mut candidates);
    }
    if candidates.is_empty() {
        return Err(ProviderError::with_detail(
            ErrorCode::InvalidResponse,
            text("error.browser.doubao-returned-no-quota-data"),
        ));
    }
    // 去掉重复项（同一对象被汇总层和明细层同时识别）。
    let mut unique: Vec<QuotaCandidate> = Vec::new();
    for candidate in candidates {
        let duplicate = unique.iter().any(|u| {
            (u.used - candidate.used).abs() < 1e-6
                && (u.total - candidate.total).abs() < 1e-6
                && u.label == candidate.label
        });
        if !duplicate {
            unique.push(candidate);
        }
    }
    unique.sort_by_key(|c| c.depth);
    unique.truncate(4);

    let plan = {
        let name = doubao_plan_name(overview);
        if name.is_empty() {
            doubao_plan_name(quota_body)
        } else {
            name
        }
    };
    let mut snap = new_snapshot(provider, plan);
    let default_label = text("quota.window.doubao-quota");
    let default_label = if default_label == "quota.window.doubao-quota" {
        "AI 额度".to_string()
    } else {
        default_label
    };
    for (index, candidate) in unique.iter().enumerate() {
        let label = if candidate.label.is_empty() {
            if index == 0 {
                default_label.clone()
            } else {
                format!("{default_label} {}", index + 1)
            }
        } else {
            candidate.label.clone()
        };
        let key = format!("quota-{}", index + 1);
        if candidate.total <= 0.0 {
            snap.status = Status::Exceeded;
            snap.windows.push(QuotaWindow {
                key,
                label,
                used_percent: 100.0,
                status: WindowStatus::Exceeded,
                detail: "0".into(),
                reset_at: candidate.reset,
                minutes: 0,
            });
        } else {
            push_window(
                &mut snap,
                key,
                label,
                candidate.used,
                candidate.total,
                &candidate.unit,
                candidate.reset,
            );
        }
    }
    Ok(snap)
}

impl Provider for DoubaoProvider {
    fn info(&self) -> ProviderInfo {
        DOUBAO_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, DOUBAO_LOGIN_URL, &doubao_script())?;
        parse_doubao("doubao", &body)
    }
}

impl Provider for DoubaoWorkProvider {
    fn info(&self) -> ProviderInfo {
        DOUBAO_WORK_INFO
    }
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError> {
        let body = browser_fetch(ctx, DOUBAO_WORK_LOGIN_URL, &doubao_script())?;
        parse_doubao("doubao-work", &body)
    }
}

pub fn register(registry: &mut crate::quota::provider::Registry) {
    registry.register(&TRAE_CN);
    registry.register(&QODER_CN);
    registry.register(&DOUBAO);
    registry.register(&DOUBAO_WORK);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_trae_cn_packs_plan_and_reset() {
        let future = now() + 86_400;
        let body = json!({
            "code": 0,
            "user_entitlement_pack_list": [
                {
                    "entitlement_base_info": {
                        "product_type": 1,
                        "charge_amount": 0,
                        "quota": {"credits_limit": 2000},
                        "end_time": future
                    },
                    "usage": {"credits_amount": 500}
                },
                {
                    "entitlement_base_info": {
                        "product_type": 8,
                        "quota": {"credits_limit": 100},
                        "end_time": future + 3600
                    },
                    "usage": {"credits_amount": 100}
                }
            ]
        });
        let snap = parse_trae_cn(&body).unwrap();
        assert_eq!(snap.provider, "trae-cn");
        assert_eq!(snap.plan, "Pro");
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].key, "credits");
        assert!((snap.windows[0].used_percent - 600.0 / 2100.0 * 100.0).abs() < 0.01);
        assert_eq!(snap.windows[0].detail, "600 / 2100 credits");
        assert_eq!(snap.windows[0].reset_at, Some(future));
        assert_eq!(snap.status, Status::Ok);
    }

    #[test]
    fn parses_trae_cn_unlimited_and_auth_errors() {
        let snap = parse_trae_cn(&json!({
            "user_entitlement_pack_list": [{
                "entitlement_base_info": {"product_type": 100, "quota": {"credits_limit": -1}},
                "usage": {"credits_amount": 0}
            }]
        }))
        .unwrap();
        assert_eq!(snap.plan, "Express");
        assert!(snap.unlimited);
        assert_eq!(snap.windows[0].detail, "无限额度");

        let err = parse_trae_cn(&json!({"code": 1001, "message": "auth failed"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
        let err = parse_trae_cn(&json!({"code": 0, "user_entitlement_pack_list": []})).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }

    #[test]
    fn parses_qoder_cn_pools_and_zero_balance() {
        let future = (now() + 86_400).to_string();
        let body = json!({
            "displayMode": "qoder",
            "qoderUsage": {
                "userType": "personal_pro",
                "expiresAt": future,
                "userQuota": {"total": 2000, "used": 500, "unit": "credits"},
                "addOnQuota": {"total": 1000, "remaining": 400, "unit": "credits"},
                "orgResourcePackage": null
            }
        });
        let snap = parse_qoder_cn(&body).unwrap();
        assert_eq!(snap.plan, "personal_pro");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].key, "plan-credits");
        assert_eq!(snap.windows[0].detail, "500 / 2000 credits");
        assert_eq!(snap.windows[0].reset_at, Some(now() + 86_400));
        assert_eq!(snap.windows[1].key, "addon-credits");
        assert_eq!(snap.windows[1].detail, "600 / 1000 credits");

        let free = parse_qoder_cn(&json!({
            "displayMode": "qoder",
            "qoderUsage": {"userType": "personal_standard", "userQuota": {"total": 0, "remaining": 0}}
        }))
        .unwrap();
        assert_eq!(free.plan, "Free");
        assert_eq!(free.status, Status::Exceeded);
        assert_eq!(free.windows[0].used_percent, 100.0);

        let err = parse_qoder_cn(&json!({"code": "UNAUTHORIZED", "message": "unauthorized"}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
        assert_eq!(
            parse_qoder_cn(&json!({})).unwrap_err().code,
            ErrorCode::InvalidResponse
        );
    }

    #[test]
    fn parses_doubao_quota_objects_recursively() {
        let future = now() + 3600;
        let body = json!({
            "quota": {"code": 0, "data": {"quota_list": [
                {"quota_name": "AI 额度", "total_amount": 1000, "used_amount": 250, "unit": "点", "reset_time": future},
                {"quota_name": "创作额度", "total": 200, "remaining": 50}
            ]}},
            "overview": {"code": 0, "data": {"plan_name": "标准套餐"}}
        });
        let snap = parse_doubao("doubao-work", &body).unwrap();
        assert_eq!(snap.provider, "doubao-work");
        assert_eq!(snap.plan, "标准套餐");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].detail, "250 / 1000 点");
        assert_eq!(snap.windows[0].reset_at, Some(future));
        assert_eq!(snap.windows[1].detail, "150 / 200");

        let err = parse_doubao(
            "doubao",
            &json!({"quota": {"code": 710012001, "msg": "登录已过期"}}),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthExpired);
        let err = parse_doubao("doubao", &json!({"quota": {"code": 0, "data": {}}})).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }
}
