//! 统一数据契约（v1，M1-01）。
//!
//! 字段命名沿用 Quota 的 `snake_case`（与现有 prefs / Reading 序列化一致），
//! 文本字段（plan / label / summary 等）约定为：**若值存在于 `src/messages.json` 则按 i18n key 渲染，否则按字面量展示**。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 公开字段与凭据合并后的键值集合（键为 `FieldSpec.name`）。
pub type Fields = BTreeMap<String, String>;

/// 凭据类型（五类，冻结）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// 本机 CLI / 桌面端登录态（读本机登录文件或调用本机程序，如 Codex、Claude Code、Cursor、Antigravity）。
    LocalLogin,
    /// API Key / Admin Key / 平台令牌（Bearer、自定义请求头等）。
    ApiKey,
    /// 控制台 Cookie。
    Cookie,
    /// 浏览器会话（本机 Chrome/Edge 独立 profile + CDP 页面脚本，如 claude-web、codex-web、cursor-web、mimo）。
    BrowserSession,
    /// 自定义 JSON 映射额度源（用户配置 URL、认证方式与 JSON 路径）。
    Custom,
}

/// 账号的一条字段规格：声明该字段是公开（进 config JSON）还是敏感（进 Windows 凭据管理器）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldSpec {
    /// 字段名，稳定标识，大写蛇形（如 `API_KEY`、`COOKIE`、`HOME`、`CONFIG`）。
    pub name: &'static str,
    /// 表单标签（i18n key 或字面量）。
    pub label: &'static str,
    /// 占位提示 / 说明（i18n key 或字面量）。
    pub hint: &'static str,
    /// true → 敏感字段，值只存 Windows 凭据管理器；false → 公开字段，值存 config JSON 的 `Account.fields`。
    pub secret: bool,
    /// 是否必填。`key_optional = true` 的 provider 可把依赖本机登录的字段设为 false。
    pub required: bool,
    /// 是否多行输入（长 Cookie、自定义 JSON）。
    pub multiline: bool,
}

impl FieldSpec {
    /// 必填的敏感字段（API Key / Cookie 等）。
    pub const fn secret(name: &'static str, label: &'static str, hint: &'static str) -> Self {
        Self {
            name,
            label,
            hint,
            secret: true,
            required: true,
            multiline: false,
        }
    }
    /// 必填的公开字段（目录、项目 ID 等）。
    pub const fn public(name: &'static str, label: &'static str, hint: &'static str) -> Self {
        Self {
            name,
            label,
            hint,
            secret: false,
            required: true,
            multiline: false,
        }
    }
    /// 改为可选。
    pub const fn optional(mut self) -> Self {
        self.required = false;
        self
    }
    /// 改为多行。
    pub const fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }
}

/// 一条账户（持久化模型）。
///
/// - `id`：32 位十六进制 UUID（与 Quota `settings::id()` 一致），是凭据键的一部分，创建后不可变。
/// - `revision`：凭据版本号，改凭据时生成新值并清理旧凭据键（沿用 Quota 语义）。
/// - `fields`：**仅公开字段**；敏感字段的值只在 Windows 凭据管理器里，读凭据用 `providers::load_secret_fields`。
/// - `pinned` / `background`：沿用 Quota（置顶展示 / 后台继续采集）。
/// - `profile`：账户档案标记。true 表示该账户拥有独立的登录档案目录（独立浏览器 / WebView profile），
///   与普通账户隔离；同一 provider 下允许存在多个账户（`id` 不同即独立账户）。
/// - `order`：列表展示次序（小在前；0 视为未设置）。
/// - `note` / `created_at`：备注与创建时间（epoch 秒）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub revision: String,
    pub fields: Fields,
    pub pinned: bool,
    pub background: bool,
    pub profile: bool,
    pub order: i64,
    pub note: String,
    pub created_at: i64,
}

/// 额度窗口状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowStatus {
    #[default]
    Ok,
    Warning,
    Exceeded,
    RateLimited,
}

