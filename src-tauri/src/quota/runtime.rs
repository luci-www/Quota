//! M2 运行时装配：内置 provider 注册表、目录（供前端建账号）、全局浏览器会话与 Webhook 告警器。

use crate::quota::browser::BrowserSession;
use crate::quota::i18n::text;
use crate::quota::provider::{builtin, ProviderInfo, Registry};
use crate::quota::types::CredentialKind;
use crate::quota::webhook::Alerter;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::OnceLock;

static REGISTRY: OnceLock<Registry> = OnceLock::new();
static BROWSER: OnceLock<BrowserSession> = OnceLock::new();
static ALERTER: OnceLock<Alerter> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 进程级初始化（在 `main` 打开 Store 后调用一次；重复调用无副作用）。
pub fn init(data_dir: PathBuf) {
    let _ = DATA_DIR.set(data_dir.clone());
    let _ = BROWSER.set(BrowserSession::new(data_dir.join("browser")));
    let _ = ALERTER.set(Alerter::new(Some(data_dir.join("alert-state.json"))));
}

/// 全部内置 provider 注册表（首次访问时构造）。
pub fn registry() -> &'static Registry {
    REGISTRY.get_or_init(builtin)
}

/// 全局浏览器会话管理器；未调用 `init` 时使用系统临时目录（不会污染用户数据）。
pub fn browser() -> &'static BrowserSession {
    BROWSER.get_or_init(|| BrowserSession::new(std::env::temp_dir().join("quota-browser-fallback")))
}

/// 全局 Webhook 告警器；未 `init` 时不持久化基线。
pub fn alerter() -> &'static Alerter {
    ALERTER.get_or_init(|| Alerter::new(None))
}

pub fn data_dir() -> Option<&'static PathBuf> {
    DATA_DIR.get()
}

#[derive(Clone, Debug, Serialize)]
pub struct CatalogField {
    pub name: &'static str,
    pub label: String,
    pub hint: String,
    pub secret: bool,
    pub required: bool,
    pub multiline: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CatalogProvider {
    pub id: &'static str,
    pub name: String,
    pub description: String,
    /// `api_key` / `cookie` / `browser_session` / `custom` / `local_login`
    pub credential: &'static str,
    pub docs_url: &'static str,
    pub key_optional: bool,
    pub fields: Vec<CatalogField>,
}

fn credential_str(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::LocalLogin => "local_login",
        CredentialKind::ApiKey => "api_key",
        CredentialKind::Cookie => "cookie",
        CredentialKind::BrowserSession => "browser_session",
        CredentialKind::Custom => "custom",
    }
}

fn entry(info: &ProviderInfo) -> CatalogProvider {
    CatalogProvider {
        id: info.id,
        name: text(info.name),
        description: text(info.description),
        credential: credential_str(info.credential),
        docs_url: info.docs_url,
        key_optional: info.key_optional,
        fields: info
            .fields
            .iter()
            .map(|f| CatalogField {
                name: f.name,
                label: text(f.label),
                hint: text(f.hint),
                secret: f.secret,
                required: f.required,
                multiline: f.multiline,
            })
            .collect(),
    }
}

/// 全部内置 provider（按 ID 升序，展示名 / 说明 / 字段标签均已翻译）。
pub fn catalog() -> Vec<CatalogProvider> {
    registry().all().iter().map(|p| entry(&p.info())).collect()
}

/// 单个 provider 的目录项（ID 不存在返回 None）。
pub fn catalog_entry(id: &str) -> Option<CatalogProvider> {
    registry().get(id).map(|p| entry(&p.info()))
}

/// 是否为 Quota 新增 provider（即不在 Quota 旧 9 家清单里的内置 provider）。
pub fn is_quota_provider(id: &str) -> bool {
    registry().get(id).is_some()
}

/// 浏览器登录页 URL（非浏览器类 provider 返回 None）。
pub fn login_url(id: &str) -> Option<&'static str> {
    match id {
        "claude-web" => Some(crate::quota::provider_browser::CLAUDE_LOGIN_URL),
        "codex-web" => Some(crate::quota::provider_browser::CODEX_LOGIN_URL),
        "cursor-web" => Some(crate::quota::provider_browser::CURSOR_LOGIN_URL),
        "trae-cn" => Some(crate::quota::provider_cn_browser::TRAE_CN_LOGIN_URL),
        "qoder-cn" => Some(crate::quota::provider_cn_browser::QODER_CN_LOGIN_URL),
        "doubao" => Some(crate::quota::provider_cn_browser::DOUBAO_LOGIN_URL),
        "doubao-work" => Some(crate::quota::provider_cn_browser::DOUBAO_WORK_LOGIN_URL),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lists_all_builtin_providers_with_translated_text() {
        let all = catalog();
        let ids: Vec<&str> = all.iter().map(|p| p.id).collect();
        for expected in [
            "alibaba-coding",
            "chutes",
            "claude-web",
            "clinepass",
            "codebuff",
            "codex-web",
            "commandcode",
            "copilot",
            "cursor-web",
            "custom",
            "devin",
            "devpass",
            "doubao",
            "doubao-work",
            "factory",
            "grok",
            "ibmbob",
            "kimi",
            "kimi-code",
            "minimax",
            "openai-api",
            "opencode",
            "opendesign",
            "openrouter",
            "qoder-cn",
            "qwen-cloud",
            "synthetic",
            "trae-cn",
            "volcengine",
            "warp",
            "zai",
        ] {
            assert!(
                ids.contains(&expected),
                "missing provider {expected}; ids = {ids:?}"
            );
        }
        assert_eq!(ids.len(), 31);
        // 展示名 / 说明经过语言包翻译（没有残留 provider.* key）
        for p in &all {
            assert!(
                !p.name.starts_with("provider."),
                "untranslated name for {}",
                p.id
            );
            assert!(
                !p.description.starts_with("provider."),
                "untranslated description for {}",
                p.id
            );
            for f in &p.fields {
                assert!(
                    !f.label.starts_with("provider."),
                    "untranslated label for {}: {}",
                    p.id,
                    f.label
                );
                assert!(
                    !f.hint.starts_with("provider."),
                    "untranslated hint for {}: {}",
                    p.id,
                    f.hint
                );
            }
        }
        let custom = catalog_entry("custom").unwrap();
        assert_eq!(custom.credential, "custom");
        assert_eq!(custom.fields[0].name, "CONFIG");
        assert!(custom.fields[0].multiline);
        assert_eq!(
            catalog_entry("claude-web").unwrap().credential,
            "browser_session"
        );
        assert_eq!(
            login_url("cursor-web"),
            Some("https://cursor.com/dashboard")
        );
        assert_eq!(login_url("trae-cn"), Some("https://www.trae.cn/usage"));
        assert_eq!(
            login_url("qoder-cn"),
            Some("https://qoder.cn/account/usage")
        );
        assert_eq!(login_url("doubao"), Some("https://www.doubao.com/chat/"));
        assert_eq!(
            login_url("doubao-work"),
            Some("https://www.doubao.com/work/")
        );
        assert_eq!(login_url("openrouter"), None);
        assert!(is_quota_provider("openrouter"));
        assert!(!is_quota_provider("codex"));
    }
}
