mod config;
mod download;
mod immich;
mod middleware;
mod quota;
mod request_log;
mod server;
mod share;
mod static_files;
mod transfer;
mod upload;

use server::response::{error, json};
use std::{path::PathBuf, sync::Arc};

pub type App = Arc<AppState>;

pub struct AppState {
    pub config: config::Config,
    pub(crate) share_access: share::ShareAccess,
    pub web_dir: PathBuf,
    pub upstream: immich::Upstream,
    pub uploads: upload::Store,
    transfers: transfer::TransferPolicy,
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
            transfers: transfer::TransferPolicy::new(limits.max_concurrent_downloads_per_share),
            config,
            web_dir,
            upstream,
            share_access: Default::default(),
            uploads,
            downloads,
        }))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    server::run().await
}
