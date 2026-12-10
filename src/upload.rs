//! Durable resumable upload sessions. Bytes are only credited after their
//! SHA-256 is verified, and overlap retries are checked against staging bytes.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{info, warn};

use crate::config::{DEFAULT_ACK_TIMEOUT_MS, Settings};
use crate::error::{AppError, AppResult};

const SESSION_ID_LEN: usize = 32;
const MAX_SESSIONS: usize = 512;
const MULTIPART_OVERHEAD: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionKind {
    Open,
    Complete,
}

impl SessionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Complete => "complete",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RangeSet {
    spans: Vec<(u64, u64)>,
}

impl RangeSet {
    pub fn from_json(value: &Value) -> Self {
        let mut set = Self::default();
        let Some(items) = value.as_array() else {
            return set;
        };
        for item in items {
            let Some(pair) = item.as_array() else {
                continue;
            };
            if pair.len() != 2 {
                continue;
            }
            if let (Some(start), Some(end)) = (pair[0].as_u64(), pair[1].as_u64())
                && end > start
            {
                set.add(start, end);
            }
        }
        set
    }

    pub fn add(&mut self, start: u64, end: u64) {
        if end <= start {
            return;
        }
        self.spans.push((start, end));
        self.spans.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.spans.len());
        for (start, end) in self.spans.drain(..) {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
                continue;
            }
            merged.push((start, end));
        }
        self.spans = merged;
    }

    pub fn received(&self) -> u64 {
        self.spans.iter().map(|(start, end)| end - start).sum()
    }

    pub fn to_json(&self) -> Value {
        Value::Array(
            self.spans
                .iter()
                .map(|(start, end)| json!([start, end]))
                .collect(),
        )
    }

    pub fn covers(&self, size: u64) -> bool {
        size == 0
            || self
                .spans
                .first()
                .map(|(start, end)| *start == 0 && *end >= size)
                .unwrap_or(false)
    }

    pub fn missing(&self, size: u64) -> Vec<(u64, u64)> {
        if size == 0 {
            return Vec::new();
        }
        let mut missing = Vec::new();
        let mut cursor = 0;
        for (start, end) in &self.spans {
            if cursor < *start {
                missing.push((cursor, *start));
            }
            cursor = cursor.max(*end);
            if cursor >= size {
                break;
            }
        }
        if cursor < size {
            missing.push((cursor, size));
        }
        missing
    }

    pub fn overlaps(&self, start: u64, end: u64) -> bool {
        self.spans
            .iter()
            .any(|(span_start, span_end)| start < *span_end && end > *span_start)
    }
}

pub struct SessionState {
    pub kind: SessionKind,
    pub ranges: RangeSet,
    pub created_at: f64,
    pub updated_at: f64,
    pub closing: bool,
}

pub struct UploadSession {
    pub id: String,
    pub user: Option<String>,
    pub size: u64,
    pub directory: PathBuf,
    pub filename: String,
    pub upload_key: String,
    pub fingerprint: Value,
    pub staged_path: PathBuf,
    pub manifest_path: PathBuf,
    pub state: Mutex<SessionState>,
    pub file: Mutex<Option<Arc<std::fs::File>>>,
    pub chunk_lock: AsyncMutex<()>,
}

impl UploadSession {
    pub fn state_name(&self) -> &'static str {
        self.state.lock().kind.as_str()
    }

    pub fn touch(&self) {
        self.state.lock().updated_at = unix_now();
    }
}

#[derive(Clone, Debug)]
pub struct UploadTarget {
    pub session_id: String,
    pub directory: PathBuf,
    pub filename: String,
    pub size: u64,
    pub upload_key: String,
    pub fingerprint: Value,
}

pub struct UploadStore {
    root: PathBuf,
    state_dir: PathBuf,
    ttl: f64,
    pub max_request_bytes: u64,
    pub max_session_bytes: u64,
    pub concurrency: usize,
    pub initial_chunk_bytes: u64,
    sessions: parking_lot::RwLock<HashMap<String, Arc<UploadSession>>>,
}

