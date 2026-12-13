use crate::{immich::ApiError, share::Denial};
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(crate) fn error(code: u16, text: &str) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        [("x-content-type-options", "nosniff")],
        format!("{text}\n"),
    )
        .into_response()
}

pub(crate) fn json(code: u16, body: &impl serde::Serialize) -> Response {
    let mut bytes = serde_json::to_vec(body).expect("serializable JSON value");
    bytes.push(b'\n');
    (
        StatusCode::from_u16(code).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response()
}

impl ApiError {
    pub(crate) fn response(self) -> Response {
        match self {
            Self::Password => json(401, &json!({"passwordRequired":true})),
            Self::Forbidden => error(403, "Access denied"),
            Self::Link | Self::Expired => error(404, "Shared link not found or expired"),
            Self::Asset => error(404, "Asset not found"),
            Self::Busy => {
                let mut response = error(503, "Immich request capacity reached");
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                response
            }
            Self::Unavailable => error(502, "Unable to reach Immich upstream"),
            Self::Internal => error(500, "Internal server error"),
        }
    }
}

impl Denial {
    pub(crate) fn response(self) -> Response {
        match self {
            Self::DownloadsDisabled => error(403, "Downloads are disabled"),
            Self::LinkDisallowsDownload => error(403, "Downloads are disabled for this share"),
            Self::Expired => error(410, "Shared link has expired"),
            Self::LinkDisallowsUpload => error(403, "Uploads are not allowed for this shared link"),
            Self::PlaybackDisabled => error(403, "Video playback is disabled for this share"),
            Self::FullsizeDisabled => error(403, "Full-size viewing is disabled"),
            Self::LinkDisallowsFullsize => {
                error(403, "Full-size viewing is disabled for this share")
            }
        }
    }
}

const PRIVATE: &str = "no-store, no-cache, must-revalidate, private";

pub(crate) fn passthrough(upstream: reqwest::Response, cache: Option<String>) -> Response {
    let status = upstream.status();
    match status {
        StatusCode::OK | StatusCode::PARTIAL_CONTENT => (),
        StatusCode::UNAUTHORIZED => return ApiError::Password.response(),
        _ => return error(404, "Asset not found"),
    }
    let mut response = Response::builder().status(status);
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_DISPOSITION,
        header::CONTENT_ENCODING,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::LAST_MODIFIED,
        header::ETAG,
    ] {
        for value in upstream.headers().get_all(&name) {
            response = response.header(&name, value);
        }
    }
    if let Some(cache) = cache.filter(|_| status == StatusCode::OK) {
        response = response.header(header::CACHE_CONTROL, cache);
    } else {
        response = response
            .header(header::CACHE_CONTROL, PRIVATE)
            .header(header::PRAGMA, "no-cache");
    }
    response
        .body(Body::from_stream(upstream.bytes_stream()))
        .expect("valid media headers")
}
