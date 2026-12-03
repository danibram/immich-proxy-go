mod archive;
mod jobs;
mod names;
mod serve;
#[cfg(test)]
mod tests;

pub use jobs::Jobs;

use crate::{App, Credentials, error, json, model, read, valid_uuid};
use axum::{body::to_bytes, extract::Request, response::Response};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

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
    ids.into_iter()
        .map(|id| {
            id.filter(|s| valid_uuid(s))
                .ok_or("Invalid asset ID format")
        })
        .collect()
}

pub(crate) async fn authorized_link(
    app: &App,
    c: &Credentials,
) -> Result<(model::SharedLink, Credentials), Response> {
    let (link, creds, _) = app.upstream.load(c).await.map_err(|e| e.response())?;
    if !app.config.options.allow_download {
        return Err(error(403, "Downloads are disabled"));
    }
    if !link.allow_download {
        return Err(error(403, "Downloads are disabled for this share"));
    }
    if link.expired() {
        return Err(error(410, "Shared link has expired"));
    }
    Ok((link, creds))
}

struct Selection {
    share_id: String,
    filename: String,
    assets: Vec<model::Asset>,
    credentials: Credentials,
}

impl Selection {
    async fn load(app: &App, c: &Credentials) -> Result<Self, Response> {
        let (link, credentials) = authorized_link(app, c).await?;
        let mut album = link.album;
        let members = if link.r#type == "ALBUM" {
            let id = album
                .as_ref()
                .map(|a| a.id.as_str())
                .filter(|id| !id.is_empty())
                .ok_or_else(|| crate::upstream::ApiError::Internal.response())?;
            let mut current = read::album(app, &credentials, id)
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
    let Ok(body) = to_bytes(req.into_body(), usize::MAX).await else {
        return error(400, "Invalid request body");
    };
    let ids = match requested_ids(&body) {
        Ok(ids) => ids,
        Err(message) => return error(400, message),
    };
    let selection = match Selection::load(&app, &c).await {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    let Some(assets) = selection.for_archive(&ids) else {
        return error(400, "One or more requested assets are unavailable");
    };
    let c = selection.credentials;
    let cap = app
        .config
        .security
        .max_concurrent_download_jobs
        .try_into()
        .unwrap_or(0);
    let Some(id) = app
        .downloads
        .create(&c, selection.share_id, selection.filename, ids, cap)
    else {
        return error(429, "Too many active download jobs, try again later");
    };
    let response = json(200, &serde_json::json!({"jobId": id}));
    tokio::spawn(async move {
        let result = archive::build(&app, &c, &id, assets).await;
        app.downloads.finish(id, result, Duration::from_secs(600));
    });
    response
}

async fn authorized_job(app: &App, c: &Credentials, id: &str) -> Result<jobs::Job, Response> {
    let job = app
        .downloads
        .lookup(id, c)
        .map_err(|(code, message)| error(code, message))?;
    let selection = Selection::load(app, c).await?;
    if job.share_id.as_ref() != selection.share_id || !selection.contains_all(&job.asset_ids) {
        return Err(error(404, "Job not found"));
    }
    Ok(job)
}

pub async fn status(app: App, c: Credentials, _: Request, id: &str) -> Response {
    match authorized_job(&app, &c, id).await {
        Ok(job) => json(200, &job.status(id)),
        Err(response) => response,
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
    serve::zip(&path, &job.filename, req).await
}