impl UploadStore {
    pub fn new(settings: &Settings) -> Self {
        let state_dir = settings.upload_state_dir();
        let store = Self {
            root: settings.root_dir.clone(),
            state_dir: state_dir.clone(),
            ttl: settings.session_ttl.as_secs_f64(),
            max_request_bytes: settings.max_chunk_bytes,
            max_session_bytes: settings.max_upload_bytes,
            concurrency: settings.upload_concurrency,
            initial_chunk_bytes: settings.initial_chunk_bytes(),
            sessions: parking_lot::RwLock::new(HashMap::new()),
        };
        store.load_sessions();
        store
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn max_payload(&self, multipart: bool) -> u64 {
        self.max_request_bytes + if multipart { MULTIPART_OVERHEAD } else { 0 }
    }

    pub fn get(&self, id: &str) -> Option<Arc<UploadSession>> {
        if !valid_session_id(id) {
            return None;
        }
        let session = self.sessions.read().get(id).cloned()?;
        if unix_now() - session.state.lock().updated_at > self.ttl {
            return None;
        }
        Some(session)
    }

    pub fn user_open_count(&self, user: &str) -> usize {
        self.sessions
            .read()
            .values()
            .filter(|session| {
                session.user.as_deref() == Some(user)
                    && session.state.lock().kind == SessionKind::Open
            })
            .count()
    }

    pub async fn register(
        &self,
        target: UploadTarget,
        user: &str,
    ) -> AppResult<Arc<UploadSession>> {
        let now = unix_now();
        let manifest_path = self.state_dir.join(format!("{}.json", target.session_id));
        let staged_path = target
            .directory
            .join(staging_name(&target.filename, &target.session_id));
        let session = Arc::new(UploadSession {
            id: target.session_id.clone(),
            user: Some(user.to_string()),
            size: target.size,
            directory: target.directory,
            filename: target.filename,
            upload_key: target.upload_key,
            fingerprint: target.fingerprint,
            staged_path,
            manifest_path,
            state: Mutex::new(SessionState {
                kind: SessionKind::Open,
                ranges: RangeSet::default(),
                created_at: now,
                updated_at: now,
                closing: false,
            }),
            file: Mutex::new(None),
            chunk_lock: AsyncMutex::new(()),
        });

        let mut evicted = Vec::new();
        {
            let mut sessions = self.sessions.write();
            while sessions.len() >= MAX_SESSIONS {
                let mut oldest_id = String::new();
                let mut oldest_at = f64::INFINITY;
                for (id, candidate) in sessions.iter() {
                    let updated_at = candidate.state.lock().updated_at;
                    if updated_at < oldest_at {
                        oldest_at = updated_at;
                        oldest_id.clone_from(id);
                    }
                }
                evicted.extend(sessions.remove(&oldest_id));
            }
            sessions.insert(session.id.clone(), session.clone());
        }
        for stale in evicted {
            self.drop_session(&stale, true).await;
        }
        // A new session shares its id with no live manifest, so any file at the
        // staging name is an orphan from a crash.
        let _ = tokio::fs::remove_file(&session.staged_path).await;
        self.persist(&session)?;
        {
            let size = session.size;
            let target = session.filename.as_str();
            let session = session.id.as_str();
            info!(user, session, size, target, "upload init");
        }
        Ok(session)
    }

    pub fn persist(&self, session: &UploadSession) -> AppResult<()> {
        let state = session.state.lock();
        let payload = json!({
            "version": 2,
            "upload_id": session.id,
            "upload_key": session.upload_key,
            "user": session.user,
            "directory": session.directory,
            "filename": session.filename,
            "size": session.size,
            "staged_path": if state.kind == SessionKind::Open { Some(session.staged_path.to_string_lossy()) } else { None },
            "state": state.kind.as_str(),
            "ranges": state.ranges.to_json(),
            "fingerprint": session.fingerprint,
            "created_at": state.created_at,
            "updated_at": state.updated_at,
        });
        drop(state);
        atomic_json(&session.manifest_path, &payload)
    }

    pub async fn drop_session(&self, session: &UploadSession, abort: bool) {
        {
            let mut sessions = self.sessions.write();
            sessions.remove(&session.id);
        }
        session.file.lock().take();
        if abort {
            let _ = tokio::fs::remove_file(&session.staged_path).await;
        }
        let _ = tokio::fs::remove_file(&session.manifest_path).await;
    }

    pub async fn sweep(&self) -> usize {
        let cutoff = unix_now() - self.ttl;
        let expired: Vec<Arc<UploadSession>> = self
            .sessions
            .read()
            .values()
            .filter(|session| session.state.lock().updated_at <= cutoff)
            .cloned()
            .collect();
        let count = expired.len();
        for session in expired {
            self.drop_session(&session, true).await;
        }
        count
    }

    pub async fn close(&self) {
        let sessions: Vec<Arc<UploadSession>> = self.sessions.read().values().cloned().collect();
        for session in sessions {
            self.drop_session(&session, true).await;
        }
    }

    pub fn payload(&self, session: &UploadSession, extras: Option<Map<String, Value>>) -> Value {
        let state = session.state.lock();
        let mut body = Map::new();
        body.insert("upload_id".to_string(), json!(session.id));
        body.insert("state".to_string(), json!(state.kind.as_str()));
        body.insert("size".to_string(), json!(session.size));
        body.insert("ranges".to_string(), state.ranges.to_json());
        body.insert("received".to_string(), json!(state.ranges.received()));
        body.insert(
            "chunk_policy".to_string(),
            json!({
                "initial_bytes": self.initial_chunk_bytes,
                "max_bytes": self.max_request_bytes,
                "max_concurrency": self.concurrency,
            }),
        );
        body.insert(
            "transport_order".to_string(),
            json!(["binary_post", "multipart_post", "binary_put"]),
        );
        body.insert("ack_timeout_ms".to_string(), json!(DEFAULT_ACK_TIMEOUT_MS));
        body.insert("expires_at".to_string(), json!(state.updated_at + self.ttl));
        if state.kind == SessionKind::Complete {
            body.insert("path".to_string(), json!(session.filename));
            body.insert("verified".to_string(), json!(true));
        }
        if let Some(extras) = extras {
            for (key, value) in extras {
                body.insert(key, value);
            }
        }
        Value::Object(body)
    }

    fn load_sessions(&self) {
        let Ok(entries) = std::fs::read_dir(&self.state_dir) else {
            return;
        };
        let now = unix_now();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            if !valid_session_id(stem) {
                let _ = std::fs::remove_file(path);
                continue;
            }
            let loaded = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let Some(payload) = loaded else {
                let _ = std::fs::remove_file(path);
                continue;
            };
            match self.session_from_manifest(stem, &path, &payload, now) {
                Ok(Some(session)) => {
                    self.sessions
                        .write()
                        .insert(session.id.clone(), Arc::new(session));
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "ignoring damaged upload manifest");
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    fn session_from_manifest(
        &self,
        id: &str,
        manifest_path: &Path,
        payload: &Value,
        now: f64,
    ) -> Result<Option<UploadSession>, String> {
        if payload.get("version").and_then(Value::as_u64) != Some(2) {
            return Ok(None);
        }
        let state_name = payload
            .get("state")
            .and_then(Value::as_str)
            .ok_or("missing state")?;
        let kind = match state_name {
            "open" => SessionKind::Open,
            "complete" => SessionKind::Complete,
            _ => return Ok(None),
        };
        let directory = payload
            .get("directory")
            .and_then(Value::as_str)
            .ok_or("missing directory")?;
        let directory = std::fs::canonicalize(directory).map_err(|err| err.to_string())?;
        if !crate::paths::is_within(&self.root, &directory) {
            return Err("manifest directory is outside the root".to_string());
        }
        let filename = payload
            .get("filename")
            .and_then(Value::as_str)
            .ok_or("missing filename")?;
        if filename.is_empty()
            || filename == "."
            || filename == ".."
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('\0')
        {
            return Err("manifest filename is not a basename".to_string());
        }
        let size = payload
            .get("size")
            .and_then(Value::as_u64)
            .ok_or("missing size")?;
        let updated_at = payload
            .get("updated_at")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let staged_path = directory.join(staging_name(filename, id));
        if now - updated_at > self.ttl {
            let _ = std::fs::remove_file(&staged_path);
            let _ = std::fs::remove_file(manifest_path);
            return Ok(None);
        }
        if kind == SessionKind::Open && !staged_path.is_file() {
            let _ = std::fs::remove_file(manifest_path);
            return Ok(None);
        }
        Ok(Some(UploadSession {
            id: id.to_string(),
            user: payload
                .get("user")
                .and_then(Value::as_str)
                .map(str::to_string),
            size,
            directory,
            filename: filename.to_string(),
            upload_key: payload
                .get("upload_key")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            fingerprint: payload.get("fingerprint").cloned().unwrap_or(Value::Null),
            staged_path,
            manifest_path: manifest_path.to_path_buf(),
            state: Mutex::new(SessionState {
                kind,
                ranges: RangeSet::from_json(payload.get("ranges").unwrap_or(&Value::Null)),
                created_at: payload
                    .get("created_at")
                    .and_then(Value::as_f64)
                    .unwrap_or(updated_at),
                updated_at,
                closing: false,
            }),
            file: Mutex::new(None),
            chunk_lock: AsyncMutex::new(()),
        }))
    }
}

pub fn staging_name(filename: &str, session_id: &str) -> String {
    format!(".{filename}.upload-part-{session_id}")
}

pub fn valid_session_id(id: &str) -> bool {
    id.len() == SESSION_ID_LEN && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn valid_upload_key(key: &str) -> bool {
    (8..=128).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

pub fn session_id_for(
    user: &str,
    upload_key: &str,
    filename: &str,
    size: u64,
    dir: &str,
    fingerprint: &Value,
) -> String {
    let fingerprint = match fingerprint {
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({}),
    };
    let material = json!({
        "user": user,
        "key": upload_key,
        "filename": filename,
        "size": size.to_string(),
        "dir": dir,
        "fingerprint": fingerprint,
    });
    let text = escape_non_ascii_json(&serde_json::to_string(&material).unwrap_or_default());
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(&digest[..16])
}

fn escape_non_ascii_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut units = [0u16; 2];
            for unit in ch.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn upload_io_error(err: std::io::Error) -> AppError {
    AppError::from_io(&err, "Upload failed")
}

fn manifest_io_error(err: std::io::Error) -> AppError {
    AppError::from_io(&err, "Could not save the upload session")
}

fn manifest_json_error(err: serde_json::Error) -> AppError {
    AppError::message(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        &err.to_string(),
    )
}

fn write_manifest_json(writer: &mut dyn Write, payload: &Value) -> AppResult<()> {
    serde_json::to_writer(&mut *writer, payload).map_err(manifest_json_error)?;
    writer.write_all(b"\n").map_err(manifest_io_error)?;
    Ok(())
}

fn atomic_json(path: &Path, payload: &Value) -> AppResult<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(manifest_io_error)?;
    write_manifest_json(&mut temp, payload)?;
    temp.as_file_mut().sync_all().map_err(manifest_io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = temp
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    temp.persist(path)
        .map_err(|err| AppError::from_io(&err.error, "Could not save the upload session"))?;
    Ok(())
}

/// Open or create the staging file. The descriptor is offset-addressed with
/// pwrite, so parallel windows never share a cursor.
pub fn staging_file(session: &UploadSession) -> AppResult<Arc<std::fs::File>> {
    if let Some(file) = session.file.lock().as_ref() {
        return Ok(file.clone());
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(&session.staged_path)
        .map_err(upload_io_error)?;
    let file = Arc::new(file);
    *session.file.lock() = Some(file.clone());
    Ok(file)
}

fn write_all_with(
    mut data: &[u8],
    mut offset: u64,
    write: &mut dyn FnMut(&[u8], u64) -> std::io::Result<usize>,
) -> std::io::Result<()> {
    while !data.is_empty() {
        let written = write(data, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "short write",
            ));
        }
        offset += written as u64;
        data = &data[written..];
    }
    Ok(())
}

#[cfg(unix)]
fn write_at(file: &std::fs::File, data: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(data, offset)
}

#[cfg(windows)]
fn write_at(file: &std::fs::File, data: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(data, offset)
}

#[cfg(not(any(unix, windows)))]
fn write_at(_file: &std::fs::File, _data: &[u8], _offset: u64) -> std::io::Result<usize> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(unix)]
fn read_at_file(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(windows)]
fn read_at_file(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}

#[cfg(not(any(unix, windows)))]
fn read_at_file(_file: &std::fs::File, _buffer: &mut [u8], _offset: u64) -> std::io::Result<usize> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

pub fn write_all_at(file: &std::fs::File, data: &[u8], offset: u64) -> std::io::Result<()> {
    write_all_with(data, offset, &mut |data, offset| {
        write_at(file, data, offset)
    })
}

pub fn read_at(
    file: &std::fs::File,
    mut buffer: &mut [u8],
    mut offset: u64,
) -> std::io::Result<()> {
    while !buffer.is_empty() {
        let read = read_at_file(file, buffer, offset)?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "short read",
            ));
        }
        offset += read as u64;
        buffer = &mut buffer[read..];
    }
    Ok(())
}

