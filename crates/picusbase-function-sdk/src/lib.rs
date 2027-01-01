//! `picusbase-function-sdk` — the Rust side of a native-v1 PicusBase Function.
//!
//! A function implements [`HttpHandler`] and its `src/bin/native_worker.rs` is
//! `fn main() { picusbase_function_sdk::native::run_native_worker::<MyHandler>() }`.
//! Inside a handler, [`host`] reaches the platform (database, outbound HTTP, background jobs,
//! push notifications) through the compute mediator.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub mod host;
pub mod native;

/// The JSON value type used across the request and response envelopes.
pub use serde_json::Value as JsonValue;

/// HTTP request envelope passed from the platform to the function.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub path_params: HashMap<String, String>,
    #[serde(default)]
    pub query: HashMap<String, String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub body: Option<JsonValue>,
    /// Base64 of the body exactly as received; only functions with `raw_body = true` in
    /// `picus.toml` get it.
    #[serde(default)]
    pub raw_body: Option<String>,
    /// Query string before decoding; comes with `raw_body`.
    #[serde(default)]
    pub raw_query: Option<String>,
}

impl HttpRequest {
    /// Fails when the request carries no raw body, so a signature check never passes on missing bytes.
    pub fn raw_body_bytes(&self) -> Result<Vec<u8>, Error> {
        let encoded = self.raw_body.as_deref().ok_or("request has no raw body")?;
        STANDARD.decode(encoded).map_err(|_| "raw body is not valid base64".into())
    }
}

/// Execution metadata injected by the platform.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionContext {
    pub execution_id: String,
    pub function_key: String,
    pub project_ref: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub user_role: Option<String>,
}

/// HTTP response envelope returned by the function.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub body: JsonValue,
}

impl HttpResponse {
    pub fn text(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Self::encoded(status, "text", content_type, body.into())
    }

    /// A download named `filename`; characters outside printable ASCII become `_`.
    pub fn file(content_type: &str, filename: &str, bytes: &[u8]) -> Self {
        let name: String = filename
            .chars()
            .map(|c| if matches!(c, ' '..='~') && c != '"' && c != '\\' { c } else { '_' })
            .collect();
        let mut response = Self::encoded(200, "base64", content_type, STANDARD.encode(bytes));
        response
            .headers
            .insert("content-disposition".to_string(), format!("attachment; filename=\"{name}\""));
        response
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Self {
            status,
            headers: HashMap::from([("location".to_string(), location.to_string())]),
            body: JsonValue::Null,
        }
    }

    fn encoded(status: u16, encoding: &str, content_type: &str, body: String) -> Self {
        Self {
            status,
            headers: HashMap::from([
                ("x-picus-body-encoding".to_string(), encoding.to_string()),
                ("content-type".to_string(), content_type.to_string()),
            ]),
            body: JsonValue::String(body),
        }
    }
}

/// Error type for execution.
#[derive(Debug)]
pub struct Error {
    pub message: String,
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self { message }
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self { message: message.to_string() }
    }
}

/// The logic of an HTTP-triggered function.
pub trait HttpHandler {
    fn handle(req: HttpRequest, ctx: ExecutionContext) -> Result<HttpResponse, Error>;
}
