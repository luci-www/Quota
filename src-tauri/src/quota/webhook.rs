//! 额度提醒 Webhook（移植自 QuotaPanel `alert.go`）。
//!
//! - 只在窗口状态**跃升**（ok→warning/exceeded、warning→exceeded）且达到阈值时产生事件；
//! - 基线状态以 `{accountId}|{windowKey}|{resetAt}` 为键持久化到 JSON 文件（临时文件 + rename），重启后不重复推送；
//! - 发送失败回滚基线，下一轮轮询重试；`resetAt` 变化视为新周期；
//! - 错误与日志只展示 `scheme://host/…`，不暴露 Slack/Discord Webhook 路径里的 token。

use crate::quota::i18n::{text, tr_args};
use crate::quota::types::{Snapshot, Status, WindowStatus};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

pub const ALERT_EVENT: &str = "quota.alert";
pub const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(5);
const STATE_TTL_SECS: i64 = 30 * 24 * 3600;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertOptions {
    pub enabled: bool,
    pub url: String,
    pub threshold: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    #[serde(rename = "body")]
    pub body_template: String,
}

impl Default for AlertOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            threshold: "warning".into(),
            content_type: "application/json".into(),
            body_template: String::new(),
        }
    }
}

/// 归一化：URL 去空白；threshold 非 exceeded 一律 warning；contentType 非 text/plain 一律 JSON。
pub fn normalize_options(mut o: AlertOptions) -> AlertOptions {
    o.url = o.url.trim().to_string();
    o.threshold = match o.threshold.trim().to_ascii_lowercase().as_str() {
        "exceeded" => "exceeded".into(),
        _ => "warning".into(),
    };
    o.content_type = match o.content_type.trim().to_ascii_lowercase().as_str() {
        "text/plain" | "text" => "text/plain".into(),
        _ => "application/json".into(),
    };
    o
}

/// 仅接受 http / https 且带主机名的地址；拒绝回环、私网、链路本地与保留网段，
/// 防止误配置把带凭据头的告警请求打到本机或内网服务（不做 DNS 解析，仅字面判断）。
pub fn validate_webhook_url(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    let url = match reqwest::Url::parse(raw) {
        Ok(url)
            if matches!(url.scheme(), "http" | "https")
                && url.host_str().map(|h| !h.is_empty()).unwrap_or(false) =>
        {
            url
        }
        _ => return Err(text("error.quota.alert.invalid-url")),
    };
    let host = url.host_str().unwrap_or_default();
    // 域名形式的本地 / 内网保留后缀：.local / .internal / .lan / .localhost / .home.arpa
    for suffix in [".local", ".internal", ".lan", ".localhost", ".home.arpa"] {
        let lower = host.to_ascii_lowercase();
        if lower == suffix.trim_start_matches('.') || lower.ends_with(suffix) {
            return Err(text("error.quota.alert.blocked-url"));
        }
    }
    // 字面 IPv4 / IPv6：拒绝回环（127/8、::1）、私网（10/8、172.16/12、192.168/16）、
    // 链路本地（169.254/16、fe80::/10）、运营商 CGNAT（100.64/10）、保留（0/8 等）。
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        // 仅测试门控放行回环（MockServer 用 127.0.0.1 起本地服务），产品路径始终拒绝。
        #[cfg(test)]
        if ip.is_loopback() && test_allow_loopback() {
            return Ok(());
        }
        if is_blocked_ipv4(ip) {
            return Err(text("error.quota.alert.blocked-url"));
        }
    } else if host.contains(':') {
        // host_str() 对 IPv6 返回带方括号形式（"[::1]"），先剥括号再解析。
        let host6 = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = host6.parse::<std::net::Ipv6Addr>() {
            let seg = ip.segments();
            let mapped_loopback = seg[..5] == [0, 0, 0, 0, 0]
                && seg[5] == 0xffff
                && is_blocked_ipv4(std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    seg[6] as u8,
                    (seg[7] >> 8) as u8,
                    seg[7] as u8,
                ));
            #[cfg(test)]
            let loopback = ip.is_loopback() || mapped_loopback;
            #[cfg(test)]
            if loopback && test_allow_loopback() {
                return Ok(());
            }
            if ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast()
                || (seg[0] & 0xffc0) == 0xfe80
                || mapped_loopback
            {
                return Err(text("error.quota.alert.blocked-url"));
            }
        }
    }
    Ok(())
}

