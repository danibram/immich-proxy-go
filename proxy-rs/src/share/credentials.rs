use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::immich::UpstreamAccess;

use super::sessions::{SessionId, SessionUse};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ShareRef {
    Key(String),
    Slug(String),
}

impl ShareRef {
    pub(crate) fn value(&self) -> &str {
        match self {
            Self::Key(value) | Self::Slug(value) => value,
        }
    }

    pub(crate) fn cookie_path(&self) -> String {
        match self {
            Self::Key(value) => format!("/share/{value}"),
            Self::Slug(value) => format!("/s/{value}"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ShareOwner {
    Anonymous,
    Session(SessionId),
    Password([u8; 32]),
}

#[derive(Clone)]
pub struct Credentials {
    pub(super) upstream: UpstreamAccess,
    pub(super) session: SessionUse,
    pub(super) started: Instant,
}

impl Credentials {
    pub(crate) fn new(share: ShareRef, started: Instant) -> Self {
        Self {
            upstream: UpstreamAccess::new(share, String::new()),
            session: SessionUse::None,
            started,
        }
    }

    pub(crate) fn share(&self) -> &ShareRef {
        self.upstream.share()
    }

    pub(crate) fn upstream(&self) -> &UpstreamAccess {
        &self.upstream
    }

    pub(super) fn into_upstream(self) -> UpstreamAccess {
        self.upstream
    }

    pub(crate) fn owner(&self) -> ShareOwner {
        if let SessionUse::Authenticated { id, .. } = self.session {
            ShareOwner::Session(id)
        } else if self.upstream.password().is_empty() {
            ShareOwner::Anonymous
        } else {
            ShareOwner::Password(
                Sha256::new()
                    .chain_update(self.share().value().as_bytes())
                    .chain_update([0])
                    .chain_update(self.upstream.password().as_bytes())
                    .finalize()
                    .into(),
            )
        }
    }

    pub(super) fn set_password(&mut self, password: String) {
        self.upstream = UpstreamAccess::new(self.share().clone(), password);
        self.session = self.session.with_override();
    }

    pub(super) fn authorized(&self, upstream: UpstreamAccess) -> Self {
        let session = if upstream.password().is_empty() {
            SessionUse::None
        } else {
            self.session
        };
        Self {
            upstream,
            session,
            started: self.started,
        }
    }

    pub(crate) fn refresh_check(&mut self) {
        self.started = Instant::now();
        self.upstream =
            UpstreamAccess::new(self.share().clone(), self.upstream.password().to_owned());
    }

    pub(super) fn session_remaining(&self) -> Option<Duration> {
        match self.session {
            SessionUse::Authenticated { expires, .. } => {
                Some(expires.saturating_duration_since(Instant::now()))
            }
            _ => None,
        }
    }
}
