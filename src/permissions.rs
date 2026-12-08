//! Facts an administrator needs when the operating system denies a file
//! operation. This mirrors the JSON shape used by the Python error page.

use std::path::Path;

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
pub struct NodeSpec<'a> {
    pub role: &'a str,
    pub path: &'a Path,
    pub requires: &'a [&'static str],
}

pub fn read_context(root: &Path, target: &Path) -> Value {
    let is_dir = target.is_dir();
    let requires: &[&str] = if is_dir {
        &["read", "execute"]
    } else {
        &["read"]
    };
    build(
        root,
        "Read file or folder",
        "Read permission on the target, and execute permission on its parent.",
        &[
            NodeSpec {
                role: "Target",
                path: target,
                requires,
            },
            NodeSpec {
                role: "Parent",
                path: target.parent().unwrap_or(root),
                requires: &["execute"],
            },
        ],
    )
}

pub fn write_context(root: &Path, target: &Path) -> Value {
    build(
        root,
        "Upload",
        "Write and execute permission on the destination folder.",
        &[NodeSpec {
            role: "Destination folder",
            path: target.parent().unwrap_or(root),
            requires: &["write", "execute"],
        }],
    )
}

pub fn mkdir_context(root: &Path, target: &Path) -> Value {
    build(
        root,
        "Create folder",
        "Write and execute permission on the folder's parent.",
        &[NodeSpec {
            role: "Parent",
            path: target.parent().unwrap_or(root),
            requires: &["write", "execute"],
        }],
    )
}

pub fn delete_context(root: &Path, target: &Path, trash: &Path) -> Value {
    build(
        root,
        "Delete",
        "Write and execute permission on the item's parent folder, and a writable xwing trash folder.",
        &[
            NodeSpec {
                role: "Target",
                path: target,
                requires: &[],
            },
            NodeSpec {
                role: "Parent",
                path: target.parent().unwrap_or(root),
                requires: &["write", "execute"],
            },
            NodeSpec {
                role: "xwing trash",
                path: trash,
                requires: &["write", "execute"],
            },
        ],
    )
}

pub fn transfer_context(
    root: &Path,
    operation: &'static str,
    source: &Path,
    destination: Option<&Path>,
) -> Value {
    let mut nodes = vec![
        NodeSpec {
            role: "Source",
            path: source,
            requires: &["read"],
        },
        NodeSpec {
            role: "Source parent",
            path: source.parent().unwrap_or(root),
            requires: &["write", "execute"],
        },
    ];
    if let Some(destination) = destination {
        nodes.push(NodeSpec {
            role: "Destination parent",
            path: destination.parent().unwrap_or(root),
            requires: &["write", "execute"],
        });
    }
    build(
        root,
        operation,
        "Write and execute permission on the source and destination parent folders.",
        &nodes,
    )
}

fn build(root: &Path, operation: &str, requirement: &str, nodes: &[NodeSpec<'_>]) -> Value {
    let process = process_identity(root);
    let parsed: Vec<Value> = nodes.iter().map(|node| node_value(root, node)).collect();
    let reason = reason_for(&parsed, process["user"].as_str().unwrap_or("unknown"));
    json!({
        "operation": operation,
        "requirement": requirement,
        "reason": reason,
        "process": process,
        "nodes": parsed,
    })
}

fn process_identity(_root: &Path) -> Value {
    #[cfg(unix)]
    {
        use nix::unistd::{Group, User, getegid, geteuid};
        let uid = geteuid();
        let gid = getegid();
        let user = account_name(
            User::from_uid(uid).ok().flatten().map(|entry| entry.name),
            uid.as_raw(),
        );
        let group = account_name(
            Group::from_gid(gid).ok().flatten().map(|entry| entry.name),
            gid.as_raw(),
        );
        #[cfg(not(target_vendor = "apple"))]
        let groups = {
            use nix::unistd::getgroups;
            getgroups()
                .unwrap_or_default()
                .into_iter()
                .map(|group_id| {
                    account_name(
                        Group::from_gid(group_id)
                            .ok()
                            .flatten()
                            .map(|entry| entry.name),
                        group_id.as_raw(),
                    )
                })
                .collect::<Vec<_>>()
        };
        #[cfg(target_vendor = "apple")]
        let groups = vec![group.clone()];
        json!({"user": user, "group": group, "groups": groups})
    }
    #[cfg(not(unix))]
    {
        json!({"user": "unknown", "group": "unknown", "groups": []})
    }
}

fn node_value(root: &Path, spec: &NodeSpec<'_>) -> Value {
    let display = display_path(root, spec.path);
    let mut node = json!({
        "role": spec.role,
        "path": display,
        "requires": spec.requires,
        "exists": false,
    });
    let Ok(metadata) = std::fs::symlink_metadata(spec.path) else {
        return node;
    };
    let file_type = metadata.file_type();
    let kind = if file_type.is_symlink() {
        "symlink"
    } else if file_type.is_dir() {
        "directory"
    } else if file_type.is_file() {
        "file"
    } else {
        "other"
    };
    let (uid, gid, mode) = unix_ids(&metadata);
    let (owner, group) = names(uid, gid);
    let access = json!({
        "read": can_access(spec.path, "read"),
        "write": can_access(spec.path, "write"),
        "execute": can_access(spec.path, "execute"),
    });
    node = json!({
        "role": spec.role,
        "path": display,
        "requires": spec.requires,
        "exists": true,
        "kind": kind,
        "owner": owner,
        "group": group,
        "uid": uid,
        "gid": gid,
        "mode": format!("{mode:04o}"),
        "symbolic": symbolic(mode, kind),
        "access": access,
    });
    node
}

fn unix_ids(metadata: &std::fs::Metadata) -> (u32, u32, u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        return (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777);
    }
    #[allow(unreachable_code)]
    {
        let _ = metadata;
        (0, 0, 0o644)
    }
}

