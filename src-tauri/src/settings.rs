use crate::vault;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, State};

type Values = BTreeMap<String, String>;
pub type Shared = Arc<Store>;
/// 旧版 9 家（本机登录 / 平台接口的既有实现）。
pub const PROVIDERS: [&str; 9] = [
    "codex",
    "claude",
    "cursor",
    "antigravity",
    "deepseek",
    "mimo",
    "nayuto",
    "openai",
    "workbuddy",
];

/// Quota 新增 provider（M2，移植自 QuotaPanel）：不在旧 9 家清单里的内置 provider。
pub fn quota_provider(provider: &str) -> Option<crate::quota::provider::ProviderInfo> {
    if PROVIDERS.contains(&provider) {
        return None;
    }
    crate::quota::runtime::registry().get(provider).map(|p| p.info())
}

/// 某 provider 的敏感字段名列表（旧 9 家 + Quota 新增 provider 统一入口）。
pub fn secret_field_names(provider: &str) -> Vec<&'static str> {
    if let Some(info) = quota_provider(provider) {
        return info.secret_fields().map(|f| f.name).collect();
    }
    secret_fields(provider).to_vec()
}

/// 某 provider 的公开字段名列表（旧 9 家 + Quota 新增 provider 统一入口）。
pub fn public_field_names(provider: &str) -> Vec<&'static str> {
    if let Some(info) = quota_provider(provider) {
        return info.public_fields().map(|f| f.name).collect();
    }
    public_fields(provider).to_vec()
}

/// 是否已知平台（旧 9 家或 Quota 新增 provider）。
pub fn is_known_provider(provider: &str) -> bool {
    PROVIDERS.contains(&provider) || quota_provider(provider).is_some()
}

