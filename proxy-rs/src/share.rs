mod credentials;
mod expiry;
mod grants;
pub(crate) mod media;
pub(crate) mod og;
mod policy;
mod privacy;
pub(crate) mod read;
mod sessions;
mod view;

pub(crate) use credentials::{Credentials, ShareOwner, ShareRef};
pub(crate) use expiry::LinkExpiry;
use policy::AccessPolicy;
pub(crate) use policy::{Denial, LinkOperation};

use std::time::{Duration, Instant};

use crate::{
    AppState, error,
    immich::{
        ApiError, CheckedShare, MediaAccess, RejectedShare, Revocation, UpstreamAccess,
        model::SharedLink,
    },
};
use axum::{http::HeaderValue, response::Response};
use grants::{GrantCheck, MediaGrants};
use sessions::{MAX_AGE, Sessions, StartError};

pub(crate) fn valid_asset_id(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::try_parse(id).is_ok()
}

pub(crate) struct AuthorizedLink {
    pub(crate) link: SharedLink,
    pub(crate) credentials: Credentials,
    policy: AccessPolicy,
}

#[derive(Default)]
pub(crate) struct ShareAccess {
    pub(crate) sessions: Sessions,
    grants: MediaGrants,
}

impl ShareAccess {
    fn checkpoint(&self, credentials: &Credentials) -> GrantCheck {
        self.grants
            .checkpoint(credentials.upstream(), credentials.started)
    }

    fn reconcile<T>(
        &self,
        credentials: &Credentials,
        check: &GrantCheck,
        outcome: Result<CheckedShare<T>, RejectedShare>,
        grant_ttl: impl FnOnce(&T) -> Result<Option<Duration>, ApiError>,
    ) -> Result<CheckedShare<T>, ApiError> {
        let outcome = outcome.and_then(|access| {
            if let Some(ttl) = grant_ttl(&access.resource)? {
                self.grants
                    .remember(&access.credentials, ttl, check, Instant::now());
            }
            Ok(access)
        });
        if let Some(revocation) = Revocation::for_outcome(&outcome) {
            self.grants.invalidate(
                credentials.upstream(),
                revocation,
                credentials.started,
                || {
                    self.sessions
                        .invalidate(credentials, revocation, credentials.started);
                },
            );
        } else if outcome.is_ok() {
            self.grants.with_current(check, |authorized_at| {
                self.sessions.confirm(credentials, authorized_at);
            });
        }
        outcome.map_err(|denial| denial.error)
    }
}

impl AppState {
    fn media_limit(&self, c: &Credentials) -> Duration {
        AccessPolicy::media_limit(&self.config.security, !c.upstream().password().is_empty())
    }

    pub(crate) async fn authorize_link(
        &self,
        credentials: &Credentials,
        operation: LinkOperation,
    ) -> Result<AuthorizedLink, Response> {
        let options = &self.config.options;
        operation
            .check_configuration(options)
            .map_err(|denial| denial.response())?;
        let check = self.share_access.checkpoint(credentials);
        let outcome = self.upstream.load(credentials.upstream()).await;
        let checked = self
            .share_access
            .reconcile(credentials, &check, outcome, |link| {
                let ttl = if operation == LinkOperation::Gallery {
                    link.expiry.remaining(self.media_limit(credentials))
                } else {
                    None
                };
                Ok(ttl)
            })
            .map_err(ApiError::response)?;

        let link = checked.resource;
        let policy = link.policy(options);
        policy
            .authorize(operation)
            .map_err(|denial| denial.response())?;
        Ok(AuthorizedLink {
            link,
            policy,
            credentials: credentials.authorized(checked.credentials),
        })
    }

    async fn check_media_access(
        &self,
        credentials: &Credentials,
    ) -> Result<CheckedShare<MediaAccess>, ApiError> {
        let check = self.share_access.checkpoint(credentials);
        let outcome = self.upstream.check_access(credentials.upstream()).await;
        self.share_access
            .reconcile(credentials, &check, outcome, |access| {
                access
                    .expiry
                    .remaining(self.media_limit(credentials))
                    .map(Some)
                    .ok_or(ApiError::Link)
            })
    }

    async fn authorize_preview(
        &self,
        credentials: &Credentials,
    ) -> Result<(UpstreamAccess, Instant), ApiError> {
        if let Some(deadline) = self
            .share_access
            .grants
            .deadline(credentials.upstream(), Instant::now())
        {
            return Ok((credentials.upstream().clone(), deadline));
        }
        let access = self.check_media_access(credentials).await?;
        let ttl = access
            .resource
            .expiry
            .remaining(self.media_limit(credentials))
            .ok_or(ApiError::Link)?;
        Ok((access.credentials, credentials.started + ttl))
    }

    async fn sign_in(
        &self,
        credentials: &Credentials,
        secure: bool,
    ) -> Result<Option<HeaderValue>, Response> {
        let state = &self.share_access;
        let check = state.checkpoint(credentials);
        let outcome = self.upstream.verify_password(credentials.upstream()).await;
        let checked = state
            .reconcile(credentials, &check, outcome, |_| Ok(None))
            .map_err(|err| match err {
                ApiError::Expired => error(410, "Shared link has expired"),
                ApiError::Password => error(401, "Invalid password"),
                _ => err.response(),
            })?;
        let lifetime = checked
            .resource
            .expiry
            .remaining(Duration::from_secs(self.config.security.session_ttl_seconds).min(MAX_AGE))
            .ok_or_else(|| error(410, "Shared link has expired"))?;
        if checked.credentials.password().is_empty() {
            return Ok(None);
        }
        state
            .grants
            .with_current(&check, |authorized_at| {
                state
                    .sessions
                    .start(credentials, lifetime, secure, authorized_at)
            })
            .unwrap_or(Err(StartError::Rotated))
            .map(Some)
            .map_err(|err| match err {
                StartError::Rotated => error(409, "Share session changed, retry sign-in"),
                StartError::Unavailable => error(503, "Unable to start a share session"),
            })
    }
}