impl WindowStatus {
    /// 归一化：rate_limited 且 used>=100 → rate_limited；used>=100 → exceeded；used>=80 → warning；其余 ok。
    /// 与 QuotaPanel `normalizeStatus` 的判定阈值一致（80 / 100）。
    pub fn normalize(rate_limited: bool, used_percent: f64) -> Self {
        if rate_limited {
            Self::RateLimited
        } else if used_percent >= 100.0 {
            Self::Exceeded
        } else if used_percent >= 80.0 {
            Self::Warning
        } else {
            Self::Ok
        }
    }
}

/// 一条额度窗口（`used_percent` 为**已用百分比**，0..=100，允许超过 100 表示超额）。
///
/// 融合说明：Quota `Window.remaining`（剩余百分比）换算为 `used_percent = 100 - remaining`；
/// Quota `Window.remaining_history` 属于监控层采样，不进 Provider 契约（由 monitor/DB 派生）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct QuotaWindow {
    /// 稳定键（如 `five_hour`、`seven_day`、`key-limit`、`5h`）。前端与告警去重依赖它。
    pub key: String,
    /// 展示名（i18n key 或字面量）。
    pub label: String,
    /// 已用百分比。
    pub used_percent: f64,
    pub status: WindowStatus,
    /// 细节文案（i18n key 或字面量，如 `$1.16 / $14.00`）。
    pub detail: String,
    /// 重置时间（epoch 秒）。None = 平台未提供。
    pub reset_at: Option<i64>,
    /// 窗口长度（分钟）；0 = 未知。
    pub minutes: u64,
}

impl Default for QuotaWindow {
    fn default() -> Self {
        Self {
            key: String::new(),
            label: String::new(),
            used_percent: 0.0,
            status: WindowStatus::Ok,
            detail: String::new(),
            reset_at: None,
            minutes: 0,
        }
    }
}

impl QuotaWindow {
    /// 剩余百分比 = 100 - 已用，夹在 0..=100 之间（用于圆环/进度条）。
    pub fn remaining_percent(&self) -> f64 {
        (100.0 - self.used_percent).clamp(0.0, 100.0)
    }
}

/// 键值展示项（余额、统计项）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Stat {
    /// 标签（i18n key 或字面量）。
    pub label: String,
    /// 展示值（字面量，已按 provider 规则格式化）。
    pub value: String,
    /// 弱化显示。
    pub muted: bool,
}

/// 快照级状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Ok,
    Warning,
    Exceeded,
}

impl Status {
    /// 与 `WindowStatus::normalize` 同阈值：used>=100 → exceeded；>=80 → warning；其余 ok。
    pub fn normalize(used_percent: f64) -> Self {
        if used_percent >= 100.0 {
            Self::Exceeded
        } else if used_percent >= 80.0 {
            Self::Warning
        } else {
            Self::Ok
        }
    }
}

/// 统一错误码（冻结）。
///
/// 序列化为 SCREAMING_SNAKE_CASE，与 Quota `providers.rs` 的稳定错误码字符串对齐
/// （`NOT_CONFIGURED`、`AUTH_EXPIRED`、`PERMISSION_DENIED`、`RATE_LIMITED`、`NETWORK_TIMEOUT`、
/// `NETWORK_ERROR`、`SERVER_ERROR`、`HTTP_ERROR`、`INVALID_RESPONSE`、`API_ERROR`），
/// 并吸收 QuotaPanel 浏览器类错误（见 `HUMAN_VERIFICATION_REQUIRED`、`BROWSER_UNAVAILABLE`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// 缺少必填字段，或本机登录文件不存在。
    NotConfigured,
    /// 登录/Key 失效（HTTP 401，或站点判定登录失效）。
    AuthExpired,
    /// 无权限（HTTP 403）。
    PermissionDenied,
    /// 被限流（HTTP 429 / 平台限流码）。
    RateLimited,
    /// 网络超时。
    NetworkTimeout,
    /// 其它网络错误。
    NetworkError,
    /// 服务端错误（HTTP 5xx）。
    ServerError,
    /// 其它非 2xx。
    HttpError,
    /// 响应格式不符或字段缺失（含非 JSON）。
    InvalidResponse,
    /// 平台业务码错误（HTTP 200 但业务码非 0）。
    ApiError,
    /// 浏览器类 provider 命中 Cloudflare 人机验证（cf-mitigated: challenge）。
    HumanVerificationRequired,
    /// 本机无浏览器 / 会话无法启动 / 未注入 BrowserRunner。
    BrowserUnavailable,
    /// 未归类的错误。
    Unknown,
}

