use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderMap, HeaderValue, header};
use rand::{RngCore, rngs::OsRng};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use super::{Credentials, ShareRef};
use crate::immich::Revocation;

const COOKIE_NAME: &str = "immich-share-session";
const LEGACY_COOKIE: &str = "immich-share-password";
pub(super) const MAX_AGE: Duration = Duration::from_secs(86_400);
const MAX_SESSIONS: usize = 4096;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) struct SessionId([u8; 32]);

#[derive(Clone, Copy, Default)]
pub(crate) enum SessionUse {
    #[default]
    None,
    Authenticated {
        id: SessionId,
        expires: Instant,
    },
    ReplacedByPassword(SessionId),
}

impl SessionUse {
    pub(super) fn with_override(self) -> Self {
        match self {
            Self::Authenticated { id, .. } => Self::ReplacedByPassword(id),
            other => other,
        }
    }

    fn presented(self) -> Option<SessionId> {
        match self {
            Self::Authenticated { id, .. } | Self::ReplacedByPassword(id) => Some(id),
            Self::None => None,
        }
    }
}

struct Session {
    share: ShareRef,
    password: String,
    authorized_at: Instant,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<SessionId, Session>>);

#[derive(Debug)]
pub(super) enum StartError {
    Rotated,
    Unavailable,
}

fn cookies(headers: &HeaderMap) -> impl Iterator<Item = (&str, &str)> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
}

impl Sessions {
    pub(crate) fn resolve(
        &self,
        share: ShareRef,
        headers: &HeaderMap,
    ) -> (Credentials, Option<HeaderValue>) {
        let now = Instant::now();
        let session = cookies(headers)
            .find_map(|(name, token)| (name == COOKIE_NAME).then_some(token))
            .and_then(|token| URL_SAFE_NO_PAD.decode(token.trim_matches('"')).ok())
            .and_then(|bytes| bytes.try_into().ok())
            .map(SessionId)
            .and_then(|id| self.lookup(id, &share, now));

        let mut credentials = Credentials::new(share, now);
        if let Some((id, password, expires)) = session {
            credentials.set_password(password);
            credentials.session = SessionUse::Authenticated { id, expires };
        }
        if let Some(password) = headers
            .get("x-immich-share-password")
            .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
            .filter(|value| !value.is_empty())
        {
            credentials.set_password(password.to_owned());
        }
        let clear_legacy = cookies(headers)
            .any(|(name, _)| name == LEGACY_COOKIE)
            .then(|| {
                HeaderValue::from_str(&format!(
                    "{LEGACY_COOKIE}=; Path={}; Max-Age=0; HttpOnly; SameSite=Strict",
                    credentials.share().cookie_path()
                ))
                .ok()
            })
            .flatten();
        (credentials, clear_legacy)
    }

