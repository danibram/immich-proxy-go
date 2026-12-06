use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};

use axum::response::Response;
use futures_util::{StreamExt, stream};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use http_body_util::BodyExt;
use reqwest::{Body, Client, RequestBuilder};
use serde_json::json;
use sha2::{Digest, Sha256};

mod authorization;
pub(crate) mod model;
mod timeline;
use crate::{error, share::Credentials};
use authorization::{AccessChange, GrantCheck};
pub(crate) use authorization::{CheckedShare, RejectedShare, Revocation};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiError {
    Password,
    Forbidden,
    Link,
    Expired,
    Asset,
    Unavailable,
    Internal,
}

impl ApiError {
    pub fn response(self) -> Response {
        match self {
            Self::Password => crate::json(401, &json!({"passwordRequired":true})),
            Self::Forbidden => error(403, "Access denied"),
            Self::Link | Self::Expired => error(404, "Shared link not found or expired"),
            Self::Asset => error(404, "Asset not found"),
            Self::Unavailable => error(502, "Unable to reach Immich upstream"),
            Self::Internal => error(500, "Internal server error"),
        }
    }
}

pub(crate) enum ShareReadError {
    StalePassword,
    Upstream(ApiError),
}

impl From<ApiError> for ShareReadError {
    fn from(error: ApiError) -> Self {
        Self::Upstream(error)
    }
}

impl ShareReadError {
    pub(crate) fn into_api_error(self) -> ApiError {
        match self {
            Self::StalePassword => ApiError::Internal,
            Self::Upstream(error) => error,
        }
    }

    pub(crate) fn is_stale_password(message: &str) -> bool {
        message.contains("shared link is not password protected")
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Operation {
    GetApi,
    GetMedia,
    PostApi,
    PutApi,
    Upload,
}

#[derive(Clone, Default)]
pub(crate) struct Login {
    token: Option<HeaderValue>,
    public: bool,
}

const MEDIA_GRANT_TTL: Duration = Duration::from_secs(300);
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
struct MediaGrants(Mutex<GrantState>);

impl MediaGrants {
    fn link_hasher(c: &Credentials) -> Sha256 {
        let mut hash = Sha256::new();
        hash.update([u8::from(c.slug)]);
        hash.update(c.key.len().to_be_bytes());
        hash.update(c.key.as_bytes());
        hash
    }

    fn key(c: &Credentials) -> GrantKey {
        let hash = Self::link_hasher(c);
        GrantKey {
            link: hash.clone().finalize().into(),
            password: (!c.password.is_empty())
                .then(|| hash.chain_update(c.password.as_bytes()).finalize().into()),
        }
    }

    fn checkpoint(&self, c: &Credentials, started: Instant) -> GrantCheck {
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

    fn lookup(&self, c: &Credentials, now: Instant) -> bool {
        let key = Self::key(c);
        let state = self.0.lock().unwrap();
        let Some(grant) = state.entries.get(&key) else {
            return false;
        };
        if now >= grant.until {
            return false;
        }
        if let Some(login) = &grant.login {
            let _ = c.login.set(login.clone());
        }
        true
    }

    fn remember(&self, c: &Credentials, ttl: Duration, check: &GrantCheck, now: Instant) {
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
                    login: c.login.get().cloned(),
                },
            );
        }
    }

