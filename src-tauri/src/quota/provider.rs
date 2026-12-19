//! Provider 接口、元信息、查询上下文与注册表（M1-01 / M1-02）。

use crate::quota::types::{
    Account, CredentialKind, ErrorCode, FieldSpec, Fields, ProviderError, Snapshot,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// 默认单次查询超时（与 QuotaPanel `httpClient` 的 20s 一致）。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// 供应商元信息（供前端列表与表单使用）。
#[derive(Clone, Copy, Debug)]
pub struct ProviderInfo {
    /// 稳定 ID（如 `openrouter`、`codex`、`claude-web`），注册表键与账户 `provider` 字段都用它。
    pub id: &'static str,
    /// 展示名（品牌名，字面量）。
    pub name: &'static str,
    /// 说明（i18n key 或字面量）。
    pub description: &'static str,
    /// 凭据类型（五类之一）。
    pub credential: CredentialKind,
    /// 字段规格：声明哪些字段必填、哪些敏感（敏感字段进 Windows 凭据管理器）。
    pub fields: &'static [FieldSpec],
    /// 是否允许不填凭据（凭据来自本机登录文件 / 本机程序，如 antigravity）。
    pub key_optional: bool,
    /// 官方文档或额度页面（可为空字符串）。
    pub docs_url: &'static str,
}

impl ProviderInfo {
    /// 所有敏感字段（值应存 Windows 凭据管理器）。
    pub fn secret_fields(&self) -> impl Iterator<Item = &'static FieldSpec> {
        self.fields.iter().filter(|f| f.secret)
    }
    /// 所有公开字段（值存 config JSON 的 `Account.fields`）。
    pub fn public_fields(&self) -> impl Iterator<Item = &'static FieldSpec> {
        self.fields.iter().filter(|f| !f.secret)
    }
    /// 按名字查字段规格。
    pub fn field(&self, name: &str) -> Option<&'static FieldSpec> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// 浏览器会话执行接口（供 `CredentialKind::BrowserSession` 的 provider 使用）。
///
/// 对应 QuotaPanel 的 `BrowserRunner`：由 M2-04 的浏览器会话模块实现（本机 Chrome/Edge + 独立 profile + CDP），
/// M1 只冻结接口。`run` 在已登录页面上下文执行脚本并返回脚本返回的 JSON 字符串。
pub trait BrowserRunner: Send + Sync {
    /// 打开可见窗口（用于登录 / 人机验证）。
    fn open(&self, account_id: &str, url: &str) -> Result<(), ProviderError>;
    /// 用户完成登录 / 验证后调用，用于恢复该账户的自动查询。
    fn complete(&self, account_id: &str);
    /// 移除该账户的浏览器档案。
    fn remove(&self, account_id: &str) -> Result<(), ProviderError>;
    /// 在账户的页面上下文执行脚本，返回 JSON 字符串（对应 CDP `Runtime.evaluate` 的字符串结果）。
    fn run(&self, account_id: &str, url: &str, script: &str) -> Result<String, ProviderError>;
}

/// 可覆盖的端点配置（仅测试 / 自建代理场景使用；默认空 = 各 provider 内置官方地址）。
#[derive(Clone, Debug, Default)]
pub struct Endpoints {
    /// 若设置，provider 用它替换默认的基地址（如 `http://127.0.0.1:PORT`）。
    pub base_url: Option<String>,
}

impl Endpoints {
    /// 取基地址：优先覆盖值，否则用 provider 的官方默认地址。
    pub fn base<'a>(&'a self, default: &'a str) -> &'a str {
        self.base_url.as_deref().unwrap_or(default)
    }
}

/// 一次查询的上下文。
pub struct QueryContext<'a> {
    pub account: &'a Account,
    /// 合并后的字段：公开字段 + 已从凭据管理器读出的敏感字段。
    pub fields: &'a Fields,
    /// 浏览器会话执行器；非浏览器类 provider 不读它。
    pub browser: Option<&'a dyn BrowserRunner>,
    pub endpoints: &'a Endpoints,
    pub timeout: Duration,
}

