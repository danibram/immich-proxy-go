use std::time::{Duration, Instant};

use super::sessions::SessionUse;

#[derive(Clone, Default)]
pub struct Credentials {
    pub key: String,
    pub slug: bool,
    pub password: String,
    pub(crate) session: SessionUse,
    pub(crate) login: tokio::sync::OnceCell<crate::immich::Login>,
    pub(crate) request_started: Option<Instant>,
}

impl Credentials {
    pub fn cookie_path(&self) -> String {
        format!("/{}/{}", if self.slug { "s" } else { "share" }, self.key)
    }

    pub(crate) fn checked_at(&self) -> Instant {
        self.request_started.unwrap_or_else(Instant::now)
    }

    pub(super) fn set_password(&mut self, password: String) {
        self.password = password;
        self.session = self.session.with_override();
        self.login = Default::default();
    }

    pub(super) fn session_remaining(&self) -> Option<Duration> {
        match self.session {
            SessionUse::Authenticated { expires, .. } => {
                Some(expires.saturating_duration_since(Instant::now()))
            }
            _ => None,
        }
    }

    pub fn without_password(&self) -> Self {
        Self {
            key: self.key.clone(),
            slug: self.slug,
            request_started: self.request_started,
            ..Default::default()
        }
    }
}
