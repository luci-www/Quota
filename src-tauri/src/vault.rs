//! 只在 Rust 端使用 Windows 凭据管理器；公开设置和 IPC 响应均不包含密钥。
use sha2::{Digest, Sha256};
use std::{ptr, slice};
use windows_sys::Win32::Security::Credentials::*;

// 旧版分块密文的键前缀，需保留以兼容历史读取。
const CHUNKS: &str = "TokenMeter:chunks-v1:";
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

/// 测试模式：禁用凭据管理器读写（TokenMeter 旧变量名或 Quota 新变量名任一存在即禁用）。
fn credentials_disabled() -> bool {
    std::env::var_os("TOKENMETER_E2E_DISABLE_CREDENTIALS").is_some()
        || std::env::var_os("QUOTA_E2E_DISABLE_CREDENTIALS").is_some()
}

fn raw(target: &str) -> Option<String> {
    if credentials_disabled() {
        return None;
    }
    let mut entry = ptr::null_mut();
    // CredReadW 返回的内存仅在 CredFree 前有效，先复制并解码再释放。
    unsafe {
        if CredReadW(wide(target).as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) == 0 {
            return None;
        }
        let item = &*entry;
        let len = item.CredentialBlobSize as usize;
        let value = if item.CredentialBlob.is_null() || !len.is_multiple_of(2) {
            None
        } else {
            let buf = slice::from_raw_parts(item.CredentialBlob, len);
            String::from_utf16(
                &buf.chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect::<Vec<_>>(),
            )
            .ok()
        };
        CredFree(entry.cast());
        value
    }
}
fn parts(manifest: &str) -> Option<(&str, usize, &str)> {
    let mut fields = manifest.strip_prefix(CHUNKS)?.split(':');
    let generation = fields.next()?;
    let count: usize = fields.next()?.parse().ok()?;
    let hash = fields.next()?;
    if generation.len() != 32
        || !generation.bytes().all(|c| c.is_ascii_hexdigit())
        || !(1..=1024).contains(&count)
        || hash.len() != 64
        || fields.next().is_some()
    {
        return None;
    }
    Some((generation, count, hash))
}
fn digest(value: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            value
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        )
    )
}
fn read_target(target: &str) -> Option<String> {
    let head = raw(target)?;
    if !head.starts_with(CHUNKS) {
        return Some(head);
    }
    let (generation, count, hash) = parts(&head)?;
    let mut result = String::new();
    for i in 0..count {
        result.push_str(&raw(&format!("{target}/chunks/{generation}/{i}"))?);
    }
    (digest(&result) == hash).then_some(result)
}
pub fn read(key: &str) -> Option<String> {
    ["TokenMeter", "TokenSpider", "TokenScope"]
        .iter()
        .find_map(|prefix| read_target(&format!("{prefix}/{key}")).filter(|v| !v.is_empty()))
}

