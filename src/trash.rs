//! Recoverable delete transactions with an atomic JSON index.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tracing::error;

use crate::error::{AppError, AppResult};
use crate::paths::{ResolvedPath, dedupe_top_level, is_within, rel_path};

const INDEX_NAME: &str = ".index.json";

#[cfg(test)]
thread_local! {
    static PERSIST_FAILURES: std::cell::RefCell<std::collections::VecDeque<bool>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    static MOVE_FAILURES: std::cell::RefCell<std::collections::VecDeque<bool>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[cfg(test)]
fn take_persist_failure() -> bool {
    PERSIST_FAILURES.with(|failures| failures.borrow_mut().pop_front().unwrap_or(false))
}

#[cfg(test)]
fn take_move_failure() -> bool {
    MOVE_FAILURES.with(|failures| failures.borrow_mut().pop_front().unwrap_or(false))
}

#[cfg(test)]
fn take_test_queues() -> (
    std::collections::VecDeque<bool>,
    std::collections::VecDeque<bool>,
) {
    (
        PERSIST_FAILURES.with(|failures| std::mem::take(&mut *failures.borrow_mut())),
        MOVE_FAILURES.with(|failures| std::mem::take(&mut *failures.borrow_mut())),
    )
}

#[cfg(test)]
fn restore_test_queues(
    persist: std::collections::VecDeque<bool>,
    moves: std::collections::VecDeque<bool>,
) {
    PERSIST_FAILURES.with(|failures| *failures.borrow_mut() = persist);
    MOVE_FAILURES.with(|failures| *failures.borrow_mut() = moves);
}

async fn blocking_io<T, F>(work: F) -> AppResult<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    #[cfg(test)]
    {
        let (persist_q, move_q) = take_test_queues();
        let (result, persist_q, move_q) = tokio::task::spawn_blocking(move || {
            restore_test_queues(persist_q, move_q);
            let output = work();
            let (persist_q, move_q) = take_test_queues();
            (output, persist_q, move_q)
        })
        .await
        .map_err(|err| {
            AppError::message(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                &err.to_string(),
            )
        })?;
        restore_test_queues(persist_q, move_q);
        Ok(result)
    }
    #[cfg(not(test))]
    {
        tokio::task::spawn_blocking(work).await.map_err(|err| {
            AppError::message(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                &err.to_string(),
            )
        })
    }
}

#[derive(Clone, Debug)]
pub struct TrashItem {
    pub original: PathBuf,
    pub trash: PathBuf,
    pub kind: TrashKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrashKind {
    File,
    Directory,
}

impl TrashKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Transaction {
    pub id: String,
    pub user: String,
    pub created: f64,
    pub items: Vec<TrashItem>,
    pub pending: bool,
}

pub struct TrashStore {
    root: PathBuf,
    dir: PathBuf,
    index: PathBuf,
    transactions: RwLock<HashMap<String, Transaction>>,
    mutation: Mutex<()>,
}

#[derive(Debug)]
pub struct DeleteOutcome {
    pub transaction_id: String,
    pub count: usize,
}

impl TrashStore {
    pub fn new(root: PathBuf, dir: PathBuf) -> Self {
        let index = dir.join(INDEX_NAME);
        let transactions = load_transactions(&root, &dir, &index);
        Self {
            root,
            dir,
            index,
            transactions: RwLock::new(transactions),
            mutation: Mutex::new(()),
        }
    }

    pub fn transaction_count(&self) -> usize {
        self.transactions.read().len()
    }

    pub async fn soft_delete(
        &self,
        paths: Vec<ResolvedPath>,
        user: &str,
        originals: Option<HashMap<PathBuf, PathBuf>>,
    ) -> AppResult<DeleteOutcome> {
        let _guard = self.mutation.lock().await;
        let paths = dedupe_top_level(paths);
        if paths.is_empty() {
            return Err(AppError::bad_request("No selectable paths"));
        }
        for item in &paths {
            if tokio::fs::symlink_metadata(&item.path).await.is_err() {
                return Err(AppError::not_found("Selected path not found"));
            }
        }
        let dir_for_create = self.dir.clone();
        blocking_io(move || create_trash_dir(&dir_for_create)).await??;

        let id = uuid::Uuid::new_v4().simple().to_string();
        let created = unix_now();
        let mut planned: Vec<(PathBuf, TrashItem)> = Vec::new();
        for (index, item) in paths.iter().enumerate() {
            let original = originals
                .as_ref()
                .and_then(|map| map.get(&item.path))
                .cloned()
                .unwrap_or_else(|| item.path.clone());
            let safe_name = original
                .file_name()
                .map(|name| name.to_string_lossy().replace('/', "_"))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "item".to_string());
            let trash_name = format!("{}-{}-{}-{}", created as i64, &id[..8], index, safe_name);
            let trash = self.dir.join(&trash_name);
            let kind = tokio::fs::symlink_metadata(&item.path)
                .await
                .map(|metadata| {
                    if metadata.is_dir() {
                        TrashKind::Directory
                    } else {
                        TrashKind::File
                    }
                })
                .unwrap_or(TrashKind::File);
            planned.push((
                item.path.clone(),
                TrashItem {
                    original,
                    trash,
                    kind,
                },
            ));
        }

        // Write the pending transaction first. A crash after any move can then
        // be rolled back on the next startup instead of stranding user data.
        let transaction = Transaction {
            id: id.clone(),
            user: user.to_string(),
            created,
            items: planned.iter().map(|(_, item)| item.clone()).collect(),
            pending: true,
        };
        self.transactions.write().insert(id.clone(), transaction);
        if let Err(err) = self.persist_async().await {
            self.transactions.write().remove(&id);
            return Err(err);
        }

        let moved = match blocking_io(move || {
            let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
            for (source, item) in &planned {
                if let Err(err) = move_path(source, &item.trash) {
                    rollback_moves(&moved);
                    return Err(AppError::from_io(&err, "Delete failed"));
                }
                moved.push((item.trash.clone(), source.clone()));
            }
            Ok(moved)
        })
        .await?
        {
            Ok(moved) => moved,
            Err(err) => {
                self.transactions.write().remove(&id);
                let _ = self.persist_async().await;
                return Err(err);
            }
        };