fn secret_fields(provider: &str) -> &'static [&'static str] {
    match provider {
        "openai" => &["AUTH", "ORGANIZATION"],
        "deepseek" => &["AUTH", "COOKIE", "API_KEY"],
        "claude" | "antigravity" => &["ACCESS_TOKEN"],
        "nayuto" => &["AUTH"],
        "mimo" => &["COOKIE", "API_PLATFORM_PH"],
        "workbuddy" => &["COOKIE"],
        _ => &[],
    }
}
fn public_fields(provider: &str) -> &'static [&'static str] {
    match provider {
        "openai" => &["OPENAI_PROFILE"],
        "codex" => &["HOME", "CC_SWITCH_ACCOUNT_ID"],
        "cursor" => &["GLOBAL_STORAGE"],
        "claude" => &["CREDENTIALS_FILE", "STATUSLINE_FILE"],
        "antigravity" => &[
            "CREDENTIALS_FILE",
            "ANTIGRAVITY_SOURCE",
            "STATUSLINE_FILE",
            "PROJECT_ID",
            "MAGPIE_USER",
            "WEB_MAGPIE_USER",
        ],
        "workbuddy" => &["USER_AGENT"],
        _ => &[],
    }
}
fn key(provider: &str, field: &str) -> String {
    let prefix = match (provider, field) {
        ("antigravity", "ACCESS_TOKEN" | "CREDENTIALS_FILE" | "PROJECT_ID") => "GEMINI".into(),
        ("antigravity", "WEB_MAGPIE_USER") => "GEMINI".into(),
        _ => provider.to_ascii_uppercase(),
    };
    format!("{prefix}_{field}")
}
fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub revision: String,
    pub fields: Values,
    pub pinned: bool,
    pub background: bool,
    pub legacy: bool,
    pub profile: bool,
}
impl Account {
    fn credential_key(&self, field: &str) -> String {
        if !self.legacy {
            return format!("V2_{}_{}_{field}", self.id, self.revision);
        }
        if self.profile {
            return format!("PROFILE_{}_{}_{field}", self.id, self.revision);
        }
        key(&self.provider, field)
    }
    pub fn values(&self) -> Values {
        let mut fields = self.fields.clone();
        if let Some(info) = quota_provider(&self.provider) {
            if !self.legacy {
                for field in info.secret_fields() {
                    if let Some(secret) = vault::quota::read(&self.id, &self.revision, field.name) {
                        fields.insert(field.name.into(), secret);
                    }
                }
            }
            return fields;
        }
        for &field in secret_fields(&self.provider) {
            if let Some(secret) = vault::read(&self.credential_key(field)) {
                fields.insert(field.into(), secret);
            }
        }
        fields
    }
    fn cleanup(&self, app: &AppHandle) {
        if let Some(info) = quota_provider(&self.provider) {
            if !self.legacy {
                for field in info.secret_fields() {
                    vault::quota::delete(&self.id, &self.revision, field.name);
                }
            }
            return;
        }
        if let Some(profile) = self.fields.get("OPENAI_PROFILE") {
            crate::login::openai::discard_unused(app, profile);
        }
        // 迁移只读旧凭据，删除 2.0 连接不会清空其他客户端或 1.x 的登录。
        if !self.legacy {
            for &field in secret_fields(&self.provider) {
                vault::delete(&self.credential_key(field))
            }
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub active: String,
    pub theme: String,
    pub language: String,
    pub accent: String,
    pub opacity: u8,
    pub light_opacity: Option<u8>,
    pub dark_opacity: Option<u8>,
    pub light_transparency: u8,
    pub dark_transparency: u8,
    pub glass: bool,
    pub sync_accent: bool,
    pub light_accent: String,
    pub dark_accent: String,
    pub minute_interval: u32,
    pub minute_chart: String,
    pub provider_order: Vec<String>,
    pub ring_order: Vec<String>,
    pub extra_pins: Option<Vec<String>>,
    pub ring_follow_theme: bool,
    pub ring_color: String,
    pub ring_width: u32,
    pub floating: String,
    pub size: u32,
    pub edge_hide: bool,
    pub counterclockwise: bool,
    pub auto_collapse: bool,
    pub autostart: bool,
    pub interval: u64,
    pub multi: bool,
    pub cc_switch: bool,
    /// 第二阶段迁移标记：首次加载时默认启用多账户与内置 CC Switch。
    #[serde(default)]
    pub phase3_multi_enabled: bool,
    pub alerts: bool,
    pub threshold: u8,
    pub recovery: bool,
    pub quiet: bool,
    pub quiet_start: String,
    pub quiet_end: String,
    pub forecast: bool,
    pub updates: bool,
    pub reset_news: bool,
    pub pricing: crate::notices::Pricing,
    pub preview: bool,
    pub skipped: String,
    pub pet_preview: bool,
    pub pet_show_ball: bool,
    pub pets: Vec<String>,
    /// M2：Webhook 提醒配置（对应 QuotaPanel `AlertOptions`）。
    pub webhook_enabled: bool,
    pub webhook_url: String,
    pub webhook_threshold: String,
    pub webhook_content_type: String,
    pub webhook_body: String,
    pub roots: BTreeMap<String, PathBuf>,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            active: String::new(),
            theme: "dark".into(),
            language: "system".into(),
            accent: "#3478F6".into(),
            opacity: 70,
            light_opacity: None,
            dark_opacity: None,
            light_transparency: 12,
            dark_transparency: 16,
            glass: true,
            sync_accent: true,
            light_accent: "#2F72E8".into(),
            dark_accent: "#3478F6".into(),
            minute_interval: 5,
            minute_chart: "bar".into(),
            provider_order: Vec::new(),
            ring_order: Vec::new(),
            extra_pins: None,
            ring_follow_theme: true,
            ring_color: "#2F72E8".into(),
            ring_width: 58,
            floating: "ball".into(),
            size: 88,
            edge_hide: true,
            counterclockwise: false,
            auto_collapse: true,
            autostart: false,
            interval: 60,
            multi: true,
            cc_switch: true,
            phase3_multi_enabled: true,
            alerts: false,
            threshold: 10,
            recovery: false,
            quiet: false,
            quiet_start: "22:00".into(),
            quiet_end: "08:00".into(),
            forecast: false,
            updates: true,
            reset_news: false,
            pricing: Default::default(),
            preview: false,
            skipped: String::new(),
            pet_preview: false,
            pet_show_ball: false,
            pets: Vec::new(),
            webhook_enabled: false,
            webhook_url: String::new(),
            webhook_threshold: "warning".into(),
            webhook_content_type: "application/json".into(),
            webhook_body: String::new(),
            roots: default_roots(),
        }
    }
}

/// M3：本机 CLI / 桌面端日志目录默认表（16 家 + Cursor 归属旧 provider）。
/// 用户可在设置里改路径；加载旧配置时只补缺失 key，不覆盖用户已改的路径。
pub fn default_roots() -> BTreeMap<String, PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let root = |var: &str, default: &str| {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(default))
    };
    let dubao_cli = std::env::var_os("DOUBAO_CLI_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(|| home.join("AppData").join("Local"))
                .join("doubao_cli")
        });
    BTreeMap::from([
        ("codex".into(), root("CODEX_HOME", ".codex")),
        ("claude".into(), root("CLAUDE_CONFIG_DIR", ".claude")),
        // ZCode：桌面端（~/.zcode/v2，仅任务索引无用量账本）与 CLI（~/.zcode/cli/db/db.sqlite）分开、不重复。
        ("zcode".into(), home.join(".zcode").join("v2")),
        ("zcode-cli".into(), home.join(".zcode")),
        ("antigravity".into(), home.join(".gemini")),
        ("qwen".into(), root("QWEN_HOME", ".qwen")),
        ("qoder-cn".into(), home.join(".qoder-cn")),
        ("codebuddy".into(), home.join(".codebuddy")),
        ("dsh".into(), home.join(".dsh")),
        ("kimi".into(), home.join(".kimi")),
        ("minimax".into(), home.join(".minimax")),
        ("mimo".into(), home.join(".mimo")),
        ("trae".into(), home.join(".trae-cn")),
        ("doubao".into(), dubao_cli),
        ("deepcode".into(), home.join(".deepcode")),
    ])
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Config {
    pub prefs: Prefs,
    pub accounts: Vec<Account>,
}
impl Config {
    pub fn enabled(&self, account: &Account) -> bool {
        (!account.profile || self.prefs.multi)
            && (!account.fields.contains_key("CC_SWITCH_ACCOUNT_ID") || self.prefs.cc_switch)
    }
    fn ensure_active(&mut self) {
        if !self
            .accounts
            .iter()
            .any(|a| a.id == self.prefs.active && self.enabled(a))
        {
            self.prefs.active = self
                .accounts
                .iter()
                .find(|a| self.enabled(a))
                .map(|a| a.id.clone())
                .unwrap_or_default();
        }
    }
}
fn read_json(path: &Path) -> Option<Value> {
    if fs::metadata(path).ok()?.len() > 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}