fn write_target(target: &str, value: &str) -> Result<(), String> {
    if credentials_disabled() {
        return Err("测试模式禁止写入凭据".into());
    }
    let mut name = wide(target);
    let mut user = wide("TokenSpider");
    let mut buf: Vec<_> = value.encode_utf16().collect();
    let item = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        UserName: user.as_mut_ptr(),
        CredentialBlobSize: buf.len() as u32 * 2,
        CredentialBlob: buf.as_mut_ptr().cast(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    if unsafe { CredWriteW(&item, 0) } == 0 {
        return Err("Windows 凭据管理器保存失败".into());
    }
    Ok(())
}
/// 按 TargetName 删除一个凭据（含分块子项）。不检查禁用标志，调用方负责。
fn delete_target(target: &str) {
    if let Some(manifest) = raw(target) {
        if let Some((generation, count, _)) = parts(&manifest) {
            for i in 0..count {
                let part = wide(&format!("{target}/chunks/{generation}/{i}"));
                unsafe {
                    CredDeleteW(part.as_ptr(), CRED_TYPE_GENERIC, 0);
                }
            }
        }
        unsafe {
            CredDeleteW(wide(target).as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

/// 按 TargetName 写入一个凭据；值超过 1280 个 UTF-16 单元时自动分块并发布清单。
fn write_to(target: &str, value: &str) -> Result<(), String> {
    if value.encode_utf16().count() <= 1280 && !value.starts_with(CHUNKS) {
        return write_target(target, value);
    }
    // 兼容旧版的长 Cookie 分段，写完每段后才发布清单，避免并发读出残缺值。
    let chars: Vec<_> = value.chars().collect();
    let count = chars.len().div_ceil(640);
    if count > 1024 {
        return Err("凭据过长".into());
    }
    let generation = uuid::Uuid::new_v4().simple().to_string();
    let mut saved = Vec::new();
    let result = (|| {
        for (i, part) in chars.chunks(640).enumerate() {
            let path = format!("{target}/chunks/{generation}/{i}");
            write_target(&path, &part.iter().collect::<String>())?;
            saved.push(path);
        }
        write_target(
            target,
            &format!("{CHUNKS}{generation}:{count}:{}", digest(value)),
        )
    })();
    if result.is_err() {
        for path in saved {
            unsafe {
                CredDeleteW(wide(&path).as_ptr(), CRED_TYPE_GENERIC, 0);
            }
        }
    }
    result
}

pub fn delete(key: &str) {
    if credentials_disabled() || !key.starts_with("V2_") {
        return;
    }
    delete_target(&format!("TokenMeter/{key}"));
}
pub fn write(key: &str, value: &str) -> Result<(), String> {
    write_to(&format!("TokenMeter/{key}"), value)
}

/// Quota 新命名空间（M1-03）：与 TokenMeter 历史凭据（`TokenMeter/`、`TokenSpider/`、`TokenScope/` 前缀）完全隔离。
/// 只读写自己的 `Quota/v1/...` TargetName，**不读取旧键**、不做迁移。
/// M1 仅建立命名空间与接口，M2 接入账户保存后移除 `allow(dead_code)`。
#[allow(dead_code)]
pub mod quota {
    /// TargetName 根前缀。
    pub const ROOT: &str = "Quota/v1";

    /// id / revision / field 允许的字符（字母数字与 `-` `_`，长度 1..=64）。
    /// 禁止 `/` `\` `:` 等，防止拼接 TargetName 时注入路径或撞到其它前缀。
    pub fn valid_part(part: &str) -> bool {
        !part.is_empty()
            && part.len() <= 64
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }

    /// 凭据在 Windows 凭据管理器中的 TargetName：`Quota/v1/{account_id}/{revision}/{field}`。
    pub fn target(account_id: &str, revision: &str, field: &str) -> String {
        format!("{ROOT}/{account_id}/{revision}/{field}")
    }

    fn parts_valid(account_id: &str, revision: &str, field: &str) -> bool {
        valid_part(account_id) && valid_part(revision) && valid_part(field)
    }

    /// 读取一个敏感字段（不存在 / 为空 / 标识非法 / 测试模式均返回 None）。
    pub fn read(account_id: &str, revision: &str, field: &str) -> Option<String> {
        if super::credentials_disabled() || !parts_valid(account_id, revision, field) {
            return None;
        }
        super::read_target(&target(account_id, revision, field)).filter(|v| !v.is_empty())
    }

    /// 写入一个敏感字段（长值自动分块）。
    pub fn write(account_id: &str, revision: &str, field: &str, value: &str) -> Result<(), String> {
        if !parts_valid(account_id, revision, field) {
            return Err("凭据标识非法".into());
        }
        super::write_to(&target(account_id, revision, field), value)
    }

    /// 删除一个敏感字段（含分块子项）；不存在时静默成功。
    pub fn delete(account_id: &str, revision: &str, field: &str) {
        if super::credentials_disabled() || !parts_valid(account_id, revision, field) {
            return;
        }
        super::delete_target(&target(account_id, revision, field));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_chunk_count_cannot_trigger_unbounded_reads() {
        let prefix = format!("{CHUNKS}{}:", "a".repeat(32));
        let hash = digest("example");
        assert!(parts(&format!("{prefix}1025:{hash}")).is_none());
        assert_eq!(parts(&format!("{prefix}2:{hash}")).unwrap().1, 2);
    }

    #[test]
    fn quota_namespace_target_format_and_validation() {
        use super::quota::*;
        let id = "0123456789abcdef0123456789abcdef";
        let rev = "fedcba9876543210fedcba9876543210";
        assert_eq!(
            target(id, rev, "API_KEY"),
            format!("Quota/v1/{id}/{rev}/API_KEY")
        );
        assert!(valid_part(id));
        assert!(valid_part("API_KEY"));
        assert!(valid_part("session-cookie"));
        assert!(!valid_part(""));
        assert!(!valid_part("../x"));
        assert!(!valid_part("a/b"));
        assert!(!valid_part("a\\b"));
        assert!(!valid_part("a:b"));
        assert!(!valid_part(&"x".repeat(65)));
        assert!(valid_part(&"x".repeat(64)));
        // 非法的 id / revision / field 不会触达 Windows 凭据管理器（此处不断言合法标识的读写：
        // 普通测试进程未设置禁用变量，真实读写会落到本机凭据管理器；真机读写由 M1-03 手动联调验证）。
        assert_eq!(read("bad/id", rev, "API_KEY"), None);
        assert!(write("bad/id", rev, "API_KEY", "v").is_err());
        assert!(write(id, "bad rev", "API_KEY", "v").is_err());
        assert!(write(id, rev, "bad/field", "v").is_err());
        assert_eq!(read("", rev, "API_KEY"), None);
        assert_eq!(read(id, "", "API_KEY"), None);
    }
}
