//! What a function can ask of the platform: log lines, database queries, outbound HTTP,
//! background jobs and push notifications.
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

/// Background jobs of the project: `jobs().enqueue(...)`.
pub fn jobs() -> Jobs {
    Jobs
}

pub struct Jobs;

impl Jobs {
    /// Runs the function `function` of the same project later, with `params` (a JSON object) as its
    /// body. Returns once the job is stored, not when it has run. The platform may run a job more
    /// than once, so the called function must give the same result when it is repeated.
    ///
    /// The calling function needs `jobs.enqueue` in `[capabilities] allowed`.
    pub fn enqueue(&self, function: &str, params: &serde_json::Value, options: EnqueueOptions) -> Result<EnqueuedJob, Error> {
        let mut extra = serde_json::json!({ "function": function, "params": params });
        if let Some(seconds) = options.delay_seconds {
            extra["delay_seconds"] = seconds.into();
        }
        if let Some(key) = options.dedupe_key {
            extra["dedupe_key"] = key.into();
        }
        let resp = mediator_capability_call("jobs.enqueue", extra)?;
        let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Null);
        serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize job: {e}")))
    }
}

#[derive(Debug, Clone, Default)]
pub struct EnqueueOptions {
    /// Seconds to wait before the first run. Runs as soon as possible when unset.
    pub delay_seconds: Option<u32>,
    /// While a job of the project with this key is unfinished, no second one is created.
    pub dedupe_key: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct EnqueuedJob {
    pub job_id: String,
    /// `false` when an unfinished job with the same `dedupe_key` was found: `job_id` is that job.
    pub created: bool,
}

/// Files from people who are not signed in: `uploads().permit(...)`.
pub fn uploads() -> Uploads {
    Uploads
}

pub struct Uploads;

impl Uploads {
    /// An address to which a browser can send one file, once, without signing in. The file becomes an
    /// attachment of the record `record_id`, which must exist already. Hand `upload_url` to the browser
    /// that sent the form, and to nobody else.
    ///
    /// The calling function needs `uploads.permit` in `[capabilities] allowed`.
    pub fn permit(&self, entity_code: &str, record_id: &str, options: PermitOptions) -> Result<UploadPermit, Error> {
        let mut extra = serde_json::json!({
            "entity_code": entity_code,
            "record_id": record_id,
            "content_types": options.content_types,
        });
        if let Some(bytes) = options.max_bytes {
            extra["max_bytes"] = bytes.into();
        }
        if let Some(seconds) = options.expires_in_seconds {
            extra["expires_in_seconds"] = seconds.into();
        }
        let resp = mediator_capability_call("uploads.permit", extra)?;
        let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Null);
        serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize upload permit: {e}")))
    }
}

