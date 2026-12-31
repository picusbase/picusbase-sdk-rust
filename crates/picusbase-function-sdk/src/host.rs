//! What a function can ask of the platform: log lines, database queries and outbound HTTP.
//!
//! Each call is a one-shot JSON exchange with the compute mediator over TCP (write the request,
//! shut down the write side, read to EOF). The mediator works out which project the call belongs
//! to from the source address of the guest, so nothing in the payload names a tenant.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;

use crate::Error;

// Set once per request by the worker loop before it calls the handler. The loop handles one
// request at a time per process, so a thread-local is enough.
thread_local! {
    static MEDIATOR_ADDR: RefCell<String> = const { RefCell::new(String::new()) };
    static REQUEST_ID: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Called by the worker loop before it invokes the handler. Not part of the surface handlers use.
pub fn set_native_request_context(mediator_addr: &str, request_id: &str) {
    MEDIATOR_ADDR.with(|a| *a.borrow_mut() = mediator_addr.to_string());
    REQUEST_ID.with(|r| *r.borrow_mut() = request_id.to_string());
}

/// The context `set_native_request_context` set on this thread. A thread does not inherit it, so a
/// handler that spawns threads to call `query_read_only` or `http_request` in parallel reads it
/// here and calls `set_native_request_context` again inside each thread.
pub fn get_native_request_context() -> (String, String) {
    (MEDIATOR_ADDR.with(|a| a.borrow().clone()), REQUEST_ID.with(|r| r.borrow().clone()))
}

fn call_mediator(payload: serde_json::Value) -> Result<serde_json::Value, Error> {
    let addr = MEDIATOR_ADDR.with(|a| a.borrow().clone());
    if addr.is_empty() {
        return Err(Error::from("mediator address not set (set_native_request_context was not called)"));
    }
    let mut stream = TcpStream::connect(&addr).map_err(|e| Error::from(format!("mediator connect failed: {e}")))?;
    let body = serde_json::to_vec(&payload).map_err(|e| Error::from(format!("mediator payload encode failed: {e}")))?;
    stream.write_all(&body).map_err(|e| Error::from(format!("mediator write failed: {e}")))?;
    stream.shutdown(std::net::Shutdown::Write).map_err(|e| Error::from(format!("mediator shutdown(write) failed: {e}")))?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).map_err(|e| Error::from(format!("mediator read failed: {e}")))?;
    serde_json::from_slice(&buf).map_err(|e| Error::from(format!("bad mediator response: {e}")))
}

fn mediator_capability_call(capability: &str, extra: serde_json::Value) -> Result<serde_json::Value, Error> {
    let request_id = REQUEST_ID.with(|r| r.borrow().clone());
    let mut payload = serde_json::json!({
        "capability": capability,
        "request_id": request_id,
    });
    if let (Some(payload_obj), Some(extra_obj)) = (payload.as_object_mut(), extra.as_object()) {
        for (k, v) in extra_obj {
            payload_obj.insert(k.clone(), v.clone());
        }
    }
    let resp = call_mediator(payload)?;
    if resp.get("status").and_then(|v| v.as_str()) == Some("ok") {
        return Ok(resp);
    }
    let text = |key: &str| resp.get(key).and_then(|v| v.as_str());
    let detail = match (text("message"), text("code")) {
        (Some(message), Some(code)) => format!("{message} ({code})"),
        (Some(only), None) | (None, Some(only)) => only.to_string(),
        (None, None) => resp.to_string(),
    };
    Err(Error::from(format!(
        "capability {capability} {}: {detail}",
        resp.get("status").and_then(|v| v.as_str()).unwrap_or("error")
    )))
}

pub fn log_debug(msg: &str) {
    eprintln!("[native-guest] DEBUG {msg}");
}

pub fn log_info(msg: &str) {
    eprintln!("[native-guest] INFO {msg}");
}

pub fn log_warn(msg: &str) {
    eprintln!("[native-guest] WARN {msg}");
}

pub fn log_error(msg: &str) {
    eprintln!("[native-guest] ERROR {msg}");
}

pub fn query_read_only(sql: &str, params: &[serde_json::Value]) -> Result<Vec<serde_json::Value>, Error> {
    let resp = mediator_capability_call("db.query.read", serde_json::json!({ "sql": sql, "params": params }))?;
    let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Array(vec![]));
    serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize DB result: {e}")))
}

pub fn execute_write(sql: &str, params: &[serde_json::Value]) -> Result<Vec<serde_json::Value>, Error> {
    let resp = mediator_capability_call("db.query.write", serde_json::json!({ "sql": sql, "params": params }))?;
    let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Array(vec![]));
    serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize DB result: {e}")))
}

pub fn http_request(
    method: &str,
    url: &str,
    headers: Option<&std::collections::HashMap<String, String>>,
    body: Option<&serde_json::Value>,
) -> Result<HttpResponse, Error> {
    let resp = mediator_capability_call(
        "http.fetch",
        serde_json::json!({
            "url": url,
            "method": method,
            "headers": headers.cloned().unwrap_or_default(),
            "body": body,
        }),
    )?;
    let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Null);
    let status = payload.get("status").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
    let body = payload.get("body").cloned().unwrap_or(serde_json::Value::Null);
    Ok(HttpResponse { status, body })
}

/// Like [`http_request`], with a form or text body and the response headers. Write a secret of the
/// project as `{{secret:NAME}}` in the URL or a header; in the body it is replaced only for the names
/// in `body_secrets`. The platform puts the value in, the function never sees it.
pub fn http_request_with(request: &FetchRequest) -> Result<FetchResponse, Error> {
    let extra = serde_json::to_value(request).map_err(|e| Error::from(format!("mediator payload encode failed: {e}")))?;
    let resp = mediator_capability_call("http.fetch", extra)?;
    let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Null);
    serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize fetch result: {e}")))
}

/// HMAC of `data` with a secret of the project. `algorithm`: `hmac-sha256` or `hmac-sha512`;
/// `encoding`: `hex` or `base64`.
pub fn secret_sign(secret: &str, data: &str, algorithm: &str, encoding: &str) -> Result<String, Error> {
    let resp = mediator_capability_call(
        "secret.sign",
        serde_json::json!({ "secret": secret, "data": data, "algorithm": algorithm, "encoding": encoding }),
    )?;
    resp.pointer("/payload/signature")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| Error::from("mediator returned no signature"))
}

/// Outbound HTTP response returned by `http_request`. Distinct from the function's own
/// `crate::HttpResponse`: it carries only the status and body, as the mediator returns no headers.
pub struct HttpResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

/// Outbound request of `http_request_with`. Send at most one of
/// `body`, `form` and `text`.
#[derive(Default, serde::Serialize)]
pub struct FetchRequest {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    pub url: String,
    pub headers: std::collections::HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<std::collections::HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Secrets that may be put into the body.
    pub body_secrets: Vec<String>,
}

/// `headers` is empty for an address of the shared allowlist.
#[derive(serde::Deserialize)]
pub struct FetchResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub body: serde_json::Value,
}
