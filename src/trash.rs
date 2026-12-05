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
            if std::fs::symlink_metadata(&item.path).is_err() {
                return Err(AppError::not_found("Selected path not found"));
            }
        }
        create_trash_dir(&self.dir)?;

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
            let kind = std::fs::symlink_metadata(&item.path)
                .map(|metadata| {
                    if metadata.is_dir() && !metadata.file_type().is_symlink() {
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
        if let Err(err) = self.persist() {
            self.transactions.write().remove(&id);
            return Err(err);
        }

        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (source, item) in &planned {
            if let Err(err) = move_path(source, &item.trash) {
                for (from, to) in moved.iter().rev() {
                    if let Err(rollback) = move_path(from, to) {
                        error!(from = %from.display(), to = %to.display(), error = %rollback, "trash rollback failed");
                    }
                }
                self.transactions.write().remove(&id);
                let _ = self.persist();
                return Err(AppError::from_io(&err, "Delete failed"));
            }
            moved.push((source.clone(), item.trash.clone()));
        }

        if let Some(transaction) = self.transactions.write().get_mut(&id) {
            transaction.pending = false;
        }
        if let Err(err) = self.persist() {
            for (from, to) in moved.iter().rev() {
                if let Err(rollback) = move_path(from, to) {
                    error!(from = %from.display(), to = %to.display(), error = %rollback, "trash rollback after index failure failed");
                }
            }
            self.transactions.write().remove(&id);
            let _ = self.persist();
            return Err(err);
        }
        Ok(DeleteOutcome {
            transaction_id: id,
            count: moved.len(),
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

        let mut restored = Vec::new();
        for item in &transaction.items {
            if std::fs::symlink_metadata(&item.trash).is_err() {
                continue;
            }
            let target = restore_candidate(&item.original, item.kind);
            if let Some(parent) = target.parent()
                && let Err(err) = std::fs::create_dir_all(parent)
            {
                self.restore_failed(transaction);
                return Err(AppError::from_io(&err, "Could not restore that item"));
            }
            if let Err(err) = move_path(&item.trash, &target) {
                self.restore_failed(transaction);
                return Err(AppError::from_io(&err, "Could not restore that item"));
            }
            restored.push(rel_path(&self.root, &target));
        }
        if let Err(err) = self.persist() {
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
        let mut deleted = 0;
        for item in &transaction.items {
            if std::fs::symlink_metadata(&item.trash).is_err() {
                continue;
            }
            if let Err(err) = remove_path(&item.trash) {
                self.transactions
                    .write()
                    .insert(transaction.id.clone(), transaction);
                return Err(AppError::from_io(&err, "Could not delete from the trash"));
            }
            deleted += 1;
        }
        self.persist()?;
        Ok(deleted)
    }

    pub async fn empty(&self) -> AppResult<(usize, usize)> {
        let _guard = self.mutation.lock().await;
        let transactions = self.transactions.read().len();
        let mut deleted = 0;
        if self.dir.exists() {
            let entries = std::fs::read_dir(&self.dir)
                .map_err(|err| AppError::from_io(&err, "Could not empty the trash"))?;
            for entry in entries.flatten() {
                if entry.file_name() == INDEX_NAME {
                    continue;
                }
                if std::fs::symlink_metadata(entry.path()).is_ok() {
                    remove_path(&entry.path())
                        .map_err(|err| AppError::from_io(&err, "Could not empty the trash"))?;
                    deleted += 1;
                }
            }
        }
        self.transactions.write().clear();
        self.persist()?;
        Ok((deleted, transactions))
    }

    pub fn payload(&self) -> Value {
        let mut transactions = Vec::new();
        for transaction in self.transactions.read().values() {
            let mut items = Vec::new();
            for item in &transaction.items {
                if std::fs::symlink_metadata(&item.trash).is_err() {
                    continue;
                }
                items.push(json!({
                    "path": rel_path(&self.root, &item.original),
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

    fn persist(&self) -> AppResult<()> {
        let records = {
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
        };
        create_trash_dir(&self.dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)
            .map_err(|err| AppError::from_io(&err, "Could not save the trash state"))?;
        serde_json::to_writer(&mut temp, &records).map_err(|err| {
            AppError::message(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Could not save the trash state: {err}"),
            )
        })?;
        use std::io::Write;
        temp.write_all(b"\n")
            .map_err(|err| AppError::from_io(&err, "Could not save the trash state"))?;
        temp.as_file_mut()
            .sync_all()
            .map_err(|err| AppError::from_io(&err, "Could not save the trash state"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = temp
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        temp.persist(&self.index)
            .map_err(|err| AppError::from_io(&err.error, "Could not save the trash state"))?;
        crate::fsutil::fsync_dir(&self.dir);
        Ok(())
    }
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
        if let Some(parent) = target.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            error!(path = %parent.display(), error = %err, "could not recreate trash rollback parent");
            ok = false;
            continue;
        }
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
    match std::fs::rename(from, to) {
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
        }
        #[cfg(not(unix))]
        {
            return Err(std::io::Error::other(
                "cross-device symlink move unsupported",
            ));
        }
        return Ok(());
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

fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn restore_candidate(original: &Path, kind: TrashKind) -> PathBuf {
    if std::fs::symlink_metadata(original).is_err() {
        return original.to_path_buf();
    }
    let parent = original.parent().unwrap_or_else(|| Path::new("/"));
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
