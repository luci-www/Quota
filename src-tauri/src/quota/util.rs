//! Provider 共用的 JSON / 数字 / 时间 / 金额辅助函数（从 QuotaPanel `numbers.go`、`provider.go` 等移植）。

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;

/// 当前 UNIX 时间戳（秒）。
pub fn now() -> i64 {
    Utc::now().timestamp()
}

/// JSON 值转数字：数字原样，数字字符串（可带千分位/美元/百分号清理由调用方负责）解析失败为 None。
pub fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

/// 只接受 JSON 数字。
pub fn as_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

/// JSON 值转文本：字符串原样，数字按整数/浮点输出，其余 None。
pub fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(
            n.as_i64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| n.as_f64().map(|v| format_f64(v)).unwrap_or_default()),
        ),
        _ => None,
    }
}

/// 去首尾空白后的字符串（非字符串返回空串）。
pub fn as_str(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 对象成员（非对象或缺失返回 None）。
pub fn get<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.as_object().and_then(|m| m.get(key))
}

/// 忽略大小写与非字母数字的键名归一化。
pub fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 先按精确键名、再按归一化键名在对象里查找。
pub fn field<'a>(object: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let map = object.as_object()?;
    for key in keys {
        if let Some(value) = map.get(*key) {
            return Some(value);
        }
    }
    for key in keys {
        let wanted = normalize_key(key);
        for (candidate, value) in map {
            if normalize_key(candidate) == wanted {
                return Some(value);
            }
        }
    }
    None
}

/// 在对象里按多个候选键取数字（精确键名优先）。
pub fn number_field(object: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(value) = object.as_object().and_then(|m| m.get(*key)) {
            let parsed = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            if let Some(v) = parsed.filter(|v| v.is_finite()) {
                return Some(v);
            }
        }
    }
    None
}

/// 在对象里按多个候选键取文本（精确键名优先，数字转文本）。
pub fn text_field(object: &Value, keys: &[&str]) -> String {
    if let Some(value) = field(object, keys) {
        if let Some(text) = as_text(value) {
            return text.trim().to_string();
        }
    }
    String::new()
}

/// 数字格式化：整数不带小数点，否则两位小数（对齐 Go `factoryAmount` / `ibmBobAmount` / `qwenCloudAmount`）。
pub fn format_amount(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value:.2}")
    }
}

/// 浮点紧凑格式（对齐 Go `strconv.FormatFloat(v,'f',-1,64)` 的常见输出）。
pub fn format_f64(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        let s = format!("{value}");
        s
    }
}

/// 金额按币种加符号（对齐 QuotaPanel `money`）。
pub fn money(amount: &str, currency: &str) -> String {
    let trimmed = amount.trim();
    let amount = if trimmed.is_empty() { "0" } else { trimmed };
    match currency.trim().to_ascii_uppercase().as_str() {
        "CNY" => format!("¥{amount}"),
        "USD" => format!("${amount}"),
        _ => format!("{amount} {}", currency.trim()),
    }
}

/// 百分比夹到 0..=100。
pub fn clamp_percent(value: f64) -> f64 {
    if value.is_nan() || value < 0.0 {
        0.0
    } else if value > 100.0 {
        100.0
    } else {
        value
    }
}

/// used/limit 百分比并夹到 0..=100；limit 非正数返回 0。
pub fn percent_from_used(used: f64, limit: f64) -> f64 {
    if limit <= 0.0 || used.is_nan() || limit.is_nan() {
        return 0.0;
    }
    clamp_percent(used / limit * 100.0)
}

