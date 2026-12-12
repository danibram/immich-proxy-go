mod archive;
mod jobs;
mod names;
mod serve;
#[cfg(test)]
mod tests;

use crate::quota::{DiskQuota, Reservation};
pub use jobs::Jobs;

use crate::{
    App, error,
    immich::{background, model},
    json,
    share::Credentials,
    share::LinkOperation,
    valid_uuid,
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
            id.filter(|s| valid_uuid(s))
                .ok_or("Invalid asset ID format")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::with_capacity(ids.len());
    if ids.iter().any(|id| !seen.insert(id)) {
        return Err("Duplicate asset ID");
    }
    Ok(ids)
}

struct Selection {
    share_id: String,
    filename: String,
    assets: Vec<model::Asset>,
    credentials: Credentials,
    access_until: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl Selection {
    async fn load(app: &App, c: &Credentials, ids: &[String]) -> Result<Self, Response> {
        let access = app.authorize_link(c, LinkOperation::Download).await?;
        let link = access.link;
        let credentials = access.credentials;
        let access_until = link.access_deadline();
        let mut album = link.album;
        let members = if link.r#type == "ALBUM" {
            let id = album
                .as_ref()
                .map(|a| a.id.as_str())
                .filter(|id| !id.is_empty())
                .ok_or_else(|| crate::immich::ApiError::Internal.response())?;
            let mut current = app
                .upstream
                .album_selection(credentials.upstream(), id, ids)
                .await
                .map_err(|e| e.response())?;
            let members = current.assets.take();
            album = Some(current);
            members
        } else {
            link.assets
        };
        Ok(Self {
            share_id: link.id,
            filename: names::archive_name(album.as_ref().map_or("", |a| &a.album_name)),
            credentials,
            access_until,
            assets: members.unwrap_or_default(),
        })
    }

    fn available(&self) -> impl Iterator<Item = &model::Asset> {
        self.assets.iter().filter(|asset| !asset.is_trashed)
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
        selection.access_until,
    ) else {
        return error(429, "Too many retained download jobs, try again later");
    };
    let response = json(200, &serde_json::json!({"jobId": id}));
    tokio::spawn(async move {
        let result = background(archive::build(&app, &c, &id, assets)).await;
        app.downloads.finish(id, result, Duration::from_secs(600));
        drop(slot);
    });
    response
}

async fn authorized_job(app: &App, c: &Credentials, id: &str) -> Result<jobs::Job, Response> {
    let job = app
        .downloads
        .lookup(id, c)
        .map_err(|(code, message)| error(code, message))?;
    let selection = background(Selection::load(app, c, &job.asset_ids)).await?;
    if job.share_id.as_ref() != selection.share_id || !selection.contains_all(&job.asset_ids) {
        return Err(error(404, "Job not found"));
    }
    Ok(job)
}

pub async fn status(app: App, c: Credentials, _: Request, id: &str) -> Response {
    match app.downloads.progress(id, &c) {
        Ok(status) => json(200, &status),
        Err((code, message)) => error(code, message),
    }
}

pub async fn file(app: App, c: Credentials, req: Request, id: &str) -> Response {
    let job = match authorized_job(&app, &c, id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    let jobs::State::Ready(path) = job.state else {
        return error(409, "Job not ready");
    };
    serve::zip(&path.path, &job.filename, req)
        .await
        .map(|body| {
            axum::body::Body::new(body.map_err(move |err| {
                let _keep_file_until_body_drops = &path;
                err
            }))
        })
}