    fn invalidate(
        &self,
        c: &Credentials,
        revocation: Revocation,
        checked_at: Instant,
    ) -> MutexGuard<'_, GrantState> {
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
        state
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaAccess {
    #[serde(default)]
    pub(crate) id: String,
    expires_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl MediaAccess {
    fn ttl(&self) -> Result<Duration, ApiError> {
        match self.expires_at {
            Some(end) => (end - chrono::Utc::now().fixed_offset())
                .to_std()
                .map_err(|_| ApiError::Link),
            None => Ok(MEDIA_GRANT_TTL),
        }
    }
}

pub struct Upstream {
    media_grants: MediaGrants,
    base: String,
    api_reads: Client,
    media_reads: Client,
    writes: Client,
    login_support: Mutex<Option<(Instant, bool)>>,
}

const MAX_REQUESTS_PER_CHAIN: usize = 10;
const API_TIMEOUT: Duration = Duration::from_secs(30);
const HOUR: Duration = Duration::from_secs(3600);
const TEN_MINUTES: Duration = Duration::from_secs(600);

impl Upstream {
    pub(crate) async fn asset_info(
        &self,
        c: &Credentials,
        id: &str,
    ) -> Result<model::Asset, ApiError> {
        let resp = self
            .request(
                Operation::GetApi,
                &format!("/api/assets/{id}"),
                c,
                &[],
                HeaderMap::new(),
                None,
            )
            .await?;
        match resp.status() {
            StatusCode::OK => model::decode(resp.json().await.map_err(|_| ApiError::Internal)?),
            StatusCode::UNAUTHORIZED => Err(ApiError::Password),
            StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
                Err(ApiError::Asset)
            }
            _ => Err(ApiError::Internal),
        }
    }

    pub fn new(base: &str) -> Result<Self, reqwest::Error> {
        let client = || {
            Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(16)
                .referer(false)
        };
        let reads = || client().redirect(reqwest::redirect::Policy::none());
        let writes = client().redirect(reqwest::redirect::Policy::custom(|attempt| {
            let previous = attempt.previous();
            if previous.len() < MAX_REQUESTS_PER_CHAIN
                && previous
                    .first()
                    .is_some_and(|url| url.origin() == attempt.url().origin())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
        Ok(Self {
            media_grants: MediaGrants::default(),
            base: base.trim_end_matches('/').to_owned(),
            api_reads: reads().timeout(API_TIMEOUT).build()?,
            media_reads: reads().read_timeout(Duration::from_secs(60)).build()?,
            writes: writes.build()?,
            login_support: Mutex::new(None),
        })
    }

    fn builder(
        &self,
        client: &Client,
        method: Method,
        path: &str,
        c: &Credentials,
    ) -> RequestBuilder {
        let param = if c.slug { "slug" } else { "key" };
        let mut builder = client
            .request(method, format!("{}{path}", self.base))
            .query(&[(param, &c.key)]);
        if !c.password.is_empty() {
            builder = builder.query(&[("password", &c.password)]);
        }
        Self::with_share_headers(builder, c)
    }

    fn with_share_headers(builder: RequestBuilder, c: &Credentials) -> RequestBuilder {
        let header = if c.slug {
            "x-immich-share-slug"
        } else {
            "x-immich-share-key"
        };
        let builder = builder.header(header, &c.key);
        if c.password.is_empty() {
            builder
        } else {
            builder.header("x-immich-share-password", &c.password)
        }
    }

    async fn login(
        &self,
        c: &Credentials,
        password: &str,
    ) -> Result<reqwest::Response, reqwest::Error> {
        self.builder(
            &self.writes,
            Method::POST,
            "/api/shared-links/login",
            &c.without_password(),
        )
        .timeout(API_TIMEOUT)
        .json(&json!({"password":password}))
        .send()
        .await
    }

    async fn login_state(&self, c: &Credentials) -> Result<Login, ApiError> {
        c.login
            .get_or_try_init(|| self.authenticate(c))
            .await
            .cloned()
    }

    async fn authenticate(&self, c: &Credentials) -> Result<Login, ApiError> {
        let response = self
            .login(c, &c.password)
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut state = Login::default();
        if response.status().is_server_error() || response.status() == StatusCode::TOO_MANY_REQUESTS
        {
            return Err(ApiError::Unavailable);
        }
        match response.status().as_u16() {
            200 | 201 => {
                let token = response
                    .headers()
                    .get_all(header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .filter_map(|s| {
                        s.split(';')
                            .next()?
                            .strip_prefix("immich_shared_link_token=")
                    })
                    .find(|token| !token.is_empty());
                state.token = token.and_then(|t| {
                    HeaderValue::from_str(&format!("immich_shared_link_token={t}")).ok()
                });
            }
            400 => {
                let message = response.text().await.map_err(|_| ApiError::Unavailable)?;
                state.public = ShareReadError::is_stale_password(&message.to_ascii_lowercase());
            }
            _ => (),
        }
        Ok(state)
    }

    pub async fn supports_login(&self, c: &Credentials) -> bool {
        if let Some((expires, value)) = *self.login_support.lock().unwrap()
            && Instant::now() < expires
        {
            return value;
        }
        let Ok(response) = self.login(c, "").await else {
            return false;
        };
        let supported = !matches!(response.status().as_u16(), 404 | 405);
        let ttl = if supported { HOUR } else { TEN_MINUTES };
        *self.login_support.lock().unwrap() = Some((Instant::now() + ttl, supported));
        supported
    }

    pub async fn request(
        &self,
        operation: Operation,
        path: &str,
        c: &Credentials,
        query: &[(&str, &str)],
        mut headers: HeaderMap,
        body: Option<Body>,
    ) -> Result<reqwest::Response, ApiError> {
        for name in [
            "cookie",
            "x-immich-share-key",
            "x-immich-share-slug",
            "x-immich-share-password",
        ] {
            headers.remove(name);
        }
        if !c.password.is_empty()
            && let Some(token) = self.login_state(c).await?.token
        {
            headers.insert(header::COOKIE, token);
        }
        let (client, method) = match operation {
            Operation::GetApi => (&self.api_reads, Method::GET),
            Operation::GetMedia => (&self.media_reads, Method::GET),
            Operation::PostApi | Operation::Upload => (&self.writes, Method::POST),
            Operation::PutApi => (&self.writes, Method::PUT),
        };
        let mut builder = self.builder(client, method, path, c);
        if matches!(operation, Operation::PostApi | Operation::PutApi) {
            builder = builder.timeout(API_TIMEOUT);
        }
        for (k, v) in query {
            if !matches!(*k, "key" | "slug" | "password") {
                builder = builder.query(&[(k, v)]);
            }
        }
        if let Some(body) = body {
            if operation == Operation::Upload {
                return Self::send_upload(builder.headers(headers), body).await;
            }
            builder = builder.body(body);
        }
        let send = async {
            if matches!(operation, Operation::GetApi | Operation::GetMedia) {
                Self::send_read(client, builder, headers, c, operation).await
            } else {
                builder
                    .headers(headers)
                    .send()
                    .await
                    .map_err(|_| ApiError::Unavailable)
            }
        };
        match operation {
            Operation::Upload => send.await,
            _ => tokio::time::timeout(API_TIMEOUT, send)
                .await
                .map_err(|_| ApiError::Unavailable)?,
        }
    }

    async fn send_read(
        client: &Client,
        builder: RequestBuilder,
        headers: HeaderMap,
        credentials: &Credentials,
        operation: Operation,
    ) -> Result<reqwest::Response, ApiError> {
        let api_deadline = (operation == Operation::GetApi).then(|| Instant::now() + API_TIMEOUT);
        let mut response = builder
            .headers(headers.clone())
            .send()
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut within_immich = true;
        for requests_sent in 1..=MAX_REQUESTS_PER_CHAIN {
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(location) = response.headers().get(header::LOCATION) else {
                return Ok(response);
            };
            if requests_sent == MAX_REQUESTS_PER_CHAIN {
                break;
            }
            let next = response
                .url()
                .join(location.to_str().map_err(|_| ApiError::Internal)?)
                .map_err(|_| ApiError::Internal)?;
            within_immich &= response.url().origin() == next.origin();
            let mut get = client.get(next);
            if let Some(deadline) = api_deadline {
                get = get.timeout(deadline.saturating_duration_since(Instant::now()));
            }
            if within_immich {
                get = Self::with_share_headers(get, credentials).headers(headers.clone());
            } else if let Some(range) = headers.get(header::RANGE) {
                get = get.header(header::RANGE, range);
            }
            response = get.send().await.map_err(|_| ApiError::Unavailable)?;
        }
        Err(ApiError::Unavailable)
    }

    async fn send_upload(
        builder: RequestBuilder,
        body: Body,
    ) -> Result<reqwest::Response, ApiError> {
        let (sent, consumed) = tokio::sync::oneshot::channel();
        let data = body.into_data_stream().chain(stream::once(async move {
            let _ = sent.send(());
            Ok(bytes::Bytes::new())
        }));
        let response = builder.body(Body::wrap_stream(data)).send();
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => result.map_err(|_| ApiError::Unavailable),
            _ = consumed => tokio::time::timeout(Duration::from_secs(300), response)
                .await.map_err(|_| ApiError::Unavailable)?.map_err(|_| ApiError::Unavailable)
        }
    }

    async fn fetch_link(&self, c: &Credentials) -> Result<reqwest::Response, ShareReadError> {
        let r = self
            .request(
                Operation::GetApi,
                "/api/shared-links/me",
                c,
                &[],
                HeaderMap::new(),
                None,
            )
            .await?;
        let status = r.status();
        if status == StatusCode::OK {
            return Ok(r);
        }
        let msg = r.text().await.unwrap_or_default().to_ascii_lowercase();
        if status == StatusCode::BAD_REQUEST
            && !c.password.is_empty()
            && ShareReadError::is_stale_password(&msg)
        {
            return Err(ShareReadError::StalePassword);
        }
        Err(match status {
            StatusCode::FORBIDDEN => ApiError::Forbidden,
            StatusCode::GONE => ApiError::Expired,
            StatusCode::NOT_FOUND => ApiError::Link,
            StatusCode::UNAUTHORIZED
                if [
                    "invalid share key",
                    "invalid share slug",
                    "shared link not found",
                ]
                .iter()
                .any(|s| msg.contains(s)) =>
            {
                ApiError::Link
            }
            StatusCode::UNAUTHORIZED => ApiError::Password,
            _ => ApiError::Internal,
        }
        .into())
    }

    pub(crate) async fn load(
        &self,
        c: &Credentials,
    ) -> Result<CheckedShare<model::SharedLink>, RejectedShare> {
        let access = self.link_response(c).await?;
        let link: model::SharedLink = model::decode(
            access
                .resource
                .json()
                .await
                .map_err(|_| ApiError::Internal)?,
        )?;
        let change = if link.expired() {
            AccessChange::Expired
        } else {
            access.change
        };
        Ok(CheckedShare {
            resource: link,
            credentials: access.credentials,
            change,
            check: access.check,
        })
    }

    async fn link_response(
        &self,
        c: &Credentials,
    ) -> Result<CheckedShare<reqwest::Response>, RejectedShare> {
        let check = self.media_grants.checkpoint(c, c.checked_at());
        match self.fetch_link(c).await {
            Ok(link) => {
                let (resource, credentials, change) = if c.password.is_empty() {
                    (link, c.clone(), AccessChange::NowPublic)
                } else if self.login_state(c).await?.public {
                    let anonymous = c.without_password();
                    match self.fetch_link(&anonymous).await {
                        Ok(public_link) => (public_link, anonymous, AccessChange::NowPublic),
                        Err(_) => (link, c.clone(), AccessChange::Unchanged),
                    }
                } else {
                    (link, c.clone(), AccessChange::Unchanged)
                };
                Ok(CheckedShare {
                    resource,
                    credentials,
                    change,
                    check,
                })
            }
            Err(ShareReadError::Upstream(error)) => Err(error.into()),
            Err(ShareReadError::StalePassword) => {
                let clean = c.without_password();
                let link = self
                    .fetch_link(&clean)
                    .await
                    .map_err(ShareReadError::into_api_error)
                    .map_err(RejectedShare::from_anonymous)?;
                Ok(CheckedShare {
                    resource: link,
                    credentials: clean,
                    change: AccessChange::NowPublic,
                    check,
                })
            }
        }
    }

    pub(crate) async fn check_access(
        &self,
        c: &Credentials,
    ) -> Result<CheckedShare<MediaAccess>, RejectedShare> {
        let access = self.link_response(c).await?;
        let resource: MediaAccess = access
            .resource
            .json()
            .await
            .map_err(|_| ApiError::Internal)?;
        let ttl = resource.ttl()?;
        self.media_grants
            .remember(&access.credentials, ttl, &access.check, Instant::now());
        Ok(CheckedShare {
            resource,
            credentials: access.credentials,
            change: access.change,
            check: access.check,
        })
    }

    pub(crate) fn remember_link(&self, access: &CheckedShare<model::SharedLink>) {
        if let Some(ttl) = access.resource.remaining_access(MEDIA_GRANT_TTL) {
            self.media_grants
                .remember(&access.credentials, ttl, &access.check, Instant::now());
        }
    }

    pub(crate) fn invalidate_media(
        &self,
        c: &Credentials,
        revocation: Revocation,
        checked_at: Instant,
        invalidate_sessions: impl FnOnce(),
    ) {
        let _grants = self.media_grants.invalidate(c, revocation, checked_at);
        invalidate_sessions();
    }

    pub(crate) fn with_current_check<T, R>(
        &self,
        access: &CheckedShare<T>,
        action: impl FnOnce(Instant) -> R,
    ) -> Option<R> {
        access.check.revision.as_ref()?;
        let state = self.media_grants.0.lock().unwrap();
        state
            .current(&access.check)
            .then(|| action(access.check.started))
    }

    pub(crate) async fn authorize(
        &self,
        c: &Credentials,
    ) -> Result<CheckedShare<()>, RejectedShare> {
        let now = Instant::now();
        if self.media_grants.lookup(c, now) {
            return Ok(CheckedShare {
                resource: (),
                credentials: c.clone(),
                change: AccessChange::Unchanged,
                check: GrantCheck {
                    started: now,
                    key: MediaGrants::key(c),
                    revision: None,
                },
            });
        }
        self.check_access(c).await.map(|access| CheckedShare {
            resource: (),
            credentials: access.credentials,
            change: access.change,
            check: access.check,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        extract::Path,
        http::Uri,
        routing::{get, post},
    };

    async fn origin(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}")
    }

    #[test]
    fn media_grants_expire_without_sliding_and_are_scoped_to_each_credential() {
        let grants = MediaGrants::default();
        let now = Instant::now();
        let c = Credentials {
            key: "shared".into(),
            password: "one".into(),
            ..Default::default()
        };
        grants.remember(&c, HOUR, &grants.checkpoint(&c, now), now);
        assert!(grants.lookup(&c, now + MEDIA_GRANT_TTL - Duration::from_secs(1)));
        assert!(!grants.lookup(&c, now + MEDIA_GRANT_TTL));
        assert!(!grants.lookup(
            &Credentials {
                slug: true,
                ..c.clone()
            },
            now
        ));
        assert!(!grants.lookup(
            &Credentials {
                password: "two".into(),
                ..c.clone()
            },
            now
        ));
        assert!(!grants.lookup(&c.without_password(), now));
        grants.remember(&c, Duration::from_secs(2), &grants.checkpoint(&c, now), now);
        assert!(!grants.lookup(&c, now + Duration::from_secs(2)));
    }

    #[test]
    fn public_transition_discards_protected_grants_without_restoring_inflight_checks() {
        let grants = MediaGrants::default();
        let now = Instant::now();
        let old = Credentials {
            key: "shared".into(),
            password: "old".into(),
            ..Default::default()
        };
        let other_password = Credentials {
            password: "other".into(),
            ..old.clone()
        };
        let public = old.without_password();
        let other_link = Credentials {
            key: "elsewhere".into(),
            ..old.clone()
        };
        let inflight = grants.checkpoint(&old, now);
        let unrelated = grants.checkpoint(&other_link, now);
        for credentials in [&old, &other_password, &public] {
            grants.remember(credentials, HOUR, &grants.checkpoint(credentials, now), now);
        }

        drop(grants.invalidate(&old, Revocation::Credential, now));
        assert!(!grants.lookup(&old, now));
        assert!(grants.lookup(&other_password, now));

        drop(grants.invalidate(&old, Revocation::ProtectedLink, now));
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

        drop(grants.invalidate(&public, Revocation::Link, confirmed_at));
        assert!(!grants.lookup(&old, confirmed_at));
        assert!(!grants.lookup(&public, now));
        assert!(grants.lookup(&other_link, now));
    }

    #[test]
    fn older_outcomes_keep_grants_confirmed_by_a_newer_check() {
        let grants = MediaGrants::default();
        let denied_at = Instant::now();
        let confirmed_at = denied_at + Duration::from_secs(1);
        let c = Credentials {
            key: "shared".into(),
            password: "pass".into(),
            ..Default::default()
        };
        let older = grants.checkpoint(&c, denied_at);
        grants.remember(&c, HOUR, &grants.checkpoint(&c, confirmed_at), confirmed_at);
        grants.remember(&c, Duration::from_secs(10), &older, confirmed_at);
        for scope in [
            Revocation::Credential,
            Revocation::MediaGrant,
            Revocation::Link,
        ] {
            drop(grants.invalidate(&c, scope, denied_at));
            assert!(grants.lookup(&c, confirmed_at + Duration::from_secs(10)));
        }
    }

    #[test]
    fn a_revoked_check_cannot_start_a_session() {
        let upstream = Upstream::new("http://127.0.0.1:1").unwrap();
        let now = Instant::now();
        let credentials = Credentials {
            key: "shared".into(),
            password: "pass".into(),
            ..Default::default()
        };
        let checked = CheckedShare {
            resource: model::SharedLink::default(),
            check: upstream.media_grants.checkpoint(&credentials, now),
            credentials,
            change: AccessChange::Unchanged,
        };
        assert_eq!(
            upstream.with_current_check(&checked, |started| started),
            Some(now)
        );
        let confirmed_at = now + Duration::from_secs(1);
        let fresh = CheckedShare {
            resource: model::SharedLink::default(),
            check: upstream
                .media_grants
                .checkpoint(&checked.credentials, confirmed_at),
            credentials: checked.credentials.clone(),
            change: AccessChange::Unchanged,
        };
        upstream.invalidate_media(&checked.credentials, Revocation::Link, now, || {});
        assert!(upstream.with_current_check(&checked, |_| ()).is_none());
        assert_eq!(
            upstream.with_current_check(&fresh, |started| started),
            Some(confirmed_at)
        );
    }

    #[tokio::test]
    async fn media_redirect_preserves_range_and_scopes_credentials() {
        let storage = origin(Router::new().route(
            "/video",
            get(|uri: Uri, headers: HeaderMap| async move {
                assert_eq!(uri.query(), Some("signature=fixture"));
                assert_eq!(headers.get("range").unwrap(), "bytes=0-3");
                for name in [
                    "x-immich-share-key",
                    "x-immich-share-password",
                    "x-immich-share-slug",
                    "cookie",
                    "referer",
                ] {
                    assert!(!headers.contains_key(name));
                }
                (StatusCode::PARTIAL_CONTENT, "clip")
            }),
        ))
        .await;
        let api = origin(
            Router::new()
                .route(
                    "/api/shared-links/login",
                    post(|| async {
                        (
                            StatusCode::CREATED,
                            [(header::SET_COOKIE, "immich_shared_link_token=fixture")],
                        )
                    }),
                )
                .route(
                    "/play",
                    get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/storage")]) }),
                )
                .route(
                    "/storage",
                    get(move |headers: HeaderMap| async move {
                        assert_eq!(headers["x-immich-share-password"], "fixture");
                        assert_eq!(headers["x-immich-share-key"], "album");
                        assert_eq!(headers[header::COOKIE], "immich_shared_link_token=fixture");
                        (
                            StatusCode::FOUND,
                            [(
                                header::LOCATION,
                                format!("{storage}/video?signature=fixture"),
                            )],
                        )
                    }),
                ),
        )
        .await;
        let client = Upstream::new(&api).unwrap();
        let creds = Credentials {
            key: "album".into(),
            slug: false,
            password: "fixture".into(),
            ..Default::default()
        };
        let headers =
            HeaderMap::from_iter([(header::RANGE, HeaderValue::from_static("bytes=0-3"))]);
        let res = client
            .request(Operation::GetMedia, "/play", &creds, &[], headers, None)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.text().await.unwrap(), "clip");
    }
    #[tokio::test]
    async fn one_redirect_budget_covers_immich_and_storage() {
        let storage = origin(Router::new().route(
            "/hop/{n}",
            get(|Path(n): Path<usize>| async move {
                if n == 0 {
                    (StatusCode::OK, HeaderMap::new())
                } else {
                    (
                        StatusCode::FOUND,
                        HeaderMap::from_iter([(
                            header::LOCATION,
                            format!("/hop/{}", n - 1).parse().unwrap(),
                        )]),
                    )
                }
            }),
        ))
        .await;
        let api = origin(
            Router::new()
                .route(
                    "/start/{n}",
                    get(|Path(n): Path<usize>| async move {
                        (
                            StatusCode::FOUND,
                            [(header::LOCATION, format!("/leave/{n}"))],
                        )
                    }),
                )
                .route(
                    "/leave/{n}",
                    get(move |Path(n): Path<usize>| async move {
                        (
                            StatusCode::FOUND,
                            [(header::LOCATION, format!("{storage}/hop/{n}"))],
                        )
                    }),
                ),
        )
        .await;
        let upstream = Upstream::new(&api).unwrap();
        let creds = Credentials {
            key: "album".into(),
            slug: false,
            password: String::new(),
            ..Default::default()
        };
        for (remaining, expected) in [(7, Ok(StatusCode::OK)), (8, Err(ApiError::Unavailable))] {
            let result = upstream
                .request(
                    Operation::GetMedia,
                    &format!("/start/{remaining}"),
                    &creds,
                    &[],
                    HeaderMap::new(),
                    None,
                )
                .await;
            assert_eq!(result.map(|response| response.status()), expected);
        }
    }

    #[tokio::test]
    async fn retries_without_password_only_for_an_explicit_stale_password() {
        use std::sync::Arc;
        for (status, message, retry) in [
            (
                StatusCode::BAD_REQUEST,
                "Shared link is not password protected",
                true,
            ),
            (StatusCode::BAD_REQUEST, "Invalid request", false),
            (
                StatusCode::UNAUTHORIZED,
                "Shared link is not password protected",
                false,
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Shared link is not password protected",
                false,
            ),
        ] {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let seen = calls.clone();
            let api = origin(Router::new().route(
                "/api/shared-links/me",
                get(move |headers: HeaderMap| {
                    let protected = headers.contains_key("x-immich-share-password");
                    seen.lock().unwrap().push(protected);
                    async move {
                        if protected {
                            (status, message)
                        } else {
                            (StatusCode::OK, "{}")
                        }
                    }
                }),
            ))
            .await;
            let upstream = Upstream::new(&api).unwrap();
            let creds = Credentials {
                key: "album".into(),
                slug: false,
                password: "old".into(),
                ..Default::default()
            };
            let result = upstream.load(&creds).await;
            if retry {
                let access = result.unwrap();
                assert!(access.credentials.password.is_empty());
                assert_eq!(access.change, AccessChange::NowPublic);
                assert_eq!(*calls.lock().unwrap(), [true, false]);
            } else {
                assert!(result.is_err());
                assert_eq!(*calls.lock().unwrap(), [true]);
            }
        }
    }
}
