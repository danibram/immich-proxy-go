use axum::{
    http::{HeaderValue, StatusCode},
    response::Response,
};
use base64::{Engine, engine::general_purpose};
use chrono::Utc;
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::multipart::{Form, Part};
use serde_json::json;
use sha1::{Digest, Sha1};
use std::sync::Arc;
use tokio::fs::File;
use tokio_util::io::ReaderStream;

use super::{Access, Fault, spool::Session};
use crate::{
    App, error,
    immich::{UploadError, UploadReceipt},
};

const READ_BUFFER: usize = 64 * 1024;

pub(super) fn multipart(form: Form) -> (HeaderValue, reqwest::Body) {
    let content_type = format!("multipart/form-data; boundary={}", form.boundary())
        .parse()
        .unwrap();
    (content_type, reqwest::Body::wrap_stream(form.into_stream()))
}

pub(super) async fn verify(session: &Session, validate_content: bool) -> Result<(), Fault> {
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
        if i == 0 && validate_content {
            let mut file = File::open(&path)
                .await
                .map_err(|_| Fault::internal("Failed to verify upload"))?;
            super::validation::check(&mut file, &session.meta.mime).await?;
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

fn form(session: Arc<Session>) -> Form {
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
    credentials: crate::share::Credentials,
    session: Arc<Session>,
) -> Response {
    if let Err(e) = verify(&session, app.config.security.validate_upload_content).await {
        return e.response();
    }
    let access =
        match super::reauthorize(app, credentials, session.share.link_id(), session.expiry).await {
            Ok(access) => access,
            Err(response) => return response,
        };
    let (content_type, body) = multipart(form(session));
    send(app, access, content_type, body).await
}

pub(super) async fn send(
    app: &App,
    access: Access,
    content_type: HeaderValue,
    body: reqwest::Body,
) -> Response {
    match app
        .upstream
        .upload(
            access.c.upstream(),
            access.album.as_deref(),
            content_type,
            body,
        )
        .await
    {
        Ok(UploadReceipt::Duplicate) => crate::json(200, &json!({"status":"duplicate"})),
        Ok(UploadReceipt::Accepted {
            status,
            id,
            created,
        }) => {
            let mut output = json!({"id":id});
            if created {
                output["status"] = "created".into();
            }
            crate::json(status.as_u16(), &output)
        }
        Err(UploadError::Upstream(err)) => err.response(),
        Err(UploadError::InvalidResponse) => error(502, "Invalid upload response"),
        Err(UploadError::AlbumAttachment) => {
            error(409, "File uploaded but could not be added to the album")
        }
        Err(UploadError::Rejected {
            status,
            retry_after,
        }) => {
            let code = if status.is_client_error() || status.is_server_error() {
                status.as_u16()
            } else {
                502
            };
            let mut response = error(code, "Failed to upload asset");
            if let Some(retry) = retry_after {
                response
                    .headers_mut()
                    .insert(http::header::RETRY_AFTER, retry);
            }
            response
        }
    }
}
