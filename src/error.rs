//! One error shape for JSON APIs, WebDAV, and the styled browser error page.

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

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

    pub fn with_fs_hint(mut self, hint: impl FnOnce() -> Value) -> Self {
        self.technical = self
            .technical
            .or_else(|| fs_hint_applies(self.status).then(hint));
        self
    }

    /// Attach a filesystem hint that was already computed. The caller uses
    /// this on error paths where the hint is cheap enough to build eagerly
    /// and where a lazy closure would hide the computation from coverage.
    pub fn with_fs_hint_value(mut self, hint: Value) -> Self {
        self.technical = self
            .technical
            .or_else(|| fs_hint_applies(self.status).then_some(hint));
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

    pub fn internal(message: &str) -> Self {
        Self::message(StatusCode::INTERNAL_SERVER_ERROR, message)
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
        let mut body = Map::new();
        body.insert("detail".to_string(), self.detail);
        if let Some(technical) = self.technical {
            body.insert("technical".to_string(), technical);
        }
        let mut response = (self.status, Json(Value::Object(body))).into_response();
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

fn fs_hint_applies(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::INSUFFICIENT_STORAGE
    )
}

#[cfg(unix)]
const DISK_QUOTA_EXCEEDED: i32 = libc::EDQUOT;
#[cfg(not(unix))]
const DISK_QUOTA_EXCEEDED: i32 = -1;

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
            Some(code) if code == libc::ENOSPC || code == DISK_QUOTA_EXCEEDED => (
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[test]
    fn copy_covers_common_statuses() {
        for status in [400, 403, 404, 405, 409, 413, 422, 500, 507, 418] {
            let (title, message) = error_copy(StatusCode::from_u16(status).unwrap());
            assert!(!title.is_empty());
            assert!(!message.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn filesystem_errno_mapping_is_explicit() {
        let cases = [
            (libc::EACCES, StatusCode::FORBIDDEN, "Permission denied"),
            (
                libc::ENOENT,
                StatusCode::NOT_FOUND,
                "File or folder no longer exists",
            ),
            (
                libc::ENOTDIR,
                StatusCode::CONFLICT,
                "A parent of that path is not a folder",
            ),
            (
                libc::EISDIR,
                StatusCode::CONFLICT,
                "A folder already exists at that path",
            ),
            (
                libc::EEXIST,
                StatusCode::CONFLICT,
                "A file or folder with that name already exists",
            ),
            (
                libc::ENOTEMPTY,
                StatusCode::CONFLICT,
                "That folder is not empty",
            ),
            (
                libc::EROFS,
                StatusCode::FORBIDDEN,
                "The storage is read-only",
            ),
            (
                libc::ENOSPC,
                StatusCode::INSUFFICIENT_STORAGE,
                "Not enough space on the server",
            ),
            (
                DISK_QUOTA_EXCEEDED,
                StatusCode::INSUFFICIENT_STORAGE,
                "Not enough space on the server",
            ),
            (libc::EFBIG, StatusCode::PAYLOAD_TOO_LARGE, "File too large"),
            (
                libc::ENAMETOOLONG,
                StatusCode::BAD_REQUEST,
                "That name is too long",
            ),
            (
                libc::ELOOP,
                StatusCode::BAD_REQUEST,
                "That path contains a symlink loop",
            ),
            (
                libc::EBUSY,
                StatusCode::CONFLICT,
                "That file or folder is in use",
            ),
        ];
        for (code, expected_status, expected_message) in cases {
            let error = std::io::Error::from_raw_os_error(code);
            let (status, message) = filesystem_failure(&error, "fallback");
            assert_eq!(status, expected_status, "errno {code}");
            assert_eq!(message, expected_message, "errno {code}");
        }
        let unknown = std::io::Error::other("mystery");
        let (status, message) = filesystem_failure(&unknown, "Write failed");
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(message, "Write failed");
    }

    #[test]
    fn detail_text_handles_every_shape() {
        assert_eq!(AppError::bad_request("plain").detail_text(), "plain");
        assert_eq!(
            AppError::coded(StatusCode::CONFLICT, "CODE", "message").detail_text(),
            "message"
        );
        assert_eq!(
            AppError::new(StatusCode::BAD_REQUEST, json!([1, 2])).detail_text(),
            "The request could not be handled"
        );
    }

    #[test]
    fn fs_hint_only_attaches_to_filesystem_statuses() {
        let hint = || json!({"operation": "test"});
        let forbidden = AppError::forbidden("no").with_fs_hint(hint);
        assert!(forbidden.technical.is_some());
        let missing = AppError::not_found("no").with_fs_hint(hint);
        assert!(missing.technical.is_some());
        let full = AppError::new(StatusCode::INSUFFICIENT_STORAGE, "full").with_fs_hint(hint);
        assert!(full.technical.is_some());
        let bad = AppError::bad_request("no").with_fs_hint(hint);
        assert!(bad.technical.is_none());
        let existing = AppError::forbidden("no")
            .with_technical(json!({"operation": "existing"}))
            .with_fs_hint(hint);
        assert_eq!(existing.technical.unwrap()["operation"], "existing");
    }

    #[test]
    fn eager_fs_hint_attaches_only_to_filesystem_statuses() {
        let hint = json!({"operation": "eager"});
        let forbidden = AppError::forbidden("no").with_fs_hint_value(hint.clone());
        assert_eq!(forbidden.technical.unwrap()["operation"], "eager");
        let bad = AppError::bad_request("no").with_fs_hint_value(hint.clone());
        assert!(bad.technical.is_none());
        let existing = AppError::forbidden("no")
            .with_technical(json!({"operation": "existing"}))
            .with_fs_hint_value(hint);
        assert_eq!(existing.technical.unwrap()["operation"], "existing");
    }

    #[test]
    fn json_error_response_carries_technical_details() {
        let error =
            AppError::forbidden("no").with_technical(json!({"operation": "Read file or folder"}));
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let response = AppError::bad_request("plain").into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
    }

    #[test]
    fn conversion_helpers_do_not_panic() {
        let _ = AppError::from(std::io::Error::from_raw_os_error(libc::ENOENT));
        let _ = AppError::from(serde_json::from_str::<serde_json::Value>("{").unwrap_err());
        let _ = AppError::from(serde_yaml::from_str::<serde_yaml::Value>(":").unwrap_err());
    }
    #[test]
    fn conversions_and_unknown_fallback_are_covered() {
        let config_error = crate::config::ConfigError::InvalidRoot(std::path::PathBuf::from("/x"));
        assert_eq!(
            AppError::from(config_error).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        for text in ["", "{", "nope"] {
            assert_eq!(
                AppError::from(serde_json::from_str::<serde_json::Value>(text).unwrap_err()).status,
                StatusCode::BAD_REQUEST,
                "{text}"
            );
        }
        assert_eq!(
            AppError::from(serde_json::from_str::<u32>("\"x\"").unwrap_err()).status,
            StatusCode::BAD_REQUEST
        );
        let io_error = serde_json::Error::io(std::io::Error::other("io"));
        assert_eq!(
            AppError::from(io_error).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let join = runtime
            .block_on(async { tokio::task::spawn_blocking(|| panic!("boom")).await })
            .unwrap_err();
        assert_eq!(
            AppError::from(join).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[cfg(unix)]
    #[test]
    fn every_filesystem_fallback_is_covered() {
        for (code, fallback, status) in [
            (libc::ENOSPC, "", StatusCode::INSUFFICIENT_STORAGE),
            (libc::EFBIG, "", StatusCode::PAYLOAD_TOO_LARGE),
            (libc::ENAMETOOLONG, "", StatusCode::BAD_REQUEST),
            (libc::ELOOP, "", StatusCode::BAD_REQUEST),
            (libc::EBUSY, "", StatusCode::CONFLICT),
            (libc::EIO, "Write failed", StatusCode::INTERNAL_SERVER_ERROR),
            (
                libc::EIO,
                "Upload failed",
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                libc::EIO,
                "Delete failed",
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (libc::EIO, "Copy failed", StatusCode::INTERNAL_SERVER_ERROR),
            (libc::EIO, "Move failed", StatusCode::INTERNAL_SERVER_ERROR),
            (libc::EIO, "other", StatusCode::INTERNAL_SERVER_ERROR),
            (libc::EIO, "", StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let error = std::io::Error::from_raw_os_error(code);
            assert_eq!(filesystem_failure(&error, fallback).0, status);
        }
        let error = std::io::Error::from_raw_os_error(libc::EIO);
        assert_eq!(
            filesystem_failure(&error, "").1,
            "The file operation failed"
        );
    }
}
