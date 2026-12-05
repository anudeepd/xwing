//! Durable resumable upload sessions. Bytes are only credited after their
//! SHA-256 is verified, and overlap retries are checked against staging bytes.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{FileExt, OpenOptionsExt};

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
                let Some(oldest) = sessions
                    .values()
                    .min_by(|left, right| {
                        left.state
                            .lock()
                            .updated_at
                            .total_cmp(&right.state.lock().updated_at)
                    })
                    .cloned()
                else {
                    break;
                };
                sessions.remove(&oldest.id);
                evicted.push(oldest);
            }
            sessions.insert(session.id.clone(), session.clone());
        }
        for stale in evicted {
            self.drop_session(&stale, true).await;
        }
        // A new session shares its id with no live manifest, so any file at the
        // staging name is an orphan from a crash.
        let _ = std::fs::remove_file(&session.staged_path);
        self.persist(&session)?;
        info!(
            user,
            session = session.id,
            size = session.size,
            target = %session.filename,
            "upload init"
        );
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
            let _ = std::fs::remove_file(&session.staged_path);
        }
        let _ = std::fs::remove_file(&session.manifest_path);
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
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                let _ = std::fs::remove_file(path);
                continue;
            };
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
    let material = json!({
        "user": user,
        "key": upload_key,
        "filename": filename,
        "size": size.to_string(),
        "dir": dir,
        "fingerprint": fingerprint,
    });
    let text = serde_json::to_string(&material).unwrap_or_default();
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(&digest[..16])
}

pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn atomic_json(path: &Path, payload: &Value) -> AppResult<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|err| AppError::from_io(&err, "Could not save the upload session"))?;
    serde_json::to_writer(&mut temp, payload).map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &err.to_string(),
        )
    })?;
    temp.write_all(b"\n")
        .map_err(|err| AppError::from_io(&err, "Could not save the upload session"))?;
    temp.as_file_mut()
        .sync_all()
        .map_err(|err| AppError::from_io(&err, "Could not save the upload session"))?;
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
    options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(&session.staged_path)
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    let file = Arc::new(file);
    *session.file.lock() = Some(file.clone());
    Ok(file)
}

pub fn write_all_at(file: &std::fs::File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !data.is_empty() {
        let written = file.write_at(data, offset)?;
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

pub fn read_at(
    file: &std::fs::File,
    mut buffer: &mut [u8],
    mut offset: u64,
) -> std::io::Result<()> {
    while !buffer.is_empty() {
        let read = file.read_at(buffer, offset)?;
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
    file.sync_all()
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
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
    std::fs::rename(&session.staged_path, &destination)
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    if let Some(parent) = destination.parent() {
        crate::fsutil::fsync_dir(parent);
    }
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
    let mut new_file = std::fs::File::open(new_bytes_path)
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    new_file
        .seek(SeekFrom::Start(0))
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    let mut written = 0_u64;
    let mut expected = vec![0_u8; 1024 * 1024];
    let mut current = vec![0_u8; 1024 * 1024];
    while start + written < end {
        let length = usize::try_from((end - start - written).min(expected.len() as u64))
            .unwrap_or(expected.len());
        new_file
            .read_exact(&mut expected[..length])
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
        read_at(&staged, &mut current[..length], start + written)
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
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
    let mut file =
        std::fs::File::open(source).map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    let mut offset = start;
    let mut buffer = vec![0_u8; 1024 * 1024];
    while offset < end {
        let length =
            usize::try_from((end - offset).min(buffer.len() as u64)).unwrap_or(buffer.len());
        file.read_exact(&mut buffer[..length])
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
        write_all_at(&staged, &buffer[..length], offset)
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
        offset += length as u64;
    }
    Ok(())
}

/// Create a private temp file for a chunk whose range overlaps credited bytes.
pub fn chunk_temp_file(settings: &Settings) -> AppResult<tempfile::NamedTempFile> {
    tempfile::NamedTempFile::new_in(&settings.tmp_dir)
        .map_err(|err| AppError::from_io(&err, "Upload failed"))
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
