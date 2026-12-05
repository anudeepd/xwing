use axum::body::Body;
use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use include_dir::{Dir, include_dir};
use mime_guess::from_path;

use crate::error::{AppError, AppResult};

static ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets/static");

pub async fn static_asset(Path(path): Path<String>) -> AppResult<Response> {
    if path.contains('\0') || path.split('/').any(|part| part == "..") {
        return Err(AppError::not_found("Not found"));
    }
    let Some(file) = ASSETS.get_file(&path) else {
        return Err(AppError::not_found("Not found"));
    };
    let mime = from_path(&path).first_or_octet_stream();
    let mut response = Response::new(Body::from(file.contents()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        mime.to_string().parse().expect("mime"),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        file.contents().len().to_string().parse().expect("length"),
    );
    Ok(response)
}

pub async fn favicon() -> impl IntoResponse {
    let bytes = ASSETS
        .get_file("favicon.svg")
        .map(|file| file.contents())
        .unwrap_or_default();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/svg+xml")],
        bytes,
    )
}