/// Publish verified staged bytes. Existing destination mode is preserved; a
/// new file gets the same mode a plain open would have produced.
pub fn publish(session: &UploadSession, default_mode: u32) -> AppResult<()> {
    let file = staging_file(session)?;
    file.sync_all().map_err(upload_io_error)?;
    let destination = session.directory.join(&session.filename);
    let mode = std::fs::metadata(&destination)
        .map(|metadata| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o7777
            }
            #[cfg(not(unix))]
            {
                let _ = metadata;
                default_mode
            }
        })
        .unwrap_or(default_mode);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ =
            std::fs::set_permissions(&session.staged_path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = mode;
    drop(file);
    session.file.lock().take();
    std::fs::rename(&session.staged_path, &destination).map_err(upload_io_error)?;
    let parent = destination.parent().unwrap_or(&session.directory);
    crate::fsutil::fsync_dir(parent);
    Ok(())
}

pub fn verify_staged_length(session: &UploadSession) -> AppResult<()> {
    if session.size == 0 {
        return Ok(());
    }
    let length = std::fs::metadata(&session.staged_path)
        .map_err(|_| {
            AppError::coded(
                axum::http::StatusCode::CONFLICT,
                "STAGED_FILE_TRUNCATED",
                "Staged upload is missing",
            )
        })?
        .len();
    if length < session.size {
        return Err(AppError::coded(
            axum::http::StatusCode::CONFLICT,
            "STAGED_FILE_TRUNCATED",
            "Staged upload is shorter than its committed ranges",
        ));
    }
    Ok(())
}

/// Verify that already-credited bytes match a retried overlapping window.
pub fn verify_overlap(
    session: &UploadSession,
    start: u64,
    end: u64,
    new_bytes_path: &Path,
) -> AppResult<()> {
    let staged = staging_file(session)?;
    let mut new_file = std::fs::File::open(new_bytes_path).map_err(upload_io_error)?;
    let mut written = 0_u64;
    let mut expected = vec![0_u8; 1024 * 1024];
    let mut current = vec![0_u8; 1024 * 1024];
    while start + written < end {
        let length = (end - start - written).min(expected.len() as u64) as usize;
        new_file
            .read_exact(&mut expected[..length])
            .map_err(upload_io_error)?;
        read_at(&staged, &mut current[..length], start + written).map_err(upload_io_error)?;
        if current[..length] != expected[..length] {
            return Err(AppError::coded(
                axum::http::StatusCode::CONFLICT,
                "RANGE_CONFLICT",
                "A retried range does not match bytes already committed",
            ));
        }
        written += length as u64;
    }
    Ok(())
}

pub fn copy_range_to_staging(
    session: &UploadSession,
    source: &Path,
    start: u64,
    end: u64,
) -> AppResult<()> {
    let staged = staging_file(session)?;
    let mut file = std::fs::File::open(source).map_err(upload_io_error)?;
    let mut offset = start;
    let mut buffer = vec![0_u8; 1024 * 1024];
    while offset < end {
        let length = (end - offset).min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..length])
            .map_err(upload_io_error)?;
        write_all_at(&staged, &buffer[..length], offset).map_err(upload_io_error)?;
        offset += length as u64;
    }
    Ok(())
}

