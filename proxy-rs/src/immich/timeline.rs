use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use crate::{
    immich::Upstream,
    immich::model::{self, bucket::Bucket},
    immich::{ApiError, Operation, ShareReadError},
    share::Credentials,
};

async fn get<T: serde::de::DeserializeOwned>(
    upstream: &Upstream,
    c: &Credentials,
    path: &str,
    query: &[(&str, &str)],
) -> Result<T, ShareReadError> {
    let response = upstream
        .request(Operation::GetApi, path, c, query, HeaderMap::new(), None)
        .await?;
    if response.status() != StatusCode::OK {
        if response.status() == StatusCode::BAD_REQUEST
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
        return Err(ApiError::Internal.into());
    }
    response.json().await.map_err(|_| ApiError::Internal.into())
}

async fn fetch_album(
    upstream: &Upstream,
    c: &Credentials,
    album_id: &str,
) -> Result<model::Album, ShareReadError> {
    #[derive(Deserialize)]
    struct BucketRef {
        #[serde(rename = "timeBucket", default)]
        time_bucket: Option<String>,
    }

    let raw = get(upstream, c, &format!("/api/albums/{album_id}"), &[]).await?;
    let mut album: model::Album = model::decode(raw)?;
    if album.asset_count <= 0 || album.assets.as_ref().is_some_and(|a| !a.is_empty()) {
        return Ok(album);
    }

    let buckets: Option<Vec<Option<BucketRef>>> = get(
        upstream,
        c,
        "/api/timeline/buckets",
        &[("albumId", album_id)],
    )
    .await?;
    let mut assets = Vec::new();
    for bucket in buckets.unwrap_or_default() {
        let month = bucket
            .and_then(|bucket| bucket.time_bucket)
            .unwrap_or_default();
        let columns: Bucket = get(
            upstream,
            c,
            "/api/timeline/bucket",
            &[("albumId", album_id), ("timeBucket", &month)],
        )
        .await?;
        columns.append(&mut assets)?;
    }
    album.assets = Some(assets);
    Ok(album)
}

impl Upstream {
    pub(crate) async fn album(
        &self,
        c: &Credentials,
        album_id: &str,
    ) -> Result<model::Album, ApiError> {
        let result = match fetch_album(self, c, album_id).await {
            Err(ShareReadError::StalePassword) => {
                fetch_album(self, &c.without_password(), album_id).await
            }
            result => result,
        };
        result.map_err(ShareReadError::into_api_error)
    }
}
