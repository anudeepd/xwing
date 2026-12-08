//! URL-to-filesystem resolution with traversal and symlink containment.

use std::path::{Component, Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};

use crate::config::Settings;
use crate::error::{AppError, AppResult};

/// Everything except RFC 3986 unreserved characters is encoded. Python's
/// `quote(value, safe="")` produces the same path segments.
const PATH_SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

#[derive(Clone, Debug)]
pub struct ResolvedPath {
    pub path: PathBuf,
    pub rel: String,
}

impl ResolvedPath {
    pub fn is_root(&self) -> bool {
        self.rel == "/"
    }

    pub fn display(&self) -> &str {
        &self.rel
    }
}

/// Resolve a decoded relative URL path under `root`.
///
/// `follow_final=false` keeps the final symlink itself, which is what DELETE,
/// MOVE, and COPY must act on. Parent components are always resolved and must
/// stay inside the root.
pub fn resolve(settings: &Settings, raw: &str, follow_final: bool) -> AppResult<ResolvedPath> {
    let clean = clean_relative(raw)?;
    let candidate = settings.root_dir.join(&clean);
    let resolved = if follow_final {
        resolve_following(&settings.root_dir, &candidate)?
    } else {
        resolve_keeping_final(&settings.root_dir, &candidate)?
    };
    if !is_within(&settings.root_dir, &resolved) {
        return Err(AppError::forbidden("Forbidden"));
    }
    let rel = rel_path(&settings.root_dir, &resolved);
    Ok(ResolvedPath {
        path: resolved,
        rel,
    })
}

fn clean_relative(raw: &str) -> AppResult<PathBuf> {
    if raw.contains('\0') {
        return Err(AppError::bad_request("Invalid path"));
    }
    let mut clean = PathBuf::new();
    for part in raw.trim_start_matches('/').split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(AppError::forbidden("Forbidden"));
        }
        clean.push(part);
    }
    Ok(clean)
}

fn resolve_following(root: &Path, candidate: &Path) -> AppResult<PathBuf> {
    match std::fs::canonicalize(candidate) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // A broken final symlink, or a path that does not exist yet. Walk to
            // the nearest existing ancestor, verify it, then append the tail.
            resolve_missing(root, candidate)
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            Err(AppError::forbidden("Forbidden"))
        }
        Err(err) => Err(AppError::from_io(&err, "Could not resolve that path")),
    }
}

fn resolve_keeping_final(root: &Path, candidate: &Path) -> AppResult<PathBuf> {
    if candidate == root {
        return Ok(root.to_path_buf());
    }
    let parent = candidate.parent().unwrap_or(root);
    let name = candidate
        .file_name()
        .ok_or_else(|| AppError::bad_request("Invalid path"))?;
    let parent = resolve_missing(root, parent)?;
    Ok(parent.join(name))
}

fn canonicalize_existing(path: &Path) -> AppResult<Option<PathBuf>> {
    match std::fs::canonicalize(path) {
        Ok(path) => Ok(Some(path)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AppError::from_io(&err, "Could not resolve that path")),
    }
}

fn resolve_missing(root: &Path, candidate: &Path) -> AppResult<PathBuf> {
    let mut ancestor = candidate.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Some(resolved) = canonicalize_existing(&ancestor)? {
            if !is_within(root, &resolved) {
                return Err(AppError::forbidden("Forbidden"));
            }
            let mut result = resolved;
            for part in tail.iter().rev() {
                result.push(part);
            }
            return Ok(result);
        }
        let Some(name) = ancestor.file_name() else {
            return Err(AppError::forbidden("Forbidden"));
        };
        tail.push(name.to_os_string());
        ancestor.pop();
    }
}

pub fn is_within(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
}

pub fn rel_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    if rel.as_os_str().is_empty() {
        return "/".to_string();
    }
    format!("/{}", rel.to_string_lossy().replace('\\', "/"))
}

pub fn url_path(root: &Path, path: &Path, trailing_slash: bool) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut encoded = String::from("/");
    if !rel.as_os_str().is_empty() {
        let mut first = true;
        for component in rel.components() {
            if let Component::Normal(name) = component {
                if !first {
                    encoded.push('/');
                }
                first = false;
                encoded.push_str(&quote_name(&name.to_string_lossy()));
            }
        }
    }
    if trailing_slash && !encoded.ends_with('/') {
        encoded.push('/');
    }
    encoded
}

pub fn quote_name(name: &str) -> String {
    utf8_percent_encode(name, PATH_SEGMENT).to_string()
}

pub fn decode_url_path(raw: &str) -> AppResult<String> {
    percent_decode_str(raw)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| AppError::bad_request("Invalid path encoding"))
}