fn legacy(dir: &Path) -> Config {
    let old = read_json(&dir.join("config.json")).unwrap_or_default();
    let layout = read_json(&dir.join("panel-layout.json")).unwrap_or_default();
    let mut p = Prefs::default();
    let copy = |name: &str, field: &mut String| {
        if let Some(v) = old[name].as_str() {
            *field = v.into()
        }
    };
    copy("ACTIVE_PROVIDER", &mut p.active);
    copy("UI_THEME", &mut p.theme);
    copy("UI_LANGUAGE", &mut p.language);
    copy("UI_LIGHT_ACCENT_COLOR", &mut p.light_accent);
    copy("UI_DARK_ACCENT_COLOR", &mut p.dark_accent);
    p.sync_accent = old["UI_SYNC_ACCENT_COLOR"].as_bool().unwrap_or(true);
    p.glass = old["UI_GLASS_EFFECT"].as_bool().unwrap_or(true);
    // 1.x 两种主题各自保存不透明度。已安装的早期 2.0 若只有 opacity，前端继续沿用它。
    p.light_opacity = old["UI_LIGHT_PANEL_OPACITY"]
        .as_u64()
        .map(|n| n.clamp(70, 100) as u8);
    p.dark_opacity = old["UI_DARK_PANEL_OPACITY"]
        .as_u64()
        .map(|n| n.clamp(70, 100) as u8);
    p.light_transparency = old["UI_LIGHT_BASIC_TRANSPARENCY"]
        .as_u64()
        .unwrap_or(12)
        .min(25) as u8;
    p.dark_transparency = old["UI_DARK_BASIC_TRANSPARENCY"]
        .as_u64()
        .unwrap_or(16)
        .min(25) as u8;
    p.minute_interval = old["MINUTE_USAGE_INTERVAL_MINUTES"]
        .as_u64()
        .unwrap_or(5)
        .clamp(1, 60) as u32;
    if old["MINUTE_USAGE_CHART_TYPE"] == "line" {
        p.minute_chart = "line".into()
    }
    // 顶部平台和长按排序的细环在 1.x 分开保存。按平台标识继承顺序，包括尚未连接的快捷入口。
    let order = |key: &str| {
        layout[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| {
                match id {
                    "gemini" | "gemini_web" => "antigravity",
                    _ => id,
                }
                .to_owned()
            })
            .collect::<Vec<_>>()
    };
    p.provider_order = order("pinned_providers");
    p.ring_order = order("light_ring_order");
    if !layout["pinned_providers"].is_array() {
        p.provider_order = vec!["codex".into(), "claude".into(), "cursor".into()];
    }
    p.ring_width = layout["light_ring_width"]
        .as_u64()
        .unwrap_or(58)
        .clamp(40, 120) as u32;
    if matches!(p.active.as_str(), "gemini" | "gemini_web") {
        p.active = "antigravity".into();
    }
    let opacity = if p.theme == "light" {
        "UI_LIGHT_PANEL_OPACITY"
    } else {
        "UI_DARK_PANEL_OPACITY"
    };
    p.opacity = old[opacity]
        .as_u64()
        .unwrap_or(p.opacity as u64)
        .clamp(70, 100) as u8;
    copy("FLOATING_STYLE", &mut p.floating);
    copy("FLOATING_RING_COLOR", &mut p.ring_color);
    p.ring_follow_theme = old["FLOATING_RING_FOLLOW_THEME"].as_bool().unwrap_or(true);
    copy("QUOTA_QUIET_START", &mut p.quiet_start);
    copy("QUOTA_QUIET_END", &mut p.quiet_end);
    copy(
        if p.theme == "light" {
            "UI_LIGHT_ACCENT_COLOR"
        } else {
            "UI_DARK_ACCENT_COLOR"
        },
        &mut p.accent,
    );
    p.interval = (old["REFRESH_INTERVAL"].as_u64().unwrap_or(60000) / 1000).clamp(5, 86400);
    p.size = old["WIDGET_COMPACT_SIZE"]
        .as_u64()
        .unwrap_or(88)
        .clamp(72, 124) as u32;
    p.threshold = old["QUOTA_ALERT_THRESHOLD"]
        .as_u64()
        .unwrap_or(10)
        .clamp(1, 50) as u8;
    for (name, field) in [
        ("ACCOUNT_PROFILES_ENABLED", &mut p.multi),
        ("CC_SWITCH_ENABLED", &mut p.cc_switch),
        ("EDGE_HIDE_ENABLED", &mut p.edge_hide),
        ("PANEL_AUTO_COLLAPSE_ON_DEACTIVATE", &mut p.auto_collapse),
        ("AUTO_START_ENABLED", &mut p.autostart),
        (
            "QUOTA_WEEKLY_RING_COUNTERCLOCKWISE",
            &mut p.counterclockwise,
        ),
        ("QUOTA_ALERT_ENABLED", &mut p.alerts),
        ("QUOTA_RECOVERY_ALERT_ENABLED", &mut p.recovery),
        ("QUOTA_QUIET_ENABLED", &mut p.quiet),
        ("QUOTA_FORECAST_ENABLED", &mut p.forecast),
        ("UPDATE_AUTO_CHECK_ENABLED", &mut p.updates),
    ] {
        if let Some(b) = old[name].as_bool() {
            *field = b
        }
    }
    if let Some(path) = old["CODEX_HOME"].as_str().filter(|v| !v.is_empty()) {
        p.roots.insert("codex".into(), path.into());
    }
    p.pricing.migrate(&old);
    p.reset_news = old["CODEX_RESET_ALERT_ENABLED"] == true;
    p.preview = old["UPDATE_CHANNEL"] == "prerelease";
    p.pet_preview = old["PET_UPDATE_CHANNEL"] == "prerelease";
    p.pet_show_ball = old["VPET_SHOW_BALL"] == true;
    if old["VPET_ENABLED"] == true {
        let layout = read_json(&dir.join("vpet/layout.json")).unwrap_or_default();
        p.pets
            .push(layout["character"].as_str().unwrap_or("vpet").to_owned());
        for (key, role) in [
            ("VPET_EXTRA_VPET_COUNT", "vpet"),
            ("VPET_EXTRA_WHALE_COUNT", "whale"),
            ("VPET_EXTRA_BAILONG_COUNT", "bailong"),
        ] {
            for _ in 0..old[key].as_u64().unwrap_or(0).min(12) {
                p.pets.push(role.into());
            }
        }
    }
    let contains = |items: &Value, item: &str| {
        items
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i == item))
    };
    let mut accounts = Vec::new();
    for provider in PROVIDERS {
        if contains(&old["DISABLED_PROVIDER_IDS"], provider) {
            continue;
        }
        let fields: Values = public_fields(provider)
            .iter()
            .filter_map(|&field| {
                old[key(provider, field)]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(|v| (field.into(), v.into()))
            })
            .collect();
        let local = match provider {
            "codex" => p.roots["codex"].join("auth.json").is_file(),
            "cursor" => dirs::data_dir()
                .is_some_and(|d| d.join("Cursor/User/globalStorage/state.vscdb").is_file()),
            "claude" => {
                p.roots["claude"].join(".credentials.json").is_file()
                    || p.roots["claude"].join("quota-usage.json").is_file()
                    || p.roots["claude"].join(LEGACY_STATUSLINE_FILE).is_file()
            }
            "antigravity" => {
                crate::google_local::hub(&p.roots["antigravity"]).is_some()
                    || crate::google_local::cli().is_some()
                    || dirs::home_dir()
                        .is_some_and(|d| d.join(".config/magpie/quotas.json").is_file())
                    || p.roots["antigravity"].join("oauth_creds.json").is_file()
                    || p.roots["antigravity"]
                        .join("antigravity-cli/quota-usage.json")
                        .is_file()
                    || p.roots["antigravity"]
                        .join("antigravity-cli")
                        .join(LEGACY_STATUSLINE_FILE)
                        .is_file()
            }
            _ => false,
        };
        if fields.is_empty()
            && !local
            && !secret_fields(provider)
                .iter()
                .any(|f| vault::read(&key(provider, f)).is_some())
        {
            continue;
        }
        accounts.push(Account {
            id: provider.into(),
            provider: provider.into(),
            fields,
            legacy: true,
            revision: id(),
            background: contains(&old["BACKGROUND_PROVIDER_IDS"], provider),
            pinned: p.provider_order.iter().any(|id| id == provider),
            ..Default::default()
        });
    }
    if let Some(pins) = layout["pinned_providers"].as_array() {
        // 继承用户的排序，避免导入后被注册表顺序覆盖。
        accounts.sort_by_key(|account| {
            pins.iter()
                .position(|id| id == &account.provider)
                .unwrap_or(usize::MAX)
        });
    }
    if let Some(list) =
        read_json(&dir.join("account-profiles.json")).and_then(|v| v.as_array().cloned())
    {
        for entry in list {
            let get = |field: &str| entry[field].as_str().unwrap_or_default().to_owned();
            let mut provider = get("provider");
            if matches!(provider.as_str(), "gemini" | "gemini_web") {
                provider = "antigravity".into();
            }
            let identifier = get("id");
            if accounts.iter().any(|a| a.id == identifier) {
                continue;
            }
            let revision = get("revision");
            if !PROVIDERS.contains(&provider.as_str())
                || [&identifier, &revision]
                    .iter()
                    .any(|v| v.len() != 32 || !v.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                continue;
            }
            let fields = public_fields(&provider)
                .iter()
                .filter_map(|&field| {
                    let source = if entry["provider"] == "gemini_web" && field == "WEB_MAGPIE_USER"
                    {
                        "MAGPIE_USER"
                    } else {
                        field
                    };
                    if entry["provider"] == "gemini_web" && field == "MAGPIE_USER" {
                        return None;
                    }
                    entry["fields"][source]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .map(|v| (field.into(), v.into()))
                })
                .collect();
            let background = contains(&old["BACKGROUND_PROFILE_IDS"], &identifier);
            accounts.push(Account {
                id: identifier,
                name: get("name"),
                provider,
                fields,
                legacy: true,
                revision,
                background,
                pinned: background,
                profile: true,
            });
        }
    }
    p.extra_pins = Some(
        p.provider_order
            .iter()
            .filter(|key| {
                PROVIDERS.contains(&key.as_str())
                    && !contains(&old["DISABLED_PROVIDER_IDS"], key)
                    && !accounts.iter().any(|a| !a.profile && &a.provider == *key)
            })
            .cloned()
            .collect(),
    );
    let mut config = Config { prefs: p, accounts };
    config.ensure_active();
    config
}

