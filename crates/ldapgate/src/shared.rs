//! Optional cross-process revocation and rate-limit state.
//!
//! The in-memory maps stay authoritative for this process. When a path is
//! configured, each change is also written to a small JSON file under a file
//! lock, and each lookup also reads that file. A missing or corrupt file is
//! treated as empty so a damaged state file cannot lock every user out.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use fs2::FileExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tracing::warn;

const MAX_RATE_ENTRIES: usize = 10_000;

#[derive(Clone, Copy, Debug)]
pub struct RatePolicy {
    pub max_failures: u32,
    pub window_seconds: u64,
    pub lockout_seconds: u64,
}

#[derive(Clone, Debug, Default)]
pub struct RevocationStore {
    path: Option<Arc<PathBuf>>,
    entries: Arc<DashMap<String, u64>>,
}

impl RevocationStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path: path.map(Arc::new),
            entries: Arc::new(DashMap::new()),
        }
    }

    pub fn revoke(&self, key: &str, expiry: u64) {
        let now = now_unix();
        self.entries.insert(key.to_string(), expiry);
        if let Some(path) = &self.path {
            update_shared(path, |state: &mut HashMap<String, u64>| {
                state.retain(|_, expiry| *expiry > now);
                state.insert(key.to_string(), expiry);
            });
        }
    }

    pub fn revoke_user(&self, username: &str, expiry: u64) {
        self.revoke(&user_key(username), expiry);
    }

    pub fn remove(&self, key: &str) {
        self.entries.remove(key);
        if let Some(path) = &self.path {
            update_shared(path, |state: &mut HashMap<String, u64>| {
                state.remove(key);
            });
        }
    }

    pub fn remove_user(&self, username: &str) {
        self.remove(&user_key(username));
    }

    pub fn contains(&self, key: &str, now: u64) -> bool {
        if self.entries.get(key).is_some_and(|expiry| *expiry > now) {
            return true;
        }
        self.path
            .as_ref()
            .and_then(|path| read_shared::<HashMap<String, u64>>(path))
            .is_some_and(|state| state.get(key).is_some_and(|expiry| *expiry > now))
    }

    pub fn contains_user(&self, username: &str, now: u64) -> bool {
        self.contains(&user_key(username), now)
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct RateEntry {
    #[serde(default)]
    pub failures: Vec<u64>,
    #[serde(default)]
    pub locked_until: Option<u64>,
}

impl RateEntry {
    fn prune(&mut self, now: u64, window: u64) {
        self.failures
            .retain(|seen| now.saturating_sub(*seen) < window);
        if self.locked_until.is_some_and(|until| until <= now) {
            self.locked_until = None;
            self.failures.clear();
        }
    }

    fn locked_for(&self, now: u64) -> Option<u64> {
        self.locked_until
            .filter(|until| *until > now)
            .map(|until| until - now)
    }

    fn record_failure(&mut self, now: u64, policy: RatePolicy) {
        self.prune(now, policy.window_seconds);
        self.failures.push(now);
        if self.failures.len() >= policy.max_failures.max(1) as usize {
            self.locked_until = Some(now + policy.lockout_seconds.max(1));
            self.failures.clear();
        }
    }
}

#[derive(Clone, Debug)]
pub struct RateLimiter {
    path: Option<Arc<PathBuf>>,
    entries: Arc<DashMap<String, RateEntry>>,
    policy: RatePolicy,
}

impl RateLimiter {
    pub fn new(path: Option<PathBuf>, policy: RatePolicy) -> Self {
        Self {
            path: path.map(Arc::new),
            entries: Arc::new(DashMap::new()),
            policy,
        }
    }

    pub fn check(&self, ip: &str, username: &str) -> Result<(), u64> {
        let now = now_unix();
        let keys = rate_keys(ip, username);
        if let Some(path) = &self.path
            && let Some(state) = read_shared::<HashMap<String, RateEntry>>(path)
        {
            for key in &keys {
                if let Some(wait) = state.get(key).and_then(|entry| entry.locked_for(now)) {
                    return Err(wait);
                }
            }
            return Ok(());
        }
        for key in &keys {
            if let Some(entry) = self.entries.get(key)
                && let Some(wait) = entry.locked_for(now)
            {
                return Err(wait);
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, ip: &str, username: &str) {
        let now = now_unix();
        let keys = rate_keys(ip, username);
        self.cap_local(now);
        for key in &keys {
            let mut entry = self.entries.entry(key.clone()).or_default();
            entry.record_failure(now, self.policy);
        }
        if let Some(path) = &self.path {
            let policy = self.policy;
            update_shared(path, |state: &mut HashMap<String, RateEntry>| {
                prune_rate_state(state, now, policy);
                for key in &keys {
                    state
                        .entry(key.clone())
                        .or_default()
                        .record_failure(now, policy);
                }
            });
        }
    }

    pub fn record_success(&self, ip: &str, username: &str) {
        let keys = rate_keys(ip, username);
        for key in &keys {
            self.entries.remove(key);
        }
        if let Some(path) = &self.path {
            update_shared(path, |state: &mut HashMap<String, RateEntry>| {
                for key in &keys {
                    state.remove(key);
                }
            });
        }
    }

    fn cap_local(&self, now: u64) {
        if self.entries.len() <= MAX_RATE_ENTRIES {
            return;
        }
        self.entries.retain(|_, entry| {
            entry.locked_until.is_some_and(|until| until > now)
                || entry
                    .failures
                    .last()
                    .is_some_and(|seen| now.saturating_sub(*seen) < self.policy.window_seconds)
        });
        if self.entries.len() <= MAX_RATE_ENTRIES {
            return;
        }
        let mut keys = self
            .entries
            .iter()
            .map(|entry| {
                let last = entry
                    .value()
                    .failures
                    .last()
                    .copied()
                    .or(entry.value().locked_until)
                    .unwrap_or(now);
                (entry.key().clone(), last)
            })
            .collect::<Vec<_>>();
        keys.sort_by_key(|(_, last)| *last);
        let remove = self.entries.len() - MAX_RATE_ENTRIES / 2;
        for (key, _) in keys.into_iter().take(remove) {
            self.entries.remove(&key);
        }
    }
}

fn rate_keys(ip: &str, username: &str) -> Vec<String> {
    let mut keys = vec![format!("ip:{ip}")];
    if !username.trim().is_empty() {
        keys.push(format!("user:{}", username.to_ascii_lowercase()));
    }
    keys
}

fn user_key(username: &str) -> String {
    format!("user:{}", username.to_ascii_lowercase())
}

fn prune_rate_state(state: &mut HashMap<String, RateEntry>, now: u64, policy: RatePolicy) {
    state.retain(|_, entry| {
        entry.prune(now, policy.window_seconds);
        !entry.failures.is_empty() || entry.locked_until.is_some_and(|until| until > now)
    });
    if state.len() <= MAX_RATE_ENTRIES {
        return;
    }
    let mut keys = state
        .iter()
        .map(|(key, entry)| {
            let last = entry
                .failures
                .last()
                .copied()
                .or(entry.locked_until)
                .unwrap_or(now);
            (key.clone(), last)
        })
        .collect::<Vec<_>>();
    keys.sort_by_key(|(_, last)| *last);
    let remove = state.len() - MAX_RATE_ENTRIES / 2;
    for (key, _) in keys.into_iter().take(remove) {
        state.remove(&key);
    }
}

fn read_shared<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            warn!(path = %path.display(), error = %error, "ignoring corrupt shared auth state");
            None
        }
    }
}