        self.transactions
            .write()
            .entry(id.clone())
            .and_modify(|transaction| transaction.pending = false);
        if let Err(err) = self.persist_async().await {
            blocking_io(move || rollback_moves(&moved)).await?;
            self.transactions.write().remove(&id);
            let _ = self.persist_async().await;
            return Err(err);
        }
        let count = moved_count(&self.transactions.read(), &id);
        Ok(DeleteOutcome {
            transaction_id: id,
            count,
        })
    }

    pub async fn restore(
        &self,
        transaction_id: &str,
        only_user: Option<&str>,
    ) -> AppResult<Vec<String>> {
        let _guard = self.mutation.lock().await;
        let transaction = {
            let mut transactions = self.transactions.write();
            let Some(transaction) = transactions.remove(transaction_id) else {
                return Err(AppError::not_found("Delete transaction not found"));
            };
            if let Some(user) = only_user
                && transaction.user != user
            {
                transactions.insert(transaction_id.to_string(), transaction);
                return Err(AppError::forbidden("Cannot restore another user's delete"));
            }
            transaction
        };

        let root = self.root.clone();
        let items = transaction.items.clone();
        let (restored, moved) = match blocking_io(move || {
            let mut restored = Vec::new();
            let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
            for item in &items {
                if std::fs::symlink_metadata(&item.trash).is_err() {
                    continue;
                }
                let target = restore_candidate(&item.original, item.kind);
                if let Err(err) = ensure_parent(&target) {
                    rollback_moves(&moved);
                    return Err(AppError::from_io(&err, "Could not restore that item"));
                }
                if let Err(err) = move_path(&item.trash, &target) {
                    rollback_moves(&moved);
                    return Err(AppError::from_io(&err, "Could not restore that item"));
                }
                moved.push((target.clone(), item.trash.clone()));
                restored.push(rel_path(&root, &target));
            }
            Ok((restored, moved))
        })
        .await?
        {
            Ok(outcome) => outcome,
            Err(err) => {
                self.restore_failed(transaction);
                return Err(err);
            }
        };
        if let Err(err) = self.persist_async().await {
            blocking_io(move || rollback_moves(&moved)).await?;
            self.restore_failed(transaction);
            return Err(err);
        }
        Ok(restored)
    }

    fn restore_failed(&self, transaction: Transaction) {
        self.transactions
            .write()
            .insert(transaction.id.clone(), transaction);
    }

    pub async fn purge_transaction(&self, transaction_id: &str) -> AppResult<usize> {
        let _guard = self.mutation.lock().await;
        let transaction = self
            .transactions
            .write()
            .remove(transaction_id)
            .ok_or_else(|| AppError::not_found("Trash transaction not found"))?;
        let items = transaction.items.clone();
        let deleted = match blocking_io(move || {
            let mut deleted = 0;
            for item in &items {
                if std::fs::symlink_metadata(&item.trash).is_err() {
                    continue;
                }
                if let Err(err) = remove_path(&item.trash) {
                    return Err(AppError::from_io(&err, "Could not delete from the trash"));
                }
                deleted += 1;
            }
            Ok(deleted)
        })
        .await?
        {
            Ok(deleted) => deleted,
            Err(err) => {
                self.transactions
                    .write()
                    .insert(transaction.id.clone(), transaction);
                return Err(err);
            }
        };
        self.persist_async().await?;
        Ok(deleted)
    }

    pub async fn empty(&self) -> AppResult<(usize, usize)> {
        let _guard = self.mutation.lock().await;
        let transactions = self.transactions.read().len();
        let dir = self.dir.clone();
        let deleted = blocking_io(move || {
            let mut deleted = 0;
            if dir.exists() {
                let entries = std::fs::read_dir(&dir)
                    .map_err(|err| AppError::from_io(&err, "Could not empty the trash"))?;
                for entry in entries {
                    let entry = entry
                        .map_err(|err| AppError::from_io(&err, "Could not empty the trash"))?;
                    if entry.file_name() == INDEX_NAME {
                        continue;
                    }
                    remove_path(&entry.path())
                        .map_err(|err| AppError::from_io(&err, "Could not empty the trash"))?;
                    deleted += 1;
                }
            }
            Ok::<usize, AppError>(deleted)
        })
        .await??;
        self.transactions.write().clear();
        self.persist_async().await?;
        Ok((deleted, transactions))
    }

    pub async fn payload_async(&self) -> Value {
        let root = self.root.clone();
        let snapshot: Vec<Transaction> = self.transactions.read().values().cloned().collect();
        blocking_io(move || build_payload(&root, &snapshot))
            .await
            .unwrap_or_else(|_| json!({"transactions": [], "count": 0, "size": 0}))
    }

    pub fn payload(&self) -> Value {
        let snapshot: Vec<Transaction> = self.transactions.read().values().cloned().collect();
        build_payload(&self.root, &snapshot)
    }

    async fn persist_async(&self) -> AppResult<()> {
        let records = self.build_records();
        let dir = self.dir.clone();
        let index = self.index.clone();
        blocking_io(move || write_index_records(&dir, &index, &records)).await?
    }

    fn build_records(&self) -> Vec<Value> {
        let transactions = self.transactions.read();
        let mut records: Vec<Value> = transactions
            .values()
            .filter_map(|transaction| {
                let items: Vec<Value> = transaction
                    .items
                    .iter()
                    .filter_map(|item| {
                        let rel = item.original.strip_prefix(&self.root).ok()?;
                        Some(json!({
                            "original": format!("/{}", rel.to_string_lossy().replace('\\', "/")),
                            "trash_name": item.trash.file_name()?.to_string_lossy(),
                            "kind": item.kind.as_str(),
                        }))
                    })
                    .collect();
                if items.is_empty() {
                    return None;
                }
                Some(json!({
                    "transaction_id": transaction.id,
                    "user": transaction.user,
                    "created": transaction.created,
                    "state": if transaction.pending { "pending" } else { "committed" },
                    "items": items,
                }))
            })
            .collect();
        records.sort_by(|left, right| {
            let left = left.get("created").and_then(Value::as_f64).unwrap_or(0.0);
            let right = right.get("created").and_then(Value::as_f64).unwrap_or(0.0);
            right.total_cmp(&left)
        });
        records
    }
}

