mod checks;
mod forward;
mod metadata;
mod spool;
#[cfg(test)]
mod tests;

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use std::{
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::{App, Credentials, config::Config, error, upstream::Operation};
use metadata::{Metadata, Range, header, valid_id};
use spool::{Key, Spool};

pub use checks::check;
const MIB: u64 = 1024 * 1024;

#[derive(Debug)]
struct Fault(StatusCode, String);

impl Fault {
    fn new(code: StatusCode, message: impl Into<String>) -> Self {
        Self(code, message.into())
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    fn missing() -> Self {
        Self::new(StatusCode::NOT_FOUND, "404 page not found")
    }
    fn internal(message: &str) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
    fn too_large(mb: impl std::fmt::Display) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("File too large. Maximum size is {mb} MB"),
        )
    }
    fn response(self) -> Response {
        error(self.0.as_u16(), &self.1)
    }
}

pub struct Store {
    spool: Option<Arc<Spool>>,
    janitor: OnceLock<tokio::task::JoinHandle<()>>,
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Some(task) = self.janitor.get() {
            task.abort();
        }
    }
}

impl Store {
    pub fn new(cfg: &Config) -> Self {
        let s = &cfg.security;
        let mut store = Self {
            spool: None,
            janitor: OnceLock::new(),
        };
        if !s.chunked_upload_enabled {
            return store;
        }
        let root = if s.upload_spool_dir.is_empty() {
            std::env::temp_dir().join("ipp-upload-spool")
        } else {
            PathBuf::from(&s.upload_spool_dir)
        };
        let spool = match Spool::open(
            root,
            s.upload_chunk_bytes() as u64,
            s.max_chunked_upload_bytes() as u64,
            usize::try_from(s.max_upload_sessions).unwrap_or(0),
            s.max_upload_sessions_per_share.max(0) as usize,
            s.upload_session_ttl,
        ) {
            Ok(spool) => spool,
            Err(e) => {
                eprintln!("Chunked uploads disabled: {e}");
                return store;
            }
        };
        store.spool = Some(spool);
        store
    }

    fn active(&self) -> Option<&Spool> {
        let spool = self.spool.as_ref()?;
        self.janitor.get_or_init(|| {
            let weak = Arc::downgrade(spool);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(300)).await;
                    let Some(spool) = weak.upgrade() else { break };
                    if tokio::task::spawn_blocking(move || spool.sweep())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        Some(spool)
    }

    pub fn available(&self) -> bool {
        self.spool.is_some()
    }
}

struct Access {
    c: Credentials,
    album: Option<String>,
}

async fn authorize(app: &App, c: &Credentials) -> Result<Access, Response> {
    let (link, c, _) = app.upstream.load(c).await.map_err(|e| e.response())?;
    if link.expired() {
        return Err(error(410, "Shared link has expired"));
    }
    if !link.allow_upload {
        return Err(error(403, "Uploads are not allowed for this shared link"));
    }
    let album = link
        .album
        .filter(|_| link.r#type == "ALBUM")
        .map(|album| album.id)
        .filter(|id| !id.is_empty());
    Ok(Access { c, album })
}

fn session_key(c: &Credentials, id: &str) -> Key {
    Key {
        share: c.key.clone(),
        slug: c.slug,
        id: id.into(),
    }
}

pub async fn direct(app: App, c: Credentials, req: Request) -> Response {
    let access = match authorize(&app, &c).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let content_type = header(req.headers(), "content-type");
    if content_type.is_empty() {
        return error(400, "Content-Type header required");
    }
    let media = content_type
        .split_once(';')
        .map_or(content_type, |(media, _)| media.trim())
        .to_ascii_lowercase();
    if !["image/", "video/", "multipart/form-data"]
        .iter()
        .any(|prefix| media.starts_with(prefix))
    {
        return error(415, metadata::INVALID_TYPE);
    }
    let mut headers = HeaderMap::new();
    headers.insert("content-type", req.headers()["content-type"].clone());
    if let Some(value) = req
        .headers()
        .get("x-immich-checksum")
        .filter(|h| !h.is_empty())
    {
        headers.insert("x-immich-checksum", value.clone());
    }
    let configured = app.config.security.max_upload_bytes();
    let mut remaining = if configured > 0 {
        configured as u64
    } else {
        1024 * MIB
    };
    let exceeded = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&exceeded);
    let stream = req.into_body().into_data_stream().map(move |frame| {
        let bytes = frame.map_err(std::io::Error::other)?;
        if bytes.len() as u64 > remaining {
            flag.store(true, Ordering::Relaxed);
            return Err(std::io::Error::other("File too large"));
        }
        remaining -= bytes.len() as u64;
        Ok(bytes)
    });
    let upstream = app
        .upstream
        .request(
            Operation::PostApi,
            "/api/assets",
            &access.c,
            &[],
            headers,
            Some(reqwest::Body::wrap_stream(stream)),
        )
        .await;
    if exceeded.load(Ordering::Relaxed) {
        return Fault::too_large(app.config.security.max_upload_size).response();
    }
    match upstream {
        Ok(resp) => forward::relay(&app, &access, resp).await,
        Err(_) => error(500, "Failed to upload asset"),
    }
}

pub async fn chunk(app: App, c: Credentials, req: Request) -> Response {
    let Some(spool) = app.uploads.active() else {
        return Fault::missing().response();
    };
    let id = header(req.headers(), "x-upload-id");
    if !valid_id(id) {
        return error(400, "Invalid or missing X-Upload-Id");
    }
    let range = match Range::parse(req.headers(), spool.chunk_size, spool.max_size) {
        Ok(v) => v,
        Err(e) => return e.response(),
    };
    let access = match authorize(&app, &c).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let meta = if range.index == 0 {
        match Metadata::parse(req.headers(), range.total) {
            Ok(m) => Some(m),
            Err(e) => return e.response(),
        }
    } else {
        None
    };
    let write = match spool.begin(session_key(&access.c, id), range, meta) {
        Ok(w) => w,
        Err(e) => return e.response(),
    };
    match write.receive(req.into_body()).await {
        Ok(Some(session)) => forward::complete(&app, &access, session).await,
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => e.response(),
    }
}

pub async fn abort(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    let Some(spool) = app.uploads.active() else {
        return Fault::missing().response();
    };
    if valid_id(id) {
        let access = match authorize(&app, &c).await {
            Ok(v) => v,
            Err(e) => return e,
        };
        spool.abort(&session_key(&access.c, id));
    }
    StatusCode::NO_CONTENT.into_response()
}
