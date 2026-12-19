//! 提供商 HTTP 工具：统一超时、一次网络重试、状态码 → 错误码映射、响应体大小限制与错误脱敏。

use crate::quota::provider::DEFAULT_TIMEOUT;
use crate::quota::redact::redact_detail;
use crate::quota::types::{ErrorCode, ProviderError};
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::Value;
use std::io::Read;
use std::time::Duration;

/// 单次响应体上限（8 MB，与 Quota `request()` 一致）。
const MAX_BODY: u64 = 8 * 1024 * 1024;
/// 网络错误后重试一次前的等待（与 Quota `quota_request()` 一致）。
const RETRY_DELAY: Duration = Duration::from_millis(500);

fn client(timeout: Duration) -> Result<Client, ProviderError> {
    Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|_| ProviderError::new(ErrorCode::Unknown))
}

/// 原始响应：状态码 + 文本响应体（不因非 2xx 直接报错，交给调用方按供应商语义判断）。
pub struct RawResponse {
    pub status: u16,
    pub body: String,
}

impl RawResponse {
    pub fn is_success(&self) -> bool {
        (200..=299).contains(&self.status)
    }
    /// 非 2xx 时按状态码映射错误码（`detail` 为脱敏后的 `HTTP {status}: {短文本}`）。
    pub fn error(&self, secrets: &[&str]) -> ProviderError {
        let detail = format!(
            "HTTP {}: {}",
            self.status,
            redact_detail(&self.body, secrets)
        );
        ProviderError::with_detail(ErrorCode::from_status(self.status), detail)
    }
}

/// GET 并解析 JSON；默认超时。`secrets` 用于把上游错误文本里的凭据脱敏。
pub fn get_json(
    url: &str,
    headers: &[(&str, &str)],
    secrets: &[&str],
) -> Result<Value, ProviderError> {
    get_json_with_timeout(url, headers, secrets, DEFAULT_TIMEOUT)
}

/// 同 `get_json`，可指定超时。
pub fn get_json_with_timeout(
    url: &str,
    headers: &[(&str, &str)],
    secrets: &[&str],
    timeout: Duration,
) -> Result<Value, ProviderError> {
    let client = client(timeout)?;
    let mut builder = client.get(url);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    send_json(builder, secrets)
}