/// Percent-decode a Destination header. Accepts an absolute URI, a
/// scheme-relative URI with no path (invalid), or a path.
pub fn destination_path(header: &str) -> AppResult<String> {
    if header.trim().is_empty() {
        return Err(AppError::bad_request(
            "Missing or invalid Destination header",
        ));
    }
    let path = if header.starts_with("//") {
        return Err(AppError::bad_request(
            "Missing or invalid Destination header",
        ));
    } else if header.starts_with('/') {
        header.to_string()
    } else {
        let parsed = url::Url::parse(header)
            .map_err(|_| AppError::bad_request("Missing or invalid Destination header"))?;
        parsed.path().to_string()
    };
    decode_url_path(&path)
}

pub fn is_ignored_component(name: &str) -> bool {
    if name.starts_with("._") {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        ".ds_store"
            | "thumbs.db"
            | "desktop.ini"
            | "ehthumbs.db"
            | "__macosx"
            | ".spotlight-v100"
            | ".temporaryitems"
            | ".trashes"
            | ".fseventsd"
            | ".xwing-uploads"
    )
}

pub fn is_ignored_path(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .into_iter()
        .flat_map(|rel| rel.components())
        .any(|component| match component {
            Component::Normal(name) => is_ignored_component(&name.to_string_lossy()),
            _ => false,
        })
}

pub fn is_sensitive_path(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .into_iter()
        .flat_map(|rel| rel.components())
        .any(|component| match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                name == ".env" || name.starts_with(".env.")
            }
            _ => false,
        })
}

pub fn is_staging_name(name: &str) -> bool {
    name.contains(".upload-part-")
}