/// 解析灵活时间为 epoch 秒：13 位及以上按毫秒，10 位按秒，也接受小数秒与 ISO8601 / `YYYY-MM-DDTHH:MM:SS`。
pub fn parse_flex_time(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(n) = raw.parse::<i64>() {
        if n > 0 {
            if n >= 1_000_000_000_000 {
                return Some(n / 1000);
            }
            if n >= 1_000_000_000 {
                return Some(n);
            }
        }
    }
    if let Ok(n) = raw.parse::<f64>() {
        if n.is_finite() && n > 0.0 {
            if n >= 1_000_000_000_000.0 {
                return Some((n / 1000.0) as i64);
            }
            if n >= 1_000_000_000.0 {
                return Some(n as i64);
            }
        }
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp());
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S") {
        return Some(naive.and_utc().timestamp());
    }
    None
}

/// epoch 秒 → 本地 `MM-DD HH:mm`（<=0 返回 "-"）。
pub fn fmt_epoch_seconds(secs: i64) -> String {
    if secs <= 0 {
        return "-".into();
    }
    match Utc.timestamp_opt(secs, 0).single() {
        Some(dt) => dt.with_timezone(&Local).format("%m-%d %H:%M").to_string(),
        None => "-".into(),
    }
}

/// epoch 秒 → 本地 `MM-DD HH:mm`（对齐 `formatEpochMillis` 的展示）。
pub fn fmt_epoch_millis(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    fmt_epoch_seconds(ms / 1000)
}

/// ISO/弹性时间 → 本地 `MM-DD HH:mm`；空串 "-"，不可解析则原样返回（对齐 `formatISODisplay`）。
pub fn fmt_flex_time(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return "-".into();
    }
    match parse_flex_time(raw) {
        Some(secs) => fmt_epoch_seconds(secs),
        None => raw.to_string(),
    }
}

