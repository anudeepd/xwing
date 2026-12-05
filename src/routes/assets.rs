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
        .expect("embedded favicon")
        .contents();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/svg+xml")],
        bytes,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serves_embedded_assets_and_rejects_unsafe_paths() {
        let response = static_asset(Path("favicon.svg".to_string())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/svg+xml"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!body.is_empty());

        for path in ["missing.svg", "assets", ".", ""] {
            let error = static_asset(Path(path.to_string())).await.unwrap_err();
            assert_eq!(error.status, StatusCode::NOT_FOUND);
        }
        let error = static_asset(Path("bad\0name".to_string()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        for path in ["../secret.svg", "assets/../favicon.svg", ".."] {
            let error = static_asset(Path(path.to_string())).await.unwrap_err();
            assert_eq!(error.status, StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn favicon_is_embedded() {
        let response = favicon().await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/svg+xml"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!body.is_empty());
    }
}
