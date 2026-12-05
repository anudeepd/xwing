//! One error shape for JSON APIs, WebDAV, and the styled browser error page.

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct AppError {
    pub status: StatusCode,
    pub detail: Value,
    pub technical: Option<Value>,
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn new(status: StatusCode, detail: impl Into<Value>) -> Self {
        Self {
            status,
            detail: detail.into(),
            technical: None,
        }
    }

    pub fn message(status: StatusCode, message: &str) -> Self {
        Self::new(status, Value::String(message.to_string()))
    }

    pub fn coded(status: StatusCode, code: &str, message: &str) -> Self {
        Self {
            status,
            detail: json!({"code": code, "message": message}),
            technical: None,
        }
    }

    pub fn with_technical(mut self, technical: Value) -> Self {
        self.technical = Some(technical);
        self
    }

    pub fn bad_request(message: &str) -> Self {
        Self::message(StatusCode::BAD_REQUEST, message)
    }

    pub fn forbidden(message: &str) -> Self {
        Self::message(StatusCode::FORBIDDEN, message)
    }

    pub fn not_found(message: &str) -> Self {
        Self::message(StatusCode::NOT_FOUND, message)
    }

    pub fn conflict(message: &str) -> Self {
        Self::message(StatusCode::CONFLICT, message)
    }

    pub fn from_io(err: &std::io::Error, fallback: &str) -> Self {
        let (status, message) = filesystem_failure(err, fallback);
        Self::message(status, message)
    }

    pub fn detail_text(&self) -> String {
        match &self.detail {
            Value::String(text) => text.clone(),
            Value::Object(map) => map
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The request could not be handled")
                .to_string(),
            _ => "The request could not be handled".to_string(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let mut body = json!({ "detail": self.detail });
        if let Some(technical) = self.technical
            && let Some(map) = body.as_object_mut()
        {
            map.insert("technical".to_string(), technical);
        }
        let mut response = (self.status, Json(body)).into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().expect("valid"));
        response
    }
}

impl From<crate::config::ConfigError> for AppError {
    fn from(err: crate::config::ConfigError) -> Self {
        Self::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::from_io(&err, "The file operation failed")
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        if err.is_syntax() || err.is_eof() || err.is_data() {
            Self::bad_request("Invalid JSON")
        } else {
            Self::message(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }
    }
}

impl From<serde_yaml::Error> for AppError {
    fn from(_: serde_yaml::Error) -> Self {
        Self::bad_request("Invalid YAML")
    }
}

impl From<tokio::task::JoinError> for AppError {
    fn from(err: tokio::task::JoinError) -> Self {
        tracing::error!(error = %err, "blocking task failed");
        Self::message(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
    }
}

pub fn filesystem_failure(err: &std::io::Error, fallback: &str) -> (StatusCode, &'static str) {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::PermissionDenied => (StatusCode::FORBIDDEN, "Permission denied"),
        ErrorKind::NotFound => (StatusCode::NOT_FOUND, "File or folder no longer exists"),
        ErrorKind::NotADirectory => (
            StatusCode::CONFLICT,
            "A parent of that path is not a folder",
        ),
        ErrorKind::IsADirectory => (StatusCode::CONFLICT, "A folder already exists at that path"),
        ErrorKind::AlreadyExists => (
            StatusCode::CONFLICT,
            "A file or folder with that name already exists",
        ),
        ErrorKind::DirectoryNotEmpty => (StatusCode::CONFLICT, "That folder is not empty"),
        ErrorKind::ReadOnlyFilesystem => (StatusCode::FORBIDDEN, "The storage is read-only"),
        _ => match err.raw_os_error() {
            Some(code) if code == libc::ENOSPC || code == libc::EDQUOT => (
                StatusCode::INSUFFICIENT_STORAGE,
                "Not enough space on the server",
            ),
            Some(code) if code == libc::EFBIG => (StatusCode::PAYLOAD_TOO_LARGE, "File too large"),
            Some(code) if code == libc::ENAMETOOLONG => {
                (StatusCode::BAD_REQUEST, "That name is too long")
            }
            Some(code) if code == libc::ELOOP => {
                (StatusCode::BAD_REQUEST, "That path contains a symlink loop")
            }
            Some(code) if code == libc::EBUSY => {
                (StatusCode::CONFLICT, "That file or folder is in use")
            }
            _ => (
                StatusCode::INTERNAL_SERVER_ERROR,
                if fallback.is_empty() {
                    "The file operation failed"
                } else {
                    match fallback {
                        "Write failed" => "Write failed",
                        "Upload failed" => "Upload failed",
                        "Delete failed" => "Delete failed",
                        "Copy failed" => "Copy failed",
                        "Move failed" => "Move failed",
                        _ => "The file operation failed",
                    }
                },
            ),
        },
    }
}

/// Copy used by the error page. Kept separate from HTTP reason phrases so the
/// page reads like the rest of X-wing.
pub fn error_copy(status: StatusCode) -> (&'static str, &'static str) {
    match status.as_u16() {
        400 => (
            "That request could not be handled",
            "The request was not valid. Go back and try again.",
        ),
        403 => ("Access denied", "You do not have permission to open this."),
        404 => ("Not found", "That file or folder no longer exists."),
        405 => ("Not allowed", "That action is not allowed on this path."),
        409 => (
            "Already exists",
            "A folder or file with that name already exists.",
        ),
        413 => (
            "File too large",
            "That file is larger than this server accepts.",
        ),
        422 => (
            "That request could not be handled",
            "The request was not valid. Go back and try again.",
        ),
        500 => (
            "Server error",
            "Something went wrong on the server. Try again.",
        ),
        507 => (
            "No space left",
            "The server does not have enough space for that file.",
        ),
        _ => (
            "That request could not be handled",
            "The request was not valid. Go back and try again.",
        ),
    }
}
