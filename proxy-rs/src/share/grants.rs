use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

use crate::immich::{Login, Revocation, UpstreamAccess};

use super::ShareRef;

pub(super) struct GrantCheck {
    started: Instant,
    key: GrantKey,
    revision: Option<Arc<()>>,
}

pub(super) const MEDIA_GRANT_TTL: Duration = Duration::from_secs(300);
const MAX_MEDIA_GRANTS: usize = 1024;

struct MediaGrant {
    checked_at: Instant,
    until: Instant,
    login: Option<Login>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct GrantKey {
    link: [u8; 32],
    password: Option<[u8; 32]>,
}

#[derive(Default)]
struct GrantState {
    revisions: HashMap<GrantKey, PendingCheck>,
    entries: HashMap<GrantKey, MediaGrant>,
}

struct PendingCheck {
    revision: Weak<()>,
    invalidated_at: Option<Instant>,
}

impl PendingCheck {
    fn invalidate(&mut self, checked_at: Instant) {
        self.invalidated_at = Some(
            self.invalidated_at
                .map_or(checked_at, |at| at.max(checked_at)),
        );
    }
}

impl GrantState {
    fn current(&self, check: &GrantCheck) -> bool {
        check.revision.as_ref().is_some_and(|revision| {
            self.revisions.get(&check.key).is_some_and(|current| {
                current.revision.ptr_eq(&Arc::downgrade(revision))
                    && current.invalidated_at.is_none_or(|at| check.started > at)
            })
        })
    }
}

#[derive(Default)]
pub(super) struct MediaGrants(Mutex<GrantState>);

impl MediaGrants {
    fn link_hasher(c: &UpstreamAccess) -> Sha256 {
        let mut hash = Sha256::new();
        hash.update([u8::from(matches!(c.share(), ShareRef::Slug(_)))]);
        hash.update(c.share().value().len().to_be_bytes());
        hash.update(c.share().value().as_bytes());
        hash
    }

    fn key(c: &UpstreamAccess) -> GrantKey {
        let hash = Self::link_hasher(c);
        GrantKey {
            link: hash.clone().finalize().into(),
            password: (!c.password().is_empty())
                .then(|| hash.chain_update(c.password().as_bytes()).finalize().into()),
        }
    }

    pub(super) fn checkpoint(&self, c: &UpstreamAccess, started: Instant) -> GrantCheck {
        let key = Self::key(c);
        let mut state = self.0.lock().unwrap();
        let revisions = &mut state.revisions;
        if let Some(revision) = revisions
            .get(&key)
            .and_then(|pending| pending.revision.upgrade())
        {
            return GrantCheck {
                started,
                key,
                revision: Some(revision),
            };
        }
        if revisions.len() >= MAX_MEDIA_GRANTS {
            revisions.retain(|_, pending| pending.revision.strong_count() > 0);
        }
        let revision = (revisions.len() < MAX_MEDIA_GRANTS).then(|| {
            let revision = Arc::new(());
            revisions.insert(
                key,
                PendingCheck {
                    revision: Arc::downgrade(&revision),
                    invalidated_at: None,
                },
            );
            revision
        });
        GrantCheck {
            started,
            key,
            revision,
        }
    }

    pub(super) fn deadline(&self, c: &UpstreamAccess, now: Instant) -> Option<Instant> {
        let key = Self::key(c);
        let state = self.0.lock().unwrap();
        let grant = state.entries.get(&key)?;
        if now >= grant.until {
            return None;
        }
        if let Some(login) = &grant.login {
            c.use_cached_login(login.clone());
        }
        Some(grant.until)
    }

    #[cfg(test)]
    fn lookup(&self, c: &UpstreamAccess, now: Instant) -> bool {
        self.deadline(c, now).is_some()
    }

    pub(super) fn remember(
        &self,
        c: &UpstreamAccess,
        ttl: Duration,
        check: &GrantCheck,
        now: Instant,
    ) {
        let until = check.started + ttl.min(MEDIA_GRANT_TTL);
        let key = Self::key(c);
        let mut state = self.0.lock().unwrap();
        if !state.current(check)
            || until <= now
            || state
                .entries
                .get(&key)
                .is_some_and(|grant| grant.checked_at > check.started)
        {
            return;
        }
        let map = &mut state.entries;
        if map.len() >= MAX_MEDIA_GRANTS && !map.contains_key(&key) {
            map.retain(|_, grant| grant.until > now);
        }
        if map.len() < MAX_MEDIA_GRANTS || map.contains_key(&key) {
            map.insert(
                key,
                MediaGrant {
                    checked_at: check.started,
                    until,
                    login: c.cached_login(),
                },
            );
        }
    }

