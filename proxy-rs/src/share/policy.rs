use super::{LinkExpiry, privacy::PrivacyPolicy};
use crate::config::{OptionsConfig, SecurityConfig};
use std::time::Duration;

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
    Playback,
    Fullsize,
    Download,
    Upload,
}

#[derive(Clone, Copy)]
pub(super) struct AccessPolicy {
    link: LinkPermissions,
    download_enabled: bool,
    fullsize_enabled: bool,
    pub(super) privacy: PrivacyPolicy,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Denial {
    DownloadsDisabled,
    LinkDisallowsDownload,
    Expired,
    LinkDisallowsUpload,
    PlaybackDisabled,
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

impl AccessPolicy {
    pub(super) fn new(link: LinkPermissions, options: &OptionsConfig) -> Self {
        let privacy = PrivacyPolicy::new(link.metadata, options);
        Self {
            link,
            download_enabled: options.allow_download && privacy.allow_files,
            fullsize_enabled: options.max_zoom_quality == "fullsize" && privacy.allow_files,
            privacy,
        }
    }

    pub(super) fn media_limit(security: &SecurityConfig, protected: bool) -> Duration {
        Duration::from_secs(if protected {
            security.protected_media_grant_ttl_seconds
        } else {
            security.media_grant_ttl_seconds
        })
    }

    pub(super) fn authorize(self, operation: LinkOperation) -> Result<(), Denial> {
        use LinkOperation::*;
        match operation {
            Download if !self.download_enabled => Err(Denial::DownloadsDisabled),
            Download if !self.link.download => Err(Denial::LinkDisallowsDownload),
            _ if self.link.expiry.expired() => Err(Denial::Expired),
            Playback if !self.privacy.allow_files => Err(Denial::PlaybackDisabled),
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
    fn private_metadata_can_block_files_without_blocking_the_gallery() {
        let mut options = Config::default().options;
        options.require_metadata_for_files = true;
        options.max_zoom_quality = "fullsize".into();
        for (global, local) in [(true, false), (false, true), (true, true)] {
            options.show_metadata = global;
            let link = LinkPermissions {
                download: true,
                metadata: local,
                ..Default::default()
            };
            let policy = AccessPolicy::new(link, &options);
            assert!(policy.authorize(LinkOperation::Gallery).is_ok());
            assert_eq!(policy.download(), global && local);
            assert_eq!(policy.fullsize(), global && local);
            assert_eq!(
                policy.authorize(LinkOperation::Playback).is_ok(),
                global && local
            );
        }
    }

    #[test]
    fn expired_link_preserves_the_public_error_for_each_transfer() {
        let link = LinkPermissions {
            expiry: LinkExpiry(Some(chrono::Utc::now().fixed_offset())),
            ..Default::default()
        };
        let mut options = Config::default().options;
        options.allow_download = false;
        assert_eq!(
            AccessPolicy::new(link, &options).authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        options.allow_download = true;
        assert_eq!(
            AccessPolicy::new(link, &options).authorize(LinkOperation::Download),
            Err(Denial::LinkDisallowsDownload)
        );
        assert_eq!(
            AccessPolicy::new(link, &options).authorize(LinkOperation::Upload),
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
            AccessPolicy::new(link, &options).authorize(LinkOperation::Upload),
            Ok(())
        );
        let policy = AccessPolicy::new(link, &options);
        assert_eq!(policy.authorize(LinkOperation::Fullsize), Ok(()));
        assert_eq!(
            policy.authorize(LinkOperation::Download),
            Err(Denial::DownloadsDisabled)
        );
        assert!(!policy.download());
        assert!(policy.fullsize());
    }
}
