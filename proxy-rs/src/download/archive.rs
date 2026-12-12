use super::names::{EntryNames, entry_name};
use super::{DiskQuota, Reservation};
use crate::immich::{ApiError, Media, ThumbnailSize, model};
use crate::{App, share::Credentials};
use axum::http::{StatusCode, header};
use futures_util::{StreamExt, stream};
use rawzip::ZipArchiveWriter;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    time::Duration,
};
use tempfile::{Builder, NamedTempFile, TempPath};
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

const QUOTA_ERROR: &str = "Download exceeds the ZIP or temporary storage limit";
const STORE_ERROR: &str = "Failed to store a download";

pub(super) struct Archive {
    pub(super) path: TempPath,
    pub(super) reservation: Reservation,
}

struct Staged {
    data: Archive,
    name: String,
}

async fn copy_body(
    mut response: reqwest::Response,
    dir: &Path,
    quota: &DiskQuota,
) -> Result<Option<Archive>, &'static str> {
    let mut reservation = quota
        .reserve(dir, response.content_length().unwrap_or_default())
        .map_err(|_| QUOTA_ERROR)?;
    let (file, path) = NamedTempFile::new_in(dir)
        .map_err(|_| STORE_ERROR)?
        .into_parts();
    let mut file = fs::File::from_std(file);
    let mut written = 0u64;
    loop {
        let Ok(Ok(chunk)) = timeout(Duration::from_secs(60), response.chunk()).await else {
            return Ok(None);
        };
        let Some(bytes) = chunk else { break };
        written = written.checked_add(bytes.len() as u64).ok_or(QUOTA_ERROR)?;
        reservation.grow_to(dir, written).map_err(|_| QUOTA_ERROR)?;
        file.write_all(&bytes).await.map_err(|_| STORE_ERROR)?;
        reservation.written(bytes.len() as u64);
    }
    file.flush().await.map_err(|_| STORE_ERROR)?;
    Ok(Some(Archive { path, reservation }))
}

async fn stage(
    app: &App,
    c: &Credentials,
    dir: &Path,
    quota: &DiskQuota,
    index: usize,
    asset: Asset,
) -> Result<(usize, Staged), &'static str> {
    const FAILURE: &str = "Could not prepare every requested file";
    let quality = app.config.options.download_quality();
    let resized = asset.image && quality != "original";
    let size = ThumbnailSize::parse(quality).filter(|_| resized);
    for delay in [0, 100, 400] {
        if delay != 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        let media = size.map_or(Media::Original, Media::Thumbnail);
        let response = match app.upstream.media(c.upstream(), &asset.id, media).await {
            Ok(response) => response,
            Err(ApiError::Busy) => return Err("Immich request capacity exhausted"),
            Err(_) => continue,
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
        if let Some(data) = copy_body(response, dir, quota).await? {
            return Ok((index, Staged { data, name }));
        }
    }
    Err(FAILURE)
}

pub(super) async fn build(
    app: &App,
    c: &Credentials,
    id: &str,
    assets: Vec<Asset>,
) -> Result<Archive, &'static str> {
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
    let quota = || app.downloads.quota.limited(app.downloads.max_zip_size);
    let staged_quota = quota();
    let output_quota = quota();
    let mut staged = Vec::with_capacity(assets.len());
    {
        let downloads = assets
            .into_iter()
            .enumerate()
            .map(|(index, asset)| stage(app, c, dir.path(), &staged_quota, index, asset));
        let parallelism = (app.config.security.max_concurrent_upstream_requests / 2).clamp(1, 4);
        let mut active = stream::iter(downloads).buffer_unordered(parallelism);
        while let Some(result) = active.next().await {
            staged.push(result?);
            app.downloads.staged(id);
        }
    }
    staged.sort_unstable_by_key(|(index, _)| *index);
    tokio::task::spawn_blocking(move || {
        let _dir = dir;
        write_zip(staged, output_quota)
    })
    .await
    .map_err(|_| "Failed to finalize ZIP")?
}

struct ZipWriter {
    file: NamedTempFile,
    reservation: Reservation,
    position: u64,
}

impl Write for ZipWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let end = self
            .position
            .checked_add(data.len() as u64)
            .ok_or_else(|| io::Error::other(QUOTA_ERROR))?;
        self.reservation.grow_to(self.file.path(), end)?;
        let written = self.file.write(data)?;
        self.position += written as u64;
        self.reservation.written(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn write_zip(staged: Vec<(usize, Staged)>, quota: DiskQuota) -> Result<Archive, &'static str> {
    let file = Builder::new()
        .prefix("immich-download-")
        .suffix(".zip")
        .tempfile()
        .map_err(|_| "Failed to create ZIP")?;
    let payload = staged
        .iter()
        .map(|(_, item)| item.data.reservation.len())
        .sum();
    let reservation = quota
        .reserve(file.path(), payload)
        .map_err(|_| QUOTA_ERROR)?;
    let mut output = ZipWriter {
        file,
        reservation,
        position: 0,
    };
    write_entries(&mut output, staged)
        .map_err(|_| "Failed to finalize ZIP within storage limits")?;
    Ok(Archive {
        path: output.file.into_temp_path(),
        reservation: output.reservation,
    })
}

fn write_entries(file: &mut ZipWriter, staged: Vec<(usize, Staged)>) -> Result<(), rawzip::Error> {
    let mut names = EntryNames::default();
    let mut zip = ZipArchiveWriter::new(BufWriter::new(file));
    for (_, item) in staged {
        let mut source = File::open(&item.data.path)?;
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