#[derive(Debug, Clone, Default)]
pub struct PermitOptions {
    /// What the file may be: `application/pdf`, `image/png`, `image/jpeg`, `image/webp`. At least one.
    pub content_types: Vec<String>,
    /// 5 MB when unset, 10 MB at most.
    pub max_bytes: Option<u32>,
    /// 900 when unset, from 60 to 3600.
    pub expires_in_seconds: Option<u32>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct UploadPermit {
    pub permit_id: String,
    pub upload_url: String,
    pub expires_at: String,
}

/// Push notifications to users of the project: `push().send(...)`.
pub fn push() -> Push {
    Push
}

pub struct Push;

impl Push {
    /// Notifies the users in `options.user_ids` and everyone who holds one of `options.roles`, each of
    /// them once; at least one of the two is needed. `title` takes 1 to 100 characters, `body` 500 at
    /// most. Returns once the platform has accepted the notification, not when a device has received it.
    ///
    /// The calling function needs `push.send` in `[capabilities] allowed`.
    pub fn send(&self, title: &str, body: &str, options: PushOptions) -> Result<SentPush, Error> {
        let mut extra = serde_json::json!({ "title": title, "body": body });
        if !options.user_ids.is_empty() {
            extra["user_ids"] = options.user_ids.into();
        }
        if !options.roles.is_empty() {
            extra["roles"] = options.roles.into();
        }
        if let Some(url) = options.url {
            extra["url"] = url.into();
        }
        let resp = mediator_capability_call("push.send", extra)?;
        let payload = resp.get("payload").cloned().unwrap_or(serde_json::Value::Null);
        serde_json::from_value(payload).map_err(|e| Error::from(format!("Failed to deserialize push result: {e}")))
    }
}

#[derive(Debug, Clone, Default)]
pub struct PushOptions {
    /// 500 at most.
    pub user_ids: Vec<String>,
    /// Role names of the project, 20 at most.
    pub roles: Vec<String>,
    /// Path in the app that a tap on the notification opens, 512 characters at most. It starts with `/`,
    /// not with `//`, and has no `\`. `/` when unset.
    pub url: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SentPush {
    /// Users with at least one device to send to.
    pub recipients: u32,
    /// Devices it is being sent to; 0 when none of the users has subscribed.
    pub devices: u32,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Runs `call` against a mediator that answers once; returns what it was sent too.
    fn answered<T>(answer: Value, call: impl FnOnce() -> T) -> (T, Value) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        set_native_request_context(&listener.local_addr().unwrap().to_string(), "r-1");
        let mediator = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            stream.read_to_end(&mut request).unwrap();
            stream.write_all(answer.to_string().as_bytes()).unwrap();
            serde_json::from_slice(&request).unwrap()
        });
        let result = call();
        (result, mediator.join().unwrap())
    }

    fn enqueue(answer: Value, options: EnqueueOptions) -> (Result<EnqueuedJob, Error>, Value) {
        answered(answer, || jobs().enqueue("send_mail", &json!({"to": 1}), options))
    }

    #[test]
    fn permit_sends_the_record_and_returns_the_address() {
        let url = "https://api.example.com/platform/uploads/pbup_1";
        let payload = json!({"permit_id": "p-1", "upload_url": url, "expires_at": "2026-12-31T03:15:00Z"});
        let options = PermitOptions { content_types: vec!["application/pdf".into()], max_bytes: Some(100), ..Default::default() };
        let (permit, sent) = answered(json!({"status": "ok", "payload": payload}), || uploads().permit("candidate", "c-1", options));
        assert_eq!(permit.unwrap().upload_url, url);
        assert_eq!(
            sent,
            json!({
                "capability": "uploads.permit", "request_id": "r-1", "entity_code": "candidate", "record_id": "c-1",
                "content_types": ["application/pdf"], "max_bytes": 100,
            })
        );
    }

    #[test]
    fn enqueue_sends_only_the_options_that_are_set() {
        let ok = json!({"status": "ok", "capability": "jobs.enqueue", "payload": {"job_id": "j-1", "created": true}});
        let (job, sent) = enqueue(ok.clone(), EnqueueOptions::default());
        let job = job.unwrap();
        assert_eq!((job.job_id.as_str(), job.created), ("j-1", true));
        assert_eq!(
            sent,
            json!({"capability": "jobs.enqueue", "request_id": "r-1", "function": "send_mail", "params": {"to": 1}})
        );

        let (_, sent) = enqueue(ok, EnqueueOptions { delay_seconds: Some(60), dedupe_key: Some("k".into()) });
        assert_eq!((&sent["delay_seconds"], &sent["dedupe_key"]), (&json!(60), &json!("k")));
    }

    #[test]
    fn push_sends_the_recipients_that_are_set_and_returns_the_counts() {
        let ok = json!({"status": "ok", "capability": "push.send", "payload": {"recipients": 2, "devices": 3}});
        let options = PushOptions { roles: vec!["store-manager".into()], url: Some("/orders".into()), ..Default::default() };
        let (done, sent) = answered(ok, || push().send("New order", "One order is waiting.", options));
        let done = done.unwrap();
        assert_eq!((done.recipients, done.devices), (2, 3));
        assert_eq!(
            sent,
            json!({
                "capability": "push.send", "request_id": "r-1", "title": "New order", "body": "One order is waiting.",
                "roles": ["store-manager"], "url": "/orders",
            })
        );
    }

    #[test]
    fn a_refused_job_is_an_error() {
        let deny = json!({"status": "deny", "code": "queue_full", "message": "too many jobs are waiting"});
        let (job, _) = enqueue(deny, EnqueueOptions::default());
        assert_eq!(job.unwrap_err().message, "capability jobs.enqueue deny: too many jobs are waiting (queue_full)");
    }
}
