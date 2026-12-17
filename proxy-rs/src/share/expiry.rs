use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct LinkExpiry(pub(crate) Option<DateTime<FixedOffset>>);

impl LinkExpiry {
    pub(crate) fn expired(self) -> bool {
        self.0.is_some_and(|end| Utc::now() >= end)
    }

    pub(super) fn remaining(self, maximum: Duration) -> Option<Duration> {
        match self.0 {
            None => Some(maximum),
            Some(end) => (end - Utc::now().fixed_offset())
                .to_std()
                .ok()
                .filter(|ttl| !ttl.is_zero())
                .map(|ttl| ttl.min(maximum)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_access_ends_at_the_earlier_of_the_link_expiry_and_the_local_limit() {
        let limit = Duration::from_secs(300);
        let now = Utc::now().fixed_offset();
        assert_eq!(LinkExpiry::default().remaining(limit), Some(limit));
        assert_eq!(
            LinkExpiry(Some(now + limit * 2)).remaining(limit),
            Some(limit)
        );
        let short = LinkExpiry(Some(now + Duration::from_secs(60)));
        assert!(
            short
                .remaining(limit)
                .is_some_and(|ttl| ttl <= Duration::from_secs(60))
        );
        let expired = LinkExpiry(Some(now));
        assert!(expired.expired());
        assert_eq!(expired.remaining(limit), None);
    }
}
