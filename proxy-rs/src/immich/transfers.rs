use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde_json::json;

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

pub(crate) enum UploadMode {
    Direct,
    Spooled,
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
        content_type: HeaderValue,
        body: reqwest::Body,
        mode: UploadMode,
    ) -> Result<reqwest::Response, ApiError> {
        let operation = match mode {
            UploadMode::Direct => Operation::PostApi,
            UploadMode::Spooled => Operation::Upload,
        };
        self.request(
            operation,
            "/api/assets",
            credentials,
            &[],
            HeaderMap::from_iter([(header::CONTENT_TYPE, content_type)]),
            Some(body),
        )
        .await
    }

    pub(crate) async fn attach_uploaded_asset(
        &self,
        credentials: &UpstreamAccess,
        album: &str,
        id: &str,
    ) {
        if self.supports_login(credentials).await {
            return;
        }
        let added = self
            .request(
                Operation::PutApi,
                &format!("/api/albums/{album}/assets"),
                credentials,
                &[],
                HeaderMap::from_iter([(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )]),
                Some(json!({"ids":[id]}).to_string().into()),
            )
            .await;
        match added {
            Ok(response)
                if response.status().is_success() || response.status() == StatusCode::FORBIDDEN => {
            }
            _ => eprintln!("Failed to add uploaded asset to album"),
        }
    }
}
