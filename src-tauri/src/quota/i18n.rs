//! 文本字段（i18n key 或字面量）解析：内置 QuotaPanel 中文语言包（`zh.json`），
//! 约定「key 存在则翻译（含 printf 风格占位符 `%s/%d/%v/%w` 顺序替换），否则按字面量展示」。

use std::collections::HashMap;
use std::sync::OnceLock;

fn map() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(include_str!("zh.json")).unwrap_or_default())
}

/// 仅当 key 存在于语言包时返回译文原文（不替换占位符）。
pub fn tr(key: &str) -> Option<String> {
    map().get(key).cloned()
}

/// 按顺序替换 printf 风格占位符：`%%` → `%`，`%s/%d/%v/%w/%f`（以及 `%.0f` 等带精度的形式）→ 下一个参数；
/// 带精度的 `%f` 会先把参数解析为数字再按精度格式化；参数不足时保留原样。
pub fn format_placeholders(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    let mut index = 0;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let mut spec = String::from("%");
        if chars.peek() == Some(&'%') {
            chars.next();
            out.push('%');
            continue;
        }
        while let Some(next) = chars.peek().copied() {
            if next.is_ascii_digit() || next == '.' || next == '-' || next == '+' {
                spec.push(next);
                chars.next();
            } else {
                break;
            }
        }
        match chars.peek().copied() {
            Some(kind) if matches!(kind, 's' | 'd' | 'v' | 'w' | 'f' | 'q') => {
                chars.next();
                spec.push(kind);
                if let Some(arg) = args.get(index) {
                    index += 1;
                    if kind == 'q' {
                        out.push('"');
                        out.push_str(&arg.replace('\\', "\\\\").replace('"', "\\\""));
                        out.push('"');
                    } else if kind == 'f' {
                        let precision = spec
                            .split('.')
                            .nth(1)
                            .map(|p| {
                                p.trim_end_matches('f')
                                    .chars()
                                    .take_while(|c| c.is_ascii_digit())
                                    .collect::<String>()
                            })
                            .and_then(|p| p.parse::<usize>().ok());
                        match (arg.trim().parse::<f64>(), precision) {
                            (Ok(v), Some(p)) => out.push_str(&format!("{v:.p$}")),
                            (Ok(v), None) => out.push_str(&format!("{v}")),
                            (Err(_), _) => out.push_str(arg),
                        }
                    } else {
                        out.push_str(arg);
                    }
                } else {
                    out.push_str(&spec);
                }
            }
            _ => out.push_str(&spec),
        }
    }
    out
}

/// 翻译 key（带参数）；key 不存在时原样返回 key。
pub fn tr_args(key: &str, args: &[String]) -> String {
    match tr(key) {
        Some(template) => format_placeholders(&template, args),
        None => key.to_string(),
    }
}

/// 把文本字段解析成可展示文本：语言包里有 key → 译文；否则按字面量返回（去首尾空白）。
pub fn text(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(translated) = tr(trimmed) {
        translated
    } else {
        trimmed.to_string()
    }
}

/// 同 `text`，但支持占位符参数。
pub fn text_args(raw: &str, args: &[String]) -> String {
    let trimmed = raw.trim();
    match tr(trimmed) {
        Some(template) => format_placeholders(&template, args),
        None => trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_known_keys_and_keeps_literals() {
        assert_eq!(text("quota.window.5h"), "5 小时");
        assert_eq!(text("quota.plan.api-key-usage"), "API Key 用量");
        assert_eq!(text("Grok CLI"), "Grok CLI");
        assert_eq!(text("  trimmed literal  "), "trimmed literal");
    }

    #[test]
    fn formats_printf_style_placeholders() {
        assert_eq!(
            format_placeholders("a %s b %d c %%", &["x".into(), "8".into()]),
            "a x b 8 c %"
        );
        assert_eq!(format_placeholders("%s %s", &["only".into()]), "only %s");
        assert_eq!(
            format_placeholders("已用 %.0f%%", &["82.6".into()]),
            "已用 83%"
        );
        assert_eq!(format_placeholders("$%.2f", &["1.5".into()]), "$1.50");
        let one = tr_args("quota.field.hours", &["5".into()]);
        assert!(one.contains('5'), "hours label = {one}");
        assert!(!one.contains('%'), "placeholder should be replaced: {one}");
    }
}