pub fn is_stale_staging_name(name: &str) -> bool {
    let Some((_, id)) = name.rsplit_once(".upload-part-") else {
        return false;
    };
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn dedupe_top_level(paths: Vec<ResolvedPath>) -> Vec<ResolvedPath> {
    let mut sorted = paths;
    sorted.sort_by_key(|item| item.path.components().count());
    let mut result: Vec<ResolvedPath> = Vec::new();
    for item in sorted {
        if result.iter().any(|kept| item.path.starts_with(&kept.path)) {
            continue;
        }
        result.push(item);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_is_rejected() {
        assert!(clean_relative("../etc/passwd").is_err());
        assert!(clean_relative("a/../../etc").is_err());
        assert!(clean_relative("/a/./b//c").is_ok());
        assert!(clean_relative("nul\0byte").is_err());
    }

    #[test]
    fn quotes_like_python_quote_safe_empty() {
        assert_eq!(quote_name("hello world"), "hello%20world");
        assert_eq!(quote_name("a/b"), "a%2Fb");
        assert_eq!(quote_name("résumé.txt"), "r%C3%A9sum%C3%A9.txt");
        assert_eq!(quote_name("keep-._~"), "keep-._~");
        assert_eq!(quote_name("100%.txt"), "100%25.txt");
    }

    #[test]
    fn ignored_and_sensitive_names() {
        assert!(is_ignored_component(".DS_Store"));
        assert!(is_ignored_component("._resource"));
        assert!(!is_ignored_component(".gitignore"));
        assert!(!is_ignored_component("normal.txt"));
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;
    use crate::config::Settings;

    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file.txt"), b"x").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        (dir, settings)
    }

    #[test]
    fn resolves_root_and_nested_paths() {
        let (_dir, settings) = settings();
        let root = resolve(&settings, "", false).unwrap();
        assert_eq!(root.rel, "/");
        assert_eq!(root.display(), "/");
        assert_eq!(resolve(&settings, "", true).unwrap().rel, "/");
        assert_eq!(resolve(&settings, "/sub/", true).unwrap().rel, "/sub");
        assert_eq!(
            resolve(&settings, "file.txt", true).unwrap().rel,
            "/file.txt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_missing_handles_escapes_loops_and_locked_parents() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (dir, settings) = settings();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, settings.root_dir.join("escape-dir")).unwrap();
        assert!(resolve(&settings, "escape-dir/missing.txt", true).is_err());

        symlink("loop", settings.root_dir.join("loop")).unwrap();
        assert!(resolve(&settings, "loop", true).is_err());
        assert!(resolve(&settings, "loop/missing", true).is_err());

        let locked = settings.root_dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let nested = resolve(&settings, "locked/missing/file.txt", false);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(nested.is_err());

        let loop_path = settings.root_dir.join("loop");
        assert!(canonicalize_existing(&loop_path).is_err());
        assert!(resolve_missing(&settings.root_dir, &loop_path).is_err());
        assert!(resolve_missing(&settings.root_dir, Path::new("")).is_err());
        assert!(resolve_missing(&settings.root_dir, Path::new("/")).is_err());
    }

    #[test]
    fn keeping_final_rejects_paths_without_a_file_name() {
        let (_dir, settings) = settings();
        assert_eq!(
            resolve_keeping_final(&settings.root_dir, &settings.root_dir).unwrap(),
            settings.root_dir
        );
        assert!(resolve_keeping_final(&settings.root_dir, Path::new("/")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_a_final_symlink_for_delete_but_follows_it_for_read() {
        let (_dir, settings) = settings();
        std::os::unix::fs::symlink("file.txt", settings.root_dir.join("link")).unwrap();
        let followed = resolve(&settings, "link", true).unwrap();
        assert_eq!(followed.path, settings.root_dir.join("file.txt"));
        let kept = resolve(&settings, "link", false).unwrap();
        assert_eq!(kept.path, settings.root_dir.join("link"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_an_escaping_symlink() {
        let (_dir, settings) = settings();
        std::os::unix::fs::symlink("/etc/passwd", settings.root_dir.join("escape")).unwrap();
        assert!(resolve(&settings, "escape", true).is_err());
        assert!(resolve(&settings, "escape", false).is_ok());
    }

    #[test]
    fn url_and_destination_helpers() {
        let root = Path::new("/srv/x");
        assert_eq!(url_path(root, root, true), "/");
        assert_eq!(url_path(root, &root.join("a b"), true), "/a%20b/");
        assert_eq!(destination_path("/a%20b").unwrap(), "/a b");
        assert_eq!(destination_path("http://host/a%20b?x=1").unwrap(), "/a b");
        assert!(destination_path("//host/a").is_err());
        assert!(destination_path("").is_err());
        assert!(destination_path("not a url").is_err());
    }

    #[test]
    fn ignored_and_sensitive_components_are_component_wise() {
        let root = Path::new("/srv/x");
        assert!(is_ignored_path(root, &root.join("a/.DS_Store")));
        assert!(!is_ignored_path(root, &root.join("a/DS_Store.txt")));
        assert!(is_sensitive_path(root, &root.join("a/.env")));
        assert!(is_sensitive_path(root, &root.join("a/.env.local")));
        assert!(!is_sensitive_path(root, &root.join("a/env")));
        assert!(is_staging_name(".a.upload-part-x"));
        assert!(is_stale_staging_name(
            ".a.upload-part-0123456789abcdef0123456789abcdef"
        ));
        assert!(!is_stale_staging_name(".a.upload-part-nope"));
        assert!(!is_stale_staging_name("plain-file"));
    }

    #[test]
    fn top_level_dedupe_removes_children_and_duplicates() {
        let root = Path::new("/srv/x");
        let parent = ResolvedPath {
            path: root.join("a"),
            rel: "/a".to_string(),
        };
        let child = ResolvedPath {
            path: root.join("a/b"),
            rel: "/a/b".to_string(),
        };
        let duplicate = parent.clone();
        let result = dedupe_top_level(vec![child, duplicate, parent]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].rel, "/a");
    }
    #[test]
    fn ignored_and_sensitive_checks_skip_non_normal_components() {
        let root = Path::new("/root");
        assert!(!is_ignored_path(root, Path::new("/other/.DS_Store")));
        assert!(!is_sensitive_path(root, Path::new("/other/.env")));
        assert!(!is_ignored_path(root, Path::new("/root/..")));
        assert!(!is_sensitive_path(root, Path::new("/root/..")));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_rejects_nul_invalid_encoding_and_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, settings) = settings();
        assert_eq!(decode_url_path("a%00b").unwrap(), "a\0b");
        assert!(clean_relative("a\0b").is_err());
        assert!(decode_url_path("%FF").is_err());
        let locked = settings.root_dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = resolve(&settings, "locked/file.txt", true);
        let nested = resolve(&settings, "locked/missing/file.txt", false);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
        assert!(nested.is_err());
        assert!(!is_within(
            &settings.root_dir,
            Path::new("/definitely/outside")
        ));
        assert_eq!(quote_name(""), "");
    }

    #[test]
    fn top_level_dedupe_keeps_the_shortest_path() {
        let make = |path: &str| ResolvedPath {
            path: PathBuf::from(path),
            rel: path.trim_start_matches('/').to_string(),
        };
        let result = dedupe_top_level(vec![
            make("/root/a/b"),
            make("/root/a"),
            make("/root/a"),
            make("/root/c"),
        ]);
        assert_eq!(result.len(), 2);
        assert!(result.iter().any(|item| item.path == Path::new("/root/a")));
        assert!(result.iter().any(|item| item.path == Path::new("/root/c")));
    }
}