fn update_shared<T>(path: &Path, update: impl FnOnce(&mut T))
where
    T: Default + DeserializeOwned + Serialize,
{
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if let Err(error) = std::fs::create_dir_all(parent) {
        warn!(path = %parent.display(), error = %error, "could not create shared auth state directory");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let lock_path = path.with_file_name(format!(
        "{}.lock",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("state")
    ));
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let Ok(lock) = options.open(&lock_path) else {
        warn!(path = %lock_path.display(), "could not open shared auth state lock");
        return;
    };
    if let Err(error) = lock.lock_exclusive() {
        warn!(path = %lock_path.display(), error = %error, "could not lock shared auth state");
        return;
    }
    let mut state = read_shared::<T>(path).unwrap_or_default();
    update(&mut state);
    if let Err(error) = write_state(path, &state) {
        warn!(path = %path.display(), error = %error, "could not write shared auth state");
    }
    let _ = lock.unlock();
}

fn write_state<T: Serialize>(path: &Path, state: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(state)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state");
    let temp = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&temp);
    result
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revocation_is_visible_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let first = RevocationStore::new(Some(path.clone()));
        let second = RevocationStore::new(Some(path));
        first.revoke("sid", now_unix() + 60);
        assert!(second.contains("sid", now_unix()));
        first.remove("sid");
        assert!(!second.contains("sid", now_unix()));
    }

    #[test]
    fn user_revocation_is_visible_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let first = RevocationStore::new(Some(path.clone()));
        let second = RevocationStore::new(Some(path));
        first.revoke_user("Alice", now_unix() + 60);
        assert!(second.contains_user("alice", now_unix()));
        first.remove_user("ALICE");
        assert!(!second.contains_user("alice", now_unix()));
    }

    #[test]
    fn rate_lockout_is_visible_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rate.json");
        let policy = RatePolicy {
            max_failures: 2,
            window_seconds: 60,
            lockout_seconds: 60,
        };
        let first = RateLimiter::new(Some(path.clone()), policy);
        let second = RateLimiter::new(Some(path), policy);
        first.record_failure("1.2.3.4", "alice");
        assert!(second.check("1.2.3.4", "alice").is_ok());
        first.record_failure("1.2.3.4", "alice");
        assert!(second.check("1.2.3.4", "alice").is_err());
        second.record_success("1.2.3.4", "alice");
        assert!(first.check("1.2.3.4", "alice").is_ok());
    }

    #[test]
    fn corrupt_shared_state_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rate.json");
        std::fs::write(&path, b"not json").unwrap();
        let limiter = RateLimiter::new(
            Some(path),
            RatePolicy {
                max_failures: 1,
                window_seconds: 60,
                lockout_seconds: 60,
            },
        );
        assert!(limiter.check("1.2.3.4", "alice").is_ok());
        limiter.record_failure("1.2.3.4", "alice");
        assert!(limiter.check("1.2.3.4", "alice").is_err());
    }

    #[test]
    fn expired_entries_are_not_visible() {
        let dir = tempfile::tempdir().unwrap();
        let store = RevocationStore::new(Some(dir.path().join("revoked.json")));
        store.revoke("sid", now_unix().saturating_sub(1));
        assert!(!store.contains("sid", now_unix()));
        store.revoke_user("alice", now_unix().saturating_sub(1));
        assert!(!store.contains_user("alice", now_unix()));
    }

    #[test]
    fn local_and_shared_rate_maps_are_capped() {
        let policy = RatePolicy {
            max_failures: 1,
            window_seconds: 60,
            lockout_seconds: 60,
        };
        let limiter = RateLimiter::new(None, policy);
        let now = now_unix();
        for index in 0..10_001 {
            limiter.entries.insert(
                format!("ip:10.0.0.{index}"),
                RateEntry {
                    failures: vec![now],
                    locked_until: None,
                },
            );
        }
        limiter.cap_local(now);
        assert!(limiter.entries.len() <= 5_000);
        limiter.entries.clear();
        for index in 0..10_001 {
            limiter.entries.insert(
                format!("ip:expired{index}"),
                RateEntry {
                    failures: vec![now.saturating_sub(120)],
                    locked_until: None,
                },
            );
        }
        limiter.cap_local(now);
        assert!(limiter.entries.is_empty());

        let mut state = HashMap::new();
        for index in 0..10_001 {
            state.insert(
                format!("ip:10.0.0.{index}"),
                RateEntry {
                    failures: vec![now],
                    locked_until: None,
                },
            );
        }
        prune_rate_state(&mut state, now, policy);
        assert!(state.len() <= 5_000);
    }

    #[test]
    fn a_missing_lock_directory_falls_back_to_local_state() {
        let policy = RatePolicy {
            max_failures: 1,
            window_seconds: 60,
            lockout_seconds: 60,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("rate.json");
        let limiter = RateLimiter::new(Some(path), policy);
        limiter.record_failure("1.2.3.4", "alice");
        assert!(limiter.check("1.2.3.4", "alice").is_err());
    }

    #[test]
    fn write_state_reports_a_missing_parent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("state.json");
        assert!(write_state(&path, &HashMap::from([("a".to_string(), 1_u64)])).is_err());
    }

    #[test]
    fn expired_lockouts_and_small_maps_take_the_fast_path() {
        let mut entry = RateEntry {
            failures: vec![1],
            locked_until: Some(1),
        };
        entry.prune(now_unix(), 60);
        assert!(entry.locked_until.is_none());
        let limiter = RateLimiter::new(
            None,
            RatePolicy {
                max_failures: 2,
                window_seconds: 60,
                lockout_seconds: 60,
            },
        );
        limiter.cap_local(now_unix());
        let store = RevocationStore::new(None);
        store.revoke("sid", now_unix() + 60);
        assert!(store.contains("sid", now_unix()));
    }

    #[test]
    fn shared_state_write_failures_are_logged_and_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let parent_file = dir.path().join("parent-file");
        std::fs::write(&parent_file, b"x").unwrap();
        let path = parent_file.join("state.json");
        update_shared::<HashMap<String, u64>>(&path, |_| {});
        assert!(!path.exists());

        let path = dir.path().join("state.json");
        std::fs::create_dir(&path).unwrap();
        update_shared::<HashMap<String, u64>>(&path, |state| {
            state.insert("x".to_string(), 1);
        });

        let path = dir.path().join("locked.json");
        std::fs::create_dir(path.with_file_name("locked.json.lock")).unwrap();
        update_shared::<HashMap<String, u64>>(&path, |_| {});
    }

    #[test]
    fn in_memory_fallback_still_locks() {
        let limiter = RateLimiter::new(
            None,
            RatePolicy {
                max_failures: 1,
                window_seconds: 60,
                lockout_seconds: 60,
            },
        );
        limiter.record_failure("1.2.3.4", "alice");
        assert!(limiter.check("1.2.3.4", "alice").is_err());
        limiter.record_success("1.2.3.4", "alice");
        assert!(limiter.check("1.2.3.4", "alice").is_ok());
    }
}