/// 时间字段统一取文本（字符串或数字），对齐 Go 的 `*TimeText`。
pub fn time_text(value: Option<&Value>) -> String {
    value
        .and_then(as_text)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 取第一个非空字符串（去首尾空白）。
pub fn first_string(values: &[&str]) -> String {
    for value in values {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

/// 严格解析非负十进制金额字符串（对齐 `devPassMoney`）：拒绝空串、负数、指数、十六进制、NaN / Inf。
pub fn parse_unsigned_money(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let mut dot = false;
    for (i, b) in raw.bytes().enumerate() {
        match b {
            b'0'..=b'9' => {}
            b'.' => {
                if dot || i == 0 || i == raw.len() - 1 {
                    return None;
                }
                dot = true;
            }
            _ => return None,
        }
    }
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// 平台返回的状态词 + 百分比 → 窗口状态（对齐 QuotaPanel `normalizeStatus(status, percent)`）。
pub fn normalize_window_status(status: &str, percent: f64) -> crate::quota::types::WindowStatus {
    // 对齐 QuotaPanel `normalizeStatus`：只有 rate-limited 例外，其余一律按百分比阈值判定（忽略 "ok"/"warning" 等上游字样）。
    let s = status.trim().to_ascii_lowercase();
    if s == "rate_limited" || s == "rate-limited" {
        return crate::quota::types::WindowStatus::RateLimited;
    }
    crate::quota::types::WindowStatus::normalize(false, percent)
}

/// 超长文本按字符数截断并追加 `…`（对齐 QuotaPanel `truncateText`）。
pub fn truncate(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// 整理从浏览器复制的 Cookie 字符串为合法请求头值：去掉可选 `Cookie:` 前缀、换行折成分隔符、按 `;` 去空白重排。
pub fn normalize_cookie_header(raw: &str) -> String {
    let mut text = raw.trim();
    if text.is_empty() {
        return String::new();
    }
    if text.len() >= 7 && text[..7].eq_ignore_ascii_case("cookie:") {
        text = &text[7..];
    }
    let folded = text.replace("\r\n", ";").replace(['\r', '\n'], ";");
    let cleaned: Vec<&str> = folded
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    cleaned.join("; ")
}

/// 仅按十进制数字串加千分位（非纯数字原样返回，对齐 `formatCredits`）。
pub fn format_thousands(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return raw.to_string();
    }
    let n = raw.len();
    let mut out = String::with_capacity(n + n / 3);
    for (i, ch) in raw.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `humorizeTokens`：token 数换算成 K / M / B / T（如 508596984 → 508.6M）。
pub fn humanize_tokens(n: f64) -> String {
    let units = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    for (i, (value, suffix)) in units.iter().enumerate() {
        if n < *value {
            continue;
        }
        let mut scaled = n / value;
        let mut suffix = *suffix;
        let mut rounded = format!("{scaled:.1}");
        if rounded.ends_with(".0") {
            rounded.truncate(rounded.len() - 2);
        }
        if rounded == "1000" && i > 0 {
            let (prev_value, prev_suffix) = units[i - 1];
            scaled = n / prev_value;
            suffix = prev_suffix;
            rounded = format!("{scaled:.1}");
            if rounded.ends_with(".0") {
                rounded.truncate(rounded.len() - 2);
            }
        }
        return format!("{rounded}{suffix}");
    }
    format_f64(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flexible_numbers_and_times() {
        assert_eq!(as_f64(&json!("2.5")), Some(2.5));
        assert_eq!(as_f64(&json!(3)), Some(3.0));
        assert_eq!(as_f64(&json!(null)), None);
        assert_eq!(parse_flex_time("1763000123"), Some(1_763_000_123));
        assert_eq!(parse_flex_time("1763000123000"), Some(1_763_000_123));
        assert_eq!(parse_flex_time("2026-01-02T03:04:05Z"), Some(1_767_323_045));
        assert_eq!(parse_flex_time("2026-01-02T03:04:05"), Some(1_767_323_045));
        assert_eq!(parse_flex_time(""), None);
        assert_eq!(fmt_epoch_seconds(0), "-");
        assert_eq!(fmt_flex_time(""), "-");
        assert_eq!(fmt_flex_time("not-a-time"), "not-a-time");
    }

    #[test]
    fn percents_money_and_amounts() {
        assert_eq!(percent_from_used(25.0, 100.0), 25.0);
        assert_eq!(percent_from_used(150.0, 100.0), 100.0);
        assert_eq!(percent_from_used(1.0, 0.0), 0.0);
        assert_eq!(clamp_percent(-3.0), 0.0);
        assert_eq!(money("12.5", "usd"), "$12.5");
        assert_eq!(money("", "CNY"), "¥0");
        assert_eq!(money("3", "EUR"), "3 EUR");
        assert_eq!(format_amount(5.0), "5");
        assert_eq!(format_amount(5.256), "5.26");
        assert_eq!(format_thousands("1234567"), "1,234,567");
        assert_eq!(format_thousands("12.5"), "12.5");
        assert_eq!(humanize_tokens(508_596_984.0), "508.6M");
        assert_eq!(humanize_tokens(999_999.0), "1M");
        assert_eq!(humanize_tokens(999_999_999.0), "1B");
        assert_eq!(humanize_tokens(500.0), "500");
        assert_eq!(parse_unsigned_money("12.50"), Some(12.5));
        assert_eq!(parse_unsigned_money("1e3"), None);
        assert_eq!(parse_unsigned_money("-1"), None);
        assert_eq!(parse_unsigned_money("1."), None);
    }

    #[test]
    fn flexible_key_lookup() {
        let object = json!({"per5HourUsedQuota": 3, "status": "active", "n": "42"});
        assert_eq!(number_field(&object, &["per5HourUsedQuota"]), Some(3.0));
        assert_eq!(number_field(&object, &["n"]), Some(42.0));
        assert_eq!(field(&object, &["per_5_hour_used_quota"]), Some(&json!(3)));
        assert_eq!(text_field(&object, &["STATUS"]), "active");
        assert_eq!(text_field(&object, &["missing"]), "");
        assert_eq!(first_string(&["", " b ", "c"]), "b");
    }
}