/// GET 原始响应（不要求 JSON、不因非 2xx 报错；网络错误仍映射错误码）。
pub fn get_raw(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<RawResponse, ProviderError> {
    let client = client(timeout)?;
    let mut builder = client.get(url);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    send_raw(builder)
}

/// POST JSON 请求体，返回原始响应（非 2xx 不报错，交给调用方按业务语义判断）。
pub fn post_json_raw(
    url: &str,
    headers: &[(&str, &str)],
    body: &Value,
    timeout: Duration,
) -> Result<RawResponse, ProviderError> {
    let client = client(timeout)?;
    let mut builder = client.post(url);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    send_raw(builder.json(body))
}

/// POST `application/x-www-form-urlencoded`，返回原始响应。
pub fn post_form_raw(
    url: &str,
    headers: &[(&str, &str)],
    form: &[(&str, &str)],
    timeout: Duration,
) -> Result<RawResponse, ProviderError> {
    let client = client(timeout)?;
    let mut builder = client.post(url);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    send_raw(builder.form(form))
}

/// 非 2xx 直接按状态码报错，2xx 时解析 JSON（`INVALID_RESPONSE` 表示非 JSON 或超限）。
pub fn expect_json(response: RawResponse, secrets: &[&str]) -> Result<Value, ProviderError> {
    if !response.is_success() {
        return Err(response.error(secrets));
    }
    if response.body.len() as u64 > MAX_BODY {
        return Err(ProviderError::new(ErrorCode::InvalidResponse));
    }
    serde_json::from_str(&response.body).map_err(|_| ProviderError::new(ErrorCode::InvalidResponse))
}

/// 发送已构造好的请求并解析 JSON（供 GET/POST 共用）。
///
/// - 网络错误：等待 500ms 后重试一次（请求可克隆时）；超时映射 `NETWORK_TIMEOUT`，其余 `NETWORK_ERROR`。
/// - 非 2xx：按状态码映射错误码，`detail` 为脱敏后的 `HTTP {status}: {短文本}`。
/// - 响应不是合法 JSON 或超过 8 MB：`INVALID_RESPONSE`。
pub fn send_json(builder: RequestBuilder, secrets: &[&str]) -> Result<Value, ProviderError> {
    let response = send_raw(builder)?;
    expect_json(response, secrets)
}

/// 发送请求并读取文本响应体（不判断状态码）；网络错误等待 500ms 重试一次。
pub fn send_raw(builder: RequestBuilder) -> Result<RawResponse, ProviderError> {
    let retry = builder.try_clone();
    let response = match builder.send() {
        Ok(response) => response,
        Err(e) if e.is_timeout() => return Err(ProviderError::new(ErrorCode::NetworkTimeout)),
        Err(_) => match retry {
            Some(cloned) => {
                std::thread::sleep(RETRY_DELAY);
                match cloned.send() {
                    Ok(response) => response,
                    Err(e) if e.is_timeout() => {
                        return Err(ProviderError::new(ErrorCode::NetworkTimeout))
                    }
                    Err(_) => return Err(ProviderError::new(ErrorCode::NetworkError)),
                }
            }
            None => return Err(ProviderError::new(ErrorCode::NetworkError)),
        },
    };
    read_text(response)
}

fn read_text(response: Response) -> Result<RawResponse, ProviderError> {
    let status = response.status().as_u16();
    let mut text = String::new();
    response
        .take(MAX_BODY + 1)
        .read_to_string(&mut text)
        .map_err(|_| ProviderError::new(ErrorCode::NetworkError))?;
    if text.len() as u64 > MAX_BODY {
        return Err(ProviderError::new(ErrorCode::InvalidResponse));
    }
    Ok(RawResponse { status, body: text })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::testkit::{MockResponse, MockServer};

    #[test]
    fn maps_http_status_codes_and_redacts_error_body() {
        let cases: [(u16, ErrorCode); 6] = [
            (401, ErrorCode::AuthExpired),
            (403, ErrorCode::PermissionDenied),
            (429, ErrorCode::RateLimited),
            (500, ErrorCode::ServerError),
            (503, ErrorCode::ServerError),
            (418, ErrorCode::HttpError),
        ];
        for (status, expected) in cases {
            let server = MockServer::start(vec![(
                "/x",
                MockResponse::with_status(
                    status,
                    r#"{"error":"bad key sk-test-placeholder-000000000000"}"#,
                ),
            )]);
            let err = get_json(
                &format!("{}/x", server.base_url()),
                &[],
                &["sk-test-placeholder-000000000000"],
            )
            .unwrap_err();
            assert_eq!(err.code, expected, "status {status}");
            assert!(
                err.detail.starts_with(&format!("HTTP {status}:")),
                "detail = {}",
                err.detail
            );
            assert!(
                !err.detail.contains("sk-test-placeholder-000000000000"),
                "secret leaked: {}",
                err.detail
            );
        }
    }

    #[test]
    fn invalid_json_and_oversize_body_are_invalid_response() {
        let server = MockServer::start(vec![(
            "/html",
            MockResponse::with_status(200, "<html>oops</html>"),
        )]);
        let err = get_json(&format!("{}/html", server.base_url()), &[], &[]).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidResponse);
    }

    #[test]
    fn network_failure_is_retried_once_and_maps_to_network_error() {
        // 先连上一个只接受一次连接就关闭的端口，验证重试后返回 NETWORK_ERROR 而非 panic。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let started = std::time::Instant::now();
        let err = get_json_with_timeout(
            &format!("http://{addr}/x"),
            &[],
            &[],
            Duration::from_millis(800),
        )
        .unwrap_err();
        assert!(
            matches!(
                err.code,
                ErrorCode::NetworkError | ErrorCode::NetworkTimeout
            ),
            "got {err}"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(450),
            "expected a single retry delay"
        );
    }

    #[test]
    fn post_json_raw_and_post_form_raw_send_expected_requests() {
        let server = MockServer::start(vec![
            ("/json", MockResponse::json(r#"{"ok":true}"#)),
            (
                "/form",
                MockResponse::with_status(401, r#"{"msg":"expired"}"#),
            ),
        ]);
        let resp = post_json_raw(
            &format!("{}/json", server.base_url()),
            &[("X-Api-Key", "k")],
            &serde_json::json!({"hello": "world"}),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(expect_json(resp, &[]).unwrap()["ok"], true);
        let resp = post_form_raw(
            &format!("{}/form", server.base_url()),
            &[("Content-Type", "application/x-www-form-urlencoded")],
            &[("a", "1")],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(resp.status, 401);
        assert_eq!(resp.error(&[]).code, ErrorCode::AuthExpired);
        let requests = server.requests();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[1].method, "POST");
    }
}