fn moved_count(transactions: &HashMap<String, Transaction>, id: &str) -> usize {
    transactions.get(id).map_or(0, |t| t.items.len())
}

fn rollback_moves(moved: &[(PathBuf, PathBuf)]) {
    for (from, to) in moved.iter().rev() {
        if let Err(rollback) = move_path(from, to) {
            error!(from = %from.display(), to = %to.display(), error = %rollback, "trash rollback failed");
        }
    }
}

fn build_payload(root: &Path, snapshot: &[Transaction]) -> Value {
    let mut transactions = Vec::new();
    for transaction in snapshot {
        let mut items = Vec::new();
        for item in &transaction.items {
            if std::fs::symlink_metadata(&item.trash).is_err() {
                continue;
            }
            items.push(json!({
                "path": rel_path(root, &item.original),
                "kind": item.kind.as_str(),
                "size": path_size(&item.trash),
            }));
        }
        if items.is_empty() {
            continue;
        }
        let size = items
            .iter()
            .filter_map(|item| item.get("size").and_then(Value::as_u64))
            .sum::<u64>();
        transactions.push(json!({
            "transaction_id": transaction.id,
            "user": transaction.user,
            "created": iso_time(transaction.created),
            "items": items,
            "size": size,
        }));
    }
    transactions.sort_by(|left, right| {
        let left = left.get("created").and_then(Value::as_str).unwrap_or("");
        let right = right.get("created").and_then(Value::as_str).unwrap_or("");
        right.cmp(left)
    });
    let count = transactions
        .iter()
        .map(|transaction| {
            transaction
                .get("items")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0)
        })
        .sum::<usize>();
    let size = transactions
        .iter()
        .filter_map(|transaction| transaction.get("size").and_then(Value::as_u64))
        .sum::<u64>();
    json!({
        "transactions": transactions,
        "count": count,
        "size": size,
    })
}

fn write_index_records(dir: &Path, index: &Path, records: &[Value]) -> AppResult<()> {
    #[cfg(test)]
    if take_persist_failure() {
        return Err(AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "injected trash index failure",
        ));
    }
    create_trash_dir(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(trash_state_error)?;
    write_records(&mut temp, records)?;
    use std::io::Write;
    temp.write_all(b"\n").map_err(trash_state_error)?;
    temp.as_file_mut().sync_all().map_err(trash_state_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = temp
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    temp.persist(index)
        .map_err(|err| AppError::from_io(&err.error, "Could not save the trash state"))?;
    crate::fsutil::fsync_dir(dir);
    Ok(())
}

fn trash_state_error(err: std::io::Error) -> AppError {
    AppError::from_io(&err, "Could not save the trash state")
}

fn write_records(writer: &mut dyn std::io::Write, records: &[Value]) -> AppResult<()> {
    serde_json::to_writer(writer, records).map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not save the trash state: {err}"),
        )
    })
}

fn reconcile_pending(items: &[TrashItem]) -> bool {
    let mut ok = true;
    for item in items {
        if std::fs::symlink_metadata(&item.trash).is_err() {
            continue;
        }
        let target = if std::fs::symlink_metadata(&item.original).is_err() {
            item.original.clone()
        } else {
            restore_candidate(&item.original, item.kind)
        };
        let _ = ensure_parent(&target);
        if let Err(err) = move_path(&item.trash, &target) {
            error!(from = %item.trash.display(), to = %target.display(), error = %err, "could not roll back pending trash item");
            ok = false;
        }
    }
    ok
}

fn load_transactions(root: &Path, dir: &Path, index: &Path) -> HashMap<String, Transaction> {
    let Ok(text) = std::fs::read_to_string(index) else {
        return HashMap::new();
    };
    let Ok(Value::Array(records)) = serde_json::from_str::<Value>(&text) else {
        return HashMap::new();
    };
    let mut transactions = HashMap::new();
    for record in records {
        let Some(id) = record.get("transaction_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(items) = record.get("items").and_then(Value::as_array) else {
            continue;
        };
        let mut parsed = Vec::new();
        let mut valid = true;
        for item in items {
            let Some(original) = item.get("original").and_then(Value::as_str) else {
                valid = false;
                break;
            };
            let Some(trash_name) = item.get("trash_name").and_then(Value::as_str) else {
                valid = false;
                break;
            };
            let Some(kind) = item.get("kind").and_then(Value::as_str) else {
                valid = false;
                break;
            };
            if !original.starts_with('/')
                || Path::new(trash_name)
                    .file_name()
                    .and_then(|name| name.to_str())
                    != Some(trash_name)
            {
                valid = false;
                break;
            }
            let relative = Path::new(original.trim_start_matches('/'));
            if relative
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
            {
                valid = false;
                break;
            }
            let Some(original_path) = resolve_restore_target(root, relative) else {
                valid = false;
                break;
            };
            let kind = match kind {
                "file" => TrashKind::File,
                "directory" => TrashKind::Directory,
                _ => {
                    valid = false;
                    break;
                }
            };
            parsed.push(TrashItem {
                original: original_path,
                trash: dir.join(trash_name),
                kind,
            });
        }
        if valid && !parsed.is_empty() {
            let pending = record.get("state").and_then(Value::as_str) == Some("pending");
            if pending && reconcile_pending(&parsed) {
                continue;
            }
            transactions.insert(
                id.to_string(),
                Transaction {
                    id: id.to_string(),
                    user: record
                        .get("user")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string(),
                    created: record.get("created").and_then(Value::as_f64).unwrap_or(0.0),
                    items: parsed,
                    pending: false,
                },
            );
        }
    }
    transactions
}

