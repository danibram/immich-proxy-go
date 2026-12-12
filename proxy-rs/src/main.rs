mod config;
mod download;
mod middleware;
mod og;
mod quota;
mod request_log;
mod server;
mod static_files;
mod upload;

mod immich;
mod share;
use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{path::PathBuf, sync::Arc};

pub type App = Arc<AppState>;

pub struct AppState {
    pub config: config::Config,
    pub(crate) share_access: share::ShareAccess,
    pub web_dir: PathBuf,
    pub upstream: immich::Upstream,
    pub uploads: upload::Store,
    pub downloads: download::Jobs,
}

impl AppState {
    pub fn new(
        config: config::Config,
        web_dir: PathBuf,
    ) -> Result<App, Box<dyn std::error::Error>> {
        let limits = &config.security;
        let upstream = immich::Upstream::new(
            &config.immich.url,
            &config.immich.media_redirect_origins,
            limits,
        )?;
        let mib = |n: i64| n as u64 * 1024 * 1024;
        let quota = quota::DiskQuota::new(mib(limits.max_temp_size), mib(limits.min_free_space));
        let uploads = upload::Store::new(&config, quota.clone());
        let downloads = download::Jobs::new(
            limits.max_concurrent_download_jobs,
            quota,
            mib(limits.max_zip_size),
        );
        Ok(Arc::new(Self {
            config,
            web_dir,
            upstream,
            share_access: Default::default(),
            uploads,
            downloads,
        }))
    }
}

pub fn valid_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub fn error(code: u16, text: &str) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        [("x-content-type-options", "nosniff")],
        format!("{text}\n"),
    )
        .into_response()
}

pub fn json(code: u16, body: &impl serde::Serialize) -> Response {
    let mut bytes = serde_json::to_vec(body).expect("serializable JSON value");
    bytes.push(b'\n');
    (
        StatusCode::from_u16(code).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    server::run().await
}
