use super::names::{EntryNames, entry_name};
use crate::immich::model;
use crate::{App, immich::Operation, share::Credentials};
use axum::http::{HeaderMap, StatusCode, header};
use futures_util::{StreamExt, stream};
use rawzip::ZipArchiveWriter;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::{Builder, TempPath};
use tokio::{
    fs,
    io::AsyncWriteExt,
    time::{sleep, timeout},
};

pub(super) struct Asset {
    id: String,
    image: bool,
    name: String,
    mime: String,
}

impl Asset {
    pub(super) fn from_link(asset: &model::Asset) -> Self {
        Self {
            id: asset.id.clone(),
            image: asset.r#type == "IMAGE",
            name: asset.original_file_name.clone(),
            mime: asset.original_mime_type.clone(),
        }
    }
}

struct Staged {
    path: PathBuf,
    name: String,
}

async fn copy_body(mut response: reqwest::Response, mut file: fs::File) -> io::Result<()> {
    while let Some(bytes) = timeout(Duration::from_secs(60), response.chunk())
        .await?
        .map_err(io::Error::other)?
    {
        file.write_all(&bytes).await?;
    }
    file.flush().await
}

async fn stage(
    app: &App,
    c: &Credentials,
    dir: &Path,
    index: usize,
    asset: Asset,
) -> Result<(usize, Staged), &'static str> {
    const FAILURE: &str = "Could not prepare every requested file";
    let quality = app.config.options.download_quality();
    let resized = asset.image && quality != "original";
    let endpoint = if resized { "thumbnail" } else { "original" };
    let route = format!("/api/assets/{}/{endpoint}", asset.id);
    let params = [("size", quality)];
    let query = if resized { &params[..] } else { &[] };
    let path = dir.join(index.to_string());
    for delay in [0, 100, 400] {
        if delay != 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        let Ok(response) = app
            .upstream
            .request(
                Operation::GetMedia,
                &route,
                c,
                query,
                HeaderMap::new(),
                None,
            )
            .await
        else {
            continue;
        };
        let status = response.status();
        if status != StatusCode::OK {
            if status == StatusCode::REQUEST_TIMEOUT
                || status == StatusCode::TOO_MANY_REQUESTS
                || status.as_u16() >= 500
            {
                continue;
            }
            return Err(FAILURE);
        }
        let header_text = |key| {
            response
                .headers()
                .get(key)
                .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
                .unwrap_or_default()
        };
        let name = entry_name(
            &asset.id,
            &asset.name,
            &asset.mime,
            resized,
            header_text(header::CONTENT_TYPE),
            header_text(header::CONTENT_DISPOSITION),
        );
        let file = fs::File::create(&path).await.map_err(|_| FAILURE)?;
        if copy_body(response, file).await.is_ok() {
            return Ok((index, Staged { path, name }));
        }
    }
    Err(FAILURE)
}

pub(super) async fn build(
    app: &App,
    c: &Credentials,
    id: &str,
    assets: Vec<Asset>,
) -> Result<TempPath, &'static str> {
    let mut staging = Builder::new();
    staging.prefix("immich-download-stage-");
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        staging.permissions(Permissions::from_mode(0o700));
    }
    let dir = staging
        .tempdir()
        .map_err(|_| "Failed to prepare download")?;
    let mut staged = Vec::with_capacity(assets.len());
    {
        let downloads = assets
            .into_iter()
            .enumerate()
            .map(|(index, asset)| stage(app, c, dir.path(), index, asset));
        let mut active = stream::iter(downloads).buffer_unordered(4);
        while let Some(result) = active.next().await {
            staged.push(result?);
            app.downloads.staged(id);
        }
    }
    staged.sort_unstable_by_key(|(index, _)| *index);
    tokio::task::spawn_blocking(move || {
        let _dir = dir;
        write_zip(staged)
    })
    .await
    .map_err(|_| "Failed to finalize ZIP")?
}

fn write_zip(staged: Vec<(usize, Staged)>) -> Result<TempPath, &'static str> {
    let mut output = Builder::new()
        .prefix("immich-download-")
        .suffix(".zip")
        .tempfile()
        .map_err(|_| "Failed to create ZIP")?;
    write_entries(output.as_file_mut(), staged).map_err(|_| "Failed to finalize ZIP")?;
    Ok(output.into_temp_path())
}

fn write_entries(file: &mut File, staged: Vec<(usize, Staged)>) -> Result<(), rawzip::Error> {
    let mut names = EntryNames::default();
    let mut zip = ZipArchiveWriter::new(BufWriter::new(file));
    for (_, item) in staged {
        let mut source = File::open(item.path)?;
        let name = names.next(item.name);
        let (mut entry, config) = zip.new_file(name.as_str()).start()?;
        let mut data = config.wrap(&mut entry);
        io::copy(&mut source, &mut data)?;
        let (_, descriptor) = data.finish()?;
        entry.finish(descriptor)?;
    }
    zip.finish()?.flush()?;
    Ok(())
}
