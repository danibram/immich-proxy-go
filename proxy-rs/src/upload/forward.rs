use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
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
use crate::{App, error, upstream::Operation};

const READ_BUFFER: usize = 64 * 1024;

pub(super) fn multipart(form: Form) -> (HeaderMap, reqwest::Body) {
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        format!("multipart/form-data; boundary={}", form.boundary())
            .parse()
            .unwrap(),
    );
    (headers, reqwest::Body::wrap_stream(form.into_stream()))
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

pub(super) async fn complete(app: &App, access: &Access, session: Arc<Session>) -> Response {
    if let Err(e) = verify(&session).await {
        return e.response();
    }
    let (mut headers, body) = multipart(form(session.clone()));
    if !session.meta.checksum.is_empty() {
        headers.insert("x-immich-checksum", session.meta.checksum.parse().unwrap());
    }
    let resp = app
        .upstream
        .request(
            Operation::Upload,
            "/api/assets",
            &access.c,
            &[],
            headers,
            Some(body),
        )
        .await;
    match resp {
        Ok(resp) => relay(app, access, resp).await,
        Err(_) => error(500, "Failed to upload asset"),
    }
}

pub(super) async fn relay(app: &App, access: &Access, resp: reqwest::Response) -> Response {
    let status = resp.status();
    let mut headers = resp.headers().clone();
    let Ok(bytes) = resp.bytes().await else {
        return error(500, "Failed to read upload response");
    };
    if status == StatusCode::CREATED
        && let Some(album) = &access.album
        && let Ok(result) = serde_json::from_slice::<Value>(&bytes)
        && let Some(id) = result["id"].as_str().filter(|s| !s.is_empty())
        && !app.upstream.supports_login(&access.c).await
    {
        let mut add_headers = HeaderMap::new();
        add_headers.insert("content-type", "application/json".parse().unwrap());
        let path = format!("/api/albums/{album}/assets");
        let body = json!({"ids":[id]}).to_string().into();
        let added = app
            .upstream
            .request(
                Operation::PutApi,
                &path,
                &access.c,
                &[],
                add_headers,
                Some(body),
            )
            .await;
        match added {
            Ok(r) if r.status().is_success() || r.status() == StatusCode::FORBIDDEN => {}
            _ => eprintln!("Failed to add uploaded asset to album"),
        }
    }
    headers.remove("transfer-encoding");
    headers.remove("connection");
    let mut output = Response::new(Body::from(bytes));
    *output.status_mut() = status;
    *output.headers_mut() = headers;
    output
}
