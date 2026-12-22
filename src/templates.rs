//! Embedded templates and static assets. The binary is self-contained.

use std::collections::HashMap;
use std::sync::OnceLock;

use minijinja::{Environment, Value, context};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::error::{AppError, AppResult};

const INDEX_TEMPLATE: &str = include_str!("../assets/templates/index.html");
const EDITOR_TEMPLATE: &str = include_str!("../assets/templates/editor.html");
const ADMIN_TEMPLATE: &str = include_str!("../assets/templates/admin.html");
const ERROR_TEMPLATE: &str = include_str!("../assets/templates/error.html");
const LOGIN_TEMPLATE: &str = include_str!("../assets/templates/login.html");

static MANIFEST: OnceLock<HashMap<String, String>> = OnceLock::new();

pub fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.add_template("index.html", INDEX_TEMPLATE)
        .expect("embedded index template");
    env.add_template("editor.html", EDITOR_TEMPLATE)
        .expect("embedded editor template");
    env.add_template("admin.html", ADMIN_TEMPLATE)
        .expect("embedded admin template");
    env.add_template("error.html", ERROR_TEMPLATE)
        .expect("embedded error template");
    env.add_template("login.html", LOGIN_TEMPLATE)
        .expect("embedded login template");
    env.add_function("asset", |name: String| {
        minijinja::Value::from_safe_string(asset(&name))
    });
    env.add_filter("human_size", |value: u64| crate::files::human_size(value));
    env
}

pub fn asset(name: &str) -> String {
    let manifest = MANIFEST.get_or_init(|| {
        let text = include_str!("../assets/static/assets/manifest.json");
        serde_json::from_str(text).unwrap_or_default()
    });
    let hashed = manifest.get(name).map(String::as_str).unwrap_or(name);
    format!("/static/assets/{hashed}")
}

/// Serialize bootstrap data for a script tag. Escaping `<`, `>`, `&` prevents
/// a user-controlled filename from closing the tag.
fn serialization_error(err: serde_json::Error) -> AppError {
    tracing::error!(error = %err, "could not serialize template bootstrap");
    AppError::message(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
    )
}

pub fn script_json<T: Serialize>(value: &T) -> AppResult<String> {
    let text = serde_json::to_string(value).map_err(serialization_error)?;
    Ok(escape_script_json(text))
}

fn script_json_value(value: &JsonValue) -> String {
    escape_script_json(value.to_string())
}

