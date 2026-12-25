use axum::body::Body;
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};

struct Asset {
    path: &'static str,
    content_type: &'static str,
    etag: &'static str,
    immutable: bool,
    bytes: &'static [u8],
    gzip: Option<&'static [u8]>,
}

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

const MISSING_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>OpenGateway</title></head><body><p>Admin UI assets are not embedded in this build. Run <code>pnpm --dir ui build</code> before building or install a release binary.</p></body></html>";

pub(super) async fn serve_asset(Path(path): Path<String>, headers: HeaderMap) -> Response {
    let wanted = format!("assets/{}", path.trim_start_matches('/'));
    let Some(asset) = ASSETS.iter().find(|entry| entry.path == wanted) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    respond(asset, &headers)
}

pub(super) async fn serve_index(headers: HeaderMap) -> Response {
    let Some(asset) = ASSETS.iter().find(|entry| entry.path == "index.html") else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            MISSING_HTML,
        )
            .into_response();
    };
    respond(asset, &headers)
}

fn respond(asset: &Asset, headers: &HeaderMap) -> Response {
    let cached = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == asset.etag);
    let cache = if asset.immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    if cached {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::CONTENT_TYPE, asset.content_type),
                (header::CACHE_CONTROL, cache),
                (header::ETAG, asset.etag),
            ],
            Body::empty(),
        )
            .into_response();
    }
    let accepts_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|part| part.trim().starts_with("gzip")));
    let mut response = if accepts_gzip && let Some(compressed) = asset.gzip {
        let mut resp = (StatusCode::OK, Body::from(compressed)).into_response();
        resp.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        resp
    } else {
        (StatusCode::OK, Body::from(asset.bytes)).into_response()
    };
    let out = response.headers_mut();
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    out.insert(header::ETAG, HeaderValue::from_static(asset.etag));
    out.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    response
}
