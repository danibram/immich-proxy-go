use super::UpstreamAccess;
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use std::collections::HashSet;

use crate::{
    immich::Upstream,
    immich::model::{self, bucket::Bucket},
    immich::{ApiError, Operation, ShareReadError},
};

async fn get<T: serde::de::DeserializeOwned>(
    upstream: &Upstream,
    c: &UpstreamAccess,
    path: &str,
    query: &[(&str, &str)],
) -> Result<T, ShareReadError> {
    let response = upstream
        .request(Operation::GetApi, path, c, query, HeaderMap::new(), None)
        .await?;
    let status = response.status();
    if status != StatusCode::OK {
        if status == StatusCode::BAD_REQUEST
            && !c.password.is_empty()
            && ShareReadError::is_stale_password(
                &response
                    .text()
                    .await
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            )
        {
            return Err(ShareReadError::StalePassword);
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            return Err(ApiError::Unavailable.into());
        }
        return Err(ApiError::Internal.into());
    }
    response.json().await.map_err(|_| ApiError::Internal.into())
}

#[derive(Deserialize)]
struct BucketRef {
    #[serde(rename = "timeBucket", default)]
    time_bucket: Option<String>,
}

pub(crate) fn valid_month(month: &str) -> bool {
    month.len() == 10
        && month.ends_with("-01")
        && chrono::NaiveDate::parse_from_str(month, "%Y-%m-%d").is_ok()
}

async fn read_month(
    upstream: &Upstream,
    c: &UpstreamAccess,
    album_id: &str,
    month: &str,
    assets: &mut Vec<model::Asset>,
) -> Result<(), ShareReadError> {
    let columns: Bucket = get(
        upstream,
        c,
        "/api/timeline/bucket",
        &[("albumId", album_id), ("timeBucket", month)],
    )
    .await?;
    columns.append(assets)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum AlbumRead<'a> {
    Full,
    FirstMonth,
    Selection(&'a [String]),
}

async fn fetch_album(
    upstream: &Upstream,
    c: &UpstreamAccess,
    album_id: &str,
    mode: AlbumRead<'_>,
) -> Result<(model::Album, Vec<String>), ShareReadError> {
    let raw = get(upstream, c, &format!("/api/albums/{album_id}"), &[]).await?;
    let mut album: model::Album = model::decode(raw)?;
    if album.asset_count <= 0 || album.assets.as_ref().is_some_and(|a| !a.is_empty()) {
        return Ok((album, Vec::new()));
    }

    let buckets: Option<Vec<Option<BucketRef>>> = get(
        upstream,
        c,
        "/api/timeline/buckets",
        &[("albumId", album_id)],
    )
    .await?;
    let mut months: Vec<_> = buckets
        .unwrap_or_default()
        .into_iter()
        .map(|bucket| {
            bucket
                .and_then(|bucket| bucket.time_bucket)
                .unwrap_or_default()
        })
        .collect();
    let remaining = if !matches!(mode, AlbumRead::Full)
        && !months.is_empty()
        && months.iter().all(|month| valid_month(month))
    {
        months.sort_unstable_by(|a, b| b.cmp(a));
        months.dedup();
        if matches!(mode, AlbumRead::FirstMonth) {
            months.split_off(1)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let mut assets = Vec::new();
    if let AlbumRead::Selection(ids) = mode {
        let mut missing: HashSet<_> = ids.iter().map(String::as_str).collect();
        let mut page = Vec::new();
        for month in months {
            read_month(upstream, c, album_id, &month, &mut page).await?;
            assets.extend(
                page.drain(..)
                    .filter(|asset| !asset.is_trashed && missing.remove(asset.id.as_str())),
            );
            if missing.is_empty() {
                break;
            }
        }
    } else {
        for month in months {
            read_month(upstream, c, album_id, &month, &mut assets).await?;
        }
    }
    album.assets = Some(assets);
    Ok((album, remaining))
}

impl Upstream {
    pub(crate) async fn album_selection(
        &self,
        c: &UpstreamAccess,
        album_id: &str,
        ids: &[String],
    ) -> Result<model::Album, ApiError> {
        self.read_album(c, album_id, AlbumRead::Selection(ids))
            .await
            .map(|(album, _)| album)
    }

    pub(crate) async fn gallery_album(
        &self,
        c: &UpstreamAccess,
        album_id: &str,
        paged: bool,
    ) -> Result<(model::Album, Vec<String>), ApiError> {
        let mode = if paged {
            AlbumRead::FirstMonth
        } else {
            AlbumRead::Full
        };
        self.read_album(c, album_id, mode).await
    }

    async fn read_album(
        &self,
        c: &UpstreamAccess,
        album_id: &str,
        mode: AlbumRead<'_>,
    ) -> Result<(model::Album, Vec<String>), ApiError> {
        let result = match fetch_album(self, c, album_id, mode).await {
            Err(ShareReadError::StalePassword) => {
                fetch_album(self, &c.without_password(), album_id, mode).await
            }
            result => result,
        };
        result.map_err(ShareReadError::into_api_error)
    }

    pub(crate) async fn gallery_month(
        &self,
        c: &UpstreamAccess,
        album_id: &str,
        month: &str,
    ) -> Result<Vec<model::Asset>, ApiError> {
        let mut assets = Vec::new();
        read_month(self, c, album_id, month, &mut assets)
            .await
            .map_err(ShareReadError::into_api_error)?;
        Ok(assets)
    }
}
