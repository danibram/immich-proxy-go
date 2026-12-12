mod forward;
mod metadata;
mod spool;
#[cfg(test)]
mod tests;

use axum::{
    extract::Request,
    http::StatusCode,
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

use crate::{
    App,
    config::Config,
    error,
    immich::background,
    quota::DiskQuota,
    share::{Credentials, LinkOperation},
};
use metadata::{Metadata, Range, header, valid_id};
use spool::{Key, Spool, Start};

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
    pub fn new(cfg: &Config, quota: DiskQuota) -> Self {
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
            quota,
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
    link_id: String,
    expires_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

async fn authorize(app: &App, c: &Credentials) -> Result<Access, Response> {
    let access = app.authorize_link(c, LinkOperation::Upload).await?;
    let link = access.link;
    let expires_at = link.access_deadline();
    let album = link
        .album
        .filter(|_| link.r#type == "ALBUM")
        .map(|album| album.id)
        .filter(|id| !id.is_empty());
    Ok(Access {
        c: access.credentials,
        album,
        link_id: link.id,
        expires_at,
    })
}

fn session_key(c: &Credentials, id: &str) -> Key {
    Key {
        share: c.share().clone(),
        id: id.into(),
        owner: c.owner(),
    }
}

pub async fn direct(app: App, c: Credentials, req: Request) -> Response {
    background(send_direct(app, c, req)).await
}

async fn send_direct(app: App, c: Credentials, req: Request) -> Response {
    let configured = app.config.security.max_upload_bytes();
    let maximum = if configured > 0 {
        configured as u64
    } else {
        1024 * MIB
    };
    if header(req.headers(), "content-length")
        .parse::<u64>()
        .is_ok_and(|bytes| bytes > maximum)
    {
        return Fault::too_large(maximum / MIB).response();
    }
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
    let content_type = req.headers()["content-type"].clone();
    let mut remaining = maximum;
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
    let response = forward::send(
        &app,
        access,
        content_type,
        reqwest::Body::wrap_stream(stream),
    )
    .await;
    if exceeded.load(Ordering::Relaxed) {
        return Fault::too_large(maximum / MIB).response();
    }
    response
}

pub async fn chunk(app: App, c: Credentials, req: Request) -> Response {
    background(send_chunk(app, c, req)).await
}

async fn send_chunk(app: App, mut c: Credentials, req: Request) -> Response {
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
    let start = if range.index == 0 {
        let meta = match Metadata::parse(req.headers(), range.total) {
            Ok(m) => m,
            Err(e) => return e.response(),
        };
        match authorize(&app, &c).await {
            Ok(access) => {
                c = access.c;
                Some(Start {
                    meta,
                    link_id: access.link_id,
                    expires_at: access.expires_at,
                })
            }
            Err(e) => return e,
        }
    } else {
        None
    };
    let write = match spool.begin(session_key(&c, id), range, start) {
        Ok(w) => w,
        Err(e) => return e.response(),
    };
    match write.receive(req.into_body()).await {
        Ok(Some(mut transfer)) => {
            c.refresh_check();
            let session = transfer.session.clone();
            let response = tokio::select! {
                biased;
                _ = transfer.cancelled() => Fault::missing().response(),
                response = forward::complete(&app, &c, session) => response,
            };
            transfer.finish(response.status());
            response
        }
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => e.response(),
    }
}

pub async fn abort(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    let Some(spool) = app.uploads.active() else {
        return Fault::missing().response();
    };
    if valid_id(id) {
        spool.abort(&session_key(&c, id));
    }
    StatusCode::NO_CONTENT.into_response()
}