fn names(uid: u32, gid: u32) -> (String, String) {
    #[cfg(unix)]
    {
        use nix::unistd::{Gid, Group, Uid, User};
        let owner = User::from_uid(Uid::from_raw(uid))
            .ok()
            .flatten()
            .map(|entry| entry.name)
            .unwrap_or_else(|| uid.to_string());
        let group = Group::from_gid(Gid::from_raw(gid))
            .ok()
            .flatten()
            .map(|entry| entry.name)
            .unwrap_or_else(|| gid.to_string());
        return (owner, group);
    }
    #[allow(unreachable_code)]
    (uid.to_string(), gid.to_string())
}

fn can_access(path: &Path, access: &str) -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
    {
        use nix::unistd::AccessFlags;
        let flag = match access {
            "read" => AccessFlags::R_OK,
            "write" => AccessFlags::W_OK,
            "execute" => AccessFlags::X_OK,
            _ => return false,
        };
        nix::unistd::eaccess(path, flag).is_ok()
    }
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "freebsd", target_os = "android"))
    ))]
    {
        let Ok(metadata) = std::fs::metadata(path) else {
            return false;
        };
        let (uid, gid, mode) = unix_ids(&metadata);
        use nix::unistd::{getegid, geteuid};
        let bits = permission_bits(geteuid().as_raw(), getegid().as_raw(), uid, gid, mode);
        match access {
            "read" => bits & 0o4 != 0,
            "write" => bits & 0o2 != 0,
            "execute" => bits & 0o1 != 0,
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        // Unix mode bits do not describe Windows ACLs. Treat an existing path
        // as accessible; the diagnostic reports the ACL gap rather than
        // denying a request based on a synthetic mode.
        let _ = access;
        std::fs::metadata(path).is_ok()
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn account_name(name: Option<String>, id: u32) -> String {
    name.unwrap_or_else(|| id.to_string())
}

#[allow(dead_code)] // Linux uses eaccess; the mode-bit path is for macOS and the tests.
fn permission_bits(process_uid: u32, process_gid: u32, uid: u32, gid: u32, mode: u32) -> u32 {
    if process_uid == uid {
        (mode >> 6) & 0o7
    } else if process_gid == gid {
        (mode >> 3) & 0o7
    } else {
        mode & 0o7
    }
}

fn reason_for(nodes: &[Value], process_user: &str) -> String {
    for node in nodes {
        if !node["exists"].as_bool().unwrap_or(false) {
            continue;
        }
        let access = &node["access"];
        let missing: Vec<&str> = node["requires"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|bit| !access[*bit].as_bool().unwrap_or(false))
            .collect();
        if !missing.is_empty() {
            return format!(
                "The xwing process account {process_user:?} lacks {} permission on the {} {}.",
                join_and(&missing),
                node["role"].as_str().unwrap_or("target").to_lowercase(),
                node["path"].as_str().unwrap_or("")
            );
        }
    }
    "The operating system denied the operation despite the reported mode bits. An ACL, mount option, immutable flag, or another security layer may apply.".to_string()
}

fn join_and(values: &[&str]) -> String {
    match values {
        [] => "required".to_string(),
        [one] => (*one).to_string(),
        [first, second] => format!("{first} and {second}"),
        _ => {
            let (last, rest) = values.split_last().expect("non-empty");
            format!("{} and {last}", rest.join(", "))
        }
    }
}

fn display_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        "/".to_string()
    } else if relative.is_absolute() {
        relative.to_string_lossy().to_string()
    } else {
        format!("/{}", relative.to_string_lossy().replace('\\', "/"))
    }
}

