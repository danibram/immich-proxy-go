use axum::{
    http::{HeaderValue, StatusCode},
    response::Response,
};
use base64::{Engine, engine::general_purpose};
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::sync::Arc;
use tokio::fs::File;
use tokio_util::io::ReaderStream;

use super::{Access, Fault, spool::Session};
use crate::{App, error};

const READ_BUFFER: usize = 64 * 1024;

pub(super) fn multipart(form: Form) -> (HeaderValue, reqwest::Body) {
    let content_type = format!("multipart/form-data; boundary={}", form.boundary())
        .parse()
        .unwrap();
    (content_type, reqwest::Body::wrap_stream(form.into_stream()))
}

pub(super) async fn verify(session: &Session) -> Result<(), Fault> {
    let mut digest = Sha1::new();
    let checksum = &session.meta.checksum;
    for i in 0..session.count() {
        let path = session.chunk(i);
        let expected = session
            .chunk_size
            .min(session.meta.size - i * session.chunk_size);
        let size = tokio::fs::metadata(&path).await.map(|m| m.len());
        if size.ok() != Some(expected) {
            return Err(Fault::bad(
                "Upload is incomplete: some chunks are missing or the wrong size",
            ));
        }
        if !checksum.is_empty() {
            let failure = |_| Fault::internal("Failed to verify upload");
            let mut chunks =
                ReaderStream::with_capacity(File::open(path).await.map_err(failure)?, READ_BUFFER);
            while let Some(bytes) = chunks.try_next().await.map_err(failure)? {
                digest.update(bytes);
            }
        }
    }
    if checksum.is_empty() {
        return Ok(());
    }
    let bytes = digest.finalize();
    let matches = if checksum.len() == 40 {
        format!("{bytes:x}").eq_ignore_ascii_case(checksum)
    } else {
        let config =
            general_purpose::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true);
        general_purpose::GeneralPurpose::new(&base64::alphabet::STANDARD, config)
            .decode(checksum)
            .is_ok_and(|decoded| decoded.as_slice() == &bytes[..])
    };
    if !matches {
        return Err(Fault::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Checksum mismatch: the reassembled file does not match the declared checksum",
        ));
    }
    Ok(())
}

pub(super) fn form(session: Arc<Session>) -> Form {
    let spool = session.clone();
    let chunks = stream::iter(0..spool.count())
        .then(move |index| {
            let path = spool.chunk(index);
            async move {
                File::open(path)
                    .await
                    .map(|file| ReaderStream::with_capacity(file, READ_BUFFER))
            }
        })
        .try_flatten();
    let meta = &session.meta;
    let part = Part::stream_with_length(reqwest::Body::wrap_stream(chunks), meta.size)
        .file_name(meta.name.clone())
        .mime_str(&meta.mime)
        .expect("normalized media type");
    Form::new()
        .part("assetData", part)
        .text(
            "deviceAssetId",
            format!("web-{}-{}", Utc::now().timestamp_millis(), meta.name),
        )
        .text("deviceId", "web")
        .text("fileCreatedAt", meta.created.clone())
        .text("fileModifiedAt", meta.modified.clone())
}

pub(super) async fn complete(
    app: &App,
    credentials: &crate::share::Credentials,
    session: Arc<Session>,
) -> Response {
    if let Err(e) = verify(&session).await {
        return e.response();
    }
    let access = match super::authorize(app, credentials).await {
        Ok(access) => access,
        Err(response) => return response,
    };
    if access.link_id != session.link_id || session.expired() {
        return Fault::missing().response();
    }
    if !app.share_access.sessions.is_active(credentials) {
        return crate::immich::ApiError::Password.response();
    }
    let (content_type, body) = multipart(form(session));
    send(app, access, content_type, body).await
}

pub(super) async fn send(
    app: &App,
    mut access: Access,
    content_type: HeaderValue,
    body: reqwest::Body,
) -> Response {
    if access.album.is_some() {
        match app.upstream.supports_login(access.c.upstream()).await {
            Ok(true) => access.album = None,
            Ok(false) => (),
            Err(err) => return err.response(),
        }
    }
    let resp = app
        .upstream
        .upload(access.c.upstream(), content_type, body)
        .await;
    match resp {
        Ok(resp) => relay(app, &access, resp).await,
        Err(err) => err.response(),
    }
}

async fn relay(app: &App, access: &Access, resp: reqwest::Response) -> Response {
    let status = resp.status();
    if !status.is_success() {
        let code = if status.is_client_error() || status.is_server_error() {
            status.as_u16()
        } else {
            502
        };
        let mut res = error(code, "Failed to upload asset");
        if let Some(retry) = resp.headers().get(axum::http::header::RETRY_AFTER) {
            res.headers_mut()
                .insert(axum::http::header::RETRY_AFTER, retry.clone());
        }
        return res;
    }
    let Ok(result) = resp.json::<Value>().await else {
        return error(502, "Invalid upload response");
    };
    if result["status"] == "duplicate" {
        return crate::json(200, &json!({"status":"duplicate"}));
    }
    let Some(id) = result["id"].as_str().filter(|s| !s.is_empty()) else {
        return error(502, "Invalid upload response");
    };
    if status == StatusCode::CREATED
        && let Some(album) = &access.album
        && app
            .upstream
            .attach_uploaded_asset(access.c.upstream(), album, id)
            .await
            .is_err()
    {
        return error(409, "File uploaded but could not be added to the album");
    }
    let mut output = json!({"id":id});
    if result["status"] == "created" {
        output["status"] = "created".into();
    }
    crate::json(status.as_u16(), &output)
}