/// 新版配置文件与历史配置兼容常量。
const CONFIG_FILE: &str = "quota.json";
const LEGACY_CONFIG_FILE: &str = "tokenmeter-v2.json";
pub(crate) const LEGACY_STATUSLINE_FILE: &str = "tokenmeter-usage.json";
pub struct Store {
    pub dir: PathBuf,
    pub config: Mutex<Config>,
}
impl Store {
    pub fn open() -> Result<Shared, String> {
        let base = dirs::data_dir().ok_or("无法定位用户目录")?;
        let roaming = base.join("Quota");
        let legacy_roaming = base.join("TokenSpider");
        // 旧版目录整体迁移为 Quota（同盘直接重命名；失败时回退读取旧目录，不丢数据）。
        if !roaming.exists() && legacy_roaming.exists() {
            let _ = fs::rename(&legacy_roaming, &roaming);
        }
        let active = if roaming.exists() {
            roaming.clone()
        } else {
            legacy_roaming
        };
        let location = read_json(&active.join("location.json")).unwrap_or_default();
        let has_config = |p: &PathBuf| {
            p.join(CONFIG_FILE).is_file()
                || p.join(LEGACY_CONFIG_FILE).is_file()
                || p.join("config.json").is_file()
        };
        let installed = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.join("data")))
            .filter(|_| !cfg!(debug_assertions));
        let dir = location["data_dir"]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| installed.clone().filter(|p| has_config(p)))
            .unwrap_or_else(|| {
                if has_config(&active) {
                    active.clone()
                } else {
                    installed.unwrap_or(roaming.clone())
                }
            });
        let dir = crate::storage::resolve(dir)?;
        fs::create_dir_all(&dir).map_err(|_| "数据目录不可写")?;
        let path = dir.join(CONFIG_FILE);
        let legacy_path = dir.join(LEGACY_CONFIG_FILE);
        let mut config: Config = if path.exists() {
            serde_json::from_value(read_json(&path).ok_or("无法读取 Quota 设置")?)
                .map_err(|_| "设置格式不兼容，请保留原文件")?
        } else if legacy_path.exists() {
            // 从旧版配置迁移：读取旧文件，后续保存写入 quota.json。
            serde_json::from_value(read_json(&legacy_path).ok_or("无法读取旧版设置")?)
                .map_err(|_| "设置格式不兼容，请保留原文件")?
        } else {
            legacy(&dir)
        };
        // 旧的胶囊样式已移除，加载后映射到悬浮球，避免下次保存其他设置时校验失败。
        if config.prefs.floating == "pill" {
            config.prefs.floating = "ball".into();
        }
        // M3：补齐新增的本机 CLI 日志目录（只补缺失 key，不覆盖用户已改路径）。
        // 旧版把 `zcode` 指向 `~/.zcode`（CLI 库）时迁移为 zcode-cli=原路径、zcode=桌面端 `~/.zcode/v2`。
        let home_zcode = dirs::home_dir().unwrap_or_default().join(".zcode");
        if config.prefs.roots.get("zcode") == Some(&home_zcode)
            && !config.prefs.roots.contains_key("zcode-cli")
        {
            config.prefs.roots.insert("zcode-cli".into(), home_zcode.clone());
            config.prefs.roots.insert("zcode".into(), home_zcode.join("v2"));
        }
        for (key, value) in default_roots() {
            config.prefs.roots.entry(key).or_insert(value);
        }
        // 已有配置升级：默认启用多账户与内置 CC Switch（只迁移一次，之后尊重用户关闭）。
        if !config.prefs.phase3_multi_enabled {
            config.prefs.multi = true;
            config.prefs.cc_switch = true;
            config.prefs.phase3_multi_enabled = true;
        }
        // 角色也可以在主桌宠右键菜单切换；重启时沿用宿主最后保存的选择。
        if let Some(first) = config.prefs.pets.first_mut() {
            if let Some(layout) = read_json(&dir.join("vpet/layout.json")) {
                if let Some(role) = layout["character"]
                    .as_str()
                    .filter(|r| matches!(*r, "vpet" | "whale" | "bailong"))
                {
                    let folder = if role == "vpet" { "vup" } else { role };
                    if dir
                        .join("extensions/vpet/resources/pet")
                        .join(folder)
                        .is_dir()
                    {
                        *first = role.into();
                    }
                }
            }
        }
        let store = Arc::new(Self {
            dir,
            config: Mutex::new(config),
        });
        if !path.exists() {
            store.save(&store.snapshot())?
        }
        Ok(store)
    }
    fn save(&self, value: &Config) -> Result<(), String> {
        let path = self.dir.join(CONFIG_FILE);
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(value).map_err(|_| "设置序列化失败")?;
        if data.len() > 1024 * 1024 {
            return Err("设置过大".into());
        }
        fs::write(&tmp, data)
            .and_then(|_| fs::rename(tmp, path))
            .map_err(|_| "无法原子保存设置".into())
    }
    pub fn snapshot(&self) -> Config {
        self.config.lock().unwrap().clone()
    }
    pub(crate) fn update(
        &self,
        app: &AppHandle,
        edit: impl FnOnce(&mut Config) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut state = self.config.lock().map_err(|_| "设置不可用")?;
        let mut next = state.clone();
        edit(&mut next)?;
        next.ensure_active();
        if next.prefs.autostart != state.prefs.autostart {
            autostart(next.prefs.autostart)?;
        }
        if let Err(error) = self.save(&next) {
            if next.prefs.autostart != state.prefs.autostart {
                let _ = autostart(state.prefs.autostart);
            }
            return Err(error);
        }
        *state = next;
        for label in ["main", "floating", "ring-details"] {
            let _ = app.emit_to(label, "configuration", &*state);
        }
        Ok(())
    }
}
fn autostart(enabled: bool) -> Result<(), String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (run, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map_err(|_| "无法访问启动项")?;
    let path = std::env::current_exe().map_err(|_| "无法定位程序")?;
    if enabled {
        run.set_value("Quota", &format!("\"{}\"", path.display()))
            .map_err(|_| "无法保存启动项")?;
        let _ = run.delete_value("TokenMeter");
    } else {
        let mut failed = false;
        for name in ["Quota", "TokenMeter"] {
            if let Err(e) = run.delete_value(name) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    failed = true;
                }
            }
        }
        if failed {
            return Err("无法取消启动项".into());
        }
    }
    Ok(())
}
#[tauri::command]
pub fn configuration(store: State<Shared>) -> Config {
    store.snapshot()
}

