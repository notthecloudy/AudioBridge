//! Embedded static assets: the Next.js export (`web/out`) is compiled into the
//! binary so the server ships as a single executable.
//!
//! `rust-embed` embeds the folder at compile time (the `debug-embed` feature
//! makes this true for debug builds too, so the debug exe is also
//! self-contained). `crates/server/build.rs` guarantees `web/out` exists
//! before this crate compiles, building the UI on demand from a fresh clone.
//!
//! The handler resolves the request path (rejecting traversal), serves the
//! file with a `mime_guess` Content-Type, applies cache headers (`_next/static`
//! is hashed and immutable; everything else is `no-cache`), and falls back to
//! `index.html` for unknown paths (SPA fallback), matching the previous
//! `ServeDir` + `ServeFile` behavior.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

/// The embedded Next.js static export. The folder is relative to
/// `CARGO_MANIFEST_DIR` (`crates/server`), so `../../web/out` is the workspace
/// root's `web/out` directory.
#[derive(RustEmbed)]
#[folder = "../../web/out"]
struct WebAssets;

/// Resolve a request path to an embedded asset path.
///
/// - A leading `/` is stripped.
/// - An empty path (or just `/`) resolves to `index.html`.
/// - Any path containing `..` (traversal) or a backslash is rejected (`None`).
pub fn resolve_asset_path(path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some("index.html".to_string());
    }
    if trimmed.contains("..") || trimmed.contains('\\') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Serve an embedded asset by its resolved path, applying Content-Type and
/// cache headers. Returns 404 when the asset is missing.
fn serve_embedded(asset_path: &str) -> Response {
    let Some(file) = WebAssets::get(asset_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = Response::new(Body::from(file.data.into_owned()));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(file.metadata.mimetype())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    // `_next/static` files are content-hashed by Next.js, so they can be
    // cached forever; HTML (and everything else) must be revalidated.
    let cache = if asset_path.starts_with("_next/static/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

/// Fallback handler for the static UI: resolve the path, serve the embedded
/// file, and fall back to `index.html` for unknown paths (SPA fallback).
pub async fn embedded_handler(request: Request) -> Response {
    let path = request.uri().path();
    let Some(asset_path) = resolve_asset_path(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if WebAssets::get(&asset_path).is_some() {
        return serve_embedded(&asset_path);
    }
    // Unknown path: serve the SPA entry point, matching the previous
    // `ServeDir::fallback(ServeFile::new(index.html))` behavior.
    serve_embedded("index.html")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_asset_path_strips_leading_slash() {
        assert_eq!(
            resolve_asset_path("/index.html"),
            Some("index.html".to_string())
        );
        assert_eq!(
            resolve_asset_path("/_next/static/chunks/abc.js"),
            Some("_next/static/chunks/abc.js".to_string())
        );
    }

    #[test]
    fn resolve_asset_path_empty_resolves_to_index() {
        assert_eq!(resolve_asset_path(""), Some("index.html".to_string()));
        assert_eq!(resolve_asset_path("/"), Some("index.html".to_string()));
        assert_eq!(resolve_asset_path("///"), Some("index.html".to_string()));
    }

    #[test]
    fn resolve_asset_path_rejects_traversal() {
        assert_eq!(resolve_asset_path("/../secret"), None);
        assert_eq!(resolve_asset_path("/a/../b"), None);
        assert_eq!(resolve_asset_path("/.."), None);
        assert_eq!(resolve_asset_path("/a/.."), None);
    }

    #[test]
    fn resolve_asset_path_rejects_backslash() {
        assert_eq!(resolve_asset_path("/_next\\static\\x.js"), None);
        assert_eq!(resolve_asset_path("\\..\\etc\\passwd"), None);
    }

    #[test]
    fn embedded_index_html_exists_for_spa_fallback() {
        // build.rs guarantees web/out exists before this crate compiles, so
        // the SPA fallback target must always be present in the binary.
        assert!(WebAssets::get("index.html").is_some());
    }

    #[test]
    fn embedded_next_static_asset_exists() {
        // At least one hashed _next/static asset must be embedded; the exact
        // name is content-hashed by Next.js, so look for any entry.
        let has_static = WebAssets::iter().any(|p| p.starts_with("_next/static/"));
        assert!(has_static, "expected at least one _next/static asset");
    }

    #[test]
    fn embedded_js_asset_has_javascript_mimetype() {
        let js = WebAssets::iter()
            .find(|p| p.ends_with(".js"))
            .expect("no .js asset embedded");
        let file = WebAssets::get(&js).unwrap();
        let mime = file.metadata.mimetype();
        assert!(
            mime == "text/javascript" || mime == "application/javascript",
            "unexpected mimetype for {js}: {mime}"
        );
    }

    #[test]
    fn embedded_css_asset_has_css_mimetype() {
        let css = WebAssets::iter()
            .find(|p| p.ends_with(".css"))
            .expect("no .css asset embedded");
        let file = WebAssets::get(&css).unwrap();
        assert_eq!(file.metadata.mimetype(), "text/css");
    }

    #[test]
    fn serve_embedded_index_has_html_and_no_cache() {
        let resp = serve_embedded("index.html");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/html");
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-cache");
    }

    #[test]
    fn serve_embedded_static_asset_is_immutable() {
        let asset = WebAssets::iter()
            .find(|p| p.starts_with("_next/static/"))
            .expect("no _next/static asset embedded");
        let resp = serve_embedded(&asset);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
    }

    #[tokio::test]
    async fn embedded_handler_unknown_path_falls_back_to_index() {
        let req = Request::builder()
            .uri("/some/unknown/route")
            .body(Body::empty())
            .unwrap();
        let resp = embedded_handler(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/html");
    }

    #[tokio::test]
    async fn embedded_handler_missing_next_static_falls_back_to_index() {
        let req = Request::builder()
            .uri("/_next/static/definitely-missing.js")
            .body(Body::empty())
            .unwrap();
        let resp = embedded_handler(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/html");
    }

    #[tokio::test]
    async fn embedded_handler_traversal_returns_404() {
        for path in [
            "/../secret",
            "/a/../b",
            "/..\\secret",
            "/_next\\static\\x.js",
        ] {
            let req = Request::builder().uri(path).body(Body::empty()).unwrap();
            let resp = embedded_handler(req).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "path {path} should be 404"
            );
        }
    }
}