    pub(super) fn invalidate(
        &self,
        c: &UpstreamAccess,
        revocation: Revocation,
        checked_at: Instant,
        invalidate_sessions: impl FnOnce(),
    ) {
        let key = Self::key(c);
        let mut state = self.0.lock().unwrap();
        match revocation {
            Revocation::MediaGrant | Revocation::Credential => {
                if let Some(pending) = state.revisions.get_mut(&key) {
                    pending.invalidate(checked_at);
                }
                if state
                    .entries
                    .get(&key)
                    .is_some_and(|grant| grant.checked_at <= checked_at)
                {
                    state.entries.remove(&key);
                }
            }
            Revocation::ProtectedLink | Revocation::Link => {
                let affects = |candidate: &GrantKey| {
                    candidate.link == key.link
                        && (matches!(revocation, Revocation::Link) || candidate.password.is_some())
                };
                for (candidate, pending) in &mut state.revisions {
                    if affects(candidate) {
                        pending.invalidate(checked_at);
                    }
                }
                state.entries.retain(|candidate, grant| {
                    grant.checked_at > checked_at || !affects(candidate)
                });
            }
        }
        invalidate_sessions();
    }
    pub(super) fn with_current<T>(
        &self,
        check: &GrantCheck,
        action: impl FnOnce(Instant) -> T,
    ) -> Option<T> {
        let state = self.0.lock().unwrap();
        state.current(check).then(|| action(check.started))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn media_grants_expire_without_sliding_and_are_scoped_to_each_credential() {
        let grants = MediaGrants::default();
        let now = Instant::now();
        let c = UpstreamAccess::new(ShareRef::Key("shared".into()), "one".into());
        grants.remember(&c, HOUR, &grants.checkpoint(&c, now), now);
        assert!(grants.lookup(&c, now + MEDIA_GRANT_TTL - Duration::from_secs(1)));
        assert!(!grants.lookup(&c, now + MEDIA_GRANT_TTL));
        assert!(!grants.lookup(
            &UpstreamAccess::new(ShareRef::Slug("shared".into()), "one".into()),
            now
        ));
        assert!(!grants.lookup(
            &UpstreamAccess::new(ShareRef::Key("shared".into()), "two".into()),
            now
        ));
        assert!(!grants.lookup(&UpstreamAccess::new(c.share().clone(), String::new()), now));
        grants.remember(&c, Duration::from_secs(2), &grants.checkpoint(&c, now), now);
        assert!(!grants.lookup(&c, now + Duration::from_secs(2)));
    }

    #[test]
    fn public_transition_discards_protected_grants_without_restoring_inflight_checks() {
        let grants = MediaGrants::default();
        let now = Instant::now();
        let old = UpstreamAccess::new(ShareRef::Key("shared".into()), "old".into());
        let other_password = UpstreamAccess::new(ShareRef::Key("shared".into()), "other".into());
        let public = UpstreamAccess::new(old.share().clone(), String::new());
        let other_link = UpstreamAccess::new(ShareRef::Key("elsewhere".into()), "old".into());
        let inflight = grants.checkpoint(&old, now);
        let unrelated = grants.checkpoint(&other_link, now);
        for credentials in [&old, &other_password, &public] {
            grants.remember(credentials, HOUR, &grants.checkpoint(credentials, now), now);
        }

        grants.invalidate(&old, Revocation::Credential, now, || {});
        assert!(!grants.lookup(&old, now));
        assert!(grants.lookup(&other_password, now));

        grants.invalidate(&old, Revocation::ProtectedLink, now, || {});
        assert!(!grants.lookup(&other_password, now));
        assert!(grants.lookup(&public, now));
        grants.remember(&other_link, HOUR, &unrelated, now);
        assert!(grants.lookup(&other_link, now));

        grants.remember(&old, HOUR, &inflight, now);
        assert!(!grants.lookup(&old, now));
        let confirmed_at = now + Duration::from_secs(1);
        grants.remember(
            &old,
            HOUR,
            &grants.checkpoint(&old, confirmed_at),
            confirmed_at,
        );
        assert!(grants.lookup(&old, confirmed_at));

        grants.invalidate(&public, Revocation::Link, confirmed_at, || {});
        assert!(!grants.lookup(&old, confirmed_at));
        assert!(!grants.lookup(&public, now));
        assert!(grants.lookup(&other_link, now));
    }

    #[test]
    fn older_outcomes_keep_grants_confirmed_by_a_newer_check() {
        let grants = MediaGrants::default();
        let denied_at = Instant::now();
        let confirmed_at = denied_at + Duration::from_secs(1);
        let c = UpstreamAccess::new(ShareRef::Key("shared".into()), "pass".into());
        let older = grants.checkpoint(&c, denied_at);
        grants.remember(&c, HOUR, &grants.checkpoint(&c, confirmed_at), confirmed_at);
        grants.remember(&c, Duration::from_secs(10), &older, confirmed_at);
        for scope in [
            Revocation::Credential,
            Revocation::MediaGrant,
            Revocation::Link,
        ] {
            grants.invalidate(&c, scope, denied_at, || {});
            assert!(grants.lookup(&c, confirmed_at + Duration::from_secs(10)));
        }
    }

    #[test]
    fn a_revoked_check_cannot_start_a_session() {
        let grants = MediaGrants::default();
        let now = Instant::now();
        let credentials = UpstreamAccess::new(ShareRef::Key("shared".into()), "pass".into());
        let checked = grants.checkpoint(&credentials, now);
        assert_eq!(grants.with_current(&checked, |started| started), Some(now));

        let confirmed_at = now + Duration::from_secs(1);
        let fresh = grants.checkpoint(&credentials, confirmed_at);
        grants.invalidate(&credentials, Revocation::Link, now, || {});
        assert!(grants.with_current(&checked, |_| ()).is_none());
        assert_eq!(
            grants.with_current(&fresh, |started| started),
            Some(confirmed_at)
        );
    }
}
