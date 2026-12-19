//! Quota 扩展 provider 的前端命令（M2）：供应商目录、浏览器登录窗口控制、额度历史查询、Webhook 测试。

use crate::quota::history::{list_history, HistoryPoint};
use crate::quota::provider::BrowserRunner;
use crate::quota::runtime::{self, CatalogProvider};
use crate::quota::types::CredentialKind;
use crate::quota::webhook::{normalize_options, validate_webhook_url, AlertOptions};
use crate::settings::{Account, Shared};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

/// 全部内置 provider 目录（名称 / 说明 / 字段标签均已是中文）。
#[tauri::command]
pub fn quota_catalog() -> Vec<CatalogProvider> {
    runtime::catalog()
}

/// 针对某扩展 provider 试连（不入库）：表单字段直接传入；已有账号可传 account_id 复用旧密钥。
#[tauri::command]
pub async fn quota_test_connection(
    store: State<'_, Shared>,
    account_id: Option<String>,
    provider: String,
    fields: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    let info = runtime::registry().get(&provider).map(|p| p.info()).ok_or("未知平台")?;
    if info.credential == CredentialKind::BrowserSession {
        let id = account_id.ok_or("请先保存账号，再打开登录窗口")?;
        let account = store
            .snapshot()
            .accounts
            .into_iter()
            .find(|a| a.id == id && a.provider == provider)
            .ok_or("连接不存在")?;
        let browser = runtime::browser();
        return tauri::async_runtime::spawn_blocking(move || {
            let url = runtime::login_url(&provider).ok_or_else(|| "该平台没有独立登录页".to_string())?;
            browser
                .run(&account.id, url, "(async()=>JSON.stringify({ok:1}))()")
                .map(|_| "OK".to_string())
                .map_err(|e| {
                    if e.detail.is_empty() {
                        e.code.as_str().to_string()
                    } else {
                        format!("{}: {}", e.code.as_str(), e.detail)
                    }
                })
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let previous = store
        .snapshot()
        .accounts
        .into_iter()
        .find(|a| Some(&a.id) == account_id.as_ref() && a.provider == provider);
    tauri::async_runtime::spawn_blocking(move || {
        let mut input = previous.as_ref().map(Account::values).unwrap_or_default();
        input.extend(fields);
        input.retain(|_, v| !v.trim().is_empty());
        crate::providers::Source::verify(&provider, input).map(|_| "OK".to_string()).map_err(String::from)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 打开可见登录窗口（`--app={login_url}` + 独立 profile），并后台观察登录完成。
#[tauri::command]
pub fn quota_browser_open(store: State<Shared>, id: String) -> Result<(), String> {
    let account = store
        .snapshot()
        .accounts
        .into_iter()
        .find(|a| a.id == id)
        .ok_or("连接不存在")?;
    let Some(url) = runtime::login_url(&account.provider) else {
        return Err("该平台不支持浏览器登录窗口".into());
    };
    runtime::browser().open(&account.id, url).map_err(|e| {
        if e.detail.is_empty() {
            e.code.as_str().to_string()
        } else {
            e.detail
        }
    })
}

/// 用户完成登录 / 人机验证后点击「验证登录」：立即保存 Cookie 并恢复自动查询。
#[tauri::command]
pub fn quota_browser_complete(id: String) -> Result<(), String> {
    runtime::browser().complete(&id);
    Ok(())
}

/// 浏览器会话状态：`{has_session, paused}`。
#[tauri::command]
pub fn quota_browser_state(id: String) -> Value {
    let browser = runtime::browser();
    json!({
        "has_session": browser.has_session(&id),
        "paused": browser.is_paused(&id),
    })
}

/// 某账号最近 days 天的额度历史（默认 30，上限 90）。
#[tauri::command]
pub fn quota_history(store: State<Shared>, id: String, days: Option<i64>) -> Result<Vec<HistoryPoint>, String> {
    let now = chrono::Utc::now().timestamp();
    let conn = crate::quota::history::open(&store.dir)?;
    list_history(&conn, &id, days.unwrap_or(0), now)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTestInput {
    pub url: String,
    #[serde(default)]
    pub threshold: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WebhookTestResult {
    pub ok: bool,
}

/// 发送测试 Webhook（不改基线）。
#[tauri::command]
pub async fn quota_webhook_test(input: WebhookTestInput) -> Result<WebhookTestResult, String> {
    let opts = normalize_options(AlertOptions {
        enabled: true,
        url: input.url,
        threshold: input.threshold.unwrap_or_default(),
        content_type: input.content_type.unwrap_or_default(),
        body_template: input.body.unwrap_or_default(),
    });
    if opts.url.is_empty() {
        return Err(crate::quota::i18n::text("error.quota.alert.url-required"));
    }
    validate_webhook_url(&opts.url)?;
    tauri::async_runtime::spawn_blocking(move || {
        runtime::alerter()
            .send_test(&opts)
            .map(|_| WebhookTestResult { ok: true })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_test_input_deserializes_camel_case_patch() {
        let input: WebhookTestInput = serde_json::from_str(
            r#"{"url":"https://example.com/hook","contentType":"text/plain"}"#,
        )
        .unwrap();
        assert_eq!(input.url, "https://example.com/hook");
        assert_eq!(input.content_type.as_deref(), Some("text/plain"));
        assert!(input.threshold.is_none() && input.body.is_none());
    }

    #[test]
    fn invalid_webhook_url_is_rejected_before_network() {
        let err = validate_webhook_url("file:///etc/passwd").unwrap_err();
        assert_eq!(err, crate::quota::i18n::text("error.quota.alert.invalid-url"));
    }
}