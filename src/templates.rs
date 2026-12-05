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
pub fn script_json<T: Serialize>(value: &T) -> AppResult<String> {
    let text = serde_json::to_string(value).map_err(|err| {
        tracing::error!(error = %err, "could not serialize template bootstrap");
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
    })?;
    Ok(text
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026"))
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
    let editor_bootstrap_json = script_json(bootstrap)?;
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
    let admin_bootstrap_json = script_json(&serde_json::json!({
        "user": user,
        "ldapConfigured": ldap_configured,
    }))?;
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