#[tauri::command]
pub fn save_preferences(app: AppHandle, store: State<Shared>, patch: Value) -> Result<(), String> {
    store.update(&app, |config| {
        let mut v = serde_json::to_value(&config.prefs).map_err(|_| "设置异常")?;
        for (key, value) in patch.as_object().ok_or("设置格式无效")? {
            if v.get(key).is_none() {
                return Err("未知设置".into());
            }
            v[key] = value.clone();
        }
        let mut p: Prefs = serde_json::from_value(v).map_err(|_| "设置格式无效")?;
        // Webhook 配置归一化与校验（M2-05）。
        let webhook = crate::quota::webhook::normalize_options(crate::quota::webhook::AlertOptions {
            enabled: p.webhook_enabled,
            url: p.webhook_url.clone(),
            threshold: p.webhook_threshold.clone(),
            content_type: p.webhook_content_type.clone(),
            body_template: p.webhook_body.clone(),
        });
        p.webhook_url = webhook.url.clone();
        p.webhook_threshold = webhook.threshold.clone();
        p.webhook_content_type = webhook.content_type.clone();
        if p.webhook_body.chars().count() > 16 * 1024 || p.webhook_url.chars().count() > 2048 {
            return Err("Webhook 配置过长".into());
        }
        if p.webhook_enabled {
            if p.webhook_url.is_empty() {
                return Err(crate::quota::i18n::text("error.quota.alert.url-required"));
            }
            if let Err(error) = crate::quota::webhook::validate_webhook_url(&p.webhook_url) {
                return Err(error);
            }
        }
        if !p.pricing.valid()
            || p.pets.len() > 36
            || p.pets
                .iter()
                .any(|r| !matches!(r.as_str(), "vpet" | "whale" | "bailong" | "custom"))
            || !(5..=86400).contains(&p.interval)
            || !(72..=124).contains(&p.size)
            || !(1..=50).contains(&p.threshold)
            || !(0..=100).contains(&p.opacity)
            || [p.light_opacity, p.dark_opacity]
                .into_iter()
                .flatten()
                .any(|v| v > 100)
            || p.light_transparency > 100
            || p.dark_transparency > 100
            || !(1..=60).contains(&p.minute_interval)
            || !matches!(p.minute_chart.as_str(), "bar" | "line")
            || !(40..=120).contains(&p.ring_width)
            || [&p.light_accent, &p.dark_accent, &p.ring_color]
                .iter()
                .any(|color| {
                    color.len() != 7
                        || !color.starts_with('#')
                        || !color[1..].bytes().all(|b| b.is_ascii_hexdigit())
                })
            || !matches!(p.floating.as_str(), "ball" | "light_ring" | "hidden")
            || !matches!(p.theme.as_str(), "dark" | "light" | "system")
            || p.accent.len() != 7
            || !p.accent.starts_with('#')
            || !p.accent[1..].bytes().all(|c| c.is_ascii_hexdigit())
            || [&p.quiet_start, &p.quiet_end]
                .iter()
                .any(|s| chrono::NaiveTime::parse_from_str(s, "%H:%M").is_err())
        {
            return Err("请检查设置值的范围".into());
        }
        config.prefs = p;
        Ok(())
    })
}

