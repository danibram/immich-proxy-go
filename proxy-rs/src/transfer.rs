use crate::share::ShareRef;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum TransferKey {
    Id(String),
    Route(ShareRef),
}

impl TransferKey {
    pub(crate) fn new(id: &str, route: &ShareRef) -> Self {
        if id.is_empty() {
            Self::Route(route.clone())
        } else {
            Self::Id(id.to_owned())
        }
    }

    pub(crate) fn link_id(&self) -> &str {
        match self {
            Self::Id(id) => id,
            Self::Route(_) => "",
        }
    }
}

type Active = Arc<Mutex<HashMap<TransferKey, usize>>>;

pub(crate) struct TransferPolicy {
    per_share: usize,
    active: Active,
}

pub(crate) struct DownloadPermit {
    active: Active,
    share: TransferKey,
}

impl TransferPolicy {
    pub(crate) fn new(per_share: usize) -> Self {
        Self {
            per_share,
            active: Active::default(),
        }
    }

    pub(crate) fn download(&self, id: &str, route: &ShareRef) -> Option<DownloadPermit> {
        let share = TransferKey::new(id, route);
        let mut active = self.active.lock().unwrap();
        let count = active.entry(share.clone()).or_default();
        if self.per_share != 0 && *count >= self.per_share {
            return None;
        }
        *count += 1;
        Some(DownloadPermit {
            active: self.active.clone(),
            share,
        })
    }

    pub(crate) fn upload_slots(sessions: usize, configured: usize) -> usize {
        if configured == 0 {
            sessions / 2 + 1
        } else {
            configured
        }
    }

    pub(crate) fn matches_media(mime: &str, prefix: &[u8]) -> bool {
        let Some(detected) = infer::get(prefix) else {
            return false;
        };
        let actual = detected.mime_type();
        (actual.starts_with("image/") || actual.starts_with("video/"))
            && (mime == actual || (mime == "image/heic" && actual == "image/heif"))
    }
}

impl Drop for DownloadPermit {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap();
        if let Some(count) = active.get_mut(&self.share) {
            *count -= 1;
            if *count == 0 {
                active.remove(&self.share);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_slots_are_independent_and_reclaimed() {
        let policy = TransferPolicy::new(1);
        let key = ShareRef::Key("same".into());
        let slug = ShareRef::Slug("same".into());
        let first = policy.download("one", &key).unwrap();
        assert!(policy.download("one", &slug).is_none());
        assert!(policy.download("two", &key).is_some());
        drop(first);
        assert!(policy.download("one", &slug).is_some());
        let missing_id = policy.download("", &key).unwrap();
        assert!(policy.download("", &key).is_none());
        assert!(policy.download("", &slug).is_some());
        drop(missing_id);
        assert!(policy.active.lock().unwrap().is_empty());
    }
}
