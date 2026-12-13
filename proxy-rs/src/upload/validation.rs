use super::{Access, Fault, forward, metadata, reauthorize};
use crate::{App, quota::Reservation, transfer::TransferPolicy};
use axum::{
    body::Bytes,
    http::{HeaderValue, StatusCode},
    response::Response,
};
use futures_util::{Stream, TryStreamExt};
use reqwest::multipart::{Form, Part};
use std::collections::HashSet;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};
use tokio_util::io::ReaderStream;

fn storage_error(_: std::io::Error) -> Fault {
    Fault::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "Upload storage unavailable",
    )
}

pub(super) async fn check(file: &mut File, mime: &str) -> Result<(), Fault> {
    let mut prefix = Vec::new();
    file.take(8192)
        .read_to_end(&mut prefix)
        .await
        .map_err(storage_error)?;
    if !TransferPolicy::matches_media(mime, &prefix) {
        return Err(Fault::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "File signature does not match a supported media type",
        ));
    }
    Ok(())
}

struct Staged {
    body: reqwest::Body,
    reservation: Reservation,
}

async fn stage<E>(
    app: &App,
    mut stream: impl Stream<Item = Result<Bytes, E>> + Unpin,
    mime: &str,
) -> Result<Staged, Fault> {
    let root = std::env::temp_dir();
    let mut reservation = app.uploads.quota.reserve(&root, 0).map_err(storage_error)?;
    let mut file = File::from_std(tempfile::tempfile().map_err(storage_error)?);
    while let Some(bytes) = stream
        .try_next()
        .await
        .map_err(|_| Fault::bad("Invalid upload body"))?
    {
        let size = bytes.len() as u64;
        reservation
            .grow_to(&root, reservation.len() + size)
            .map_err(storage_error)?;
        file.write_all(&bytes).await.map_err(storage_error)?;
        reservation.written(size);
    }
    file.rewind().await.map_err(storage_error)?;
    check(&mut file, mime).await?;
    file.rewind().await.map_err(storage_error)?;
    Ok(Staged {
        body: reqwest::Body::wrap_stream(ReaderStream::new(file)),
        reservation,
    })
}

fn malformed(_: multer::Error) -> Fault {
    Fault::bad("Invalid multipart upload")
}

async fn multipart(
    app: &App,
    mut input: multer::Multipart<'_>,
) -> Result<(HeaderValue, Staged), Fault> {
    let mut form = Form::new();
    let mut seen = HashSet::new();
    let mut storage = None;
    while let Some(field) = input.next_field().await.map_err(malformed)? {
        let name = field.name().unwrap_or_default().to_owned();
        if !seen.insert(name.clone()) {
            return Err(Fault::bad("Duplicate upload field"));
        }
        match name.as_str() {
            "assetData" => {
                let filename = field
                    .file_name()
                    .and_then(metadata::filename)
                    .ok_or_else(|| Fault::bad("Invalid filename"))?
                    .to_owned();
                let mime = field
                    .content_type()
                    .ok_or_else(|| Fault::bad("Missing file type"))?
                    .essence_str()
                    .to_owned();
                let staged = stage(app, field, &mime).await?;
                let part = Part::stream_with_length(staged.body, staged.reservation.len())
                    .file_name(filename)
                    .mime_str(&mime)
                    .map_err(|_| Fault::bad("Invalid file type"))?;
                form = form.part(name, part);
                storage = Some(staged.reservation);
            }
            "deviceAssetId" | "deviceId" | "fileCreatedAt" | "fileModifiedAt"
                if field.file_name().is_none() =>
            {
                let bytes = field.bytes().await.map_err(malformed)?;
                let text =
                    std::str::from_utf8(&bytes).map_err(|_| Fault::bad("Invalid upload field"))?;
                form = form.text(name, text.to_owned());
            }
            _ => return Err(Fault::bad("Unsupported upload field")),
        }
    }
    let reservation = storage.ok_or_else(|| Fault::bad("Missing assetData"))?;
    let (content_type, body) = forward::multipart(form);
    Ok((content_type, Staged { body, reservation }))
}

pub(super) async fn send(
    app: &App,
    access: Access,
    mime: mime_guess::Mime,
    stream: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + Unpin + 'static,
    maximum: u64,
) -> Result<Response, Fault> {
    let (content_type, staged) = if mime.essence_str() == "multipart/form-data" {
        let boundary = multer::parse_boundary(mime.as_ref()).map_err(malformed)?;
        let limits = multer::SizeLimit::new()
            .whole_stream(maximum)
            .per_field(4096)
            .for_field("assetData", maximum);
        let input = multer::Multipart::with_constraints(
            stream,
            boundary,
            multer::Constraints::new().size_limit(limits),
        );
        multipart(app, input).await?
    } else {
        let kind = mime.essence_str();
        let content_type =
            HeaderValue::from_str(kind).map_err(|_| Fault::bad("Invalid file type"))?;
        (content_type, stage(app, stream, kind).await?)
    };
    let current = match reauthorize(app, &access.c, &access.link_id, access.expiry).await {
        Ok(current) => current,
        Err(response) => return Ok(response),
    };
    let response = forward::send(app, current, content_type, staged.body).await;
    drop(staged.reservation);
    Ok(response)
}