#[tauri::command]
pub fn account_options(
    app: AppHandle,
    store: State<Shared>,
    id: String,
    pinned: Option<bool>,
    background: Option<bool>,
    position: Option<usize>,
) -> Result<(), String> {
    store.update(&app, |config| {
        let index = config
            .accounts
            .iter()
            .position(|a| a.id == id)
            .ok_or("连接不存在")?;
        let mut item = config.accounts.remove(index);
        if let Some(p) = pinned {
            item.pinned = p
        }
        if let Some(b) = background {
            item.background = b
        }
        config
            .accounts
            .insert(position.unwrap_or(index).min(config.accounts.len()), item);
        Ok(())
    })
}
#[tauri::command]
pub fn save_connection(
    app: AppHandle,
    store: State<Shared>,
    account_id: Option<String>,
    provider: String,
    name: String,
    fields: Values,
    pinned: Option<bool>,
) -> Result<(), String> {
    if !is_known_provider(&provider) {
        return Err("未知平台".into());
    }
    let quota_info = quota_provider(&provider);
    let mut created = None;
    let mut previous = None;
    let result = store.update(&app, |config| {
        let index = account_id.as_ref().and_then(|key| {
            config
                .accounts
                .iter()
                .position(|a| &a.id == key && a.provider == provider)
        });
        if account_id.is_some() && index.is_none() {
            return Err("原连接不存在".into());
        }
        previous = index.map(|i| config.accounts[i].clone());
        let mut account = previous.clone().unwrap_or_else(|| Account {
            id: id(),
            provider: provider.clone(),
            pinned: pinned.unwrap_or(true),
            profile: config
                .accounts
                .iter()
                .any(|a| a.provider == provider && !a.profile),
            ..Default::default()
        });
        if index.is_none() && account.profile && !config.prefs.multi {
            return Err("请先启用多账户".into());
        }
        account.name = name.trim().chars().take(80).collect();
        let public_names = public_field_names(&provider);
        account.fields = fields
            .iter()
            .filter(|(k, v)| public_names.contains(&k.as_str()) && !v.trim().is_empty())
            .map(|(k, v)| (k.clone(), v.trim().into()))
            .collect();
        account.revision = id();
        account.legacy = false;
        let old = previous.as_ref().map(Account::values).unwrap_or_default();
        created = Some(account.clone());
        // 新版本密钥全部写入成功后才切换公开元数据，保存失败保留上次连接。
        if let Some(info) = quota_info {
            if info.credential == crate::quota::types::CredentialKind::BrowserSession {
                // 浏览器会话类账号没有文本字段，登录态由独立 profile 目录 + CDP 登录窗口维护
                // （不复用 `profile` 标记：那个字段用于多账户开关门控，这里不需要）。
            } else {
                // 合并后的字段必须满足全部必填校验（旧值可沿用）。
                for spec in info.fields.iter().filter(|f| f.required) {
                    let merged = fields
                        .get(spec.name)
                        .or_else(|| old.get(spec.name))
                        .map(|s| s.trim())
                        .unwrap_or_default();
                    if merged.is_empty() {
                        return Err(format!("请填写{}", crate::quota::i18n::text(spec.label)));
                    }
                }
                for spec in info.secret_fields() {
                    if let Some(value) = fields
                        .get(spec.name)
                        .or_else(|| old.get(spec.name))
                        .map(|s| s.trim())
                        .filter(|v| !v.is_empty())
                    {
                        if value.len() > 512 * 1024 {
                            return Err("凭据过长".into());
                        }
                        vault::quota::write(&account.id, &account.revision, spec.name, value)?;
                    }
                }
            }
        } else {
        for &field in secret_fields(&provider) {
            if provider == "openai" && account.fields.contains_key("OPENAI_PROFILE") {
                break;
            }
            if let Some(value) = fields
                .get(field)
                .or_else(|| old.get(field))
                .map(|s| s.trim())
                .filter(|v| !v.is_empty())
            {
                vault::write(&account.credential_key(field), value)?;
            }
        }
        }
        if let Some(i) = index {
            // 编辑已有连接不应切换正在查看的平台。
            config.accounts[i] = account
        } else {
            if let Some(pins) = config.prefs.extra_pins.as_mut() {
                pins.retain(|id| id != &provider);
            }
            if quota_info.is_none() {
                config.prefs.active = account.id.clone();
            } else {
                // 新接入的扩展额度源不抢占当前正在查看的平台。
                let mut active = config.prefs.active.clone();
                if active.is_empty() {
                    active = account.id.clone();
                    config.prefs.active = active;
                }
            }
            config.accounts.push(account)
        }
        Ok(())
    });
    if let Some(obsolete) = if result.is_ok() { previous } else { created } {
        obsolete.cleanup(&app)
    }
    result
}
#[tauri::command]
pub fn remove_connection(app: AppHandle, store: State<Shared>, id: String) -> Result<(), String> {
    let mut deleted = None;
    store.update(&app, |config| {
        let i = config
            .accounts
            .iter()
            .position(|a| a.id == id)
            .ok_or("连接不存在")?;
        deleted = Some(config.accounts.remove(i));
        Ok(())
    })?;
    if let Some(account) = deleted {
        if let Some(info) = quota_provider(&account.provider) {
            if info.credential == crate::quota::types::CredentialKind::BrowserSession {
                let _ = crate::quota::provider::BrowserRunner::remove(crate::quota::runtime::browser(), &account.id);
            }
        }
        account.cleanup(&app)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_only_public_fields_preserving_legacy_order() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        // 仅模拟有明确本机路径的条目，其余平台禁用。测试不访问 Windows 凭据。
        let disabled: Vec<_> = PROVIDERS
            .iter()
            .copied()
            .filter(|p| !matches!(*p, "codex" | "claude"))
            .collect();
        let old = json!({"DISABLED_PROVIDER_IDS":disabled,"CODEX_HOME":"C:/sample","CLAUDE_STATUSLINE_FILE":"C:/sample/snapshot.json",
            "ACTIVE_PROVIDER":"claude","UI_THEME":"light","UI_LIGHT_PANEL_OPACITY":84,
            "FLOATING_RING_COLOR":"#778899","FLOATING_RING_FOLLOW_THEME":false,"UI_DARK_PANEL_OPACITY":73,"UI_LIGHT_BASIC_TRANSPARENCY":8,"UI_DARK_BASIC_TRANSPARENCY":20,
            "REFRESH_INTERVAL":90000,"BACKGROUND_PROVIDER_IDS":["codex"]});
        fs::write(dir.join("config.json"), old.to_string()).unwrap();
        fs::write(
            dir.join("panel-layout.json"),
            json!({"pinned_providers":["claude","codex"],"light_ring_order":["codex","claude"]})
                .to_string(),
        )
        .unwrap();
        let profile = json!({"id":"a".repeat(32),"revision":"b".repeat(32),"provider":"gemini_web","name":"test","fields":{"MAGPIE_USER":"example","unexpected":"private-marker"}});
        fs::write(
            dir.join("account-profiles.json"),
            json!([profile, profile]).to_string(),
        )
        .unwrap();
        let config = legacy(dir);
        assert_eq!(config.prefs.active, "claude");
        assert_eq!(config.prefs.provider_order, ["claude", "codex"]);
        assert_eq!(config.prefs.ring_order, ["codex", "claude"]);
        assert_eq!(config.prefs.interval, 90);
        assert_eq!(config.prefs.opacity, 84);
        assert_eq!(config.prefs.light_opacity, Some(84));
        assert_eq!(config.prefs.dark_opacity, Some(73));
        assert!(!config.prefs.ring_follow_theme);
        assert_eq!(config.prefs.ring_color, "#778899");
        assert_eq!(config.prefs.light_transparency, 8);
        assert_eq!(config.prefs.dark_transparency, 20);
        assert_eq!(config.accounts.len(), 3);
        assert_eq!(config.accounts[0].id, "claude");
        assert!(config.accounts[1].background);
        assert_eq!(config.accounts[2].fields["WEB_MAGPIE_USER"], "example");
        assert!(!serde_json::to_string(&config)
            .unwrap()
            .contains("private-marker"));
        assert_eq!(read_json(&dir.join("config.json")).unwrap(), old)
    }
}