fn create_trash_dir(dir: &Path) -> AppResult<()> {
    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|err| AppError::from_io(&err, "Could not prepare the trash"))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(dir)
                .map_err(|err| AppError::from_io(&err, "Could not prepare the trash"))?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if take_move_failure() {
        return Err(std::io::Error::other("injected move failure"));
    }
    move_path_using(from, to, |from, to| std::fs::rename(from, to))
}

fn move_path_using(
    from: &Path,
    to: &Path,
    rename: fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            copy_recursive(from, to)?;
            remove_path(from)
        }
        Err(err) => Err(err),
    }
}

fn copy_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(from)?;
            std::os::unix::fs::symlink(target, to)?;
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            return Err(std::io::Error::other(
                "cross-device symlink move unsupported",
            ));
        }
    }
    if metadata.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        let times = std::fs::FileTimes::new().set_modified(metadata.modified()?);
        let _ = std::fs::set_times(to, times);
        return Ok(());
    }
    std::fs::copy(from, to)?;
    let times = std::fs::FileTimes::new().set_modified(metadata.modified()?);
    let _ = std::fs::set_times(to, times);
    Ok(())
}

fn ensure_parent(path: &Path) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent)
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn restore_candidate(original: &Path, kind: TrashKind) -> PathBuf {
    if std::fs::symlink_metadata(original).is_err() {
        return original.to_path_buf();
    }
    let parent = original.parent().unwrap_or(Path::new("/"));
    let name = original
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".to_string());
    let suffix = original
        .extension()
        .map(|value| format!(".{}", value.to_string_lossy()))
        .unwrap_or_default();
    let stem = original
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or(name.clone());
    let direct = if kind == TrashKind::Directory || suffix.is_empty() {
        parent.join(format!("{name} (restored)"))
    } else {
        parent.join(format!("{stem} (restored){suffix}"))
    };
    if std::fs::symlink_metadata(&direct).is_err() {
        return direct;
    }
    for index in 1..10_000 {
        let candidate = if kind == TrashKind::Directory || suffix.is_empty() {
            parent.join(format!("{name} (restored-{index})"))
        } else {
            parent.join(format!("{stem} (restored-{index}){suffix}"))
        };
        if std::fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    parent.join(format!("{name} (restored)"))
}

fn path_size(path: &Path) -> u64 {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.file_type().is_symlink() {
        return 0;
    }
    if metadata.is_file() {
        return metadata.len();
    }
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_file() {
            total += metadata.len();
        } else if metadata.is_dir() {
            total += path_size(&entry.path());
        }
    }
    total
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn iso_time(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as i64;
    chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
}

/// Resolve a restore target through its nearest existing ancestor without
/// requiring the destination's parent to still exist. The ancestor must stay
/// inside the served root.
fn resolve_restore_target(root: &Path, relative: &Path) -> Option<PathBuf> {
    let candidate = root.join(relative);
    let mut ancestor = candidate.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(ancestor) {
            Ok(resolved) => {
                if !is_within(root, &resolved) {
                    return None;
                }
                let mut result = resolved;
                for part in tail.iter().rev() {
                    result.push(part);
                }
                return Some(result);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let name = ancestor.file_name()?.to_os_string();
                tail.push(name);
                ancestor = ancestor.parent()?;
            }
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn delete_restore_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        let resolved = ResolvedPath {
            path: root.join("a.txt"),
            rel: "/a.txt".to_string(),
        };
        let outcome = store
            .soft_delete(vec![resolved], "alice", None)
            .await
            .unwrap();
        assert!(!root.join("a.txt").exists());
        assert_eq!(store.payload()["count"], 1);
        let restored = store
            .restore(&outcome.transaction_id, Some("alice"))
            .await
            .unwrap();
        assert_eq!(restored, vec!["/a.txt".to_string()]);
        assert!(root.join("a.txt").exists());
    }

    #[tokio::test]
    async fn pending_transaction_is_rolled_back_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        let resolved = ResolvedPath {
            path: root.join("a.txt"),
            rel: "/a.txt".to_string(),
        };
        store
            .soft_delete(vec![resolved], "alice", None)
            .await
            .unwrap();
        let index = root.join(".xwing-trash").join(INDEX_NAME);
        let mut records: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
        records[0]["state"] = Value::String("pending".to_string());
        std::fs::write(&index, serde_json::to_string(&records).unwrap()).unwrap();

        let recovered = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        assert_eq!(recovered.transaction_count(), 0);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn restore_conflict_uses_restored_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"old").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        let resolved = ResolvedPath {
            path: root.join("a.txt"),
            rel: "/a.txt".to_string(),
        };
        let outcome = store
            .soft_delete(vec![resolved], "alice", None)
            .await
            .unwrap();
        std::fs::write(root.join("a.txt"), b"new").unwrap();
        let restored = store
            .restore(&outcome.transaction_id, Some("alice"))
            .await
            .unwrap();
        assert_eq!(restored, vec!["/a (restored).txt".to_string()]);
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    #[tokio::test]
    async fn missing_path_and_wrong_owner_are_errors() {
        let (_dir, root) = root();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        let missing = ResolvedPath {
            path: root.join("missing"),
            rel: "/missing".to_string(),
        };
        assert!(
            store
                .soft_delete(vec![missing], "alice", None)
                .await
                .is_err()
        );
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        let result = store
            .soft_delete(
                vec![ResolvedPath {
                    path: root.join("a.txt"),
                    rel: "/a.txt".to_string(),
                }],
                "alice",
                None,
            )
            .await
            .unwrap();
        assert!(
            store
                .restore(&result.transaction_id, Some("bob"))
                .await
                .is_err()
        );
        let restored = store
            .restore(&result.transaction_id, Some("alice"))
            .await
            .unwrap();
        assert_eq!(restored, vec!["/a.txt"]);
    }

    #[tokio::test]
    async fn purge_and_empty_remove_items() {
        let (_dir, root) = root();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        for name in ["a", "b"] {
            std::fs::write(root.join(name), b"x").unwrap();
            store
                .soft_delete(
                    vec![ResolvedPath {
                        path: root.join(name),
                        rel: format!("/{name}"),
                    }],
                    "alice",
                    None,
                )
                .await
                .unwrap();
        }
        let payload = store.payload();
        let first = payload["transactions"][0]["transaction_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(store.purge_transaction(&first).await.unwrap(), 1);
        let (deleted, transactions) = store.empty().await.unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(transactions, 1);
        assert_eq!(store.payload()["count"], 0);
    }

    #[cfg(unix)]
    #[test]
    fn payload_counts_directory_bytes_and_skips_symlinks() {
        let (_dir, root) = root();
        let dir = root.join("folder");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a"), b"12345").unwrap();
        assert_eq!(path_size(&dir), 5);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, root.join("link")).unwrap();
            assert_eq!(path_size(&root.join("link")), 0);
        }
    }

    #[test]
    fn loader_accepts_python_style_committed_index() {
        let (_dir, root) = root();
        let trash = root.join(".xwing-trash");
        std::fs::create_dir(&trash).unwrap();
        std::fs::write(trash.join("item"), b"x").unwrap();
        std::fs::write(
            trash.join(INDEX_NAME),
            r#"[{"transaction_id":"abc","user":"alice","created":1,"items":[{"original":"/item","trash_name":"item","kind":"file"}]}]"#,
        )
        .unwrap();
        let store = TrashStore::new(root.clone(), trash);
        assert_eq!(store.transaction_count(), 1);
        assert_eq!(store.payload()["count"], 1);
    }

    #[test]
    fn corrupt_index_is_ignored() {
        let (_dir, root) = root();
        let trash = root.join(".xwing-trash");
        std::fs::create_dir(&trash).unwrap();
        std::fs::write(trash.join(INDEX_NAME), "{bad").unwrap();
        let store = TrashStore::new(root, trash);
        assert_eq!(store.transaction_count(), 0);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use std::io::Write;

    fn new_store(root: &Path) -> TrashStore {
        TrashStore::new(root.to_path_buf(), root.join(".xwing-trash"))
    }

    fn resolved(root: &Path, name: &str) -> ResolvedPath {
        ResolvedPath {
            path: root.join(name),
            rel: format!("/{name}"),
        }
    }

    fn trash_dir(root: &Path) -> PathBuf {
        root.join(".xwing-trash")
    }

    fn index_path(root: &Path) -> PathBuf {
        trash_dir(root).join(INDEX_NAME)
    }

    fn read_index(root: &Path) -> Vec<Value> {
        serde_json::from_str(&std::fs::read_to_string(index_path(root)).unwrap()).unwrap()
    }

    fn trash_names(root: &Path) -> Vec<String> {
        read_index(root)
            .iter()
            .flat_map(|record| record["items"].as_array().cloned().unwrap_or_default())
            .map(|item| item["trash_name"].as_str().unwrap().to_string())
            .collect()
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn empty_path_selection_is_rejected() {
        let (_dir, root) = {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            (dir, root)
        };
        let store = new_store(&root);
        let err = store
            .soft_delete(Vec::new(), "alice", None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(store.transaction_count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn directory_and_symlink_deletions_report_kinds_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("folder/sub")).unwrap();
        std::fs::write(root.join("folder/a"), b"12345").unwrap();
        std::fs::write(root.join("folder/sub/b"), b"123").unwrap();
        std::os::unix::fs::symlink(root.join("folder"), root.join("link")).unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(
                vec![resolved(&root, "folder"), resolved(&root, "link")],
                "alice",
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.count, 2);
        let payload = store.payload();
        assert_eq!(payload["count"], 2);
        let items = payload["transactions"][0]["items"].as_array().unwrap();
        let kinds: Vec<&str> = items
            .iter()
            .map(|item| item["kind"].as_str().unwrap())
            .collect();
        assert!(kinds.contains(&"directory"));
        assert!(kinds.contains(&"file"));
        assert!(payload["size"].as_u64().unwrap() >= 8);
        let restored = store.restore(&outcome.transaction_id, None).await.unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(
            std::fs::read_to_string(root.join("folder/sub/b")).unwrap(),
            "123"
        );
        assert!(
            std::fs::symlink_metadata(root.join("link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[tokio::test]
    async fn empty_creates_the_index_even_when_the_trash_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = new_store(&root);
        assert!(!trash_dir(&root).exists());
        assert_eq!(store.empty().await.unwrap(), (0, 0));
        assert_eq!(read_index(&root), Vec::<Value>::new());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pending_index_failure_leaves_the_tree_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        std::fs::create_dir(trash_dir(&root)).unwrap();
        std::fs::create_dir(index_path(&root)).unwrap();
        let store = new_store(&root);
        let err = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "x");
        assert_eq!(store.transaction_count(), 0);
    }

    #[tokio::test]
    async fn unrestorable_trash_directory_reports_a_prepare_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        std::fs::write(root.join("blocker"), b"x").unwrap();
        let store = TrashStore::new(root.clone(), root.join("blocker/trash"));
        let err = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "x");
        assert_eq!(store.transaction_count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unusable_trash_directory_reports_an_index_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        std::fs::write(trash_dir(&root), b"not a directory").unwrap();
        let store = new_store(&root);
        let err = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "x");
        assert_eq!(store.transaction_count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn empty_reports_directory_and_entry_removal_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        let store = new_store(&root);
        store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        set_mode(&trash_dir(&root), 0o500);
        let err = store.empty().await.unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::FORBIDDEN);
        set_mode(&trash_dir(&root), 0o000);
        let err = store.empty().await.unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::FORBIDDEN);
        set_mode(&trash_dir(&root), 0o700);
    }

    #[test]
    fn restore_candidate_without_a_file_name_uses_the_item_fallback() {
        assert_eq!(
            restore_candidate(Path::new("/"), TrashKind::File),
            Path::new("/item (restored)")
        );
    }

    #[tokio::test]
    async fn original_outside_root_is_dropped_from_the_persisted_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        let store = new_store(&root);
        let mut originals = HashMap::new();
        originals.insert(root.join("a.txt"), PathBuf::from("/"));
        let outcome = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", Some(originals))
            .await
            .unwrap();
        assert_eq!(outcome.count, 1);
        assert_eq!(store.transaction_count(), 1);
        assert_eq!(read_index(&root), Vec::<Value>::new());
        assert!(!root.join("a.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn move_failure_rolls_back_items_already_moved() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let long_name = format!("{}.txt", "a".repeat(240));
        std::fs::write(root.join("ok.txt"), b"ok").unwrap();
        std::fs::write(root.join(&long_name), b"long").unwrap();
        let store = new_store(&root);
        let err = store
            .soft_delete(
                vec![resolved(&root, "ok.txt"), resolved(&root, &long_name)],
                "alice",
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(store.transaction_count(), 0);
        assert_eq!(std::fs::read_to_string(root.join("ok.txt")).unwrap(), "ok");
        assert!(root.join(&long_name).exists());
        let leftovers: Vec<_> = std::fs::read_dir(trash_dir(&root))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name != INDEX_NAME)
            .collect();
        assert!(leftovers.is_empty(), "left in trash: {leftovers:?}");
    }

    #[tokio::test]
    async fn restore_unknown_transaction_and_unrestricted_owner() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = new_store(&root);
        let missing = store.restore("missing", None).await.unwrap_err();
        assert_eq!(missing.status, axum::http::StatusCode::NOT_FOUND);
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        let outcome = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        let restored = store.restore(&outcome.transaction_id, None).await.unwrap();
        assert_eq!(restored, vec!["/a.txt"]);
    }

    #[tokio::test]
    async fn payload_and_restore_skip_items_missing_from_trash() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(
                vec![resolved(&root, "a.txt"), resolved(&root, "b.txt")],
                "alice",
                None,
            )
            .await
            .unwrap();
        let names = trash_names(&root);
        assert_eq!(names.len(), 2);
        std::fs::remove_file(trash_dir(&root).join(&names[1])).unwrap();
        assert_eq!(store.payload()["count"], 1);
        std::fs::remove_file(trash_dir(&root).join(&names[0])).unwrap();
        assert_eq!(store.payload()["count"], 0);
        let restored = store.restore(&outcome.transaction_id, None).await.unwrap();
        assert!(restored.is_empty());
        assert_eq!(store.transaction_count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn purge_skips_missing_items_and_keeps_state_when_removal_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let store = new_store(&root);
        assert_eq!(
            store.purge_transaction("missing").await.unwrap_err().status,
            axum::http::StatusCode::NOT_FOUND
        );
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        let first = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        let names = trash_names(&root);
        std::fs::remove_file(trash_dir(&root).join(&names[0])).unwrap();
        assert_eq!(
            store
                .purge_transaction(&first.transaction_id)
                .await
                .unwrap(),
            0
        );

        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let second = store
            .soft_delete(vec![resolved(&root, "b.txt")], "alice", None)
            .await
            .unwrap();
        set_mode(&trash_dir(&root), 0o500);
        let err = store
            .purge_transaction(&second.transaction_id)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::FORBIDDEN);
        assert_eq!(store.transaction_count(), 1);
        set_mode(&trash_dir(&root), 0o700);
        assert_eq!(
            store
                .purge_transaction(&second.transaction_id)
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn restore_parent_failure_keeps_the_transaction_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), b"x").unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(vec![resolved(&root, "sub/a.txt")], "alice", None)
            .await
            .unwrap();
        std::fs::remove_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub"), b"blocker").unwrap();
        let err = store
            .restore(&outcome.transaction_id, None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(store.transaction_count(), 1);
        assert_eq!(
            std::fs::read(root.join("sub")).unwrap(),
            b"blocker".to_vec()
        );
        std::fs::remove_file(root.join("sub")).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        assert_eq!(
            store.restore(&outcome.transaction_id, None).await.unwrap(),
            vec!["/sub/a.txt"]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("sub/a.txt")).unwrap(),
            "x"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restore_move_failure_keeps_the_transaction_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("locked")).unwrap();
        std::fs::write(root.join("locked/a.txt"), b"x").unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(vec![resolved(&root, "locked/a.txt")], "alice", None)
            .await
            .unwrap();
        set_mode(&root.join("locked"), 0o500);
        let err = store
            .restore(&outcome.transaction_id, None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::FORBIDDEN);
        assert_eq!(store.transaction_count(), 1);
        set_mode(&root.join("locked"), 0o700);
        assert_eq!(
            store.restore(&outcome.transaction_id, None).await.unwrap(),
            vec!["/locked/a.txt"]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("locked/a.txt")).unwrap(),
            "x"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restore_index_failure_returns_the_item_and_reports_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"x").unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        std::fs::remove_file(index_path(&root)).unwrap();
        std::fs::create_dir(index_path(&root)).unwrap();
        let err = store
            .restore(&outcome.transaction_id, None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(store.transaction_count(), 1);
        assert!(!root.join("a.txt").exists());
        std::fs::remove_dir(index_path(&root)).unwrap();
        store.restore(&outcome.transaction_id, None).await.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "x");
        assert_eq!(store.transaction_count(), 0);
    }

    #[tokio::test]
    async fn conflict_names_cover_directories_and_extensionless_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/a"), b"a").unwrap();
        std::fs::write(root.join("notes"), b"n").unwrap();
        let store = new_store(&root);
        let docs = store
            .soft_delete(vec![resolved(&root, "docs")], "alice", None)
            .await
            .unwrap();
        let notes = store
            .soft_delete(vec![resolved(&root, "notes")], "alice", None)
            .await
            .unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("notes"), b"new").unwrap();
        assert_eq!(
            store.restore(&docs.transaction_id, None).await.unwrap(),
            vec!["/docs (restored)"]
        );
        assert_eq!(
            store.restore(&notes.transaction_id, None).await.unwrap(),
            vec!["/notes (restored)"]
        );
    }

    #[tokio::test]
    async fn conflict_names_advance_until_a_free_name_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::fs::write(root.join("notes"), b"n").unwrap();
        let store = new_store(&root);
        let file = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        let folder = store
            .soft_delete(vec![resolved(&root, "folder")], "alice", None)
            .await
            .unwrap();
        let extensionless = store
            .soft_delete(vec![resolved(&root, "notes")], "alice", None)
            .await
            .unwrap();
        std::fs::write(root.join("a.txt"), b"new").unwrap();
        std::fs::write(root.join("a (restored).txt"), b"new").unwrap();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::fs::create_dir(root.join("folder (restored)")).unwrap();
        std::fs::write(root.join("notes"), b"new").unwrap();
        std::fs::write(root.join("notes (restored)"), b"new").unwrap();
        assert_eq!(
            store.restore(&file.transaction_id, None).await.unwrap(),
            vec!["/a (restored-1).txt"]
        );
        assert_eq!(
            store.restore(&folder.transaction_id, None).await.unwrap(),
            vec!["/folder (restored-1)"]
        );
        assert_eq!(
            store
                .restore(&extensionless.transaction_id, None)
                .await
                .unwrap(),
            vec!["/notes (restored-1)"]
        );
    }

    #[tokio::test]
    async fn conflict_name_falls_back_after_the_candidate_range_is_exhausted() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"trash").unwrap();
        let store = new_store(&root);
        let outcome = store
            .soft_delete(vec![resolved(&root, "a.txt")], "alice", None)
            .await
            .unwrap();
        std::fs::write(root.join("a.txt"), b"new").unwrap();
        std::fs::write(root.join("a (restored).txt"), b"new").unwrap();
        for index in 1..10_000 {
            std::fs::write(root.join(format!("a (restored-{index}).txt")), b"").unwrap();
        }
        assert_eq!(
            store.restore(&outcome.transaction_id, None).await.unwrap(),
            vec!["/a.txt (restored)"]
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt (restored)")).unwrap(),
            "trash"
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_size_handles_missing_unreadable_and_nested_entries() {
        let dir = tempfile::Builder::new()
            .prefix("xw-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(path_size(&root.join("missing")), 0);
        std::fs::create_dir_all(root.join("tree/nested")).unwrap();
        std::fs::write(root.join("tree/a"), b"12345").unwrap();
        std::fs::write(root.join("tree/nested/b"), b"123").unwrap();
        std::os::unix::fs::symlink(root.join("tree/a"), root.join("tree/link")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(root.join("tree/socket")).unwrap();
        assert_eq!(path_size(&root.join("tree")), 8);
        set_mode(&root.join("tree"), 0o400);
        assert_eq!(path_size(&root.join("tree")), 0);
        set_mode(&root.join("tree"), 0o000);
        assert_eq!(path_size(&root.join("tree")), 0);
        set_mode(&root.join("tree"), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn copy_recursive_copies_every_node_kind() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(root.join("src/a"), b"12345").unwrap();
        std::fs::write(root.join("src/nested/b"), b"123").unwrap();
        std::os::unix::fs::symlink("a", root.join("src/link")).unwrap();
        copy_recursive(&root.join("src"), &root.join("copy")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("copy/a")).unwrap(),
            "12345"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("copy/nested/b")).unwrap(),
            "123"
        );
        assert_eq!(
            std::fs::read_link(root.join("copy/link")).unwrap(),
            Path::new("a")
        );

        copy_recursive(&root.join("src/a"), &root.join("file-copy")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("file-copy")).unwrap(),
            "12345"
        );
        copy_recursive(&root.join("src/link"), &root.join("link-copy")).unwrap();
        assert_eq!(
            std::fs::read_link(root.join("link-copy")).unwrap(),
            Path::new("a")
        );
        assert!(copy_recursive(&root.join("missing"), &root.join("nope")).is_err());

        remove_path(&root.join("copy")).unwrap();
        assert!(!root.join("copy").exists());
        remove_path(&root.join("file-copy")).unwrap();
        assert!(!root.join("file-copy").exists());
    }

    #[test]
    fn move_path_falls_back_on_cross_device_and_propagates_other_errors() {
        fn exdev(_: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from_raw_os_error(libc::EXDEV))
        }
        fn denied(_: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from_raw_os_error(libc::EACCES))
        }
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("source"), b"payload").unwrap();
        move_path_using(&root.join("source"), &root.join("dest"), exdev).unwrap();
        assert!(!root.join("source").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("dest")).unwrap(),
            "payload"
        );

        std::fs::write(root.join("blocked"), b"payload").unwrap();
        let err = move_path_using(&root.join("blocked"), &root.join("other"), denied).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EACCES));
        assert!(root.join("blocked").exists());
        assert!(move_path(&root.join("missing"), &root.join("target")).is_err());
    }

    #[test]
    fn write_records_reports_writer_failures() {
        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("injected write failure"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        assert!(FailingWriter.flush().is_ok());
        let err = write_records(&mut FailingWriter, &[]).unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[cfg(unix)]
    #[test]
    fn loader_rejects_every_malformed_record_and_recovers_pending_items() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside = std::fs::canonicalize(outside.path()).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("out-link")).unwrap();
        std::fs::write(root.join("exists.txt"), b"original").unwrap();
        std::fs::write(root.join("blocked"), b"blocker").unwrap();
        std::fs::create_dir(root.join("locked")).unwrap();
        std::fs::create_dir(root.join("denied")).unwrap();
        set_mode(&root.join("denied"), 0o000);
        std::fs::create_dir(trash_dir(&root)).unwrap();
        for name in [
            "t_dir",
            "t_existing",
            "t_parent_fail",
            "t_move_fail",
            "t_committed",
        ] {
            std::fs::write(trash_dir(&root).join(name), b"x").unwrap();
        }
        let records = json!([
            {},
            {"transaction_id": "no-items", "items": {}},
            {"transaction_id": "bad-original", "items": [{"trash_name": "x", "kind": "file"}]},
            {"transaction_id": "bad-trash-name", "items": [{"original": "/x", "kind": "file"}]},
            {"transaction_id": "bad-kind", "items": [{"original": "/x", "trash_name": "x"}]},
            {"transaction_id": "relative-original", "items": [{"original": "x", "trash_name": "x", "kind": "file"}]},
            {"transaction_id": "traversal-trash", "items": [{"original": "/x", "trash_name": "../x", "kind": "file"}]},
            {"transaction_id": "parent-component", "items": [{"original": "/a/../b", "trash_name": "x", "kind": "file"}]},
            {"transaction_id": "escaping-symlink", "items": [{"original": "/out-link/x", "trash_name": "x", "kind": "file"}]},
            {"transaction_id": "denied-ancestor", "items": [{"original": "/denied/x", "trash_name": "x", "kind": "file"}]},
            {"transaction_id": "kind-directory", "items": [{"original": "/d", "trash_name": "t_dir", "kind": "directory"}]},
            {"transaction_id": "invalid-kind", "items": [{"original": "/x", "trash_name": "x", "kind": "socket"}]},
            {"transaction_id": "empty-items", "items": []},
            {"transaction_id": "pending-missing", "state": "pending", "items": [{"original": "/missing", "trash_name": "t_missing", "kind": "file"}]},
            {"transaction_id": "pending-existing", "state": "pending", "items": [{"original": "/exists.txt", "trash_name": "t_existing", "kind": "file"}]},
            {"transaction_id": "pending-parent-fail", "state": "pending", "items": [{"original": "/blocked/a.txt", "trash_name": "t_parent_fail", "kind": "file"}]},
            {"transaction_id": "pending-move-fail", "state": "pending", "items": [{"original": "/locked/a.txt", "trash_name": "t_move_fail", "kind": "file"}]},
            {"transaction_id": "committed", "user": "bob", "created": 1, "items": [{"original": "/committed.txt", "trash_name": "t_committed", "kind": "file"}]}
        ]);
        std::fs::write(index_path(&root), serde_json::to_string(&records).unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(index_path(&root))
                .unwrap()
                .matches("transaction_id")
                .count(),
            17
        );

        set_mode(&root.join("locked"), 0o500);
        let store = new_store(&root);
        set_mode(&root.join("locked"), 0o700);
        set_mode(&root.join("denied"), 0o700);
        assert_eq!(store.transaction_count(), 3);
        assert_eq!(store.payload()["count"], 3);
        assert_eq!(
            std::fs::read_to_string(root.join("exists (restored).txt")).unwrap(),
            "x"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("exists.txt")).unwrap(),
            "original"
        );
        assert!(trash_dir(&root).join("t_parent_fail").exists());
        assert!(trash_dir(&root).join("t_move_fail").exists());
        let payload = store.payload();
        let kinds: Vec<&str> = payload["transactions"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|transaction| transaction["items"].as_array().unwrap())
            .map(|item| item["kind"].as_str().unwrap())
            .collect();
        assert!(kinds.contains(&"directory"));
    }
}

