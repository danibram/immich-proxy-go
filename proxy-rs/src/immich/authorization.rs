use super::{ApiError, Login};
use crate::share::ShareRef;

#[derive(Clone)]
pub(crate) struct UpstreamAccess {
    pub(super) share: ShareRef,
    pub(super) password: String,
    pub(super) login: tokio::sync::OnceCell<Login>,
}

impl UpstreamAccess {
    pub(crate) fn new(share: ShareRef, password: String) -> Self {
        Self {
            share,
            password,
            login: Default::default(),
        }
    }

    pub(crate) fn share(&self) -> &ShareRef {
        &self.share
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }

    pub(crate) fn cached_login(&self) -> Option<Login> {
        self.login.get().cloned()
    }

    pub(crate) fn use_cached_login(&self, login: Login) {
        let _ = self.login.set(login);
    }

    pub(super) fn without_password(&self) -> Self {
        Self::new(self.share.clone(), String::new())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AccessChange {
    Unchanged,
    NowPublic,
    Expired,
}

pub(crate) struct CheckedShare<T> {
    pub(crate) resource: T,
    pub(crate) credentials: UpstreamAccess,
    pub(super) change: AccessChange,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Revocation {
    MediaGrant,
    Credential,
    ProtectedLink,
    Link,
}

#[derive(Debug)]
pub(crate) struct RejectedShare {
    pub(crate) error: ApiError,
    revocation: Option<Revocation>,
}

impl From<ApiError> for RejectedShare {
    fn from(error: ApiError) -> Self {
        let revocation = match error {
            ApiError::Password | ApiError::Forbidden => Some(Revocation::Credential),
            ApiError::Link | ApiError::Expired => Some(Revocation::Link),
            ApiError::Unavailable | ApiError::Internal => Some(Revocation::MediaGrant),
            ApiError::Asset | ApiError::Busy => None,
        };
        Self { error, revocation }
    }
}

impl RejectedShare {
    pub(super) fn from_anonymous(error: ApiError) -> Self {
        let mut denied = Self::from(error);
        if matches!(denied.revocation, Some(Revocation::Credential)) {
            denied.revocation = Some(Revocation::MediaGrant);
        }
        denied
    }
}

impl Revocation {
    pub(crate) fn for_outcome<T>(outcome: &Result<CheckedShare<T>, RejectedShare>) -> Option<Self> {
        match outcome {
            Ok(access) => match access.change {
                AccessChange::Unchanged => None,
                AccessChange::NowPublic => Some(Self::ProtectedLink),
                AccessChange::Expired => Some(Self::Link),
            },
            Err(error) => error.revocation,
        }
    }
}
