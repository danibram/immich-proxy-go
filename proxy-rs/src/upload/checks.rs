use axum::{body::to_bytes, extract::Request, http::StatusCode, response::Response};
use futures_util::{StreamExt, stream};
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    authorize,
    forward::multipart,
    metadata::{INVALID_CHECKSUM, valid_checksum},
};
use crate::{App, error, immich::Operation, share::Credentials};

#[derive(Default, Deserialize)]
struct File {
    name: Option<String>,
    checksum: Option<String>,
}

#[derive(Default, Deserialize)]
struct Batch {
    files: Option<Vec<Option<File>>>,
}

async fn probe(app: &App, c: &Credentials, file: File) -> Value {
    let checksum = file.checksum.unwrap_or_default();
    let part = Part::text("x")
        .file_name("probe.xyz")
        .mime_str("application/octet-stream")
        .unwrap();
    let (mut headers, body) = multipart(Form::new().part("assetData", part));
    headers.insert("x-immich-checksum", checksum.parse().unwrap());
    let mut result =
        json!({"name": file.name.unwrap_or_default(), "checksum": checksum, "exists": false});
    if let Ok(resp) = app
        .upstream
        .request(
            Operation::PostApi,
            "/api/assets",
            c,
            &[],
            headers,
            Some(body),
        )
        .await
        && resp.status() == StatusCode::OK
        && let Ok(verdict) = resp.json::<Value>().await
        && verdict["status"] == "duplicate"
        && let Some(id) = verdict["id"].as_str().filter(|s| !s.is_empty())
    {
        result["exists"] = true.into();
        result["assetId"] = id.into();
    }
    result
}

pub async fn check(app: App, c: Credentials, req: Request) -> Response {
    let access = match authorize(&app, &c).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Ok(bytes) = to_bytes(req.into_body(), 256 * 1024).await else {
        return error(400, "Invalid JSON body");
    };
    let Ok(batch) = serde_json::from_slice::<Option<Batch>>(&bytes) else {
        return error(400, "Invalid JSON body");
    };
    let files = batch.unwrap_or_default().files.unwrap_or_default();
    if files.len() > 500 {
        return error(400, "Too many files in one check (max 500)");
    }
    let files: Vec<_> = files.into_iter().map(Option::unwrap_or_default).collect();
    if files
        .iter()
        .any(|f| !valid_checksum(f.checksum.as_deref().unwrap_or_default()))
    {
        return error(400, INVALID_CHECKSUM);
    }
    let results: Vec<_> = stream::iter(files)
        .map(|file| probe(&app, &access.c, file))
        .buffered(8)
        .collect()
        .await;
    crate::json(200, &json!({"results": results}))
}