/// Create a private temp file for a chunk whose range overlaps credited bytes.
pub fn chunk_temp_file(settings: &Settings) -> AppResult<tempfile::NamedTempFile> {
    tempfile::NamedTempFile::new_in(&settings.tmp_dir).map_err(upload_io_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge_and_report_missing() {
        let mut ranges = RangeSet::default();
        ranges.add(4, 8);
        ranges.add(0, 2);
        ranges.add(2, 4);
        assert_eq!(ranges.received(), 8);
        assert_eq!(ranges.missing(12), vec![(8, 12)]);
        assert!(ranges.covers(8));
        assert!(!ranges.covers(12));
    }

    #[test]
    fn range_overlap_detects_partial() {
        let mut ranges = RangeSet::default();
        ranges.add(0, 4);
        assert!(ranges.overlaps(2, 6));
        assert!(!ranges.overlaps(4, 6));
    }

    #[test]
    fn range_parsing_covers_every_json_shape() {
        assert_eq!(
            RangeSet::from_json(&json!({"not": "an array"})).received(),
            0
        );

        let parsed = RangeSet::from_json(&json!([
            "not a pair",
            [1],
            [1, 2, 3],
            ["x", 5],
            [0, "x"],
            [5, 5],
            [0, 4],
            [4, 9],
            [20, 22],
        ]));
        assert_eq!(parsed.to_json(), json!([[0, 9], [20, 22]]));
        assert_eq!(parsed.received(), 11);
        assert_eq!(parsed.missing(25), vec![(9, 20), (22, 25)]);
        assert!(parsed.covers(9));
        assert!(!parsed.covers(10));
        assert!(parsed.overlaps(8, 10));
        assert!(parsed.overlaps(21, 30));
        assert!(!parsed.overlaps(10, 20));
        assert!(!parsed.overlaps(8, 0));
    }

    #[test]
    fn range_edges_report_empty_and_spans_past_the_size() {
        let mut ranges = RangeSet::default();
        assert!(ranges.covers(0));
        assert_eq!(ranges.missing(0), Vec::new());
        assert!(!ranges.covers(5));
        assert_eq!(ranges.missing(5), vec![(0, 5)]);
        assert_eq!(ranges.to_json(), json!([]));
        ranges.add(0, 0);
        assert_eq!(ranges.received(), 0);
        ranges.add(5, 10);
        assert_eq!(ranges.missing(12), vec![(0, 5), (10, 12)]);
        assert!(!ranges.covers(10));
        assert!(ranges.overlaps(9, 11));
        assert!(!ranges.overlaps(10, 11));
        assert!(!ranges.overlaps(4, 5));

        let mut spanning = RangeSet::default();
        spanning.add(0, 20);
        spanning.add(30, 40);
        assert_eq!(spanning.missing(10), Vec::new());
        assert!(spanning.covers(10));
        assert!(!spanning.covers(21));
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        (dir, settings)
    }

    fn target(settings: &Settings, id: &str) -> UploadTarget {
        UploadTarget {
            session_id: id.to_string(),
            directory: settings.root_dir.join("sub"),
            filename: "file.txt".to_string(),
            size: 5,
            upload_key: "key-12345678".to_string(),
            fingerprint: Value::Null,
        }
    }

    #[test]
    fn session_id_and_keys_are_validated() {
        assert!(valid_session_id(&"a".repeat(32)));
        assert!(!valid_session_id("short"));
        assert!(!valid_session_id(&"g".repeat(32)));
        assert!(valid_upload_key("key-12345678"));
        assert!(!valid_upload_key("short"));
        assert!(!valid_upload_key("bad key 12345"));
        let first = session_id_for("alice", "key-12345678", "a.txt", 3, "/", &Value::Null);
        let second = session_id_for("alice", "key-12345678", "a.txt", 3, "/", &Value::Null);
        let other = session_id_for("bob", "key-12345678", "a.txt", 3, "/", &Value::Null);
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert_eq!(first.len(), 32);
        // Matches Python json.dumps(sort_keys=True, separators=(",", ":")) with
        // ensure_ascii=True and null/missing fingerprint normalized to {}.
        assert_eq!(
            session_id_for(
                "alice",
                "key-12345678",
                "café😀.txt",
                3,
                "/résumé",
                &Value::Null
            ),
            "ca88de271e875727b7795d52110f27a5"
        );
        assert_eq!(
            session_id_for(
                "alice",
                "key-12345678",
                "café😀.txt",
                3,
                "/résumé",
                &json!({})
            ),
            "ca88de271e875727b7795d52110f27a5"
        );
    }

    #[tokio::test]
    async fn register_persist_reload_and_sweep() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &"a".repeat(32)), "alice")
            .await
            .unwrap();
        assert_eq!(session.state_name(), "open");
        assert_eq!(store.user_open_count("alice"), 1);
        assert!(store.payload(&session, None)["upload_id"].is_string());
        let file = staging_file(&session).unwrap();
        write_all_at(&file, b"hello", 0).unwrap();
        session.state.lock().ranges.add(0, 5);
        session.touch();
        store.persist(&session).unwrap();
        drop(store);

        let reloaded = UploadStore::new(&settings);
        let loaded = reloaded.get(&session.id).unwrap();
        assert_eq!(loaded.state.lock().ranges.received(), 5);
        loaded.state.lock().updated_at = 0.0;
        assert_eq!(reloaded.sweep().await, 1);
        assert!(reloaded.get(&session.id).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_moves_and_preserves_mode() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &"b".repeat(32)), "alice")
            .await
            .unwrap();
        let file = staging_file(&session).unwrap();
        write_all_at(&file, b"hello", 0).unwrap();
        file.sync_all().unwrap();
        drop(file);
        publish(&session, 0o640).unwrap();
        let destination = session.directory.join("file.txt");
        assert_eq!(std::fs::read(&destination).unwrap(), b"hello");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&destination)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }
    }

    #[test]
    fn corrupt_manifest_is_discarded_on_load() {
        let (_dir, settings) = settings();
        std::fs::write(
            settings
                .upload_state_dir()
                .join(format!("{}.json", "c".repeat(32))),
            b"{broken",
        )
        .unwrap();
        let store = UploadStore::new(&settings);
        assert!(store.get(&"c".repeat(32)).is_none());
        assert!(
            !settings
                .upload_state_dir()
                .join(format!("{}.json", "c".repeat(32)))
                .exists()
        );
    }

    #[test]
    fn range_edges_cover_empty_and_gaps() {
        let mut ranges = RangeSet::default();
        assert!(ranges.covers(0));
        assert!(ranges.missing(0).is_empty());
        ranges.add(0, 0);
        assert_eq!(ranges.received(), 0);
        ranges.add(5, 10);
        assert_eq!(ranges.missing(12), vec![(0, 5), (10, 12)]);
        assert!(ranges.overlaps(9, 11));
        assert!(!ranges.overlaps(10, 11));
    }

    #[test]
    fn atomic_json_creates_a_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.json");
        atomic_json(&path, &json!({"ok": true})).unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["ok"], true);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use axum::http::StatusCode;
    use std::io::ErrorKind;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Once;

    fn init_tracing() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_test_writer()
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
        });
    }

    fn settings() -> (tempfile::TempDir, Settings) {
        init_tracing();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        (dir, settings)
    }

    fn session_id(number: usize) -> String {
        format!("{number:032x}")
    }

    fn target_with(settings: &Settings, id: &str, size: u64) -> UploadTarget {
        UploadTarget {
            session_id: id.to_string(),
            directory: settings.root_dir.join("sub"),
            filename: "file.txt".to_string(),
            size,
            upload_key: "key-12345678".to_string(),
            fingerprint: Value::Null,
        }
    }

    fn target(settings: &Settings, id: &str) -> UploadTarget {
        target_with(settings, id, 5)
    }

    fn base_manifest(settings: &Settings) -> Value {
        json!({
            "version": 2,
            "upload_key": "key-12345678",
            "user": "alice",
            "directory": settings.root_dir.join("sub").to_string_lossy(),
            "filename": "file.txt",
            "size": 5,
            "state": "open",
            "updated_at": unix_now(),
        })
    }

    fn manifest_variant(settings: &Settings, edit: impl FnOnce(&mut Map<String, Value>)) -> Value {
        let mut payload = base_manifest(settings);
        edit(payload.as_object_mut().unwrap());
        payload
    }

    fn write_manifest(settings: &Settings, id: &str, payload: &Value) -> PathBuf {
        let path = settings.upload_state_dir().join(format!("{id}.json"));
        std::fs::write(&path, serde_json::to_vec(payload).unwrap()).unwrap();
        path
    }

    #[test]
    fn range_set_api_edges() {
        assert_eq!(
            RangeSet::from_json(&json!({"not": "an array"})).received(),
            0
        );
        let parsed = RangeSet::from_json(&json!([
            "not a pair",
            [1],
            [1, 2, 3],
            ["x", 5],
            [0, "x"],
            [5, 5],
            [0, 4],
            [4, 9],
            [20, 22],
        ]));
        assert_eq!(parsed.to_json(), json!([[0, 9], [20, 22]]));
        assert_eq!(parsed.received(), 11);
        assert_eq!(parsed.missing(25), vec![(9, 20), (22, 25)]);
        assert!(parsed.covers(9));
        assert!(!parsed.covers(10));
        assert!(parsed.overlaps(8, 10));
        assert!(parsed.overlaps(21, 30));
        assert!(!parsed.overlaps(10, 20));
        assert!(!parsed.overlaps(8, 0));

        let mut merged = RangeSet::default();
        merged.add(0, 4);
        merged.add(2, 6);
        merged.add(10, 12);
        merged.add(5, 5);
        assert_eq!(merged.to_json(), json!([[0, 6], [10, 12]]));
        assert_eq!(merged.received(), 8);
        assert_eq!(merged.missing(12), vec![(6, 10)]);

        let empty = RangeSet::default();
        assert!(empty.covers(0));
        assert_eq!(empty.missing(0), Vec::new());
        assert!(!empty.covers(5));
        assert_eq!(empty.missing(5), vec![(0, 5)]);
        assert_eq!(empty.to_json(), json!([]));

        let mut spanning = RangeSet::default();
        spanning.add(0, 20);
        spanning.add(30, 40);
        assert_eq!(spanning.missing(10), Vec::new());
        assert!(spanning.covers(10));
        assert!(!spanning.covers(21));

        let mut shifted = RangeSet::default();
        shifted.add(5, 10);
        assert!(!shifted.covers(10));
        assert_eq!(shifted.missing(10), vec![(0, 5)]);
    }

    #[test]
    fn validation_and_session_ids_cover_boundaries() {
        assert!(valid_session_id(&"A".repeat(32)));
        assert!(!valid_session_id(""));
        assert!(!valid_session_id(&"a".repeat(31)));
        assert!(!valid_session_id(&"a".repeat(33)));
        assert!(!valid_session_id(&"g".repeat(32)));

        assert!(valid_upload_key("abcdefgh"));
        assert!(valid_upload_key("a.b_c:d-"));
        assert!(valid_upload_key(&"a".repeat(128)));
        assert!(!valid_upload_key(&"a".repeat(7)));
        assert!(!valid_upload_key(&"a".repeat(129)));
        assert!(!valid_upload_key("bad key 12345"));

        let first = session_id_for("alice", "key-12345678", "a.txt", 3, "/", &Value::Null);
        let second = session_id_for("alice", "key-12345678", "a.txt", 3, "/", &Value::Null);
        let other = session_id_for("bob", "key-12345678", "a.txt", 3, "/", &Value::Null);
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert_eq!(first.len(), 32);
        assert!(unix_now() > 0.0);
    }

    #[tokio::test]
    async fn store_surface_and_payload_modes() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        assert_eq!(store.root(), settings.root_dir.as_path());
        assert_eq!(store.state_dir(), settings.upload_state_dir().as_path());
        assert_eq!(store.max_payload(false), settings.max_chunk_bytes);
        assert_eq!(
            store.max_payload(true),
            settings.max_chunk_bytes + MULTIPART_OVERHEAD
        );
        assert_eq!(staging_name("a", "b"), ".a.upload-part-b");

        let id = session_id(1);
        let orphan = settings
            .root_dir
            .join("sub")
            .join(staging_name("file.txt", &id));
        std::fs::write(&orphan, b"orphan").unwrap();
        let session = store
            .register(target(&settings, &id), "alice")
            .await
            .unwrap();
        assert!(!orphan.exists());

        let open = store.payload(&session, None);
        assert_eq!(open["upload_id"], json!(id));
        assert_eq!(open["state"], json!("open"));
        assert_eq!(open["size"], json!(5));
        assert_eq!(open["received"], json!(0));
        assert_eq!(open["ranges"], json!([]));
        assert_eq!(
            open["chunk_policy"]["initial_bytes"],
            json!(settings.initial_chunk_bytes())
        );
        assert_eq!(
            open["chunk_policy"]["max_bytes"],
            json!(settings.max_chunk_bytes)
        );
        assert_eq!(
            open["chunk_policy"]["max_concurrency"],
            json!(settings.upload_concurrency)
        );
        assert_eq!(
            open["transport_order"],
            json!(["binary_post", "multipart_post", "binary_put"])
        );
        assert_eq!(open["ack_timeout_ms"], json!(DEFAULT_ACK_TIMEOUT_MS));
        assert!(open.get("path").is_none());
        assert!(open.get("verified").is_none());

        let mut extras = Map::new();
        extras.insert("next_offset".to_string(), json!(5));
        extras.insert("state".to_string(), json!("override"));
        let merged = store.payload(&session, Some(extras));
        assert_eq!(merged["next_offset"], json!(5));
        assert_eq!(merged["state"], json!("override"));

        let manifest: Value =
            serde_json::from_slice(&std::fs::read(&session.manifest_path).unwrap()).unwrap();
        assert!(manifest["staged_path"].is_string());
        {
            let mut state = session.state.lock();
            state.kind = SessionKind::Complete;
            state.ranges.add(0, 5);
        }
        assert_eq!(session.state_name(), "complete");
        let complete = store.payload(&session, None);
        assert_eq!(complete["path"], json!("file.txt"));
        assert_eq!(complete["verified"], json!(true));
        store.persist(&session).unwrap();
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(&session.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["state"], json!("complete"));
        assert!(manifest["staged_path"].is_null());
    }

    #[tokio::test]
    async fn get_rejects_invalid_and_expired_ids() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let id = session_id(2);
        let session = store
            .register(target(&settings, &id), "alice")
            .await
            .unwrap();
        assert!(store.get("short").is_none());
        assert!(store.get(&id).is_some());
        assert!(unix_now() > 0.0);

        session.state.lock().updated_at = unix_now() - settings.session_ttl.as_secs_f64() - 1.0;
        assert!(store.get(&id).is_none());
        session.touch();
        assert!(store.get(&id).is_some());
    }

    #[tokio::test]
    async fn user_open_count_only_counts_matching_open_sessions() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        store
            .register(target(&settings, &session_id(3)), "alice")
            .await
            .unwrap();
        store
            .register(target(&settings, &session_id(4)), "bob")
            .await
            .unwrap();
        let complete = store
            .register(target(&settings, &session_id(5)), "alice")
            .await
            .unwrap();
        complete.state.lock().kind = SessionKind::Complete;
        assert_eq!(store.user_open_count("alice"), 1);
        assert_eq!(store.user_open_count("bob"), 1);
        assert_eq!(store.user_open_count("carol"), 0);
    }

    #[tokio::test]
    async fn drop_without_abort_keeps_staged_bytes_and_close_clears() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &session_id(6)), "alice")
            .await
            .unwrap();
        let staged = staging_file(&session).unwrap();
        write_all_at(&staged, b"bytes", 0).unwrap();
        drop(staged);
        let staged_path = session.staged_path.clone();
        let manifest_path = session.manifest_path.clone();
        store.drop_session(&session, false).await;
        assert!(!manifest_path.exists());
        assert!(staged_path.exists());
        assert!(store.get(&session.id).is_none());

        let second = store
            .register(target(&settings, &session_id(7)), "alice")
            .await
            .unwrap();
        let second_staged = staging_file(&second).unwrap();
        write_all_at(&second_staged, b"bytes", 0).unwrap();
        drop(second_staged);
        let second_staged_path = second.staged_path.clone();
        let second_manifest_path = second.manifest_path.clone();
        store.close().await;
        assert!(!second_staged_path.exists());
        assert!(!second_manifest_path.exists());
        assert!(store.get(&second.id).is_none());
    }

    #[tokio::test]
    async fn sweep_removes_only_expired_sessions() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let fresh = store
            .register(target(&settings, &session_id(8)), "alice")
            .await
            .unwrap();
        let stale = store
            .register(target(&settings, &session_id(9)), "alice")
            .await
            .unwrap();
        staging_file(&fresh).unwrap();
        staging_file(&stale).unwrap();
        stale.state.lock().updated_at = 0.0;
        assert_eq!(store.sweep().await, 1);
        assert!(store.get(&fresh.id).is_some());
        assert!(store.get(&stale.id).is_none());
        assert!(!stale.manifest_path.exists());
        assert!(!stale.staged_path.exists());
        assert!(fresh.staged_path.exists());
        assert_eq!(store.sweep().await, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn register_evicts_oldest_when_full() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let mut first = None;
        for index in 0..MAX_SESSIONS {
            let id = session_id(index);
            let session = store
                .register(target(&settings, &id), "alice")
                .await
                .unwrap();
            session.state.lock().updated_at = index as f64;
            if index == 0 {
                first = Some(session);
            }
        }
        let first = first.unwrap();
        let replacement = store
            .register(target(&settings, &session_id(MAX_SESSIONS)), "bob")
            .await
            .unwrap();
        assert_eq!(store.sessions.read().len(), MAX_SESSIONS);
        assert!(!store.sessions.read().contains_key(&first.id));
        assert!(store.sessions.read().contains_key(&replacement.id));
        assert_eq!(store.user_open_count("alice"), MAX_SESSIONS - 1);
        assert!(!first.manifest_path.exists());
        assert!(!first.staged_path.exists());
    }

    #[tokio::test]
    async fn register_fails_when_manifest_directory_is_gone() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let id = session_id(10);
        std::fs::remove_dir_all(settings.upload_state_dir()).unwrap();
        let error = store
            .register(target(&settings, &id), "alice")
            .await
            .err()
            .unwrap();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        assert!(store.get(&id).is_some());
    }

    #[test]
    fn load_skips_unknown_versions_and_states() {
        let (_dir, settings) = settings();
        let old_id = session_id(100);
        let old_path = write_manifest(&settings, &old_id, &json!({"version": 1}));
        let unknown_id = session_id(101);
        let unknown_path = write_manifest(
            &settings,
            &unknown_id,
            &json!({"version": 2, "state": "mystery"}),
        );
        let store = UploadStore::new(&settings);
        assert!(store.get(&old_id).is_none());
        assert!(store.get(&unknown_id).is_none());
        assert!(old_path.exists());
        assert!(unknown_path.exists());
    }

    #[test]
    fn load_complete_manifest_applies_defaults() {
        let (_dir, settings) = settings();
        // Keep the timestamp integral so JSON round-trips it exactly.
        let updated_at = (unix_now() - 10.0).floor();
        let id = session_id(102);
        let path = write_manifest(
            &settings,
            &id,
            &json!({
                "version": 2,
                "directory": settings.root_dir.join("sub").to_string_lossy(),
                "filename": "done.txt",
                "size": 7,
                "state": "complete",
                "updated_at": updated_at,
            }),
        );
        let store = UploadStore::new(&settings);
        let loaded = store.get(&id).unwrap();
        assert_eq!(loaded.state_name(), "complete");
        assert!(loaded.user.is_none());
        assert_eq!(loaded.upload_key, "");
        assert_eq!(loaded.fingerprint, Value::Null);
        {
            let state = loaded.state.lock();
            assert_eq!(state.created_at, updated_at);
            assert_eq!(state.updated_at, updated_at);
            assert_eq!(state.ranges.received(), 0);
        }
        let payload = store.payload(&loaded, None);
        assert_eq!(payload["path"], json!("done.txt"));
        assert_eq!(payload["verified"], json!(true));
        assert!(path.exists());
    }

    #[test]
    fn load_expires_stale_and_missing_timestamp_manifests() {
        let (_dir, settings) = settings();
        let directory = settings.root_dir.join("sub");
        let expired_id = session_id(103);
        let mut expired = base_manifest(&settings);
        expired["updated_at"] = json!(unix_now() - settings.session_ttl.as_secs_f64() - 60.0);
        let expired_staged = directory.join(staging_name("file.txt", &expired_id));
        std::fs::write(&expired_staged, b"x").unwrap();
        let expired_path = write_manifest(&settings, &expired_id, &expired);

        let missing_id = session_id(104);
        let mut missing = base_manifest(&settings);
        missing.as_object_mut().unwrap().remove("updated_at");
        let missing_staged = directory.join(staging_name("file.txt", &missing_id));
        std::fs::write(&missing_staged, b"x").unwrap();
        let missing_path = write_manifest(&settings, &missing_id, &missing);

        let store = UploadStore::new(&settings);
        assert!(store.get(&expired_id).is_none());
        assert!(store.get(&missing_id).is_none());
        assert!(!expired_path.exists());
        assert!(!missing_path.exists());
        assert!(!expired_staged.exists());
        assert!(!missing_staged.exists());
    }

    #[test]
    fn load_restores_open_manifest_with_ranges_and_metadata() {
        let (_dir, settings) = settings();
        let id = session_id(106);
        let directory = settings.root_dir.join("sub");
        let staged = directory.join(staging_name("file.txt", &id));
        std::fs::write(&staged, b"hello").unwrap();
        let mut payload = base_manifest(&settings);
        payload["user"] = json!("bob");
        payload["upload_key"] = json!("key-abcdefgh");
        payload["fingerprint"] = json!({"etag": "abc"});
        payload["ranges"] = json!([[0, 5], [2, 3]]);
        let path = write_manifest(&settings, &id, &payload);
        let store = UploadStore::new(&settings);
        let loaded = store.get(&id).unwrap();
        assert_eq!(loaded.state_name(), "open");
        assert_eq!(loaded.user.as_deref(), Some("bob"));
        assert_eq!(loaded.upload_key, "key-abcdefgh");
        assert_eq!(loaded.fingerprint, json!({"etag": "abc"}));
        assert_eq!(loaded.state.lock().ranges.received(), 5);
        assert_eq!(loaded.staged_path, staged);
        assert!(path.exists());
    }

    #[test]
    fn load_drops_open_manifest_without_staging_file() {
        let (_dir, settings) = settings();
        let id = session_id(105);
        let path = write_manifest(&settings, &id, &base_manifest(&settings));
        let store = UploadStore::new(&settings);
        assert!(store.get(&id).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn load_discards_damaged_manifests() {
        let (dir, settings) = settings();
        let mut cases = Vec::new();
        cases.push((
            session_id(110),
            manifest_variant(&settings, |map| {
                map.remove("state");
            }),
        ));
        cases.push((
            session_id(111),
            manifest_variant(&settings, |map| {
                map.remove("directory");
            }),
        ));
        cases.push((
            session_id(112),
            manifest_variant(&settings, |map| {
                map.insert(
                    "directory".to_string(),
                    json!(settings.root_dir.join("missing").to_string_lossy()),
                );
            }),
        ));
        cases.push((
            session_id(113),
            manifest_variant(&settings, |map| {
                map.insert("directory".to_string(), json!(dir.path().to_string_lossy()));
            }),
        ));
        cases.push((
            session_id(114),
            manifest_variant(&settings, |map| {
                map.remove("filename");
            }),
        ));
        for (number, filename) in [
            (115, ""),
            (116, "."),
            (117, ".."),
            (118, "a/b"),
            (119, "a\\b"),
            (120, "bad\0name"),
        ] {
            cases.push((
                session_id(number),
                manifest_variant(&settings, |map| {
                    map.insert("filename".to_string(), json!(filename));
                }),
            ));
        }
        cases.push((
            session_id(121),
            manifest_variant(&settings, |map| {
                map.remove("size");
            }),
        ));

        let paths: Vec<(String, PathBuf)> = cases
            .iter()
            .map(|(id, payload)| (id.clone(), write_manifest(&settings, id, payload)))
            .collect();
        let store = UploadStore::new(&settings);
        for (id, path) in paths {
            assert!(store.get(&id).is_none(), "session {id} should be dropped");
            assert!(!path.exists(), "manifest {id} should be removed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn load_skips_non_json_and_invalid_names() {
        let (_dir, settings) = settings();
        let state_dir = settings.upload_state_dir();
        let notes = state_dir.join("notes.txt");
        std::fs::write(&notes, b"keep").unwrap();
        let no_extension = state_dir.join("notes");
        std::fs::write(&no_extension, b"keep").unwrap();
        let short = state_dir.join("short.json");
        std::fs::write(&short, b"{}").unwrap();
        let corrupt = state_dir.join(format!("{}.json", session_id(130)));
        std::fs::write(&corrupt, b"{broken").unwrap();

        let store = UploadStore::new(&settings);
        assert!(notes.exists());
        assert!(no_extension.exists());
        assert!(!short.exists());
        assert!(!corrupt.exists());
        assert!(store.get(&session_id(130)).is_none());
    }

    #[test]
    fn load_ignores_unreadable_state_directory() {
        let (_dir, store_settings) = settings();
        std::fs::remove_dir_all(store_settings.upload_state_dir()).unwrap();
        let missing = UploadStore::new(&store_settings);
        assert!(missing.get(&session_id(131)).is_none());

        let (_file_dir, file_settings) = settings();
        let state_dir = file_settings.upload_state_dir();
        std::fs::remove_dir_all(&state_dir).unwrap();
        std::fs::write(&state_dir, b"not a directory").unwrap();
        let file_store = UploadStore::new(&file_settings);
        assert!(file_store.get(&session_id(132)).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_json_writes_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.json");
        atomic_json(&path, &json!({"ok": true})).unwrap();
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn atomic_json_reports_missing_parents_and_persist_failures() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing").join("x.json");
        let error = atomic_json(&missing, &json!({})).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let folder = dir.path().join("folder.json");
        std::fs::create_dir(&folder).unwrap();
        assert!(atomic_json(&folder, &json!({})).is_err());
        assert!(folder.is_dir());

        assert!(Path::new("").parent().is_none());
        assert!(atomic_json(Path::new(""), &json!({})).is_err());
    }

    struct FailingWriter {
        written: usize,
        limit: usize,
    }

    impl Write for FailingWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.written >= self.limit {
                return Err(std::io::Error::other("simulated write failure"));
            }
            let allowed = (self.limit - self.written).min(data.len());
            self.written += allowed;
            Ok(allowed)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_manifest_json_reports_json_and_newline_errors() {
        let payload = json!({"ok": true});
        let mut rejected = FailingWriter {
            written: 0,
            limit: 0,
        };
        let error = write_manifest_json(&mut rejected, &payload).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        rejected.flush().unwrap();

        let serialized = serde_json::to_vec(&payload).unwrap();
        let mut no_newline = FailingWriter {
            written: 0,
            limit: serialized.len(),
        };
        let error = write_manifest_json(&mut no_newline, &payload).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(no_newline.written, serialized.len());

        let mut output = Vec::new();
        write_manifest_json(&mut output, &payload).unwrap();
        assert_eq!(output, [serialized.as_slice(), b"\n"].concat());
    }

    #[test]
    fn write_all_with_handles_partial_zero_and_failed_writes() {
        let mut calls = Vec::new();
        write_all_with(b"abcdef", 7, &mut |data, offset| {
            let take = data.len().min(2);
            calls.push((offset, take));
            Ok(take)
        })
        .unwrap();
        assert_eq!(calls, vec![(7, 2), (9, 2), (11, 2)]);

        let error = write_all_with(b"x", 0, &mut |_, _| Ok(0)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WriteZero);
        let error = write_all_with(b"x", 0, &mut |_, _| {
            Err(std::io::Error::new(ErrorKind::PermissionDenied, "denied"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn read_at_handles_short_and_empty_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bytes");
        std::fs::write(&path, b"hello").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let mut buffer = [0_u8; 3];
        read_at(&file, &mut buffer, 2).unwrap();
        assert_eq!(&buffer, b"llo");

        let mut too_long = [0_u8; 8];
        let error = read_at(&file, &mut too_long, 0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        let mut empty = [];
        read_at(&file, &mut empty, 0).unwrap();
        let mut missing = [0_u8; 1];
        let error = read_at(&file, &mut missing, 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);

        let directory = std::fs::File::open(dir.path()).unwrap();
        assert!(read_at(&directory, &mut missing, 0).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn staging_file_is_cached_private_and_rejects_symlinks() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &session_id(50)), "alice")
            .await
            .unwrap();
        let first = staging_file(&session).unwrap();
        let second = staging_file(&session).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&session.staged_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let missing = store
            .register(target(&settings, &session_id(51)), "alice")
            .await
            .unwrap();
        std::fs::remove_dir_all(settings.root_dir.join("sub")).unwrap();
        let error = staging_file(&missing).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        std::fs::create_dir(settings.root_dir.join("sub")).unwrap();
        let linked = store
            .register(target(&settings, &session_id(52)), "alice")
            .await
            .unwrap();
        let outside = settings.root_dir.join("outside.txt");
        std::fs::write(&outside, b"outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &linked.staged_path).unwrap();
        #[cfg(unix)]
        {
            let error = staging_file(&linked).unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn verify_staged_length_checks_missing_short_and_empty() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &session_id(60)), "alice")
            .await
            .unwrap();
        let error = verify_staged_length(&session).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.detail["code"], json!("STAGED_FILE_TRUNCATED"));

        let file = staging_file(&session).unwrap();
        write_all_at(&file, b"hel", 0).unwrap();
        let error = verify_staged_length(&session).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        write_all_at(&file, b"lo", 3).unwrap();
        verify_staged_length(&session).unwrap();
        file.set_len(10).unwrap();
        verify_staged_length(&session).unwrap();

        let empty = store
            .register(target_with(&settings, &session_id(61), 0), "alice")
            .await
            .unwrap();
        verify_staged_length(&empty).unwrap();
    }

    #[tokio::test]
    async fn verify_overlap_accepts_match_and_rejects_conflicts() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let start = 11_u64;
        let length = 1024 * 1024 + 37;
        let session = store
            .register(
                target_with(&settings, &session_id(70), start + length as u64),
                "alice",
            )
            .await
            .unwrap();
        let data: Vec<u8> = (0..length).map(|index| (index % 251) as u8).collect();
        let staged = staging_file(&session).unwrap();
        write_all_at(&staged, &data, start).unwrap();
        let source = settings.tmp_dir.join("overlap-source.bin");
        std::fs::write(&source, &data).unwrap();
        verify_overlap(&session, start, start + length as u64, &source).unwrap();

        let mut conflict = data.clone();
        let middle = conflict.len() / 2;
        conflict[middle] ^= 0xff;
        std::fs::write(&source, &conflict).unwrap();
        let error = verify_overlap(&session, start, start + length as u64, &source).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.detail["code"], json!("RANGE_CONFLICT"));

        verify_overlap(&session, start, start, &source).unwrap();
        let missing = settings.tmp_dir.join("no-such-overlap.bin");
        let error = verify_overlap(&session, start, start + 10, &missing).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        std::fs::write(&source, b"short").unwrap();
        let error = verify_overlap(&session, start, start + 10, &source).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        let short = store
            .register(target_with(&settings, &session_id(71), 10), "alice")
            .await
            .unwrap();
        let short_file = staging_file(&short).unwrap();
        write_all_at(&short_file, b"tiny", 0).unwrap();
        std::fs::write(&source, b"0123456789").unwrap();
        let error = verify_overlap(&short, 0, 10, &source).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        let broken = store
            .register(target_with(&settings, &session_id(72), 10), "alice")
            .await
            .unwrap();
        std::fs::remove_dir_all(settings.root_dir.join("sub")).unwrap();
        let error = verify_overlap(&broken, 0, 1, &source).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_range_copies_multiple_blocks_and_reports_errors() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let start = 5_u64;
        let length = 1024 * 1024 + 37;
        let session = store
            .register(
                target_with(&settings, &session_id(80), start + length as u64),
                "alice",
            )
            .await
            .unwrap();
        let data: Vec<u8> = (0..length).map(|index| (index % 251) as u8).collect();
        let source = settings.tmp_dir.join("copy-source.bin");
        std::fs::write(&source, &data).unwrap();
        copy_range_to_staging(&session, &source, start, start + length as u64).unwrap();
        let staged = staging_file(&session).unwrap();
        let mut copied = vec![0_u8; length];
        read_at(&staged, &mut copied, start).unwrap();
        assert_eq!(copied, data);

        let missing = settings.tmp_dir.join("no-such-copy.bin");
        let error = copy_range_to_staging(&session, &missing, 0, 10).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        std::fs::write(&source, b"abc").unwrap();
        let error = copy_range_to_staging(&session, &source, 0, 5).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        copy_range_to_staging(&session, &source, 0, 0).unwrap();

        let read_only = store
            .register(target_with(&settings, &session_id(81), 10), "alice")
            .await
            .unwrap();
        staging_file(&read_only).unwrap();
        let handle = std::fs::File::open(&read_only.staged_path).unwrap();
        *read_only.file.lock() = Some(Arc::new(handle));
        let error = copy_range_to_staging(&read_only, &source, 0, 3).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn chunk_temp_file_uses_configured_temp_dir() {
        let (_dir, store_settings) = settings();
        let temp = chunk_temp_file(&store_settings).unwrap();
        assert!(temp.path().starts_with(&store_settings.tmp_dir));

        let (_broken_dir, mut broken) = settings();
        broken.tmp_dir = broken.root_dir.join("missing-tmp");
        let error = chunk_temp_file(&broken).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn publish_preserves_existing_mode_and_reports_rename_failure() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &session_id(40)), "alice")
            .await
            .unwrap();
        let destination = session.directory.join("file.txt");
        std::fs::write(&destination, b"old").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600)).unwrap();
        let file = staging_file(&session).unwrap();
        write_all_at(&file, b"hello", 0).unwrap();
        file.sync_all().unwrap();
        drop(file);
        publish(&session, 0o644).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"hello");
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        std::fs::remove_file(&destination).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let blocked = store
            .register(target(&settings, &session_id(41)), "alice")
            .await
            .unwrap();
        let file = staging_file(&blocked).unwrap();
        write_all_at(&file, b"hello", 0).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let error = publish(&blocked, 0o644).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn publish_reports_missing_staging_file() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let session = store
            .register(target(&settings, &session_id(42)), "alice")
            .await
            .unwrap();
        std::fs::remove_dir_all(settings.root_dir.join("sub")).unwrap();
        let error = publish(&session, 0o644).unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_staging_writes_do_not_share_a_cursor() {
        let (_dir, settings) = settings();
        let store = UploadStore::new(&settings);
        let block = 4096_u64;
        let session = store
            .register(target_with(&settings, &session_id(300), block * 8), "alice")
            .await
            .unwrap();
        let mut handles = Vec::new();
        for index in 0..8_u8 {
            let session = session.clone();
            handles.push(tokio::task::spawn_blocking(move || {
                let file = staging_file(&session).unwrap();
                let data = vec![index; block as usize];
                write_all_at(&file, &data, u64::from(index) * block).unwrap();
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }
        let file = staging_file(&session).unwrap();
        for index in 0..8_u8 {
            let mut buffer = vec![0_u8; block as usize];
            read_at(&file, &mut buffer, u64::from(index) * block).unwrap();
            assert!(buffer.iter().all(|byte| *byte == index));
        }
    }
}
