mod archive;
mod disposition;
mod jobs;
mod names;
mod original;
mod serve;
#[cfg(test)]
mod tests;

use crate::quota::{DiskQuota, Reservation};
use crate::transfer::DownloadPermit;
pub use jobs::Jobs;
pub(crate) use original::original;

use crate::{
    App, error,
    immich::{background, model},
    json,
    share::{Credentials, LinkExpiry, LinkOperation, valid_asset_id},
};
use axum::{body::to_bytes, extract::Request, response::Response};
use http_body_util::{BodyExt, LengthLimitError};
use serde::Deserialize;
use serde_json::Value;
use std::error::Error as _;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

const MAX_ZIP_REQUEST_BYTES: usize = 512 * 1024;
const MAX_ZIP_ASSETS: usize = 10_000;

fn requested_ids(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    let bad = "Invalid request body";
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let request = Option::<serde_json::Map<String, Value>>::deserialize(&mut decoder)
        .map_err(|_| bad)?
        .unwrap_or_default();
    let value = request
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("assetIds"))
        .map(|(_, v)| v)
        .unwrap_or(Value::Null);
    let ids = serde_json::from_value::<Option<Vec<Option<String>>>>(value)
        .map_err(|_| bad)?
        .unwrap_or_default();
    if ids.len() < 2 {
        return Err("At least 2 assets required for bulk download");
    }
    if ids.len() > MAX_ZIP_ASSETS {
        return Err("Too many assets requested for bulk download (max 10000)");
    }
    let ids = ids
        .into_iter()
        .map(|id| {
            id.filter(|s| valid_asset_id(s))
                .ok_or("Invalid asset ID format")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::with_capacity(ids.len());
    if ids.iter().any(|id| !seen.insert(id)) {
        return Err("Duplicate asset ID");
    }
    Ok(ids)
}

fn reserve_download(
    app: &App,
    access: &crate::share::AuthorizedLink,
) -> Result<DownloadPermit, Response> {
    app.transfers
        .download(&access.link.id, access.credentials.share())
        .ok_or_else(|| error(429, "Too many active downloads for this share"))
}

fn hold_until_sent(response: Response, guard: impl Send + Sync + 'static) -> Response {
    response.map(|body| {
        axum::body::Body::new(body.map_err(move |err| {
            let _keep_alive = &guard;
            err
        }))
    })
}

struct Selection {
    permit: DownloadPermit,
    share_id: String,
    filename: String,
    assets: Vec<model::Asset>,
    credentials: Credentials,
    expiry: LinkExpiry,
}

impl Selection {
    async fn load(app: &App, c: &Credentials, ids: &[String]) -> Result<Self, Response> {
        let access = app.authorize_link(c, LinkOperation::Download).await?;
        let permit = reserve_download(app, &access)?;
        let link = access.link;
        let credentials = access.credentials;
        let (album, members) = if link.is_album() {
            let id = link
                .album_id()
                .ok_or_else(|| crate::immich::ApiError::Internal.response())?;
            let mut current = app
                .upstream
                .album_selection(credentials.upstream(), id, ids)
                .await
                .map_err(|e| e.response())?;
            let members = current.assets.take();
            (Some(current), members)
        } else {
            (link.album, link.assets)
        };
        Ok(Self {
            permit,
            share_id: link.id,
            filename: names::archive_name(album.as_ref().map_or("", |a| &a.album_name)),
            credentials,
            expiry: link.expiry,
            assets: members.unwrap_or_default(),
        })
    }

    fn available(&self) -> impl Iterator<Item = &model::Asset> {
        self.assets.iter().filter(|asset| asset.visible())
    }

    fn for_archive(&self, ids: &[String]) -> Option<Vec<archive::Asset>> {
        let by_id: HashMap<_, _> = self
            .available()
            .map(|asset| (asset.id.as_str(), asset))
            .collect();
        ids.iter()
            .map(|id| {
                by_id
                    .get(id.as_str())
                    .map(|asset| archive::Asset::from_link(asset))
            })
            .collect()
    }

    fn contains_all(&self, ids: &[String]) -> bool {
        let mut missing: HashSet<_> = ids.iter().map(String::as_str).collect();
        for asset in self.available() {
            missing.remove(asset.id.as_str());
            if missing.is_empty() {
                return true;
            }
        }
        missing.is_empty()
    }
}

pub async fn create(app: App, c: Credentials, req: Request) -> Response {
    let body = match to_bytes(req.into_body(), MAX_ZIP_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(err)
            if err
                .source()
                .is_some_and(|cause| cause.is::<LengthLimitError>()) =>
        {
            return error(413, "Bulk download request is too large");
        }
        Err(_) => return error(400, "Invalid request body"),
    };
    let ids = match requested_ids(&body) {
        Ok(ids) => ids,
        Err(message) => return error(400, message),
    };
    let Ok(slot) = app.downloads.reserve() else {
        return error(429, "Too many active download jobs, try again later");
    };
    let selection = match background(Selection::load(&app, &c, &ids)).await {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    let Some(assets) = selection.for_archive(&ids) else {
        return error(400, "One or more requested assets are unavailable");
    };
    let c = selection.credentials;
    let Some(id) = app.downloads.create(
        &c,
        selection.share_id,
        selection.filename,
        ids,
        selection.expiry,
    ) else {
        return error(429, "Too many retained download jobs, try again later");
    };
    let response = json(200, &serde_json::json!({"jobId": id}));
    tokio::spawn(async move {
        let result = background(archive::build(&app, &c, &id, assets)).await;
        app.downloads.finish(id, result, Duration::from_secs(600));
        drop((slot, selection.permit));
    });
    response
}

async fn authorized_job(
    app: &App,
    c: &Credentials,
    id: &str,
) -> Result<(jobs::Job, DownloadPermit), Response> {
    let job = app
        .downloads
        .for_delivery(id, c)
        .map_err(|(code, message)| error(code, message))?;
    let selection = background(Selection::load(app, c, &job.asset_ids)).await?;
    if job.share_id.as_ref() != selection.share_id || !selection.contains_all(&job.asset_ids) {
        return Err(error(404, "Job not found"));
    }
    Ok((job, selection.permit))
}

pub async fn status(app: App, c: Credentials, id: &str) -> Response {
    match app.downloads.progress(id, &c) {
        Ok(status) => json(200, &status),
        Err((code, message)) => error(code, message),
    }
}

pub async fn file(app: App, c: Credentials, req: Request, id: &str) -> Response {
    let (job, permit) = match authorized_job(&app, &c, id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    let jobs::State::Ready(path) = job.state else {
        return error(409, "Job not ready");
    };
    let response = serve::zip(&path.path, &job.filename, req).await;
    hold_until_sent(response, (path, permit))
}
