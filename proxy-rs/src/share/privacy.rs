use crate::config::OptionsConfig;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) struct PrivacyPolicy {
    pub(super) show_metadata: bool,
    pub(super) allow_files: bool,
    pub(super) download_quality: &'static str,
}

impl PrivacyPolicy {
    pub(super) fn new(link_metadata: bool, options: &OptionsConfig) -> Self {
        let show_metadata = link_metadata && options.show_metadata;
        Self {
            show_metadata,
            allow_files: show_metadata || !options.require_metadata_for_files,
            download_quality: options.download_quality(),
        }
    }

    pub(super) fn cache_seconds(
        options: &OptionsConfig,
        protected: bool,
        session: Option<Duration>,
        remaining: Duration,
    ) -> u64 {
        let seconds = if protected {
            options.protected_media_cache_ttl
        } else {
            options.share_media_cache_ttl
        };
        let limit = remaining.as_secs().min(seconds.max(0) as u64);
        session.map_or(limit, |ttl| limit.min(ttl.as_secs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn caches_cannot_outlive_the_grant_or_session() {
        let mut options = Config::default().options;
        let seconds = Duration::from_secs;
        let cache = PrivacyPolicy::cache_seconds;
        assert_eq!(cache(&options, false, None, seconds(60)), 0);
        options.share_media_cache_ttl = 60;
        options.protected_media_cache_ttl = 15;
        assert_eq!(cache(&options, false, None, seconds(7)), 7);
        assert_eq!(cache(&options, true, Some(seconds(2)), seconds(10)), 2);
        assert_eq!(cache(&options, true, None, seconds(30)), 15);
        assert_eq!(cache(&options, false, None, Duration::ZERO), 0);
    }
}
