use super::LinkExpiry;
use crate::config::OptionsConfig;

#[derive(Clone, Copy, Default)]
pub(super) struct LinkPermissions {
    pub(super) download: bool,
    pub(super) upload: bool,
    pub(super) metadata: bool,
    pub(super) expiry: LinkExpiry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkOperation {
    View,
    Gallery,
    Fullsize,
    Download,
    Upload,
}

#[derive(Clone, Copy)]
pub(super) struct LinkPolicy {
    link: LinkPermissions,
    download_enabled: bool,
    fullsize_enabled: bool,
    pub(super) show_metadata: bool,
    pub(super) download_quality: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Denial {
    DownloadsDisabled,
    LinkDisallowsDownload,
    Expired,
    LinkDisallowsUpload,
    FullsizeDisabled,
    LinkDisallowsFullsize,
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
    pub(super) fn new(link: LinkPermissions, options: &OptionsConfig) -> Self {
        Self {
            link,
            download_enabled: options.allow_download,
            fullsize_enabled: options.max_zoom_quality == "fullsize",
            show_metadata: link.metadata && options.show_metadata,
            download_quality: options.download_quality(),
        }
    }

    pub(super) fn authorize(self, operation: LinkOperation) -> Result<(), Denial> {
        use LinkOperation::*;
        match operation {
            Download if !self.download_enabled => Err(Denial::DownloadsDisabled),
            Download if !self.link.download => Err(Denial::LinkDisallowsDownload),
            _ if self.link.expiry.expired() => Err(Denial::Expired),
            Fullsize if !self.fullsize_enabled => Err(Denial::FullsizeDisabled),
            Fullsize if !self.link.download => Err(Denial::LinkDisallowsFullsize),
            Upload if !self.link.upload => Err(Denial::LinkDisallowsUpload),
            _ => Ok(()),
        }
    }

    pub(super) fn fullsize(self) -> bool {
        self.authorize(LinkOperation::Fullsize).is_ok()
    }

    pub(super) fn download(self) -> bool {
        self.authorize(LinkOperation::Download).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn expired_link_preserves_the_public_error_for_each_transfer() {
        let link = LinkPermissions {
            expiry: LinkExpiry(Some(chrono::Utc::now().fixed_offset())),
            ..Default::default()
        };
        let mut options = Config::default().options;
        options.allow_download = false;
        assert_eq!(
            LinkPolicy::new(link, &options).authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        options.allow_download = true;
        assert_eq!(
            LinkPolicy::new(link, &options).authorize(LinkOperation::Download),
            Err(Denial::LinkDisallowsDownload)
        );
        assert_eq!(
            LinkPolicy::new(link, &options).authorize(LinkOperation::Upload),
            Err(Denial::Expired)
        );
    }

    #[test]
    fn disabling_downloads_keeps_permitted_uploads_and_fullsize_viewing() {
        let link = LinkPermissions {
            download: true,
            upload: true,
            ..Default::default()
        };
        let mut options = Config::default().options;
        options.allow_download = false;
        options.max_zoom_quality = "fullsize".into();
        assert_eq!(
            LinkPolicy::new(link, &options).authorize(LinkOperation::Upload),
            Ok(())
        );
        let policy = LinkPolicy::new(link, &options);
        assert_eq!(policy.authorize(LinkOperation::Fullsize), Ok(()));
        assert_eq!(
            policy.authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        assert!(!policy.download());
        assert!(policy.fullsize());
    }
}
