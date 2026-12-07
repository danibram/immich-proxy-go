use axum::response::Response;

use crate::{config::OptionsConfig, error, immich::model::SharedLink};

use super::Credentials;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkOperation {
    View,
    Gallery,
    Fullsize,
    Download,
    Upload,
}

pub(crate) struct AuthorizedLink {
    pub(crate) link: SharedLink,
    pub(crate) credentials: Credentials,
    pub(super) policy: LinkPolicy,
}

#[derive(Clone, Copy)]
pub(super) struct LinkPolicy {
    link_download: bool,
    upload: bool,
    expired: bool,
    download_enabled: bool,
    fullsize_enabled: bool,
    pub(super) show_metadata: bool,
    download_quality: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Denial {
    DownloadsDisabled,
    LinkDisallowsDownload,
    Expired,
    LinkDisallowsUpload,
    FullsizeDisabled,
    LinkDisallowsFullsize,
}

impl Denial {
    pub(super) fn response(self) -> Response {
        match self {
            Self::DownloadsDisabled => error(403, "Downloads are disabled"),
            Self::LinkDisallowsDownload => error(403, "Downloads are disabled for this share"),
            Self::Expired => error(410, "Shared link has expired"),
            Self::LinkDisallowsUpload => error(403, "Uploads are not allowed for this shared link"),
            Self::FullsizeDisabled => error(403, "Full-size viewing is disabled"),
            Self::LinkDisallowsFullsize => {
                error(403, "Full-size viewing is disabled for this share")
            }
        }
    }
}

impl LinkOperation {
    pub(super) fn check_configuration(self, options: &OptionsConfig) -> Result<(), Denial> {
        if self == Self::Fullsize && options.max_zoom_quality != "fullsize" {
            return Err(Denial::FullsizeDisabled);
        }
        Ok(())
    }
}

impl LinkPolicy {
    pub(super) fn new(link: &SharedLink, options: &OptionsConfig) -> Self {
        Self {
            link_download: link.allow_download,
            upload: link.allow_upload,
            expired: link.expired(),
            download_enabled: options.allow_download,
            fullsize_enabled: options.max_zoom_quality == "fullsize",
            show_metadata: link.show_metadata && options.show_metadata,
            download_quality: options.download_quality(),
        }
    }

    pub(super) fn authorize(self, operation: LinkOperation) -> Result<(), Denial> {
        use LinkOperation::*;
        match operation {
            Download if !self.download_enabled => Err(Denial::DownloadsDisabled),
            Download if !self.link_download => Err(Denial::LinkDisallowsDownload),
            _ if self.expired => Err(Denial::Expired),
            Fullsize if !self.fullsize_enabled => Err(Denial::FullsizeDisabled),
            Fullsize if !self.link_download => Err(Denial::LinkDisallowsFullsize),
            Upload if !self.upload => Err(Denial::LinkDisallowsUpload),
            _ => Ok(()),
        }
    }

    pub(super) fn fullsize(self) -> bool {
        self.fullsize_enabled && self.link_download
    }

    pub(super) fn public_view(self, mut link: SharedLink) -> SharedLink {
        link.zoom_quality = if self.fullsize() {
            "fullsize"
        } else {
            "preview"
        }
        .into();
        link.show_metadata = self.show_metadata;
        link.allow_download = self.link_download && self.download_enabled;
        link.download_quality = self.download_quality.into();
        link.redact();
        link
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
            LinkPolicy::new(&link, &options).authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        options.allow_download = true;
        assert_eq!(
            LinkPolicy::new(&link, &options).authorize(LinkOperation::Download),
            Err(Denial::LinkDisallowsDownload)
        );
        assert_eq!(
            LinkPolicy::new(&link, &options).authorize(LinkOperation::Upload),
            Err(Denial::Expired)
        );
    }

    #[test]
    fn disabling_downloads_keeps_permitted_uploads_and_fullsize_viewing() {
        let link: SharedLink =
            model::decode(json!({"allowDownload": true, "allowUpload": true})).unwrap();
        let mut options = Config::default().options;
        options.allow_download = false;
        options.max_zoom_quality = "fullsize".into();
        assert_eq!(
            LinkPolicy::new(&link, &options).authorize(LinkOperation::Upload),
            Ok(())
        );
        let policy = LinkPolicy::new(&link, &options);
        assert_eq!(policy.authorize(LinkOperation::Fullsize), Ok(()));
        assert_eq!(
            policy.authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        let view = policy.public_view(link);
        assert!(!view.allow_download);
        assert_eq!(view.zoom_quality, "fullsize");
    }
}
