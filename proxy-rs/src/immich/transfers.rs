use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde_json::{Value, json};

use super::{ApiError, Operation, Upstream, UpstreamAccess};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThumbnailSize {
    Default,
    Thumbnail,
    Preview,
    Fullsize,
}

impl ThumbnailSize {
    pub(crate) fn parse(size: &str) -> Option<Self> {
        match size {
            "" => Some(Self::Default),
            "thumbnail" => Some(Self::Thumbnail),
            "preview" => Some(Self::Preview),
            "fullsize" => Some(Self::Fullsize),
            _ => None,
        }
    }

    fn query_value(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Thumbnail => Some("thumbnail"),
            Self::Preview => Some("preview"),
            Self::Fullsize => Some("fullsize"),
        }
    }
}

pub(crate) enum Media {
    Thumbnail(ThumbnailSize),
    Original,
    Video { range: Option<HeaderValue> },
}

pub(crate) enum UploadReceipt {
    Duplicate,
    Accepted {
        status: StatusCode,
        id: String,
        created: bool,
    },
}

pub(crate) enum UploadError {
    Upstream(ApiError),
    Rejected {
        status: StatusCode,
        retry_after: Option<HeaderValue>,
    },
    InvalidResponse,
    AlbumAttachment,
}

impl From<ApiError> for UploadError {
    fn from(error: ApiError) -> Self {
        Self::Upstream(error)
    }
}

impl Upstream {
    pub(crate) async fn media(
        &self,
        credentials: &UpstreamAccess,
        id: &str,
        media: Media,
    ) -> Result<reqwest::Response, ApiError> {
        let mut headers = HeaderMap::new();
        let (endpoint, size) = match media {
            Media::Original => ("original", None),
            Media::Thumbnail(size) => {
                ("thumbnail", size.query_value().map(|size| [("size", size)]))
            }
            Media::Video { range } => {
                if let Some(range) = range {
                    headers.insert(header::RANGE, range);
                }
                ("video/playback", None)
            }
        };
        self.request(
            Operation::GetMedia,
            &format!("/api/assets/{id}/{endpoint}"),
            credentials,
            size.as_ref().map_or(&[], |query| &query[..]),
            headers,
            None,
        )
        .await
    }

    pub(crate) async fn upload(
        &self,
        credentials: &UpstreamAccess,
        album: Option<&str>,
        content_type: HeaderValue,
        body: reqwest::Body,
    ) -> Result<UploadReceipt, UploadError> {
        let attach = match album {
            Some(id) if !self.supports_login(credentials).await? => Some(id),
            _ => None,
        };
        let response = self
            .request(
                Operation::Upload,
                "/api/assets",
                credentials,
                &[],
                HeaderMap::from_iter([(header::CONTENT_TYPE, content_type)]),
                Some(body),
            )
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(UploadError::Rejected {
                status,
                retry_after: response.headers().get(header::RETRY_AFTER).cloned(),
            });
        }
        let result: Value = response
            .json()
            .await
            .map_err(|_| UploadError::InvalidResponse)?;
        if result["status"] == "duplicate" {
            return Ok(UploadReceipt::Duplicate);
        }
        let id = result["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(UploadError::InvalidResponse)?;
        if status == StatusCode::CREATED
            && let Some(album) = attach
        {
            self.attach_uploaded_asset(credentials, album, id)
                .await
                .map_err(|_| UploadError::AlbumAttachment)?;
        }
        Ok(UploadReceipt::Accepted {
            status,
            id: id.into(),
            created: result["status"] == "created",
        })
    }

    async fn attach_uploaded_asset(
        &self,
        credentials: &UpstreamAccess,
        album: &str,
        id: &str,
    ) -> Result<(), ApiError> {
        let path = format!("/api/albums/{album}/assets");
        let add = || {
            self.request(
                Operation::PutApi,
                &path,
                credentials,
                &[],
                HeaderMap::from_iter([(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )]),
                Some(json!({"ids":[id]}).to_string().into()),
            )
        };
        let mut response = add().await?;
        if response.status().is_server_error() {
            drop(response);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            response = add().await?;
        }
        if !response.status().is_success() {
            return Err(ApiError::Unavailable);
        }
        let bytes = response.bytes().await.map_err(|_| ApiError::Unavailable)?;
        if !bytes.is_empty() {
            let items: Vec<serde_json::Value> =
                serde_json::from_slice(&bytes).map_err(|_| ApiError::Unavailable)?;
            if items
                .iter()
                .any(|entry| entry["success"] != true && entry["error"] != "duplicate")
            {
                return Err(ApiError::Unavailable);
            }
        }
        Ok(())
    }
}
