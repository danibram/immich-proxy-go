use std::{sync::Arc, time::Instant};

use super::{ApiError, GrantKey};
use crate::share::Credentials;

pub(super) struct GrantCheck {
    pub(super) started: Instant,
    pub(super) key: GrantKey,
    pub(super) revision: Option<Arc<()>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AccessChange {
    Unchanged,
    NowPublic,
    Expired,
}

pub(crate) struct CheckedShare<T> {
    pub(crate) resource: T,
    pub(crate) credentials: Credentials,
    pub(super) change: AccessChange,
    pub(super) check: GrantCheck,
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
            ApiError::Asset => None,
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