fn escape_script_json(text: String) -> String {
    text.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

pub fn render_index<T: Serialize>(
    env: &Environment<'static>,
    bootstrap: &T,
    current_path: &str,
    user: &str,
    auth_idle_timeout: u64,
) -> AppResult<String> {
    let bootstrap_json = script_json(bootstrap)?;
    render(
        env,
        "index.html",
        context! {
            bootstrap_json,
            current_path,
            user,
            auth_idle_timeout,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_editor(
    env: &Environment<'static>,
    bootstrap: &JsonValue,
    file_path: &str,
    file_url_path: &str,
    filename: &str,
    extension: &str,
    can_write: bool,
    csp_nonce: &str,
    auth_idle_timeout: u64,
) -> AppResult<String> {
    let editor_bootstrap_json = script_json_value(bootstrap);
    render(
        env,
        "editor.html",
        context! {
            editor_bootstrap_json,
            file_path,
            file_url_path,
            filename,
            ext => extension,
            can_write,
            perms => minijinja::Value::from_serialize(serde_json::json!({"write": can_write})),
            csp_style_nonce => csp_nonce,
            auth_idle_timeout,
        },
    )
}

pub fn render_admin(
    env: &Environment<'static>,
    user: &str,
    ldap_configured: bool,
    auth_idle_timeout: u64,
) -> AppResult<String> {
    let admin_bootstrap_json = script_json_value(&serde_json::json!({
        "user": user,
        "ldapConfigured": ldap_configured,
    }));
    render(
        env,
        "admin.html",
        context! {
            admin_bootstrap_json,
            user,
            ldap_configured,
            auth_idle_timeout,
        },
    )
}

fn login_error_code(message: &str) -> &'static str {
    match message {
        "Invalid username or password." | "Invalid username or password" => "invalid",
        "Enter a username and password." | "Username and password required." => "required",
        "Too many attempts. Try again later."
        | "Too many failed attempts. Please try again later." => "locked",
        _ => "",
    }
}

fn login_error_display(message: &str) -> &str {
    match message {
        "Invalid form submission" => "Your sign-in page expired. Please try again.",
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_login(
    env: &Environment<'static>,
    app_name: &str,
    login_path: &str,
    redirect: &str,
    error: Option<&str>,
    csrf_token: &str,
    csrf_nonce: &str,
) -> AppResult<String> {
    let error_display = error.map(login_error_display).unwrap_or("");
    let error_code = error.map(login_error_code).unwrap_or("");
    render(
        env,
        "login.html",
        context! {
            app_name,
            login_path,
            redirect,
            error => error_display,
            error_code,
            csrf_token,
            csrf_nonce,
        },
    )
}

pub fn render_error(
    env: &Environment<'static>,
    title: &str,
    message: &str,
    technical: Option<&JsonValue>,
) -> AppResult<String> {
    let technical_value: Value = technical
        .cloned()
        .map(|value| Value::from_serialize(&value))
        .unwrap_or(Value::from(()));
    render(
        env,
        "error.html",
        context! {
            title,
            message,
            technical => technical_value,
        },
    )
}

fn render(env: &Environment<'static>, name: &str, context: minijinja::Value) -> AppResult<String> {
    let template = env.get_template(name).map_err(|err| {
        tracing::error!(error = %err, template = name, "template lookup failed");
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
    })?;
    template.render(context).map_err(|err| {
        tracing::error!(error = %err, template = name, "template render failed");
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Once;

    fn init_tracing() {
        INIT.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_test_writer()
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
        });
        static INIT: Once = Once::new();
    }

    #[test]
    fn every_embedded_template_renders() {
        let env = environment();
        let index =
            render_index(&env, &serde_json::json!({"version": 1}), "/", "alice", 60).unwrap();
        assert!(index.contains("xwing-bootstrap"));
        assert!(index.contains("alice"));
        let editor = render_editor(
            &env,
            &serde_json::json!({"version": 1}),
            "/a.txt",
            "/a.txt",
            "a.txt",
            "txt",
            true,
            "nonce",
            60,
        )
        .unwrap();
        assert!(editor.contains("xwing-editor-bootstrap"));
        let admin = render_admin(&env, "alice", true, 60).unwrap();
        assert!(admin.contains("admin-bootstrap"));
        assert!(admin.contains("ldapConfigured"));
        let login = render_login(
            &env,
            "X-wing",
            "/_auth/login",
            "/",
            Some("bad"),
            "csrf",
            "nonce",
        )
        .unwrap();
        assert!(login.contains("bad"));
        assert!(login.contains("csrf"));
        let login =
            render_login(&env, "X-wing", "/_auth/login", "", None, "csrf", "nonce").unwrap();
        assert!(!login.contains("id=\"login-error\""));
        let error = render_error(
            &env,
            "Denied",
            "No access",
            Some(&serde_json::json!({
                "operation": "Read",
                "requirement": "Read permission",
                "reason": "Denied",
                "process": {"user": "alice", "group": "staff", "groups": ["staff"]},
                "nodes": [{
                    "role": "Target",
                    "path": "/x",
                    "requires": ["read"],
                    "exists": false
                }]
            })),
        )
        .unwrap();
        assert!(error.contains("Denied"));
        assert!(error.contains("Technical details"));
        let error = render_error(&env, "Denied", "No access", None).unwrap();
        assert!(error.contains("No access"));
    }

    #[test]
    fn login_errors_map_to_codes_and_friendly_csrf_text() {
        let env = environment();
        for (message, code) in [
            ("Invalid username or password.", "invalid"),
            ("Invalid username or password", "invalid"),
            ("Enter a username and password.", "required"),
            ("Username and password required.", "required"),
            ("Too many attempts. Try again later.", "locked"),
            (
                "Too many failed attempts. Please try again later.",
                "locked",
            ),
            ("Invalid form submission", ""),
            ("Something else", ""),
        ] {
            let page = render_login(
                &env,
                "X-wing",
                "/_auth/login",
                "/",
                Some(message),
                "csrf",
                "nonce",
            )
            .unwrap();
            assert!(
                page.contains(&format!("const errorCode = '{code}';")),
                "{message}"
            );
        }
        let page = render_login(
            &env,
            "X-wing",
            "/_auth/login",
            "/",
            Some("Invalid form submission"),
            "csrf",
            "nonce",
        )
        .unwrap();
        assert!(page.contains("Your sign-in page expired. Please try again."));
        assert!(!page.contains("Invalid form submission"));
        assert!(page.contains("const hasError = true;"));
        assert!(page.contains("const errorCode = '';"));
    }

    #[test]
    fn missing_templates_and_render_errors_are_internal_errors() {
        init_tracing();
        let env = environment();
        assert_eq!(
            render(&env, "missing.html", minijinja::context! {})
                .unwrap_err()
                .status,
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        let mut broken = minijinja::Environment::new();
        broken
            .add_template("broken.html", "{{ value + \"x\" }}")
            .unwrap();
        assert_eq!(
            render(&broken, "broken.html", minijinja::context! { value => 3 })
                .unwrap_err()
                .status,
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    struct FailingSerialize;

    impl serde::Serialize for FailingSerialize {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            Err(serde::ser::Error::custom("nope"))
        }
    }

    #[test]
    fn bootstrap_serialization_errors_are_internal_errors() {
        init_tracing();
        assert_eq!(
            script_json(&FailingSerialize).unwrap_err().status,
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            render_index(&environment(), &FailingSerialize, "/", "alice", 60)
                .unwrap_err()
                .status,
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn assets_and_filters_are_available() {
        let mut env = environment();
        let template = env.get_template("index.html").unwrap();
        let _ = template;
        assert!(asset("app.js").starts_with("/static/assets/"));
        assert_eq!(asset("missing.js"), "/static/assets/missing.js");
        env.add_template("size.html", "{{ bytes|human_size }}")
            .unwrap();
        let rendered = env
            .get_template("size.html")
            .unwrap()
            .render(minijinja::context! { bytes => 1536_u64 })
            .unwrap();
        assert_eq!(rendered, crate::files::human_size(1536));
    }

    #[test]
    fn script_json_escapes_markup_characters() {
        let encoded = script_json(&serde_json::json!({"name": "<a>&"})).unwrap();
        assert!(!encoded.contains('<'));
        assert!(!encoded.contains('>'));
        assert!(!encoded.contains('&'));
    }

    #[tokio::test]
    async fn directory_index_renders_the_generic_bootstrap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        let mut settings = crate::config::Settings::new(root);
        settings.validate().unwrap();
        let state = crate::state::AppState::new(settings).unwrap();
        let identity = crate::auth::Identity {
            user: "alice".to_string(),
            authenticated: true,
            trusted_header: false,
            perms: crate::config::UserPerms::default(),
        };
        let meta = crate::auth::RequestMeta::new(identity, None, None, "test".to_string());
        let resolved = crate::paths::resolve(&state.settings, "/", true).unwrap();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::ACCEPT,
            axum::http::HeaderValue::from_static("text/html"),
        );
        let response = crate::routes::browse::serve_directory(
            &state,
            &meta,
            &resolved,
            &headers,
            &axum::http::Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
    }
}