impl ErrorCode {
    /// 稳定字符串码（与 serde 输出一致）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotConfigured => "NOT_CONFIGURED",
            Self::AuthExpired => "AUTH_EXPIRED",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::RateLimited => "RATE_LIMITED",
            Self::NetworkTimeout => "NETWORK_TIMEOUT",
            Self::NetworkError => "NETWORK_ERROR",
            Self::ServerError => "SERVER_ERROR",
            Self::HttpError => "HTTP_ERROR",
            Self::InvalidResponse => "INVALID_RESPONSE",
            Self::ApiError => "API_ERROR",
            Self::HumanVerificationRequired => "HUMAN_VERIFICATION_REQUIRED",
            Self::BrowserUnavailable => "BROWSER_UNAVAILABLE",
            Self::Unknown => "UNKNOWN",
        }
    }

    /// HTTP 状态码 → 错误码（与 Quota `request()` 的映射一致）。
    pub fn from_status(status: u16) -> Self {
        match status {
            401 => Self::AuthExpired,
            403 => Self::PermissionDenied,
            429 => Self::RateLimited,
            500..=599 => Self::ServerError,
            _ => Self::HttpError,
        }
    }
}

/// Provider 返回的错误：稳定错误码 + 可选的**已脱敏**短说明（不得包含凭据、请求头、完整 URL 查询串）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderError {
    pub code: ErrorCode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl ProviderError {
    pub fn new(code: ErrorCode) -> Self {
        Self {
            code,
            detail: String::new(),
        }
    }
    pub fn with_detail(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.code.as_str())
        } else {
            write!(f, "{}: {}", self.code.as_str(), self.detail)
        }
    }
}

impl std::error::Error for ProviderError {}

/// 融合后的额度快照（Reading / Snapshot 二合一，冻结）。
///
/// - `windows` / `balances` / `stats` / `plan` / `summary` / `status`：来自 QuotaPanel 的展示模型；
/// - `unlimited` / `warning` / `balance` / `currency` / `metrics` / `quota_source`：来自 Quota `Reading`，
///   供现有 9 家本机登录 provider 与既有图表/圆环平滑过渡；新 provider 可只填前者。
/// - `stale` / `error`：由监控层（monitor）在查询失败但保留上次成功数据时置位；`Provider::query` 本身
///   只返回 `Ok(未过期)` 或 `Err(错误)`，不返回 stale 快照。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Snapshot {
    pub account_id: String,
    pub provider: String,
    pub account_name: String,
    pub plan: String,
    pub status: Status,
    pub unlimited: bool,
    pub windows: Vec<QuotaWindow>,
    pub balances: Vec<Stat>,
    pub stats: Vec<Stat>,
    pub summary: String,
    pub warning: String,
    pub balance: Option<f64>,
    pub currency: String,
    pub metrics: BTreeMap<String, f64>,
    pub quota_source: String,
    pub updated_at: i64,
    pub stale: bool,
    pub error: Option<ProviderError>,
}