impl<'a> QueryContext<'a> {
    /// 常用构造：无浏览器、默认端点、默认超时。
    pub fn simple(account: &'a Account, fields: &'a Fields, endpoints: &'a Endpoints) -> Self {
        Self {
            account,
            fields,
            browser: None,
            endpoints,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// 读取字段值（缺失或仅空白返回空串）。
    pub fn field(&self, name: &str) -> &str {
        self.fields
            .get(name)
            .map(String::as_str)
            .unwrap_or_default()
            .trim()
    }

    /// 校验所有必填字段非空；缺失时返回 `NOT_CONFIGURED`。
    pub fn require(&self, info: &ProviderInfo) -> Result<(), ProviderError> {
        for field in info.fields.iter().filter(|f| f.required) {
            if self.field(field.name).is_empty() {
                return Err(ProviderError::with_detail(
                    ErrorCode::NotConfigured,
                    format!("缺少字段 {}", field.name),
                ));
            }
        }
        Ok(())
    }
}

/// 所有额度供应商实现的统一接口（对应 QuotaPanel 的 `Provider`）。
///
/// 新增 provider：新增 `provider_xxx.rs`，实现本 trait 并提供 `pub static XXX: XxxProvider`，
/// 然后在 `provider::builtin()` 清单里加一行（Rust 没有 Go 的 `init()` 自动注册，显式清单同样简单且顺序确定）。
pub trait Provider: Send + Sync {
    fn info(&self) -> ProviderInfo;
    fn query(&self, ctx: &QueryContext<'_>) -> Result<Snapshot, ProviderError>;
}

/// Provider 注册表（按 ID 排序，遍历顺序确定）。
#[derive(Default)]
pub struct Registry {
    providers: BTreeMap<&'static str, &'static dyn Provider>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册（同 ID 覆盖）。
    pub fn register(&mut self, provider: &'static dyn Provider) {
        self.providers.insert(provider.info().id, provider);
    }

    /// 按 ID 查找。
    pub fn get(&self, id: &str) -> Option<&'static dyn Provider> {
        self.providers.get(id).copied()
    }

    /// 全部已注册 ID（升序）。
    pub fn ids(&self) -> Vec<&'static str> {
        self.providers.keys().copied().collect()
    }

    /// 全部已注册 provider（按 ID 升序）。
    pub fn all(&self) -> Vec<&'static dyn Provider> {
        self.providers.values().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}

/// 编译进本体的 provider 清单。
///
/// M1 只有 openrouter（框架首验）；M2-01 ~ M2-04 按批次把 28 个内置 provider 逐个加到这里。
pub fn builtin() -> Registry {
    let mut registry = Registry::new();
    registry.register(&crate::quota::provider_openrouter::OPENROUTER);
    crate::quota::provider_alibaba_coding::register(&mut registry);
    crate::quota::provider_browser::register(&mut registry);
    crate::quota::provider_cn_browser::register(&mut registry);
    registry.register(&crate::quota::provider_volcengine::VOLCENGINE);
    crate::quota::provider_chutes::register(&mut registry);
    crate::quota::provider_clinepass::register(&mut registry);
    crate::quota::provider_codebuff::register(&mut registry);
    crate::quota::provider_commandcode::register(&mut registry);
    crate::quota::provider_copilot::register(&mut registry);
    crate::quota::provider_custom::register(&mut registry);
    crate::quota::provider_devin::register(&mut registry);
    crate::quota::provider_devpass::register(&mut registry);
    crate::quota::provider_factory::register(&mut registry);
    crate::quota::provider_grok::register(&mut registry);
    crate::quota::provider_ibmbob::register(&mut registry);
    crate::quota::provider_kimi::register(&mut registry);
    crate::quota::provider_kimicode::register(&mut registry);
    crate::quota::provider_minimax::register(&mut registry);
    crate::quota::provider_openai_api::register(&mut registry);
    crate::quota::provider_opencode::register(&mut registry);
    crate::quota::provider_opendesign::register(&mut registry);
    crate::quota::provider_qwen_cloud::register(&mut registry);
    crate::quota::provider_synthetic::register(&mut registry);
    crate::quota::provider_warp::register(&mut registry);
    crate::quota::provider_zai::register(&mut registry);
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::types::Account;

    const KEY_AND_HOME: &[FieldSpec] = &[
        FieldSpec::secret("API_KEY", "k", ""),
        FieldSpec::public("HOME", "h", "").optional(),
    ];
    const HOME_ONLY: &[FieldSpec] = &[FieldSpec::public("HOME", "h", "")];

    #[test]
    fn builtin_registry_contains_openrouter() {
        let registry = builtin();
        let ids = registry.ids();
        assert!(ids.contains(&"openrouter"), "ids = {ids:?}");
        let p = registry.get("openrouter").expect("openrouter registered");
        let info = p.info();
        assert_eq!(info.name, "OpenRouter");
        assert_eq!(info.credential, CredentialKind::ApiKey);
        assert!(info.secret_fields().any(|f| f.name == "API_KEY"));
        assert!(registry.get("missing").is_none());
    }

    #[test]
    fn fresh_registry_is_empty_and_register_overrides_same_id() {
        let empty = Registry::new();
        assert!(empty.is_empty());
        assert!(empty.ids().is_empty());
        let mut registry = Registry::new();
        registry.register(&crate::quota::provider_openrouter::OPENROUTER);
        assert_eq!(registry.len(), 1);
        registry.register(&crate::quota::provider_openrouter::OPENROUTER);
        assert_eq!(registry.len(), 1, "same id must override, not duplicate");
    }

    #[test]
    fn query_context_reads_trimmed_fields_and_requires() {
        let account = Account::default();
        let endpoints = Endpoints::default();
        let mut fields = Fields::new();
        fields.insert("API_KEY".into(), "  sk-test  ".into());
        let ctx = QueryContext::simple(&account, &fields, &endpoints);
        assert_eq!(ctx.field("API_KEY"), "sk-test");
        assert_eq!(ctx.field("MISSING"), "");
        let info = ProviderInfo {
            id: "x",
            name: "X",
            description: "",
            credential: CredentialKind::ApiKey,
            fields: KEY_AND_HOME,
            key_optional: false,
            docs_url: "",
        };
        assert!(ctx.require(&info).is_ok());
        let info_need_home = ProviderInfo {
            fields: HOME_ONLY,
            ..info
        };
        let err = ctx.require(&info_need_home).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotConfigured);
    }

    #[test]
    fn endpoints_override_default_base() {
        let empty = Endpoints::default();
        assert_eq!(empty.base("https://official"), "https://official");
        let overridden = Endpoints {
            base_url: Some("http://127.0.0.1:9".into()),
        };
        assert_eq!(overridden.base("https://official"), "http://127.0.0.1:9");
    }
}