// 测试专用门控：libtest 每个测试跑在独立线程，thread_local 不会跨测试串扰。
// 仅放行回环字面地址（127/8、::1、::ffff:127.0.0.1），私网 / 链路本地 / 保留网段照常拒绝。
#[cfg(test)]
thread_local! {
    static ALLOW_LOOPBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn test_allow_loopback() -> bool {
    ALLOW_LOOPBACK.with(|c| c.get())
}

#[cfg(test)]
pub(crate) fn test_allow_loopback_set(allow: bool) {
    ALLOW_LOOPBACK.with(|c| c.set(allow));
}

/// 字面 IPv4 网段判断（不做 DNS）。
fn is_blocked_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    matches!(
        (octets[0], octets[1], octets[2], octets[3]),
        (0, _, _, _)                          // 0.0.0.0/8
        | (10, _, _, _)                       // 10.0.0.0/8
        | (127, _, _, _)                      // 127.0.0.0/8
        | (169, 254, _, _)                    // 169.254.0.0/16
        | (172, 16..=31, _, _)                // 172.16.0.0/12
        | (192, 168, _, _)                    // 192.168.0.0/16
        | (100, 64..=127, _, _) // 100.64.0.0/10
    )
}

/// 只保留 `scheme://host`，非空 path 替换为 `/…`，query / fragment / 用户信息全部丢弃。
pub fn redact_url(raw: &str) -> String {
    let raw = raw.trim();
    match reqwest::Url::parse(raw) {
        Ok(url) if !url.scheme().is_empty() && url.host_str().is_some() => {
            let path = url.path();
            if path.is_empty() || path == "/" {
                url.origin().ascii_serialization()
            } else {
                format!("{}/…", url.origin().ascii_serialization())
            }
        }
        _ => match raw.find(['?', '#']) {
            Some(i) => raw[..i].to_string(),
            None => raw.to_string(),
        },
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertEvent {
    pub event: String,
    #[serde(rename = "accountId")]
    pub account_id: String,
    #[serde(rename = "accountName")]
    pub account_name: String,
    pub provider: String,
    #[serde(rename = "windowKey")]
    pub window_key: String,
    #[serde(rename = "windowLabel")]
    pub window_label: String,
    pub status: String,
    pub percent: f64,
    #[serde(rename = "resetAt")]
    pub reset_at: String,
    pub message: String,
    pub timestamp: String,
}

impl Default for AlertEvent {
    fn default() -> Self {
        Self {
            event: ALERT_EVENT.into(),
            account_id: String::new(),
            account_name: String::new(),
            provider: String::new(),
            window_key: String::new(),
            window_label: String::new(),
            status: String::new(),
            percent: 0.0,
            reset_at: String::new(),
            message: String::new(),
            timestamp: String::new(),
        }
    }
}

/// 百分比展示：四舍五入 1 位小数，去掉多余的 `.0`。
pub fn format_alert_percent(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    crate::quota::util::format_f64(rounded)
}

/// 生成请求体与 Content-Type：模板留空输出内置 JSON；否则原样替换 `{account}` 等占位符。
pub fn build_body(opts: &AlertOptions, ev: &AlertEvent) -> (Vec<u8>, String) {
    let opts = normalize_options(opts.clone());
    if opts.body_template.trim().is_empty() {
        let body = serde_json::to_vec(ev).unwrap_or_default();
        return (body, "application/json".into());
    }
    let mut body = opts.body_template.clone();
    for (placeholder, value) in [
        ("{account}", ev.account_name.clone()),
        ("{provider}", ev.provider.clone()),
        ("{window}", ev.window_label.clone()),
        ("{status}", ev.status.clone()),
        ("{percent}", format_alert_percent(ev.percent)),
        ("{resetAt}", ev.reset_at.clone()),
        ("{message}", ev.message.clone()),
    ] {
        body = body.replace(placeholder, &value);
    }
    (body.into_bytes(), opts.content_type)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct AlertEntry {
    #[serde(rename = "status")]
    status: String,
    #[serde(rename = "resetAt")]
    reset_at: String,
    #[serde(rename = "updatedAt")]
    updated_at: i64,
}

struct Pending {
    event: AlertEvent,
    key: String,
    prev: AlertEntry,
    had_prev: bool,
    next: AlertEntry,
}

/// Webhook 告警器：状态基线用 `account|window|resetAt` 做键。
pub struct Alerter {
    path: Option<PathBuf>,
    state: Mutex<BTreeMap<String, AlertEntry>>,
    timeout: Duration,
}

impl Alerter {
    pub fn new(state_path: Option<PathBuf>) -> Self {
        let mut state = BTreeMap::new();
        if let Some(path) = &state_path {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, AlertEntry>>(&raw) {
                    state = parsed;
                }
            }
        }
        Self {
            path: state_path,
            state: Mutex::new(state),
            timeout: WEBHOOK_TIMEOUT,
        }
    }

    fn save_locked(&self, state: &BTreeMap<String, AlertEntry>) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(raw) = serde_json::to_vec_pretty(state) else {
            return;
        };
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        if std::fs::write(&tmp, raw).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// 计算状态跃迁并推进基线；返回待发送事件。仅在 `enabled && url 非空` 时工作。
    pub fn evaluate(
        &self,
        opts: &AlertOptions,
        snaps: &[Snapshot],
        now_secs: i64,
    ) -> Vec<AlertEvent> {
        let opts = normalize_options(opts.clone());
        if !opts.enabled || opts.url.is_empty() {
            return Vec::new();
        }
        let mut state = self.state.lock().unwrap();
        let pending = self.evaluate_locked(&mut state, &opts, snaps, now_secs);
        if pending.changed {
            self.save_locked(&state);
        }
        pending.events.into_iter().map(|p| p.event).collect()
    }

    fn evaluate_locked(
        &self,
        state: &mut BTreeMap<String, AlertEntry>,
        opts: &AlertOptions,
        snaps: &[Snapshot],
        now_secs: i64,
    ) -> PendingResult {
        let threshold = rank(&opts.threshold).max(1);
        let mut events = Vec::new();
        let mut seen = BTreeSet::new();
        let mut changed = false;
        for snap in snaps {
            if snap.error.is_some() || snap.stale {
                continue;
            }
            for win in &snap.windows {
                let status = window_alert_status(win.status, win.used_percent);
                let reset_text = win
                    .reset_at
                    .map(crate::quota::util::fmt_epoch_seconds)
                    .unwrap_or_default();
                let key = format!("{}|{}|{}", snap.account_id, win.key, reset_text);
                seen.insert(key.clone());
                let prev = state.get(&key).cloned().unwrap_or_default();
                let had_prev = state.contains_key(&key);
                if rank(&status) <= rank(&prev.status) {
                    continue;
                }
                let next = AlertEntry {
                    status: status.clone(),
                    reset_at: reset_text,
                    updated_at: now_secs,
                };
                state.insert(key.clone(), next.clone());
                changed = true;
                if rank(&status) >= threshold {
                    events.push(Pending {
                        event: build_event(snap, win, &status, now_secs),
                        key,
                        prev,
                        had_prev,
                        next,
                    });
                }
            }
        }
        if prune(state, &seen, now_secs) {
            changed = true;
        }
        PendingResult { events, changed }
    }

    /// 计算事件并同步发送（调用方可在后台线程调用）。失败回滚基线，下一轮重试。
    pub fn notify(
        &self,
        opts: &AlertOptions,
        snaps: &[Snapshot],
    ) -> Vec<Result<AlertEvent, String>> {
        let opts = normalize_options(opts.clone());
        if !opts.enabled || opts.url.is_empty() {
            return Vec::new();
        }
        let now_secs = Utc::now().timestamp();
        let pending = {
            let mut state = self.state.lock().unwrap();
            let result = self.evaluate_locked(&mut state, &opts, snaps, now_secs);
            if result.changed {
                self.save_locked(&state);
            }
            result.events
        };
        let mut results = Vec::new();
        for p in pending {
            match self.send(&opts, &p.event) {
                Ok(()) => results.push(Ok(p.event)),
                Err(err) => {
                    self.rollback(&p);
                    results.push(Err(format!("{err} (url={})", redact_url(&opts.url))));
                }
            }
        }
        results
    }

    fn rollback(&self, pending: &Pending) {
        let mut state = self.state.lock().unwrap();
        let Some(cur) = state.get(&pending.key).cloned() else {
            return;
        };
        if cur != pending.next {
            return;
        }
        if pending.had_prev {
            state.insert(pending.key.clone(), pending.prev.clone());
        } else {
            state.remove(&pending.key);
        }
        self.save_locked(&state);
    }

    /// 同步发送一条 Webhook；响应体丢弃不记录，非 2xx 返回 `webhook responded HTTP {code}`。
    pub fn send(&self, opts: &AlertOptions, ev: &AlertEvent) -> Result<(), String> {
        let opts = normalize_options(opts.clone());
        if opts.url.is_empty() {
            return Err(text("error.quota.alert.url-required"));
        }
        validate_webhook_url(&opts.url)?;
        let (body, content_type) = build_body(&opts, ev);
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| format!("{e}"))?;
        let response = client
            .post(&opts.url)
            .header("Content-Type", content_type)
            .header("User-Agent", "Quota")
            .body(body)
            .send()
            .map_err(|e| redact_request_error(&e.to_string(), &opts.url))?;
        let status = response.status().as_u16();
        drop(response);
        if !(200..=299).contains(&status) {
            return Err(format!("webhook responded HTTP {status}"));
        }
        Ok(())
    }

    /// 发送测试 payload，不读写基线。
    pub fn send_test(&self, opts: &AlertOptions) -> Result<(), String> {
        let opts = normalize_options(opts.clone());
        if opts.url.is_empty() {
            return Err(text("error.quota.alert.url-required"));
        }
        let ev = AlertEvent {
            event: ALERT_EVENT.into(),
            account_name: "QuotaPanel".into(),
            provider: "test".into(),
            window_key: "test".into(),
            window_label: "test".into(),
            status: "warning".into(),
            percent: 80.0,
            message: text("alert.test.message"),
            timestamp: rfc3339_now(),
            ..Default::default()
        };
        self.send(&opts, &ev)
    }
}

struct PendingResult {
    events: Vec<Pending>,
    changed: bool,
}

fn prune(state: &mut BTreeMap<String, AlertEntry>, seen: &BTreeSet<String>, now_secs: i64) -> bool {
    let before = state.len();
    state.retain(|key, entry| {
        if seen.contains(key) {
            return true;
        }
        // 保留 TTL 内、或没有时间戳的条目
        entry.updated_at != 0 && now_secs - entry.updated_at < STATE_TTL_SECS
    });
    state.len() != before
}

fn rank(status: &str) -> i32 {
    match status {
        "exceeded" => 2,
        "warning" => 1,
        _ => 0,
    }
}

fn window_alert_status(status: WindowStatus, percent: f64) -> String {
    match status {
        WindowStatus::Exceeded | WindowStatus::RateLimited => "exceeded".into(),
        WindowStatus::Warning => "warning".into(),
        WindowStatus::Ok => {
            if percent >= 100.0 {
                "exceeded".into()
            } else if percent >= 80.0 {
                "warning".into()
            } else {
                "ok".into()
            }
        }
    }
}

fn rfc3339_now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn rfc3339(secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(secs, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// 供告警事件 `resetAt` 展示用：保持 QuotaPanel 的 epoch 字符串形式。
fn reset_text(win: &crate::quota::types::QuotaWindow) -> String {
    match win.reset_at {
        Some(secs) if secs > 0 => {
            let _ = Local::now();
            secs.to_string()
        }
        _ => String::new(),
    }
}

fn build_event(
    snap: &Snapshot,
    win: &crate::quota::types::QuotaWindow,
    status: &str,
    now_secs: i64,
) -> AlertEvent {
    let provider = snap.provider.clone();
    let mut account = snap.account_name.trim().to_string();
    if account.is_empty() {
        account = provider.clone();
    }
    if account.is_empty() {
        account = format!("#{}", snap.account_id);
    }
    let mut label = win.label.trim().to_string();
    if label.is_empty() {
        label = win.key.clone();
    }
    let status_text = if status == "exceeded" {
        text("alert.status.exceeded")
    } else {
        text("alert.status.warning")
    };
    let percent = (win.used_percent * 10.0).round() / 10.0;
    AlertEvent {
        event: ALERT_EVENT.into(),
        account_id: snap.account_id.clone(),
        account_name: account.clone(),
        provider,
        window_key: win.key.clone(),
        window_label: label.clone(),
        status: status.to_string(),
        percent,
        reset_at: reset_text(win),
        message: tr_args(
            "alert.message",
            &[
                account,
                label,
                status_text,
                format_alert_percent(win.used_percent),
            ],
        ),
        timestamp: rfc3339(now_secs),
    }
}

/// 把网络错误里的完整 URL 替换为脱敏形式 `scheme://host/…`。
fn redact_request_error(err_text: &str, raw_url: &str) -> String {
    let redacted = redact_url(raw_url);
    let msg = err_text.replace(raw_url, &redacted);
    format!("POST {redacted}: {msg}")
}

/// 把 `evaluate` 返回的告警文本（供桌面通知复用）。
pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::Ok => "ok",
        Status::Warning => "warning",
        Status::Exceeded => "exceeded",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::testkit::{MockResponse, MockServer};
    use crate::quota::types::{QuotaWindow, Snapshot};
    use std::sync::Arc;

    fn opts(url: &str) -> AlertOptions {
        AlertOptions {
            enabled: true,
            url: url.into(),
            threshold: "warning".into(),
            content_type: "application/json".into(),
            body_template: String::new(),
        }
    }

    fn snap(account: &str, windows: Vec<QuotaWindow>) -> Snapshot {
        Snapshot {
            account_id: account.into(),
            provider: "openrouter".into(),
            account_name: String::new(),
            windows,
            ..Default::default()
        }
    }

    fn win(key: &str, percent: f64, status: WindowStatus, reset_at: Option<i64>) -> QuotaWindow {
        QuotaWindow {
            key: key.into(),
            label: "5 小时".into(),
            used_percent: percent,
            status,
            reset_at,
            ..Default::default()
        }
    }

    #[test]
    fn normalize_and_validate_options() {
        let o = normalize_options(AlertOptions {
            threshold: " EXCEEDED ".into(),
            content_type: "text".into(),
            url: "  https://x  ".into(),
            ..Default::default()
        });
        assert_eq!(o.threshold, "exceeded");
        assert_eq!(o.content_type, "text/plain");
        assert_eq!(o.url, "https://x");
        let o = normalize_options(AlertOptions {
            threshold: "bogus".into(),
            content_type: "bogus".into(),
            ..Default::default()
        });
        assert_eq!(o.threshold, "warning");
        assert_eq!(o.content_type, "application/json");
        assert!(validate_webhook_url("https://hooks.slack.com/services/abc").is_ok());
        assert!(validate_webhook_url("https://example.com/hook").is_ok());
        // 回环 / 私网 / 链路本地的字面地址必须拒绝
        for url in [
            "http://127.0.0.1:8080/x",
            "http://127.0.0.2/",
            "http://localhost:9000/hook",
            "http://[::1]:8080/x",
            "http://10.0.0.1/hook",
            "http://172.16.0.1/hook",
            "http://192.168.1.1/hook",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/hook",
            "http://0.0.0.0/x",
            "https://foo.local/hook",
            "http://foo.internal/h",
        ] {
            assert!(
                validate_webhook_url(url).is_err(),
                "expected blocked: {url}"
            );
        }
        assert!(validate_webhook_url("file:///etc/passwd").is_err());
        assert!(validate_webhook_url("not a url").is_err());
        assert_eq!(
            validate_webhook_url("ftp://x").unwrap_err(),
            text("error.quota.alert.invalid-url")
        );
    }

    #[test]
    fn redact_url_drops_token_paths_and_query() {
        assert_eq!(
            redact_url("https://hooks.slack.com/services/T0/B0/secret"),
            "https://hooks.slack.com/…"
        );
        assert_eq!(
            redact_url("https://discord.com/api/webhooks/1/abc?wait=true"),
            "https://discord.com/…"
        );
        assert_eq!(redact_url("https://example.com"), "https://example.com");
        assert_eq!(redact_url("https://example.com/"), "https://example.com");
        assert_eq!(
            redact_url("https://user:pass@example.com/hook"),
            "https://example.com/…"
        );
        assert_eq!(redact_url("plain-text?token=1"), "plain-text");
        assert_eq!(redact_url("plain-text"), "plain-text");
    }

    #[test]
    fn build_body_json_and_template() {
        let ev = AlertEvent {
            event: ALERT_EVENT.into(),
            account_id: "acc".into(),
            account_name: "Work".into(),
            provider: "openrouter".into(),
            window_key: "5h".into(),
            window_label: "5 小时".into(),
            status: "warning".into(),
            percent: 85.25,
            reset_at: "1767225600".into(),
            message: "msg".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
        };
        let (body, ct) = build_body(&opts("http://x"), &ev);
        assert_eq!(ct, "application/json");
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["event"], "quota.alert");
        assert_eq!(parsed["accountId"], "acc");
        assert_eq!(parsed["windowKey"], "5h");
        assert_eq!(parsed["percent"], 85.25);
        assert_eq!(parsed["timestamp"], "2026-01-01T00:00:00Z");

        let tpl = AlertOptions {
            body_template: "{account}|{provider}|{window}|{status}|{percent}|{resetAt}|{message}"
                .into(),
            content_type: "text/plain".into(),
            ..opts("http://x")
        };
        let (body, ct) = build_body(&tpl, &ev);
        assert_eq!(ct, "text/plain");
        assert_eq!(
            String::from_utf8(body).unwrap(),
            "Work|openrouter|5 小时|warning|85.3|1767225600|msg"
        );
    }

    #[test]
    fn evaluate_only_fires_on_rank_increase_and_respects_threshold() {
        let alerter = Alerter::new(None);
        let t = 1_700_000_000;
        let o = opts("https://example.com/hook");
        // 首次 ok → 无事件
        assert!(alerter
            .evaluate(
                &o,
                &[snap(
                    "a",
                    vec![win("5h", 10.0, WindowStatus::Ok, Some(t + 100))]
                )],
                t
            )
            .is_empty());
        // ok → warning 触发
        let ev = alerter.evaluate(
            &o,
            &[snap(
                "a",
                vec![win("5h", 85.0, WindowStatus::Warning, Some(t + 100))],
            )],
            t + 1,
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].status, "warning");
        assert_eq!(ev[0].percent, 85.0);
        assert_eq!(ev[0].account_name, "openrouter");
        assert!(ev[0].message.contains("85"));
        // 保持 warning 不再发
        assert!(alerter
            .evaluate(
                &o,
                &[snap(
                    "a",
                    vec![win("5h", 86.0, WindowStatus::Warning, Some(t + 100))]
                )],
                t + 2
            )
            .is_empty());
        // warning → exceeded 触发
        let ev = alerter.evaluate(
            &o,
            &[snap(
                "a",
                vec![win("5h", 101.0, WindowStatus::Exceeded, Some(t + 100))],
            )],
            t + 3,
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].status, "exceeded");
        // resetAt 变化视为新周期：再次 ok → warning 触发
        assert!(alerter
            .evaluate(
                &o,
                &[snap(
                    "a",
                    vec![win("5h", 5.0, WindowStatus::Ok, Some(t + 500))]
                )],
                t + 4
            )
            .is_empty());
        let ev = alerter.evaluate(
            &o,
            &[snap(
                "a",
                vec![win("5h", 81.0, WindowStatus::Warning, Some(t + 500))],
            )],
            t + 5,
        );
        assert_eq!(ev.len(), 1);

        // 阈值 exceeded：ok→warning 不发，但基线已推进
        let strict = AlertOptions {
            threshold: "exceeded".into(),
            ..o.clone()
        };
        let alerter2 = Alerter::new(None);
        assert!(alerter2
            .evaluate(
                &strict,
                &[snap(
                    "a",
                    vec![win("5h", 85.0, WindowStatus::Warning, Some(t + 100))]
                )],
                t
            )
            .is_empty());
        let ev = alerter2.evaluate(
            &strict,
            &[snap(
                "a",
                vec![win("5h", 100.0, WindowStatus::Exceeded, Some(t + 100))],
            )],
            t + 1,
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].status, "exceeded");
    }

    #[test]
    fn evaluate_skips_stale_error_and_disabled() {
        let alerter = Alerter::new(None);
        let t = 1_700_000_000;
        let o = opts("https://example.com/hook");
        let mut stale = snap("a", vec![win("5h", 90.0, WindowStatus::Warning, Some(t))]);
        stale.stale = true;
        assert!(alerter.evaluate(&o, &[stale], t).is_empty());
        let mut errored = snap("a", vec![win("5h", 90.0, WindowStatus::Warning, Some(t))]);
        errored.error = Some(crate::quota::types::ProviderError::new(
            crate::quota::types::ErrorCode::NetworkError,
        ));
        assert!(alerter.evaluate(&o, &[errored], t).is_empty());
        let disabled = AlertOptions {
            enabled: false,
            ..o.clone()
        };
        assert!(alerter
            .evaluate(
                &disabled,
                &[snap(
                    "a",
                    vec![win("5h", 90.0, WindowStatus::Warning, Some(t))]
                )],
                t
            )
            .is_empty());
        let no_url = AlertOptions {
            url: String::new(),
            ..o.clone()
        };
        assert!(alerter
            .evaluate(
                &no_url,
                &[snap(
                    "a",
                    vec![win("5h", 90.0, WindowStatus::Warning, Some(t))]
                )],
                t
            )
            .is_empty());
    }

    #[test]
    fn state_persists_and_prunes_old_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alert-state.json");
        let o = opts("https://example.com/hook");
        let t = 1_700_000_000;
        {
            let alerter = Alerter::new(Some(path.clone()));
            assert_eq!(
                alerter
                    .evaluate(
                        &o,
                        &[snap(
                            "a",
                            vec![win("5h", 85.0, WindowStatus::Warning, Some(t))]
                        )],
                        t
                    )
                    .len(),
                1
            );
        }
        // 重建后同状态不再触发
        {
            let alerter = Alerter::new(Some(path.clone()));
            assert!(alerter
                .evaluate(
                    &o,
                    &[snap(
                        "a",
                        vec![win("5h", 85.0, WindowStatus::Warning, Some(t))]
                    )],
                    t + 10
                )
                .is_empty());
            // 30 天后旧条目被清理
            let _ = alerter.evaluate(
                &o,
                &[snap(
                    "b",
                    vec![win("w", 85.0, WindowStatus::Warning, Some(t))],
                )],
                t + STATE_TTL_SECS + 1,
            );
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let state: BTreeMap<String, AlertEntry> = serde_json::from_str(&raw).unwrap();
        assert!(!state.keys().any(|k| k.starts_with("a|")));
        assert!(state.keys().any(|k| k.starts_with("b|")));
    }

    #[test]
    fn send_success_failure_rollback_and_retry() {
        test_allow_loopback_set(true);
        let server = MockServer::start(vec![
            ("/ok", MockResponse::with_status(204, "")),
            ("/fail", MockResponse::with_status(500, "secret echo body")),
        ]);
        let ok_url = format!("{}/ok", server.base_url());
        let fail_url = format!("{}/fail", server.base_url());
        let alerter = Arc::new(Alerter::new(None));
        let t = 1_700_000_000;
        let s = snap("a", vec![win("5h", 85.0, WindowStatus::Warning, Some(t))]);

        // 失败：返回错误并回滚基线
        let results = alerter.notify(&opts(&fail_url), &[s.clone()]);
        assert_eq!(results.len(), 1);
        let err = results[0].as_ref().unwrap_err();
        assert!(err.contains("webhook responded HTTP 500"), "err = {err}");
        assert!(!err.contains("secret echo body"));
        // 重试仍会触发（基线已回滚）
        let results = alerter.notify(&opts(&ok_url), &[s.clone()]);
        assert_eq!(results.len(), 1);
        assert!(results[0].is_ok());
        // 成功后基线保持，不再触发
        assert!(alerter.notify(&opts(&ok_url), &[s]).is_empty());

        let reqs = server.requests();
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].header("User-Agent"), Some("Quota"));
        assert_eq!(reqs[0].header("Content-Type"), Some("application/json"));
        assert!(reqs[0].body.contains("\"event\":\"quota.alert\""));
        assert_eq!(server.hits("/fail"), 1);
    }

    #[test]
    fn send_test_does_not_touch_baseline_and_rejects_bad_url() {
        test_allow_loopback_set(true);
        let server = MockServer::start(vec![("/hook", MockResponse::with_status(200, "ok"))]);
        let url = format!("{}/hook", server.base_url());
        let alerter = Alerter::new(None);
        alerter.send_test(&opts(&url)).unwrap();
        let body = &server.requests()[0].body;
        assert!(body.contains("\"provider\":\"test\""));
        assert!(body.contains("\"percent\":80"));
        assert!(body.contains(text("alert.test.message").as_str()));
        assert_eq!(
            alerter.send_test(&opts("")).unwrap_err(),
            text("error.quota.alert.url-required")
        );
        assert_eq!(
            alerter.send_test(&opts("ftp://x")).unwrap_err(),
            text("error.quota.alert.invalid-url")
        );
    }

    #[test]
    fn network_error_hides_webhook_path_token() {
        test_allow_loopback_set(true);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let url = format!("http://{addr}/services/T000/B000/super-secret-token");
        let alerter = Alerter::new(None);
        let err = alerter.send_test(&opts(&url)).unwrap_err();
        assert!(!err.contains("super-secret-token"), "leaked: {err}");
        assert!(err.contains(&format!("http://{addr}/…")), "err = {err}");
    }
}