#[cfg(test)]
mod injected_failure_tests {
    use super::*;

    fn resolved(root: &Path, name: &str) -> ResolvedPath {
        ResolvedPath {
            path: root.join(name),
            rel: format!("/{name}"),
        }
    }

    fn set_persist_failures(pattern: &[bool]) {
        PERSIST_FAILURES.with(|failures| {
            let mut failures = failures.borrow_mut();
            failures.clear();
            failures.extend(pattern.iter().copied());
        });
    }

    fn set_move_failures(pattern: &[bool]) {
        MOVE_FAILURES.with(|failures| {
            let mut failures = failures.borrow_mut();
            failures.clear();
            failures.extend(pattern.iter().copied());
        });
    }

    #[tokio::test]
    async fn index_failure_after_moves_rolls_every_item_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        set_persist_failures(&[false, true]);
        let err = store
            .soft_delete(
                vec![resolved(&root, "a.txt"), resolved(&root, "b.txt")],
                "alice",
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(store.transaction_count(), 0);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "b");
        let leftovers: Vec<_> = std::fs::read_dir(root.join(".xwing-trash"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name != INDEX_NAME)
            .collect();
        assert!(leftovers.is_empty(), "left in trash: {leftovers:?}");
    }

    #[tokio::test]
    async fn failed_rollback_after_a_move_error_is_logged_and_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        set_move_failures(&[false, true, true]);
        let err = store
            .soft_delete(
                vec![resolved(&root, "a.txt"), resolved(&root, "b.txt")],
                "alice",
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(store.transaction_count(), 0);
        assert!(!root.join("a.txt").exists());
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "b");
        assert_eq!(
            std::fs::read_dir(root.join(".xwing-trash"))
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name() != INDEX_NAME)
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn failed_rollback_after_a_commit_index_error_is_logged() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        set_persist_failures(&[false, true]);
        set_move_failures(&[false, false, true]);
        let err = store
            .soft_delete(
                vec![resolved(&root, "a.txt"), resolved(&root, "b.txt")],
                "alice",
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(store.transaction_count(), 0);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
        assert!(!root.join("b.txt").exists());
    }

    #[tokio::test]
    async fn multi_item_restore_rolls_back_on_partial_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let store = TrashStore::new(root.clone(), root.join(".xwing-trash"));
        let outcome = store
            .soft_delete(
                vec![resolved(&root, "a.txt"), resolved(&root, "b.txt")],
                "alice",
                None,
            )
            .await
            .unwrap();
        assert!(!root.join("a.txt").exists());
        assert!(!root.join("b.txt").exists());

        set_move_failures(&[false, true]);
        let err = store
            .restore(&outcome.transaction_id, None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!root.join("a.txt").exists());
        assert!(!root.join("b.txt").exists());
        assert_eq!(store.transaction_count(), 1);

        // Now allow moves to succeed, but fail persist() after both moves succeed.
        set_persist_failures(&[true]);
        let err = store
            .restore(&outcome.transaction_id, None)
            .await
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!root.join("a.txt").exists());
        assert!(!root.join("b.txt").exists());
        assert_eq!(store.transaction_count(), 1);

        // Clean restore now succeeds for both items.
        let restored = store.restore(&outcome.transaction_id, None).await.unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "b");
    }
}