impl Snapshot {
    /// 是否带可展示数据（纯错误快照不算）。对应 QuotaPanel `SnapshotHasData`。
    pub fn has_data(&self) -> bool {
        !self.plan.is_empty()
            || !self.summary.is_empty()
            || !self.windows.is_empty()
            || !self.balances.is_empty()
            || !self.stats.is_empty()
            || !self.account_name.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_thresholds_match_quota_panel() {
        let cases = [
            (false, 10.0, Status::Ok, WindowStatus::Ok),
            (false, 85.0, Status::Warning, WindowStatus::Warning),
            (false, 100.0, Status::Exceeded, WindowStatus::Exceeded),
            (false, 120.0, Status::Exceeded, WindowStatus::Exceeded),
            (true, 40.0, Status::Ok, WindowStatus::RateLimited),
            (true, 100.0, Status::Exceeded, WindowStatus::RateLimited),
        ];
        for (limited, pct, snap, win) in cases {
            assert_eq!(Status::normalize(pct), snap, "snapshot status for {pct}");
            assert_eq!(
                WindowStatus::normalize(limited, pct),
                win,
                "window status for {limited}/{pct}"
            );
        }
    }

    #[test]
    fn error_codes_serialize_to_stable_strings() {
        let cases = [
            (ErrorCode::NotConfigured, "NOT_CONFIGURED"),
            (ErrorCode::AuthExpired, "AUTH_EXPIRED"),
            (ErrorCode::PermissionDenied, "PERMISSION_DENIED"),
            (ErrorCode::RateLimited, "RATE_LIMITED"),
            (ErrorCode::NetworkTimeout, "NETWORK_TIMEOUT"),
            (ErrorCode::NetworkError, "NETWORK_ERROR"),
            (ErrorCode::ServerError, "SERVER_ERROR"),
            (ErrorCode::HttpError, "HTTP_ERROR"),
            (ErrorCode::InvalidResponse, "INVALID_RESPONSE"),
            (ErrorCode::ApiError, "API_ERROR"),
            (
                ErrorCode::HumanVerificationRequired,
                "HUMAN_VERIFICATION_REQUIRED",
            ),
            (ErrorCode::BrowserUnavailable, "BROWSER_UNAVAILABLE"),
        ];
        for (code, text) in cases {
            assert_eq!(code.as_str(), text);
            assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{text}\""));
        }
        assert_eq!(ErrorCode::from_status(401), ErrorCode::AuthExpired);
        assert_eq!(ErrorCode::from_status(403), ErrorCode::PermissionDenied);
        assert_eq!(ErrorCode::from_status(429), ErrorCode::RateLimited);
        assert_eq!(ErrorCode::from_status(502), ErrorCode::ServerError);
        assert_eq!(ErrorCode::from_status(418), ErrorCode::HttpError);
    }

    #[test]
    fn account_roundtrip_defaults_missing_fields() {
        let a: Account = serde_json::from_str(
            r#"{"id":"abc","provider":"openrouter","fields":{"HOME":"C:\\x"}}"#,
        )
        .unwrap();
        assert_eq!(a.id, "abc");
        assert_eq!(a.provider, "openrouter");
        assert_eq!(a.fields.get("HOME").map(String::as_str), Some("C:\\x"));
        assert!(!a.profile);
        assert!(!a.pinned);
        assert_eq!(a.order, 0);
        let json = serde_json::to_string(&a).unwrap();
        let back: Account = serde_json::from_str(&json).unwrap();
        assert_eq!(a, back);
    }

    #[test]
    fn window_remaining_is_clamped() {
        let w = QuotaWindow {
            used_percent: 35.0,
            ..Default::default()
        };
        assert!((w.remaining_percent() - 65.0).abs() < 1e-9);
        let over = QuotaWindow {
            used_percent: 130.0,
            ..Default::default()
        };
        assert_eq!(over.remaining_percent(), 0.0);
    }

    #[test]
    fn snapshot_has_data_semantics() {
        let empty = Snapshot::default();
        assert!(!empty.has_data());
        let with_window = Snapshot {
            windows: vec![QuotaWindow::default()],
            ..Default::default()
        };
        assert!(with_window.has_data());
        let with_name = Snapshot {
            account_name: "team".into(),
            ..Default::default()
        };
        assert!(with_name.has_data());
    }
}
