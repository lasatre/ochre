//! Attachments over plain HTTP, for the browser client (7.4 W10). A page uploads and opens files
//! with requests of their own instead of base64 on its socket: a large file neither holds up the
//! socket's other messages nor starts over when the socket is replaced (T3 does the same).

use crate::Host;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ochre_wire::attachments::{MAX_FILE_BYTES, image_type, sniff_image};
use ochre_wire::workspace::AttachmentSaved;
use ochre_wire::{Scope, WireError};

#[derive(serde::Deserialize)]
struct Named {
    name: String,
    /// A SnapShot: this many bytes in front of the image are what was captured with it.
    source: Option<usize>,
}

pub(crate) fn routes() -> Router<Host> {
    let limit = usize::try_from(MAX_FILE_BYTES).unwrap_or(usize::MAX);
    Router::new()
        .route(
            "/api/attachments",
            post(save).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/attachments/{file}", get(open))
}

fn refused(status: StatusCode, code: &str, message: &str) -> Response {
    (status, axum::Json(WireError::new(code, message))).into_response()
}

/// `None` when the request's credential holds `scope`, else why not.
fn denied(host: &Host, headers: &HeaderMap, scope: Scope) -> Option<Response> {
    match host.principal(headers) {
        None => Some(refused(
            StatusCode::UNAUTHORIZED,
            "forbidden",
            "sign in first",
        )),
        Some(p) if !p.scopes.allows(scope) => Some(refused(
            StatusCode::FORBIDDEN,
            "forbidden",
            "this session may not do that",
        )),
        Some(_) => None,
    }
}

/// `name` with the extension its bytes call for when it has none an agent reads as an image: a
/// phone hands over photos with a generic type or no extension at all.
fn named_by_content(name: String, bytes: &[u8]) -> String {
    match sniff_image(bytes) {
        Some(ext) if image_type(&name).is_none() => format!("{name}.{ext}"),
        _ => name,
    }
}

async fn save(State(host): State<Host>, Query(named): Query<Named>, request: Request) -> Response {
    // Who asks comes before the body, so a stranger cannot make the host hold 50 MB.
    if let Some(response) = denied(&host, request.headers(), Scope::Operate) {
        return response;
    }
    let body = match Bytes::from_request(request, &()).await {
        Ok(body) => body,
        Err(rejection) => return rejection.into_response(),
    };
    if body.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "invalid", "The file is empty.");
    }
    let ochre = host.ochre.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let Some(length) = named.source else {
            return Some(ochre.save_attachment(&named_by_content(named.name, &body), &body));
        };
        let (source, image) = body.split_at_checked(length)?;
        let source = serde_json::from_slice(source).ok()?;
        Some(ochre.save_snap_shot(&named_by_content(named.name, image), image, &source))
    })
    .await;
    let saved = match saved {
        Ok(None) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "invalid",
                "The capture's data could not be read.",
            );
        }
        Ok(Some(saved)) => Ok(saved),
        Err(e) => Err(e),
    };
    match saved {
        Ok(Ok(file)) => axum::Json(AttachmentSaved { file }).into_response(),
        Ok(Err(e)) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            &e.to_string(),
        ),
        Err(e) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            &e.to_string(),
        ),
    }
}

/// An attachment as a download. It came from outside, so the browser must never run it on this
/// origin: only an image is shown, everything else is saved, and neither may load or script.
async fn open(State(host): State<Host>, headers: HeaderMap, Path(file): Path<String>) -> Response {
    if let Some(response) = denied(&host, &headers, Scope::Files) {
        return response;
    }
    let plain = !file.is_empty()
        && !file.starts_with('.')
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    let dir = host.ochre.attachments_dir();
    let read = match plain {
        true => {
            let name = file.clone();
            tokio::task::spawn_blocking(move || {
                ochre_engine::workspace::read_bytes(&dir, &name, MAX_FILE_BYTES).ok()
            })
            .await
            .ok()
            .flatten()
        }
        false => None,
    };
    let Some(bytes) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = image_type(&file);
    let mut response = bytes.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(mime.unwrap_or("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(if mime.is_some() {
            "inline"
        } else {
            "attachment"
        }),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::named_by_content;

    #[test]
    fn an_image_without_a_useful_name_is_named_by_its_bytes() {
        let png = b"\x89PNG\r\n\x1a\n....";
        assert_eq!(named_by_content("photo".into(), png), "photo.png");
        assert_eq!(named_by_content("photo.bin".into(), png), "photo.bin.png");
        assert_eq!(named_by_content("photo.jpg".into(), png), "photo.jpg");
        assert_eq!(named_by_content("notes".into(), b"hello"), "notes");
    }
}
