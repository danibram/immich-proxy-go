mod auth;
mod config;
mod download;
mod media;
mod middleware;
mod model;
mod og;
mod read;
mod request_log;
mod server;
mod static_files;
mod timeline;
mod upload;
mod upstream;

pub use auth::{Credentials, sign};
use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use rand::RngCore;
use std::{path::PathBuf, sync::Arc};

pub type App = Arc<AppState>;

pub struct AppState {
    pub config: config::Config,
    pub secret: Vec<u8>,
    pub web_dir: PathBuf,
    pub upstream: upstream::Upstream,
    pub uploads: upload::Store,
    pub downloads: download::Jobs,
}

impl AppState {
    pub fn new(
        config: config::Config,
        web_dir: PathBuf,
    ) -> Result<App, Box<dyn std::error::Error>> {
        let mut secret = config.security.cookie_secret.as_bytes().to_owned();
        if secret.is_empty() {
            secret.resize(32, 0);
            rand::rngs::OsRng.try_fill_bytes(&mut secret)?;
        }
        let upstream = upstream::Upstream::new(&config.immich.url)?;
        let uploads = upload::Store::new(&config);
        Ok(Arc::new(Self {
            config,
            web_dir,
            upstream,
            secret,
            uploads,
            downloads: Default::default(),
        }))
    }
}

fn expired_at(s: Option<&str>) -> bool {
    s.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|t| t < chrono::Utc::now())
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
