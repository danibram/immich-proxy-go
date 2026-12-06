mod credentials;
pub(crate) mod media;
pub(crate) mod read;

pub(crate) use credentials::Credentials;

use crate::{App, config::OptionsConfig, error, immich::model::SharedLink};
use axum::response::Response;

pub(crate) enum Transfer {
    Download,
    Upload,
}

#[derive(Debug, PartialEq, Eq)]
enum TransferDenial {
    DownloadsDisabled,
    LinkDisallowsDownload,
    Expired,
    LinkDisallowsUpload,
}

impl TransferDenial {
    fn response(self) -> Response {
        match self {
            Self::DownloadsDisabled => error(403, "Downloads are disabled"),
            Self::LinkDisallowsDownload => error(403, "Downloads are disabled for this share"),
            Self::Expired => error(410, "Shared link has expired"),
            Self::LinkDisallowsUpload => error(403, "Uploads are not allowed for this shared link"),
        }
    }
}

impl Transfer {
    pub(crate) async fn authorize(
        self,
        app: &App,
        credentials: &Credentials,
    ) -> Result<(SharedLink, Credentials), Response> {
        let (link, credentials, _) = app
            .upstream
            .load(credentials)
            .await
            .map_err(|e| e.response())?;
        self.check(&link, &app.config.options)
            .map_err(TransferDenial::response)?;
        Ok((link, credentials))
    }

    fn check(&self, link: &SharedLink, options: &OptionsConfig) -> Result<(), TransferDenial> {
        match self {
            Self::Download if !options.allow_download => Err(TransferDenial::DownloadsDisabled),
            Self::Download if !link.allow_download => Err(TransferDenial::LinkDisallowsDownload),
            _ if link.expired() => Err(TransferDenial::Expired),
            Self::Upload if !link.allow_upload => Err(TransferDenial::LinkDisallowsUpload),
            _ => Ok(()),
        }
    }
}

impl SharedLink {
    fn into_public_view(mut self, options: &OptionsConfig) -> Self {
        self.zoom_quality = if self.allow_download && options.max_zoom_quality == "fullsize" {
            "fullsize"
        } else {
            "preview"
        }
        .into();
        self.show_metadata &= options.show_metadata;
        self.allow_download &= options.allow_download;
        self.download_quality = options.download_quality().into();
        self.redact();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, immich::model};
    use serde_json::json;

    #[test]
    fn expired_link_preserves_the_public_error_for_each_transfer() {
        let link: SharedLink = model::decode(json!({"expiresAt": "2000-01-01T00:00:00Z"})).unwrap();
        let mut options = Config::default().options;
        options.allow_download = false;
        assert_eq!(
            Transfer::Download.check(&link, &options),
            Err(TransferDenial::DownloadsDisabled)
        );
        options.allow_download = true;
        assert_eq!(
            Transfer::Download.check(&link, &options),
            Err(TransferDenial::LinkDisallowsDownload)
        );
        assert_eq!(
            Transfer::Upload.check(&link, &options),
            Err(TransferDenial::Expired)
        );
    }

    #[test]
    fn disabling_downloads_keeps_permitted_uploads_and_fullsize_viewing() {
        let link: SharedLink =
            model::decode(json!({"allowDownload": true, "allowUpload": true})).unwrap();
        let mut options = Config::default().options;
        options.allow_download = false;
        options.max_zoom_quality = "fullsize".into();
        assert_eq!(Transfer::Upload.check(&link, &options), Ok(()));
        let view = link.into_public_view(&options);
        assert!(!view.allow_download);
        assert_eq!(view.zoom_quality, "fullsize");
    }
}
