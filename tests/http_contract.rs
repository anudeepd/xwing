#![cfg_attr(windows, allow(dead_code))]

//! End-to-end HTTP contract tests against the real binary.

#[cfg(feature = "ldap")]
mod ldap_support;

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};

struct Work {
    _dir: tempfile::TempDir,
    root: PathBuf,
    users: PathBuf,
    audit: PathBuf,
}

impl Work {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("hello.txt"), b"hello world\n").expect("hello");
        std::fs::create_dir(root.join("sub")).expect("sub");
        std::fs::write(root.join("sub/a.txt"), b"nested\n").expect("nested");
        std::fs::write(root.join("page.html"), b"<h1>page</h1>").expect("page");
        let large: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
        std::fs::write(root.join("large.bin"), &large).expect("large");
        std::fs::write(root.join("large.txt"), vec![b'a'; 128 * 1024]).expect("large text");
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  \"*\": rwd\n  bob: r\n").expect("users");
        let audit = dir.path().join("audit.db");
        Self {
            _dir: dir,
            root,
            users,
            audit,
        }
    }
}

struct Server {
    child: Child,
    base: String,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // SIGTERM runs the graceful shutdown path and lets a coverage
            // build flush its profile. SIGKILL would lose both.
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status();
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn spawn(work: &Work, port: u16, require_auth: bool) -> Server {
    let log = work._dir.path().join(format!("server-{port}.log"));
    let out = std::fs::File::create(&log).expect("log");
    let err = out.try_clone().expect("log clone");
    let mut command = Command::new(env!("CARGO_BIN_EXE_xwing"));
    command
        .arg("serve")
        .arg("--root")
        .arg(&work.root)
        .arg("--users-config")
        .arg(&work.users)
        .arg("--audit-db")
        .arg(&work.audit)
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open")
        .arg("--trusted-auth-proxy")
        .arg("127.0.0.1/32")
        .arg("--admin-user")
        .arg("alice")
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    if require_auth {
        command.arg("--require-auth");
    }
    let child = command.spawn().expect("spawn xwing");
    Server {
        child,
        base: format!("http://127.0.0.1:{port}"),
        log,
    }
}

async fn wait_ready(server: &mut Server) -> bool {
    let client = Client::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(response) = client
            .get(format!("{}/_xwing/healthz", server.base))
            .header("X-Forwarded-Proto", "https")
            .send()
            .await
            && response.status().is_success()
        {
            return true;
        }
        if let Ok(Some(_)) = server.child.try_wait() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

async fn start(work: &Work, require_auth: bool) -> Server {
    for _ in 0..10 {
        let port = free_port();
        let mut server = spawn(work, port, require_auth);
        if wait_ready(&mut server).await {
            return server;
        }
        let log = std::fs::read_to_string(&server.log).unwrap_or_default();
        eprintln!("retrying after early exit on port {port}:\n{log}");
    }
    panic!("xwing did not become ready after 10 attempts");
}

#[cfg(feature = "ldap")]
fn spawn_ldap(work: &Work, port: u16, ldap: &std::path::Path) -> Server {
    let log = work._dir.path().join(format!("server-{port}.log"));
    let out = std::fs::File::create(&log).expect("log");
    let err = out.try_clone().expect("log clone");
    let child = Command::new(env!("CARGO_BIN_EXE_xwing"))
        .arg("serve")
        .arg("--root")
        .arg(&work.root)
        .arg("--users-config")
        .arg(&work.users)
        .arg("--audit-db")
        .arg(&work.audit)
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open")
        .arg("--ldap-config")
        .arg(ldap)
        .arg("--admin-user")
        .arg("alice")
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn xwing with ldap");
    Server {
        child,
        base: format!("http://127.0.0.1:{port}"),
        log,
    }
}

#[cfg(feature = "ldap")]
async fn start_ldap(work: &Work, ldap: &std::path::Path) -> Server {
    for _ in 0..10 {
        let port = free_port();
        let mut server = spawn_ldap(work, port, ldap);
        if wait_ready(&mut server).await {
            return server;
        }
        let log = std::fs::read_to_string(&server.log).unwrap_or_default();
        eprintln!("retrying LDAP server after early exit on port {port}:\n{log}");
    }
    panic!("xwing with LDAP did not become ready after 10 attempts");
}

fn auth(request: reqwest::RequestBuilder, user: &str) -> reqwest::RequestBuilder {
    request.header("X-Forwarded-User", user)
}

async fn json(response: reqwest::Response) -> Value {
    let status = response.status();
    let bytes = response.bytes().await.expect("body");
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "invalid JSON ({status}): {err}: {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[tokio::test]
async fn browser_download_and_ranges() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = client
        .get(format!("{}/", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = response.text().await.unwrap();
    assert!(html.contains("id=\"xwing-bootstrap\""));
    assert!(html.contains("/static/assets/app-"));

    let response = client
        .get(format!("{}/", server.base))
        .header("Accept", "application/vnd.xwing.directory+json")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/vnd.xwing.directory+json")
    );
    let bootstrap = json(response).await;
    assert_eq!(bootstrap["version"], 1);
    assert_eq!(bootstrap["path"], "/");
    assert_eq!(bootstrap["permissions"]["write"], true);
    let files = bootstrap["files"].as_array().unwrap();
    assert!(files.iter().any(|file| file["name"] == "hello.txt"
        && file["path"] == "/hello.txt"
        && file["kind"] == "file"
        && file["editable"] == true));
    assert!(files.iter().any(|file| file["name"] == "sub"
        && file["path"] == "/sub/"
        && file["kind"] == "directory"));

    let response = client
        .get(format!("{}/sub/", server.base))
        .header("Accept", "application/vnd.xwing.directory+json")
        .send()
        .await
        .unwrap();
    let bootstrap = json(response).await;
    assert_eq!(bootstrap["files"][0]["path"], "/sub/a.txt");
    assert_eq!(bootstrap["breadcrumbs"][1]["path"], "/sub/");

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "hello world\n");

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("Range", "bytes=0-4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers().get("content-range").unwrap(),
        "bytes 0-4/12"
    );
    assert_eq!(response.bytes().await.unwrap(), b"hello".to_vec());

    let response = client
        .head(format!("{}/hello.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("content-length").unwrap(), "12");
    let etag = response
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(response.bytes().await.unwrap().is_empty());
    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("If-None-Match", etag)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("Range", "bytes=999-")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        response.headers().get("content-range").unwrap(),
        "bytes */12"
    );

    let response = client
        .get(format!("{}/", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    let csp = response
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("default-src 'self'"));

    let expected: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
    let response = client
        .get(format!("{}/large.bin", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("content-length").unwrap(), "262144");
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        expected.as_slice()
    );

    let response = client
        .get(format!("{}/large.bin", server.base))
        .header("Range", "bytes=65536-131071")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        &expected[65536..131072]
    );

    let response = client
        .get(format!("{}/large.txt", server.base))
        .header("Accept-Encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    #[cfg(unix)]
    {
        // The sendfile path bypasses compression. Windows uses the buffered
        // path, where the compression layer may legitimately gzip the body.
        assert!(response.headers().get("content-encoding").is_none());
        assert_eq!(response.headers().get("content-length").unwrap(), "131072");
    }

    let response = client
        .head(format!("{}/large.txt", server.base))
        .header("Accept-Encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    #[cfg(unix)]
    {
        assert!(response.headers().get("content-encoding").is_none());
        assert_eq!(response.headers().get("content-length").unwrap(), "131072");
    }

    let response = client
        .get(format!("{}/page.html", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:"
    );
    assert_eq!(
        response.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
}

#[tokio::test]
async fn write_editor_delete_restore() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = auth(client.put(format!("{}/new.txt", server.base)), "alice")
        .body("created by PUT")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read_to_string(work.root.join("new.txt")).unwrap(),
        "created by PUT"
    );

    let response = client
        .get(format!("{}/new.txt?edit", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let csp = response
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("'nonce-"));
    let html = response.text().await.unwrap();
    assert!(html.contains("\"content\":\"created by PUT\""));
    assert!(html.contains("data-can-write=\"true\""));

    let response = auth(client.delete(format!("{}/new.txt", server.base)), "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let deleted = json(response).await;
    let transaction = deleted["transaction_id"].as_str().unwrap().to_string();
    assert!(!work.root.join("new.txt").exists());

    let response = auth(
        client.post(format!("{}/api/restore/{transaction}", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(work.root.join("new.txt")).unwrap(),
        "created by PUT"
    );

    let response = auth(client.put(format!("{}/forbidden.txt", server.base)), "bob")
        .body("no write")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn webdav_methods() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = auth(
        client.request(
            Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/", server.base),
        ),
        "alice",
    )
    .header("Depth", "1")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::MULTI_STATUS);
    assert_eq!(response.headers().get("dav").unwrap(), "1, 2");
    let xml = response.text().await.unwrap();
    assert!(xml.contains("<D:href>/hello.txt</D:href>"));
    assert!(xml.contains("<D:href>/sub/</D:href>"));

    let response = auth(
        client.request(
            Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/", server.base),
        ),
        "alice",
    )
    .header("Depth", "infinity")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = auth(
        client.request(
            Method::from_bytes(b"LOCK").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("lock-token").is_some());
    assert!(response.text().await.unwrap().contains("lockdiscovery"));

    let response = auth(
        client.request(
            Method::from_bytes(b"UNLOCK").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/made", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(work.root.join("made").is_dir());

    let response = auth(
        client.request(
            Method::from_bytes(b"COPY").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/copied.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(work.root.join("copied.txt")).unwrap(),
        "hello world\n"
    );

    let response = auth(
        client.request(
            Method::from_bytes(b"MOVE").unwrap(),
            format!("{}/copied.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/moved.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(work.root.join("moved.txt").is_file());
    assert!(!work.root.join("copied.txt").exists());

    let response = auth(
        client.request(
            Method::from_bytes(b"COPY").unwrap(),
            format!("{}/missing.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/never.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn resumable_upload_binary_and_multipart() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let body = b"resumable upload payload";
    let digest = sha256_hex(body);
    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({
        "upload_key": "test-key-12345678",
        "filename": "chunked.txt",
        "size": body.len(),
        "dir": "/",
        "fingerprint": {"name": "chunked.txt", "size": body.len()},
    }))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let init = json(response).await;
    let id = init["upload_id"].as_str().unwrap().to_string();
    assert_eq!(init["state"], "open");
    assert_eq!(init["chunk_policy"]["max_concurrency"], 2);

    let response = auth(
        client.post(format!(
            "{}/_upload/{id}/chunk?offset=0&sha256={digest}&length={}",
            server.base,
            body.len()
        )),
        "alice",
    )
    .body(body.to_vec())
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let chunk = json(response).await;
    assert_eq!(chunk["received"], body.len());
    assert_eq!(chunk["ranges"], json!([[0, body.len()]]));

    let response = auth(
        client.post(format!("{}/_upload/{id}/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(work.root.join("chunked.txt")).unwrap(),
        body.to_vec()
    );

    // Idempotent complete.
    let response = auth(
        client.post(format!("{}/_upload/{id}/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // A chunk may not extend past its declared window and overwrite a
    // credited range. Commit the tail, then try a long body with a tiny
    // declaration that would cover the tail.
    let full = b"0123456789ABCDEFGHIJ";
    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({
        "upload_key": "overlap-guard-12345678",
        "filename": "guarded.bin",
        "size": full.len(),
        "dir": "/",
    }))
    .send()
    .await
    .unwrap();
    let init = json(response).await;
    let guarded = init["upload_id"].as_str().unwrap().to_string();
    let tail = &full[10..];
    let response = auth(
        client.post(format!(
            "{}/_upload/{guarded}/chunk?offset=10&sha256={}&length=10",
            server.base,
            sha256_hex(tail)
        )),
        "alice",
    )
    .body(tail.to_vec())
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bad = b"XXXXXXXXXXXXXXXXXXXX";
    let response = auth(
        client.post(format!(
            "{}/_upload/{guarded}/chunk?offset=0&sha256={}&length=5",
            server.base,
            sha256_hex(bad)
        )),
        "alice",
    )
    .body(bad.to_vec())
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let head = &full[..10];
    let response = auth(
        client.post(format!(
            "{}/_upload/{guarded}/chunk?offset=0&sha256={}&length=10",
            server.base,
            sha256_hex(head)
        )),
        "alice",
    )
    .body(head.to_vec())
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.post(format!("{}/_upload/{guarded}/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(work.root.join("guarded.bin")).unwrap(),
        full.to_vec()
    );

    // Multipart transport.
    let second = b"multipart upload payload";
    let digest = sha256_hex(second);
    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({
        "upload_key": "test-key-87654321",
        "filename": "multi.txt",
        "size": second.len(),
        "dir": "/",
    }))
    .send()
    .await
    .unwrap();
    let init = json(response).await;
    let id = init["upload_id"].as_str().unwrap().to_string();
    let form = reqwest::multipart::Form::new()
        .text("offset", "0")
        .text("length", second.len().to_string())
        .text("sha256", digest)
        .part(
            "file",
            reqwest::multipart::Part::bytes(second.to_vec()).file_name("multi.txt"),
        );
    let response = auth(
        client.post(format!("{}/_upload/{id}/chunk?offset=0", server.base)),
        "alice",
    )
    .multipart(form)
    .send()
    .await
    .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    let response = auth(
        client.post(format!("{}/_upload/{id}/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(work.root.join("multi.txt")).unwrap(),
        second.to_vec()
    );
}

#[tokio::test]
async fn route_method_matrix_never_panics() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();
    let paths = [
        "/",
        "/hello.txt",
        "/sub",
        "/sub/",
        "/missing",
        "/page.html",
        "/.env",
        "/%2e%2e/etc/passwd",
        "/admin",
        "/api/admin/users",
        "/api/admin/metrics",
        "/api/admin/activity",
        "/api/admin/trash",
        "/_upload/init",
        "/_upload/missing",
        "/_upload/missing/chunk",
        "/_upload/missing/complete",
        "/_bulk/zip",
        "/_bulk/delete",
        "/api/restore/missing",
        "/_xwing/metrics",
        "/_xwing/readyz",
    ];
    let methods = [
        "GET", "HEAD", "OPTIONS", "POST", "PUT", "DELETE", "PROPFIND", "MKCOL", "COPY", "MOVE",
        "LOCK", "UNLOCK",
    ];
    for path in paths {
        for method in methods {
            let mut request = client.request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}{path}", server.base),
            );
            if matches!(method, "POST" | "PUT") {
                request = request.body("{}");
            }
            if matches!(method, "COPY" | "MOVE") {
                request = request.header("Destination", "/copied.txt");
            }
            let response = auth(request, "alice").send().await.unwrap();
            assert!(
                response.status().as_u16() < 500,
                "{method} {path} returned {}",
                response.status()
            );
        }
    }
}

#[tokio::test]
async fn webdav_error_paths() {
    let work = Work::new();
    std::fs::write(work.root.join(".env"), b"SECRET=1").unwrap();
    std::fs::create_dir(work.root.join("existing")).unwrap();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = auth(
        client
            .request(
                Method::from_bytes(b"PROPFIND").unwrap(),
                format!("{}/", server.base),
            )
            .header("Depth", "bad"),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::MULTI_STATUS);

    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/existing", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/missing/child", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    for method in ["COPY", "MOVE"] {
        let response = auth(
            client.request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}/hello.txt", server.base),
            ),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{method} no dest"
        );

        let response = auth(
            client
                .request(
                    Method::from_bytes(method.as_bytes()).unwrap(),
                    format!("{}/hello.txt", server.base),
                )
                .header("Destination", "/../outside.txt"),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert!(response.status().is_client_error(), "{method} bad dest");

        let response = auth(
            client
                .request(
                    Method::from_bytes(method.as_bytes()).unwrap(),
                    format!("{}/missing.txt", server.base),
                )
                .header("Destination", "/never.txt"),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} missing");
    }

    let response = auth(client.delete(format!("{}/.env", server.base)), "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = auth(client.get(format!("{}/.env", server.base)), "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn upload_protocol_error_paths() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    for body in [
        json!([1, 2, 3]),
        json!({"filename": "..", "size": 1, "dir": "/"}),
        json!({"filename": ".env", "size": 1, "dir": "/"}),
        json!({"filename": "x.txt", "size": "big", "dir": "/"}),
    ] {
        let response = auth(
            client.post(format!("{}/_upload/init", server.base)),
            "alice",
        )
        .json(&body)
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
    }

    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({"filename": "x.txt", "size": 1, "dir": "/missing"}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({"filename": "x.txt", "size": 1, "dir": "/.xwing-uploads"}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({"filename": "sub", "size": 1, "dir": "/"}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({"filename": "valid.txt", "size": 4, "dir": "/"}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let session = json(response).await["upload_id"]
        .as_str()
        .unwrap()
        .to_string();

    for path in [
        format!("/_upload/{session}"),
        "/_upload/missing".to_string(),
    ] {
        let response = auth(client.get(format!("{}{path}", server.base)), "alice")
            .send()
            .await
            .unwrap();
        if path.contains("missing") {
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        } else {
            assert_eq!(response.status(), StatusCode::OK);
        }
    }

    let response = auth(
        client.put(format!("{}/_upload/{session}", server.base)),
        "alice",
    )
    .body("x")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);

    let response = auth(
        client.post(format!("{}/_upload/{session}/chunk", server.base)),
        "alice",
    )
    .body("x")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!(
            "{}/_upload/{session}/chunk?offset=0&sha256={}&length=0",
            server.base,
            sha256_hex(b"")
        )),
        "alice",
    )
    .body("")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!("{}/_upload/{session}/chunk", server.base)),
        "alice",
    )
    .header("Content-Type", "multipart/form-data; boundary=x")
    .body("--x--\r\n")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!("{}/_upload/missing/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.delete(format!("{}/_upload/missing", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.get(format!("{}/_upload/diagnostics", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn security_boundaries_and_require_auth() {
    let work = Work::new();
    std::fs::write(work.root.join(".env"), b"SECRET=1").unwrap();
    std::fs::write(work.root.join(".DS_Store"), b"metadata").unwrap();
    let server = start(&work, false).await;
    let client = Client::new();

    for path in [
        "%2e%2e/etc/passwd",
        "..%2fetc%2fpasswd",
        "sub/../../etc/passwd",
    ] {
        let response = client
            .get(format!("{}/{path}", server.base))
            .send()
            .await
            .unwrap();
        assert!(
            matches!(
                response.status(),
                StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
            ),
            "{path} returned {}",
            response.status()
        );
    }

    let response = client
        .get(format!("{}/.env", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = auth(client.put(format!("{}/.env", server.base)), "alice")
        .body("SECRET=2")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read(work.root.join(".env")).unwrap(), b"SECRET=1");

    let response = auth(client.put(format!("{}/.DS_Store", server.base)), "alice")
        .body("ignored")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = client
        .get(format!("{}/.env", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    drop(server);

    let server = start(&work, true).await;
    let response = client
        .get(format!("{}/hello.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("X-Forwarded-User", "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let style_url = xwing::templates::asset("style.css");
    let response = client
        .get(format!("{}{}", server.base, style_url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn protocol_matrix() {
    let work = Work::new();
    std::fs::write(work.root.join("zero.txt"), b"").unwrap();
    std::fs::write(work.root.join(".DS_Store"), b"metadata").unwrap();
    std::fs::write(work.root.join(".env"), b"SECRET=1").unwrap();
    std::fs::create_dir(work.root.join("nested")).unwrap();
    std::fs::write(work.root.join("nested/.env.local"), b"SECRET=2").unwrap();
    let server = start(&work, false).await;
    let client = Client::new();

    for path in [
        "/_xwing/healthz",
        "/_xwing/readyz",
        "/favicon.svg",
        "/static/favicon.svg",
    ] {
        let response = client
            .get(format!("{}{path}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let response = client
        .get(format!("{}/_xwing/metrics", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get(format!("{}/static/nope.js", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = client
        .request(Method::OPTIONS, format!("{}/", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("dav").is_some());
    assert!(response.headers().get("allow").is_some());

    let response = client
        .head(format!("{}/", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    for (method, expected) in [
        ("PUT", StatusCode::CONFLICT),
        ("DELETE", StatusCode::FORBIDDEN),
        ("MKCOL", StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let response = auth(
            client.request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}/", server.base),
            ),
            "alice",
        )
        .body("x")
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), expected, "root {method}");
    }
    for method in ["COPY", "MOVE"] {
        let response = auth(
            client.request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}/", server.base),
            ),
            "alice",
        )
        .header("Destination", "/root-copy")
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "root {method}");
    }

    let response = auth(client.get(format!("{}/admin", server.base)), "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("admin-bootstrap"));
    let response = client
        .head(format!("{}/hello.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let last_modified = response
        .headers()
        .get("last-modified")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("If-Modified-Since", last_modified)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("Range", "bytes=-5")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.bytes().await.unwrap(), b"orld\n".to_vec());
    let response = client
        .get(format!("{}/hello.txt", server.base))
        .header("Range", "bytes=0-1,3-4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get(format!("{}/zero.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap().len(), 0);

    for path in ["/.env", "/nested/.env.local"] {
        let response = client
            .get(format!("{}{path}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let response = auth(client.put(format!("{}/.env", server.base)), "alice")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = auth(client.put(format!("{}/.DS_Store", server.base)), "alice")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = auth(client.delete(format!("{}/.DS_Store", server.base)), "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/made2", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/made2", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let response = auth(
        client.request(
            Method::from_bytes(b"MKCOL").unwrap(),
            format!("{}/missing/child", server.base),
        ),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = auth(
        client.request(
            Method::from_bytes(b"COPY").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/copy2.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = auth(
        client.request(
            Method::from_bytes(b"COPY").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/copy2.txt")
    .header("Overwrite", "F")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::PRECONDITION_FAILED);
    let response = auth(
        client.request(
            Method::from_bytes(b"MOVE").unwrap(),
            format!("{}/copy2.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = auth(
        client.request(
            Method::from_bytes(b"MOVE").unwrap(),
            format!("{}/copy2.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/moved2.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = client
        .request(
            Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/hello.txt", server.base),
        )
        .header("Depth", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MULTI_STATUS);
    let response = client
        .request(
            Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/missing", server.base),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = client
        .request(
            Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/", server.base),
        )
        .header("Depth", "infinity")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = auth(
        client.get(format!("{}/_xwing/metrics", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.get(format!("{}/api/admin/trash", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.post(format!("{}/api/admin/trash/restore", server.base)),
        "alice",
    )
    .json(&json!({"transaction_ids": []}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = auth(
        client.delete(format!("{}/api/admin/trash", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.get(format!(
            "{}/api/admin/activity?scope=all&limit=5",
            server.base
        )),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.delete(format!(
            "{}/api/admin/activity?older_than_days=3650",
            server.base
        )),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let init = |filename: &str, size: u64, dir: &str| {
        auth(
            client.post(format!("{}/_upload/init", server.base)),
            "alice",
        )
        .json(&json!({"filename": filename, "size": size, "dir": dir}))
        .send()
    };
    let response = init(".env", 1, "/").await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = init(".DS_Store", 1, "/").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["ignored"], true);
    let response = init("x.txt", 1, "/missing").await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = init("sub", 1, "/").await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = init("big.txt", u64::MAX, "/").await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let response = auth(
        client.get(format!("{}/_upload/{}", server.base, "a".repeat(32))),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = auth(
        client.put(format!("{}/_upload/{}", server.base, "a".repeat(32))),
        "alice",
    )
    .body("x")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);
    let response = auth(
        client.delete(format!("{}/_upload/{}", server.base, "a".repeat(32))),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.post(format!("{}/_upload/init", server.base)),
        "alice",
    )
    .json(&json!({"filename": "incomplete.txt", "size": 4, "dir": "/"}))
    .send()
    .await
    .unwrap();
    let session = json(response).await["upload_id"]
        .as_str()
        .unwrap()
        .to_string();
    let response = auth(
        client.post(format!("{}/_upload/{session}/complete", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = auth(
        client.post(format!("{}/_upload/{session}/chunk?offset=0", server.base)),
        "alice",
    )
    .body("test")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = auth(
        client.post(format!(
            "{}/_upload/{session}/chunk?offset=99&sha256={}&length=4",
            server.base,
            sha256_hex(b"test")
        )),
        "alice",
    )
    .body("test")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = auth(
        client.post(format!(
            "{}/_upload/{session}/chunk?offset=0&sha256={}&length=4",
            server.base,
            sha256_hex(b"nope")
        )),
        "alice",
    )
    .body("test")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = auth(
        client.delete(format!("{}/_upload/{session}", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn permission_denial_includes_filesystem_context() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();
    let locked = work.root.join("locked.txt");
    std::fs::write(&locked, b"secret").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if nix::unistd::geteuid().is_root() {
            return;
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let response = client
            .get(format!("{}/locked.txt", server.base))
            .header("Accept", "application/json")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = json(response).await;
        assert_eq!(body["detail"], "Permission denied");
        assert_eq!(body["technical"]["operation"], "Read file or folder");
        assert!(body["technical"]["nodes"][0]["exists"].as_bool().unwrap());
        assert_eq!(body["technical"]["nodes"][0]["path"], "/locked.txt");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn write_paths_report_permission_context() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let dir = work.root.join("readonly");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("file.txt"), b"x").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let response = auth(
            client.put(format!("{}/readonly/new.txt", server.base)),
            "alice",
        )
        .body("x")
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = json(response).await;
        assert_eq!(body["technical"]["operation"], "Upload");
        assert!(body["technical"]["nodes"][0]["path"] == "/readonly");

        let response = auth(
            client.request(
                Method::from_bytes(b"MKCOL").unwrap(),
                format!("{}/readonly/newdir", server.base),
            ),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            json(response).await["technical"]["operation"],
            "Create folder"
        );

        let response = auth(
            client.delete(format!("{}/readonly/file.txt", server.base)),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(json(response).await["technical"]["operation"], "Delete");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn zip_copy_overwrite_and_diagnostics() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = auth(client.post(format!("{}/_bulk/zip", server.base)), "alice")
        .json(&json!({"paths": ["/sub/", "/hello.txt"], "base": "/"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.bytes().await.unwrap();
    let names = zip_names(&bytes);
    assert!(names.contains(&"sub/".to_string()));
    assert!(names.contains(&"sub/a.txt".to_string()));
    assert!(names.contains(&"hello.txt".to_string()));

    let response = client
        .get(format!("{}/sub/?zip", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let names = zip_names(&response.bytes().await.unwrap());
    assert_eq!(names, vec!["a.txt".to_string()]);

    std::fs::write(work.root.join("other.txt"), b"old content").unwrap();
    let response = auth(
        client.request(
            Method::from_bytes(b"COPY").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/other.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read_to_string(work.root.join("other.txt")).unwrap(),
        "hello world\n"
    );

    let response = auth(
        client.get(format!("{}/api/admin/trash", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let trash = json(response).await;
    assert!(trash["count"].as_u64().unwrap() >= 1);
    assert!(trash["transactions"].as_array().unwrap().iter().any(|tx| {
        tx["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "/other.txt")
    }));

    let response = auth(
        client.request(
            Method::from_bytes(b"MOVE").unwrap(),
            format!("{}/hello.txt", server.base),
        ),
        "alice",
    )
    .header("Destination", "/other.txt")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!work.root.join("hello.txt").exists());
    assert_eq!(
        std::fs::read_to_string(work.root.join("other.txt")).unwrap(),
        "hello world\n"
    );

    let too_many: Vec<String> = (0..501).map(|index| format!("/f{index}")).collect();
    let response = auth(
        client.post(format!("{}/_bulk/delete", server.base)),
        "alice",
    )
    .json(&json!({"paths": too_many}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!("{}/_upload/diagnostics", server.base)),
        "alice",
    )
    .json(&json!({"event": "success", "transport": "binary_post", "status": 200}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.get(format!("{}/_upload/diagnostics", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["reports"].as_array().unwrap().len(), 1);

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(work.root.join("page.html"), work.root.join("inside-link"))
            .unwrap();
        std::os::unix::fs::symlink("/etc/passwd", work.root.join("outside-link")).unwrap();
        let response = client
            .get(format!("{}/inside-link", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = client
            .get(format!("{}/outside-link", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = auth(
            client.delete(format!("{}/outside-link", server.base)),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!work.root.join("outside-link").exists());
        assert!(std::path::Path::new("/etc/passwd").exists());
    }
}

#[tokio::test]
async fn admin_validation_and_empty_state_paths() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = auth(
        client.get(format!("{}/api/admin/users", server.base)),
        "bob",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = auth(
        client.post(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .header("Content-Type", "application/json")
    .body("not json")
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .json(&json!({"username": "bad/name", "permissions": {}}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.post(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .json(&json!({"username": "new-user", "permissions": {"read": true}}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = auth(
        client.post(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .json(&json!({
        "username": "renamed",
        "original_username": "new-user",
        "permissions": {"read": true, "write": true},
    }))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let payload = json(response).await;
    assert_eq!(payload["ldap_synced"], false);

    let response = auth(
        client.delete(format!("{}/api/admin/users/missing", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.post(format!("{}/api/admin/trash/restore", server.base)),
        "alice",
    )
    .json(&json!({"transaction_ids": []}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.delete(format!("{}/api/admin/trash/missing", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = auth(
        client.post(format!("{}/api/admin/trash/missing/restore", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    for query in ["scope=bad", "limit=bad"] {
        let response = auth(
            client.get(format!("{}/api/admin/activity?{query}", server.base)),
            "alice",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }

    let response = auth(
        client.delete(format!(
            "{}/api/admin/activity?older_than_days=0",
            server.base
        )),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = auth(
        client.delete(format!(
            "{}/api/admin/activity?older_than_days=36500",
            server.base
        )),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[test]
fn require_auth_without_a_trusted_proxy_fails_closed() {
    let work = Work::new();
    let output = Command::new(env!("CARGO_BIN_EXE_xwing"))
        .arg("serve")
        .arg("--root")
        .arg(&work.root)
        .arg("--port")
        .arg(free_port().to_string())
        .arg("--no-open")
        .arg("--require-auth")
        .output()
        .expect("run xwing");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--trusted-auth-proxy"),
        "unexpected stderr: {stderr}"
    );
}

#[tokio::test]
async fn permissions_reload_and_readiness() {
    let work = Work::new();
    let server = start(&work, false).await;
    let client = Client::new();

    let response = client
        .get(format!("{}/_xwing/readyz", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = auth(client.put(format!("{}/bob.txt", server.base)), "bob")
        .body("first")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    std::fs::write(&work.users, "users:\n  \"*\": rwd\n  bob: rw\n").unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let response = auth(client.put(format!("{}/bob.txt", server.base)), "bob")
        .body("second")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read_to_string(work.root.join("bob.txt")).unwrap(),
        "second"
    );

    let response = auth(client.delete(format!("{}/bob.txt", server.base)), "bob")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn bulk_admin_and_trash_restart() {
    let work = Work::new();
    let port = free_port();
    let mut server = spawn(&work, port, false);
    assert!(wait_ready(&mut server).await);
    let client = Client::new();

    let response = auth(client.post(format!("{}/_bulk/zip", server.base)), "alice")
        .json(&json!({"paths": ["/sub/", "/hello.txt"], "base": "/"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/zip"
    );
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"));

    let response = auth(
        client.post(format!("{}/_bulk/delete", server.base)),
        "alice",
    )
    .json(&json!({"paths": ["/hello.txt"]}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = auth(
        client.get(format!("{}/api/admin/trash", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let trash = json(response).await;
    assert_eq!(trash["count"], 1);
    let transaction = trash["transactions"][0]["transaction_id"]
        .as_str()
        .unwrap()
        .to_string();

    let response = auth(
        client.get(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    let users = json(response).await;
    assert_eq!(users["users"][0]["username"], "bob");
    assert_eq!(users["default"]["write"], true);

    let response = auth(
        client.post(format!("{}/api/admin/users", server.base)),
        "alice",
    )
    .json(&json!({
        "username": "carol",
        "permissions": {"read": true, "write": true, "delete": false},
    }))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let users = json(response).await;
    assert!(
        users["users"]
            .as_array()
            .unwrap()
            .iter()
            .any(|user| user["username"] == "carol")
    );

    let response = auth(
        client.get(format!("{}/api/admin/metrics", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let metrics = json(response).await;
    assert!(metrics["storage"]["files"].as_u64().unwrap() >= 2);

    let response = auth(client.put(format!("{}/audit.txt", server.base)), "alice")
        .header("Content-Type", "text/plain; charset=utf-8")
        .body("hello audit")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = auth(client.post(format!("{}/audit-note", server.base)), "alice")
        .header("Content-Type", "text/plain; charset=utf-8")
        .body("hello audit")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let response = auth(client.post(format!("{}/secret.json", server.base)), "alice")
        .header("Content-Type", "application/json")
        .body(r#"{"password":"hunter2","token":"abc","keep":true}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let deadline = Instant::now() + Duration::from_secs(5);
    let events = loop {
        let response = auth(
            client.get(format!(
                "{}/api/admin/activity?scope=all&limit=100",
                server.base
            )),
            "alice",
        )
        .send()
        .await
        .unwrap();
        let events = json(response).await;
        let found = events["events"].as_array().is_some_and(|events| {
            let has = |method: &str, path: &str| {
                events
                    .iter()
                    .any(|event| event["method"] == method && event["path"] == path)
            };
            has("upload", "/audit.txt") && has("POST", "/audit-note") && has("POST", "/secret.json")
        });
        if found || Instant::now() >= deadline {
            break events;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        !events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["method"] == "PUT" && event["path"] == "/audit.txt")
    );
    let upload_event = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["method"] == "upload" && event["path"] == "/audit.txt")
        .expect("semantic upload audit event");
    assert!(
        !upload_event["details"]
            .as_str()
            .unwrap_or("")
            .contains("hello audit")
    );
    let text_event = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["method"] == "POST" && event["path"] == "/audit-note")
        .expect("text POST audit event");
    assert_eq!(text_event["details"], "hello audit");
    let secret_event = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["method"] == "POST" && event["path"] == "/secret.json")
        .expect("json POST audit event");
    let details = secret_event["details"].as_str().unwrap();
    assert!(details.contains("[redacted]"), "{details}");
    assert!(!details.contains("hunter2"), "{details}");
    assert!(!details.contains("\"abc\""), "{details}");
    assert!(details.contains("\"keep\":true"), "{details}");

    // Restart the process and confirm the trash index survives.
    drop(server);
    let mut server = spawn(&work, free_port(), false);
    assert!(wait_ready(&mut server).await);
    let response = auth(
        client.get(format!("{}/api/admin/trash", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let trash = json(response).await;
    assert_eq!(trash["count"], 1);
    assert_eq!(trash["transactions"][0]["transaction_id"], transaction);

    let response = auth(
        client.post(format!(
            "{}/api/admin/trash/{transaction}/restore",
            server.base
        )),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(work.root.join("hello.txt")).unwrap(),
        "hello world\n"
    );

    let response = auth(
        client.get(format!("{}/api/admin/activity?scope=all", server.base)),
        "alice",
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let reader = std::io::Cursor::new(bytes.to_vec());
    let mut archive = zip::ZipArchive::new(reader).expect("valid zip");
    let mut names = Vec::new();
    for index in 0..archive.len() {
        names.push(archive.by_index(index).unwrap().name().to_string());
    }
    names
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

#[cfg(feature = "ldap")]
fn csrf_from_html(html: &str) -> String {
    let marker = "name=\"csrf_token\" value=\"";
    let start = html.find(marker).expect("csrf field") + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

#[cfg(feature = "ldap")]
fn form_body(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

#[cfg(feature = "ldap")]
fn no_redirect_client() -> Client {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

#[cfg(feature = "ldap")]
async fn login_form(
    client: &Client,
    base: &str,
    username: &str,
    password: &str,
) -> (reqwest::Response, String) {
    let login = client
        .get(format!("{base}/_auth/login"))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let csrf = csrf_from_html(&login.text().await.unwrap());
    let body = form_body(&[
        ("username", username),
        ("password", password),
        ("csrf_token", &csrf),
        ("redirect", "/"),
    ]);
    let response = client
        .post(format!("{base}/_auth/login"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Origin", base)
        .header("Referer", format!("{base}/_auth/login"))
        .body(body)
        .send()
        .await
        .unwrap();
    (response, csrf)
}

#[cfg(feature = "ldap")]
#[tokio::test]
async fn embedded_ldap_login_basic_webdav_admin_and_idle_timeout() {
    let work = Work::new();
    std::fs::write(&work.users, "users:\n  \"*\": rwd\n  bob: r\n  dave: r\n").unwrap();
    let ldap = ldap_support::MockLdap::start().await;
    let config_path = work._dir.path().join("ldap.yaml");
    std::fs::write(&config_path, ldap_support::ldap_yaml(&ldap.url, 2)).unwrap();
    let server = start_ldap(&work, &config_path).await;
    let client = no_redirect_client();

    let response = client
        .get(format!("{}/_xwing/healthz", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get(format!("{}/favicon.svg", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get(format!("{}/_xwing/metrics", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = client
        .get(format!("{}/", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.starts_with("/_auth/login?redirect="));

    let login_page = client
        .get(format!("{}/_auth/login", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(login_page.status(), StatusCode::OK);
    assert!(
        login_page
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("'nonce-")
    );
    assert_eq!(login_page.headers().get("x-frame-options").unwrap(), "DENY");
    assert_eq!(
        login_page.headers().get("cache-control").unwrap(),
        "no-store"
    );
    assert!(
        login_page
            .text()
            .await
            .unwrap()
            .contains("name=\"csrf_token\"")
    );

    let (response, _) = login_form(&client, &server.base, "alice", "wrong").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("error=invalid"));
    let response = client
        .get(format!("{}{}", server.base, location))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("Invalid username"));

    let (response, _) = login_form(&client, &server.base, "alice", "alice-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let session_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(session_cookie.starts_with("xwing_session="));

    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &session_cookie)
        .header("X-Forwarded-User", "mallory")
        .header("Accept", "application/vnd.xwing.directory+json")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bootstrap = json(response).await;
    assert_eq!(bootstrap["user"]["name"], "alice");
    assert_eq!(bootstrap["user"]["authenticated"], true);
    assert_eq!(bootstrap["admin"], true);

    let response = client
        .get(format!("{}/admin", server.base))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .get(format!("{}/_xwing/metrics", server.base))
        .header("Cookie", &session_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .basic_auth("alice", Some("alice-secret"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "hello world\n");

    let response = client
        .request(
            reqwest::Method::from_bytes(b"PROPFIND").unwrap(),
            format!("{}/", server.base),
        )
        .basic_auth("alice", Some("alice-secret"))
        .header("Depth", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MULTI_STATUS);
    let xml = response.text().await.unwrap();
    assert!(xml.contains("<D:href>/hello.txt</D:href>"));

    let response = client
        .get(format!("{}/hello.txt", server.base))
        .basic_auth("bob", Some("bob-secret"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let (response, _) = login_form(&client, &server.base, "carol", "carol-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let carol_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let response = client
        .get(format!("{}/admin", server.base))
        .header("Cookie", &carol_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let (response, _) = login_form(&client, &server.base, "dave", "dave-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let dave_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let (response, _) = login_form(&client, &server.base, "alice", "alice-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let admin_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let response = client
        .get(format!("{}/admin", server.base))
        .header("Cookie", &admin_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let admin_html = response.text().await.unwrap();
    assert!(
        admin_html.contains("\"ldapConfigured\":true")
            || admin_html.contains("\"ldapConfigured\": true"),
        "admin bootstrap must report live LDAP sync"
    );

    let response = client
        .delete(format!("{}/api/admin/users/dave", server.base))
        .header("Cookie", &admin_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let deleted = json(response).await;
    assert_eq!(deleted["revoked_sessions"], 1);
    assert_eq!(deleted["ldap_synced"], true);
    let ldap_document: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    let allowed = ldap_document["ldap"]["allowed_users"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(serde_yaml::Value::as_str)
        .collect::<Vec<_>>();
    assert_eq!(allowed, vec!["alice", "bob"]);

    let (response, _) = login_form(&client, &server.base, "dave", "dave-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("error=invalid"));
    let response = client
        .get(format!("{}{}", server.base, location))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("Invalid username or password")
    );

    let response = client
        .post(format!("{}/api/admin/users", server.base))
        .header("Cookie", &admin_cookie)
        .json(&json!({
            "username": "carol",
            "permissions": {"read": true, "write": false, "delete": false},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let upserted = json(response).await;
    assert_eq!(upserted["ldap_synced"], true);
    let ldap_document: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    let allowed = ldap_document["ldap"]["allowed_users"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(serde_yaml::Value::as_str)
        .collect::<Vec<_>>();
    assert_eq!(allowed, vec!["alice", "bob", "carol"]);
    let (response, _) = login_form(&client, &server.base, "carol", "carol-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &dave_cookie)
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    tokio::time::sleep(Duration::from_millis(2200)).await;
    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &session_cookie)
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        response
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/_auth/login")
    );

    let (response, _) = login_form(&client, &server.base, "alice", "alice-secret").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let response = client
        .post(format!("{}/_auth/logout", server.base))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .header("Referer", format!("{}/", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers().get("location").unwrap(), "/_auth/login");
    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &cookie)
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[cfg(feature = "ldap")]
#[tokio::test]
async fn embedded_ldap_secure_cookies_require_forwarded_https() {
    let work = Work::new();
    let ldap = ldap_support::MockLdap::start().await;
    let config_path = work._dir.path().join("ldap-secure.yaml");
    let config = ldap_support::ldap_yaml(&ldap.url, 0).replace(
        "secure_cookies: false",
        "secure_cookies: true\n  trusted_proxies: [\"127.0.0.1/32\"]",
    );
    std::fs::write(&config_path, config).unwrap();
    let server = start_ldap(&work, &config_path).await;
    let client = no_redirect_client();

    let response = client
        .get(format!("{}/", server.base))
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    let response = client
        .get(format!("{}/_xwing/healthz", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    let response = client
        .get(format!("{}/_xwing/healthz", server.base))
        .header("X-Forwarded-Proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .get(format!("{}/_auth/login", server.base))
        .header("X-Forwarded-Proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let csrf = csrf_from_html(&response.text().await.unwrap());
    let form = form_body(&[
        ("username", "alice"),
        ("password", "alice-secret"),
        ("csrf_token", &csrf),
        ("redirect", "/"),
    ]);
    let response = client
        .post(format!("{}/_auth/login", server.base))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("X-Forwarded-Proto", "https")
        .header("Origin", &server.base.replace("http://", "https://"))
        .header(
            "Referer",
            format!("{}/_auth/login", server.base.replace("http://", "https://")),
        )
        .body(form)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.starts_with("__Host-xwing_session="));
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("Partitioned"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();

    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &cookie)
        .header("X-Forwarded-Proto", "https")
        .header("Accept", "application/vnd.xwing.directory+json")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["user"]["name"], "alice");

    let response = client
        .get(format!("{}/", server.base))
        .header("Cookie", &cookie)
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}