fn symbolic(mode: u32, kind: &str) -> String {
    let type_char = match kind {
        "directory" => 'd',
        "symlink" => 'l',
        _ => '-',
    };
    let mut output = String::with_capacity(10);
    output.push(type_char);
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        output.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        output.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        output.push(if bits & 0o1 != 0 { 'x' } else { '-' });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbolic_mode_is_posix_like() {
        assert_eq!(symbolic(0o644, "file"), "-rw-r--r--");
        assert_eq!(symbolic(0o755, "directory"), "drwxr-xr-x");
        assert_eq!(symbolic(0o777, "symlink"), "lrwxrwxrwx");
        assert_eq!(symbolic(0o000, "other"), "----------");
    }

    #[cfg(unix)]
    #[test]
    fn display_path_is_root_relative() {
        let root = Path::new("/srv/data");
        assert_eq!(display_path(root, root), "/");
        assert_eq!(display_path(root, &root.join("a/b.txt")), "/a/b.txt");
        assert_eq!(display_path(root, Path::new("/other/x")), "/other/x");
    }

    #[test]
    fn join_and_is_readable() {
        assert_eq!(join_and(&[]), "required");
        assert_eq!(join_and(&["read"]), "read");
        assert_eq!(join_and(&["read", "execute"]), "read and execute");
        assert_eq!(
            join_and(&["read", "write", "execute"]),
            "read, write and execute"
        );
    }

    #[test]
    fn contexts_have_the_expected_nodes() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("file.txt");
        std::fs::write(&target, b"x").unwrap();
        let read = read_context(root.path(), &target);
        assert_eq!(read["operation"], "Read file or folder");
        assert_eq!(read["nodes"][0]["path"], "/file.txt");
        std::fs::create_dir(root.path().join("folder")).unwrap();
        let read = read_context(root.path(), &root.path().join("folder"));
        assert_eq!(read["nodes"][0]["kind"], "directory");
        assert!(read["process"]["user"].as_str().is_some());
        let write = write_context(root.path(), &target);
        assert_eq!(write["operation"], "Upload");
        let mkdir = mkdir_context(root.path(), &root.path().join("new"));
        assert_eq!(mkdir["operation"], "Create folder");
        let delete = delete_context(root.path(), &target, &root.path().join(".trash"));
        assert_eq!(delete["operation"], "Delete");
        let transfer = transfer_context(
            root.path(),
            "Copy",
            &target,
            Some(&root.path().join("dest")),
        );
        assert_eq!(transfer["operation"], "Copy");
        assert_eq!(transfer["nodes"].as_array().unwrap().len(), 3);
        let transfer = transfer_context(root.path(), "Move", &target, None);
        assert_eq!(transfer["nodes"].as_array().unwrap().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn missing_nodes_are_reported_not_guessed() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("gone.txt");
        let context = read_context(root.path(), &missing);
        assert_eq!(context["nodes"][0]["exists"], false);
        assert_eq!(context["nodes"][0]["path"], "/gone.txt");
        let reasons = context["reason"].as_str().unwrap();
        assert!(reasons.contains("operating system"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let blocked = root.path().join("blocked.txt");
            std::fs::write(&blocked, b"x").unwrap();
            std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let context = read_context(root.path(), &blocked);
            let reasons = context["reason"].as_str().unwrap();
            assert!(reasons.contains("lacks"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn every_kind_symbolic_name_and_access_path_is_covered() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(!can_access(&file, "write"));
        assert!(!can_access(&file, "bad"));
        assert!(can_access(Path::new("/etc/passwd"), "read"));
        assert!(!can_access(Path::new("/etc/passwd"), "write"));
        assert!(!can_access(Path::new("/definitely/missing/xwing"), "read"));
        assert_eq!(symbolic(0o777, "directory"), "drwxrwxrwx");
        assert_eq!(symbolic(0o777, "symlink"), "lrwxrwxrwx");
        assert_eq!(symbolic(0o600, "other"), "-rw-------");
        assert_eq!(names(u32::MAX, u32::MAX).0, u32::MAX.to_string());
        assert_eq!(names(u32::MAX, 4_000_000_000).1, "4000000000".to_string());

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let context = read_context(dir.path(), &link);
        assert_eq!(context["nodes"][0]["kind"], "symlink");

        let socket = dir.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let context = read_context(dir.path(), &socket);
        assert_eq!(context["nodes"][0]["kind"], "other");
    }

    #[test]
    fn account_names_fall_back_to_numeric_ids() {
        assert_eq!(account_name(Some("alice".to_string()), 1000), "alice");
        assert_eq!(account_name(None, 1000), "1000");
    }

    #[test]
    fn permission_bits_cover_owner_group_and_other() {
        assert_eq!(permission_bits(1, 2, 1, 2, 0o640), 0o6);
        assert_eq!(permission_bits(1, 2, 9, 2, 0o640), 0o4);
        assert_eq!(permission_bits(1, 2, 9, 9, 0o640), 0o0);
    }

    #[cfg(unix)]
    #[test]
    fn mode_bits_feed_access_for_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("private.txt");
        std::fs::write(&target, b"x").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o000)).unwrap();
        let context = read_context(root.path(), &target);
        let access = &context["nodes"][0]["access"];
        assert_eq!(access["read"], false);
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}
