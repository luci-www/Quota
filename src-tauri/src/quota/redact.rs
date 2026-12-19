//! 错误说明 / 日志文本脱敏（M1-02 脱敏约定）。
//!
//! 规则（全部为纯函数、可表驱动测试）：
//! 1. 控制字符折叠为空格；
//! 2. 调用方传入的已知凭据值（长度 ≥ 4）整体替换为 `***`；
//! 3. URL 查询串（`?…`）与 userinfo（`scheme://user:pass@`）遮蔽；
//! 4. `Bearer xxx` 的令牌遮蔽；
//! 5. `key=value` / `token=value` 等敏感参数的值遮蔽；
//! 6. 形如 `sk-…`、`sk_…`、`ghp_…`、`xox?-…`、`eyJ…`（JWT）或长度 ≥ 24 且同时含字母与数字的令牌串遮蔽；
//! 7. 截断到 200 个字符（超出加 `…`）。

const MAX_CHARS: usize = 200;

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=')
}

fn sensitive_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "key"
            | "api_key"
            | "api-key"
            | "apikey"
            | "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "cookie"
            | "authorization"
            | "secret"
            | "password"
            | "passwd"
            | "session"
            | "sessionid"
    )
}

/// 把一个 token（不含空白）里的敏感片段遮蔽。
fn mask_token(token: &str) -> String {
    // 已经是遮蔽符或太短的原样返回。
    if token.len() < 4 {
        return token.to_string();
    }
    // URL：userinfo 与查询串。
    if let Some(sep) = token.find("://") {
        let (scheme, rest) = token.split_at(sep + 3);
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let masked_auth = match authority.rfind('@') {
            Some(i) => format!("***@{}", &authority[i + 1..]),
            None => authority.to_string(),
        };
        let masked_path = match path.find('?') {
            Some(i) => format!("{}?***", &path[..i]),
            None => path.to_string(),
        };
        return format!("{scheme}{masked_auth}{masked_path}");
    }
    // key=value 形式。
    if let Some(eq) = token.find('=') {
        let (k, v) = token.split_at(eq);
        if sensitive_key(k) && v.len() > 1 {
            return format!("{k}=***");
        }
        // Authorization: Bearer 形式在空白分词时会被拆开，这里处理 "Bearer:" 粘连的罕见情况。
    }
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("bearer") && token.len() > "bearer".len() + 1 {
        return "Bearer***".to_string();
    }
    // 已知令牌前缀。
    for prefix in ["sk-", "sk_", "ghp_", "gho_", "xoxb-", "xoxp-", "eyJ"] {
        if token.starts_with(prefix) {
            return "***".to_string();
        }
    }
    // 长随机串：长度 ≥ 24、纯 ascii 令牌字符、同时包含字母和数字。
    if token.len() >= 24 && token.bytes().all(is_token_char) {
        let has_alpha = token.bytes().any(|b| b.is_ascii_alphabetic());
        let has_digit = token.bytes().any(|b| b.is_ascii_digit());
        if has_alpha && has_digit {
            return "***".to_string();
        }
    }
    token.to_string()
}

/// 把上游错误 / 日志文本脱敏为可外露的短文本。`secrets` 传入本次请求用到的凭据值。
pub fn redact_detail(raw: &str, secrets: &[&str]) -> String {
    // 先限制输入规模，避免超长响应体带来无谓开销。
    let bounded: String = raw.chars().take(4000).collect();
    let mut text = bounded.replace(['\r', '\n', '\t'], " ");

    // 已知凭据：整体替换（长串优先，避免短串先命中破坏长串）。
    let mut known: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|s| s.chars().count() >= 4)
        .collect();
    known.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
    for s in known {
        if text.contains(s) {
            text = text.replace(s, "***");
        }
    }

    let mut out: Vec<String> = Vec::new();
    let tokens: Vec<&str> = text.split(' ').collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        if token.is_empty() {
            i += 1;
            continue;
        }
        // "Bearer <token>"：连同下一个词一起遮蔽。
        let lower = token.to_ascii_lowercase();
        if (lower == "bearer" || lower == "basic") && i + 1 < tokens.len() {
            out.push(format!("{} ***", token));
            i += 2;
            continue;
        }
        out.push(mask_token(token));
        i += 1;
    }

    let collapsed = out
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() > MAX_CHARS {
        let cut: String = collapsed.chars().take(MAX_CHARS).collect();
        format!("{cut}…")
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_known_secret_values_and_bearer_tokens() {
        assert_eq!(
            redact_detail(
                "401 invalid key sk-test-placeholder-000000000000",
                &["sk-test-placeholder-000000000000"]
            ),
            "401 invalid key ***"
        );
        assert_eq!(
            redact_detail(
                "upstream said: Authorization: Bearer abc.def.ghi failed",
                &[]
            ),
            "upstream said: Authorization: Bearer *** failed"
        );
        assert_eq!(
            redact_detail("unauthorized: Bearer sk-test-1234", &[]),
            "unauthorized: Bearer ***"
        );
    }

    #[test]
    fn masks_common_token_shapes() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcDEF123";
        assert!(!redact_detail(&format!("invalid {jwt}"), &[]).contains("eyJ"));
        let long = "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6";
        assert_eq!(
            redact_detail(&format!("token={long} rejected"), &[]),
            "token=*** rejected"
        );
        assert!(!redact_detail(&format!("value {long} rejected"), &[]).contains(long));
        assert_eq!(redact_detail("ghp_abcdef1234567890 x", &[]), "*** x");
    }

    #[test]
    fn masks_url_query_and_userinfo() {
        assert_eq!(
            redact_detail(
                "GET https://api.example.com/v1/x?api_key=abc123&team=1 failed",
                &[]
            ),
            "GET https://api.example.com/v1/x?*** failed"
        );
        assert_eq!(
            redact_detail("https://user:pass@example.com/p?q=1", &[]),
            "https://***@example.com/p?***"
        );
    }

    #[test]
    fn keeps_plain_error_text_and_truncates() {
        assert_eq!(
            redact_detail("rate limit exceeded, retry later", &[]),
            "rate limit exceeded, retry later"
        );
        assert_eq!(
            redact_detail("line1\nline2\t\tline3", &[]),
            "line1 line2 line3"
        );
        let long = "x ".repeat(400);
        let got = redact_detail(&long, &[]);
        assert_eq!(got.chars().count(), MAX_CHARS + 1);
        assert!(got.ends_with('…'));
        // 短于 4 个字符的 "凭据" 不做整体替换，避免误伤正常文本。
        assert_eq!(
            redact_detail("bad key 'ab' for team", &["ab"]),
            "bad key 'ab' for team"
        );
    }

    #[test]
    fn does_not_mask_ordinary_words_or_short_numbers() {
        assert_eq!(
            redact_detail("HTTP 429: too many requests", &[]),
            "HTTP 429: too many requests"
        );
        assert_eq!(
            redact_detail("plan limit reached (10.00/10.00)", &[]),
            "plan limit reached (10.00/10.00)"
        );
    }
}