    pub(super) fn start(
        &self,
        credentials: &Credentials,
        lifetime: Duration,
        secure: bool,
        authorized_at: Instant,
    ) -> Result<HeaderValue, StartError> {
        let id = self.issue(credentials, lifetime, Instant::now(), authorized_at)?;
        let token = URL_SAFE_NO_PAD.encode(id.0);
        let max_age = lifetime.as_secs() + u64::from(lifetime.subsec_nanos() != 0);
        let secure = if secure { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{COOKIE_NAME}={token}; Path={}; Max-Age={max_age}; HttpOnly{secure}; SameSite=Strict",
            credentials.share().cookie_path()
        ))
        .map_err(|_| StartError::Unavailable)
    }

    fn issue(
        &self,
        credentials: &Credentials,
        lifetime: Duration,
        now: Instant,
        authorized_at: Instant,
    ) -> Result<SessionId, StartError> {
        let mut bytes = [0; 32];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|_| StartError::Unavailable)?;
        let id = SessionId(bytes);
        let mut sessions = self.0.lock().unwrap();
        if sessions.contains_key(&id) {
            return Err(StartError::Unavailable);
        }
        if let Some(previous) = credentials.session.presented()
            && sessions
                .remove(&previous)
                .is_none_or(|session| session.expires <= now)
        {
            return Err(StartError::Rotated);
        }
        if sessions.len() >= MAX_SESSIONS {
            sessions.retain(|_, session| session.expires > now);
            if sessions.len() >= MAX_SESSIONS {
                return Err(StartError::Unavailable);
            }
        }
        sessions.insert(
            id,
            Session {
                share: credentials.share().clone(),
                password: credentials.upstream().password().to_owned(),
                authorized_at,
                expires: now + lifetime,
            },
        );
        Ok(id)
    }

    pub(crate) fn is_active(&self, c: &Credentials) -> bool {
        let SessionUse::Authenticated { id, .. } = c.session else {
            return true;
        };
        self.0
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|session| &session.share == c.share() && session.expires > Instant::now())
    }

    fn lookup(
        &self,
        id: SessionId,
        share: &ShareRef,
        now: Instant,
    ) -> Option<(SessionId, String, Instant)> {
        let sessions = self.0.lock().unwrap();
        let session = sessions.get(&id)?;
        (&session.share == share && session.expires > now)
            .then(|| (id, session.password.clone(), session.expires))
    }

    pub(super) fn invalidate(
        &self,
        credentials: &Credentials,
        revocation: Revocation,
        checked_at: Instant,
    ) {
        match revocation {
            Revocation::MediaGrant => (),
            Revocation::Credential => {
                if let SessionUse::Authenticated { id, .. } = credentials.session {
                    let mut sessions = self.0.lock().unwrap();
                    if sessions
                        .get(&id)
                        .is_some_and(|session| session.authorized_at <= checked_at)
                    {
                        sessions.remove(&id);
                    }
                }
            }
            Revocation::ProtectedLink | Revocation::Link => {
                self.0.lock().unwrap().retain(|_, session| {
                    session.authorized_at > checked_at || &session.share != credentials.share()
                })
            }
        }
    }

    pub(super) fn confirm(&self, credentials: &Credentials, authorized_at: Instant) {
        if let SessionUse::Authenticated { id, .. } = credentials.session
            && let Some(session) = self.0.lock().unwrap().get_mut(&id)
        {
            session.authorized_at = session.authorized_at.max(authorized_at);
        }
    }

    pub(crate) fn sweep(&self, now: Instant) {
        self.0
            .lock()
            .unwrap()
            .retain(|_, session| session.expires > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        let mut credentials =
            Credentials::new(ShareRef::Key("shared-album".into()), Instant::now());
        credentials.set_password("fixture-password".into());
        credentials
    }

    #[test]
    fn token_has_entropy_and_is_scoped_to_the_link_and_lifetime() {
        let sessions = Sessions::default();
        let now = Instant::now();
        let id = sessions.issue(&credentials(), MAX_AGE, now, now).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(id.0).len(), 43);
        assert_eq!(
            sessions
                .lookup(id, &ShareRef::Key("shared-album".into()), now)
                .unwrap()
                .1,
            "fixture-password"
        );
        assert!(
            sessions
                .lookup(id, &ShareRef::Key("other-album".into()), now)
                .is_none()
        );
        assert!(
            sessions
                .lookup(id, &ShareRef::Slug("shared-album".into()), now)
                .is_none()
        );
        assert!(
            sessions
                .lookup(id, &ShareRef::Key("shared-album".into()), now + MAX_AGE)
                .is_none()
        );
        assert!(
            Sessions::default()
                .lookup(id, &ShareRef::Key("shared-album".into()), now)
                .is_none()
        );
        sessions.sweep(now + MAX_AGE);
        assert!(sessions.0.lock().unwrap().is_empty());
    }

    #[test]
    fn concurrent_renewals_have_one_successor() {
        let sessions = Sessions::default();
        let now = Instant::now();
        let mut c = credentials();
        let first = sessions.issue(&c, MAX_AGE, now, now).unwrap();
        c.session = SessionUse::ReplacedByPassword(first);
        let barrier = std::sync::Barrier::new(2);
        let rotate = || {
            barrier.wait();
            sessions.issue(&c, MAX_AGE, now, now)
        };
        let concurrent = std::thread::scope(|scope| {
            let first = scope.spawn(rotate);
            let second = scope.spawn(rotate);
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(concurrent.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(
            concurrent
                .iter()
                .any(|result| matches!(result, Err(StartError::Rotated)))
        );
        let next = concurrent.into_iter().find_map(Result::ok).unwrap();
        assert!(sessions.lookup(first, c.share(), now).is_none());
        assert!(sessions.lookup(next, c.share(), now).is_some());
    }

    #[test]
    fn capacity_does_not_evict_active_sessions_and_reclaims_expired_ones() {
        let sessions = Sessions::default();
        let now = Instant::now();
        let c = credentials();
        let first = sessions.issue(&c, MAX_AGE, now, now).unwrap();
        for _ in 1..MAX_SESSIONS {
            sessions.issue(&c, MAX_AGE, now, now).unwrap();
        }
        assert!(sessions.issue(&c, MAX_AGE, now, now).is_err());
        assert!(sessions.lookup(first, c.share(), now).is_some());
        assert!(
            sessions
                .issue(&c, MAX_AGE, now + MAX_AGE, now + MAX_AGE)
                .is_ok()
        );
    }

    #[test]
    fn public_transition_revokes_sessions_for_that_link_only() {
        let sessions = Sessions::default();
        let now = Instant::now();
        let c = credentials();
        let first = sessions.issue(&c, MAX_AGE, now, now).unwrap();
        let second = sessions.issue(&c, MAX_AGE, now, now).unwrap();
        let mut other = Credentials::new(ShareRef::Slug("shared-album".into()), now);
        other.set_password("fixture-password".into());
        let untouched = sessions.issue(&other, MAX_AGE, now, now).unwrap();
        let override_password = Credentials {
            session: SessionUse::ReplacedByPassword(first),
            ..c.clone()
        };

        sessions.invalidate(&override_password, Revocation::Credential, now);
        assert!(sessions.lookup(first, c.share(), now).is_some());

        let latest = now + Duration::from_secs(1);
        let renewed = sessions.issue(&c, MAX_AGE, latest, latest).unwrap();
        let late = sessions.issue(&c, MAX_AGE, latest, now).unwrap();
        sessions.invalidate(&c, Revocation::ProtectedLink, now);
        assert!(sessions.lookup(first, c.share(), now).is_none());
        assert!(sessions.lookup(second, c.share(), now).is_none());
        assert!(sessions.lookup(untouched, other.share(), now).is_some());
        assert!(sessions.lookup(renewed, c.share(), latest).is_some());
        assert!(sessions.lookup(late, c.share(), latest).is_none());
    }

    #[test]
    fn the_explicit_password_header_accepts_utf8() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-immich-share-password",
            HeaderValue::from_bytes("café".as_bytes()).unwrap(),
        );
        let (credentials, _) = Sessions::default().resolve(ShareRef::Key("album".into()), &headers);
        assert_eq!(credentials.upstream().password(), "café");
    }

    #[test]
    fn older_denials_do_not_revoke_a_more_recently_confirmed_session() {
        let sessions = Sessions::default();
        let started = Instant::now();
        let confirmed = started + Duration::from_secs(2);
        let mut c = credentials();
        let id = sessions.issue(&c, MAX_AGE, started, started).unwrap();
        c.session = SessionUse::Authenticated {
            id,
            expires: started + MAX_AGE,
        };
        sessions.confirm(&c, confirmed);
        sessions.invalidate(&c, Revocation::Credential, started);
        assert!(sessions.lookup(id, c.share(), confirmed).is_some());
        sessions.invalidate(&c, Revocation::Credential, confirmed);
        assert!(sessions.lookup(id, c.share(), confirmed).is_none());
    }
}
