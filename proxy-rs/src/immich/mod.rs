use std::{
    collections::HashSet,
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::response::Response;
use futures_util::{StreamExt, stream};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use http_body_util::BodyExt;
use reqwest::{Body, Client, RequestBuilder};
use serde_json::json;

mod admission;
pub(crate) use admission::background;
mod authorization;
pub(crate) mod model;
mod timeline;
mod transfers;
use crate::{error, share::ShareRef};
use authorization::AccessChange;
pub(crate) use authorization::{CheckedShare, RejectedShare, Revocation, UpstreamAccess};
pub(crate) use timeline::valid_month;
pub(crate) use transfers::{Media, ThumbnailSize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiError {
    Password,
    Forbidden,
    Link,
    Expired,
    Asset,
    Busy,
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
            Self::Busy => {
                let mut response = error(503, "Immich request capacity reached");
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                response
            }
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
enum Operation {
    GetApi,
    GetMedia,
    PutApi,
    Upload,
}

#[derive(Clone, Default)]
pub(crate) struct Login {
    token: Option<HeaderValue>,
    public: bool,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaAccess {
    #[serde(default)]
    pub(crate) id: String,
    expires_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl MediaAccess {
    pub(crate) fn remaining_access(&self, default: Duration) -> Result<Duration, ApiError> {
        match self.expires_at {
            Some(end) => (end - chrono::Utc::now().fixed_offset())
                .to_std()
                .map_err(|_| ApiError::Link),
            None => Ok(default),
        }
    }
}

pub struct Upstream {
    admission: admission::Admission,
    base: String,
    api_reads: Client,
    media_reads: Client,
    media_redirect_origins: HashSet<url::Origin>,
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
        c: &UpstreamAccess,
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

    pub fn new(
        base: &str,
        media_redirect_origins: &[String],
        limits: &crate::config::SecurityConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let media_redirect_origins = media_redirect_origins
            .iter()
            .map(|value| {
                let url = url::Url::parse(value)?;
                if !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err("immich.media_redirect_origins requires HTTP(S) origins without credentials or paths".into());
                }
                Ok(url.origin())
            })
            .collect::<Result<_, Box<dyn std::error::Error>>>()?;
        let client = || {
            Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(16)
                .referer(false)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
        };
        Ok(Self {
            admission: admission::Admission::new(
                limits.max_concurrent_upstream_requests,
                limits.upstream_requests_per_second,
            ),
            base: base.trim_end_matches('/').to_owned(),
            api_reads: client().timeout(API_TIMEOUT).build()?,
            media_reads: client().read_timeout(Duration::from_secs(60)).build()?,
            writes: client().build()?,
            media_redirect_origins,
            login_support: Mutex::new(None),
        })
    }

    fn builder(
        &self,
        client: &Client,
        method: Method,
        path: &str,
        c: &UpstreamAccess,
    ) -> RequestBuilder {
        let param = if matches!(c.share, ShareRef::Slug(_)) {
            "slug"
        } else {
            "key"
        };
        let mut builder = client
            .request(method, format!("{}{path}", self.base))
            .query(&[(param, c.share.value())]);
        if !c.password.is_empty() {
            builder = builder.query(&[("password", &c.password)]);
        }
        Self::with_share_headers(builder, c)
    }

    fn with_share_headers(builder: RequestBuilder, c: &UpstreamAccess) -> RequestBuilder {
        let header = if matches!(c.share, ShareRef::Slug(_)) {
            "x-immich-share-slug"
        } else {
            "x-immich-share-key"
        };
        let builder = builder.header(header, c.share.value());
        if c.password.is_empty() {
            builder
        } else {
            builder.header("x-immich-share-password", &c.password)
        }
    }

    async fn login(
        &self,
        c: &UpstreamAccess,
        password: &str,
    ) -> Result<reqwest::Response, ApiError> {
        let permit = self.admission.acquire().await?;
        let response = self
            .builder(
                &self.writes,
                Method::POST,
                "/api/shared-links/login",
                &c.without_password(),
            )
            .timeout(API_TIMEOUT)
            .json(&json!({"password":password}))
            .send()
            .await
            .map_err(|_| ApiError::Unavailable)?;
        Ok(permit.hold(response))
    }

    async fn login_state(&self, c: &UpstreamAccess) -> Result<Login, ApiError> {
        c.login
            .get_or_try_init(|| async { self.authenticate(c).await.map(|(login, _)| login) })
            .await
            .cloned()
    }

    async fn authenticate(
        &self,
        c: &UpstreamAccess,
    ) -> Result<(Login, Option<reqwest::Response>), ApiError> {
        let response = self.login(c, &c.password).await?;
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
                if state.token.is_some() {
                    return Ok((state, Some(response)));
                }
            }
            400 => {
                let message = response.text().await.map_err(|_| ApiError::Unavailable)?;
                state.public = ShareReadError::is_stale_password(&message.to_ascii_lowercase());
            }
            _ => (),
        }
        Ok((state, None))
    }

    pub(crate) async fn supports_login(&self, c: &UpstreamAccess) -> Result<bool, ApiError> {
        if let Some((expires, value)) = *self.login_support.lock().unwrap()
            && Instant::now() < expires
        {
            return Ok(value);
        }
        let response = self.login(c, "").await?;
        if response.status().is_server_error() || response.status() == StatusCode::TOO_MANY_REQUESTS
        {
            return Err(ApiError::Unavailable);
        }
        let supported = !matches!(response.status().as_u16(), 404 | 405);
        let ttl = if supported { HOUR } else { TEN_MINUTES };
        *self.login_support.lock().unwrap() = Some((Instant::now() + ttl, supported));
        Ok(supported)
    }

    async fn request(
        &self,
        operation: Operation,
        path: &str,
        c: &UpstreamAccess,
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
        let without_password;
        let c = if !c.password.is_empty()
            && let Some(token) = self.login_state(c).await?.token
        {
            headers.insert(header::COOKIE, token);
            without_password = c.without_password();
            &without_password
        } else {
            c
        };
        let permit = self.admission.acquire().await?;
        let (client, method) = match operation {
            Operation::GetApi => (&self.api_reads, Method::GET),
            Operation::GetMedia => (&self.media_reads, Method::GET),
            Operation::Upload => (&self.writes, Method::POST),
            Operation::PutApi => (&self.writes, Method::PUT),
        };
        let mut builder = self.builder(client, method, path, c);
        if operation == Operation::PutApi {
            builder = builder.timeout(API_TIMEOUT);
        }
        for (k, v) in query {
            if !matches!(*k, "key" | "slug" | "password") {
                builder = builder.query(&[(k, v)]);
            }
        }
        if let Some(body) = body {
            if operation == Operation::Upload {
                return Self::send_upload(builder.headers(headers), body)
                    .await
                    .map(|response| permit.hold(response));
            }
            builder = builder.body(body);
        }
        let send = async {
            if matches!(operation, Operation::GetApi | Operation::GetMedia) {
                self.send_read(client, builder, headers, c, operation).await
            } else {
                builder
                    .headers(headers)
                    .send()
                    .await
                    .map_err(|_| ApiError::Unavailable)
            }
        };
        let response = tokio::time::timeout(API_TIMEOUT, send)
            .await
            .map_err(|_| ApiError::Unavailable)??;
        Ok(permit.hold(response))
    }

    async fn send_read(
        &self,
        client: &Client,
        builder: RequestBuilder,
        headers: HeaderMap,
        credentials: &UpstreamAccess,
        operation: Operation,
    ) -> Result<reqwest::Response, ApiError> {
        let api_deadline = (operation == Operation::GetApi).then(|| Instant::now() + API_TIMEOUT);
        let mut response = builder
            .headers(headers.clone())
            .send()
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let immich_origin = response.url().origin();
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
            let destination = next.origin();
            if !next.username().is_empty()
                || next.password().is_some()
                || (destination != immich_origin
                    && (operation != Operation::GetMedia
                        || !self.media_redirect_origins.contains(&destination)))
            {
                return Err(ApiError::Unavailable);
            }
            within_immich &= destination == immich_origin;
            let mut get = client.get(next);
            if let Some(deadline) = api_deadline {
                get = get.timeout(deadline.saturating_duration_since(Instant::now()));
            }
            if within_immich {
                get = Self::with_share_headers(get, credentials).headers(headers.clone());
            } else if let Some(range) = headers.get(header::RANGE) {
                get = get.header(header::RANGE, range);
            }
            drop(response);
            self.admission.charge().await?;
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

    async fn fetch_link(&self, c: &UpstreamAccess) -> Result<reqwest::Response, ShareReadError> {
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
        c: &UpstreamAccess,
    ) -> Result<CheckedShare<model::SharedLink>, RejectedShare> {
        let access = self.link_response(c).await?;
        let link: model::SharedLink = model::decode(
            access
                .resource
                .json()
                .await
                .map_err(|_| ApiError::Internal)?,
        )?;
        Ok(Self::checked_link(link, access.credentials, access.change))
    }

    pub(crate) async fn verify_password(
        &self,
        c: &UpstreamAccess,
    ) -> Result<CheckedShare<model::SharedLink>, RejectedShare> {
        if c.password.is_empty() {
            return self.load(c).await;
        }
        let (login, reply) = self.authenticate(c).await?;
        let _ = c.login.set(login);
        if let Some(reply) = reply
            && let Ok(value) = reply.json().await
            && let Ok(link) = model::decode::<model::SharedLink>(value)
            && !link.id.is_empty()
        {
            return Ok(Self::checked_link(link, c.clone(), AccessChange::Unchanged));
        }
        self.load(c).await
    }

    fn checked_link(
        link: model::SharedLink,
        credentials: UpstreamAccess,
        change: AccessChange,
    ) -> CheckedShare<model::SharedLink> {
        CheckedShare {
            change: if link.expired() {
                AccessChange::Expired
            } else {
                change
            },
            resource: link,
            credentials,
        }
    }

    async fn link_response(
        &self,
        c: &UpstreamAccess,
    ) -> Result<CheckedShare<reqwest::Response>, RejectedShare> {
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
                })
            }
        }
    }

    pub(crate) async fn check_access(
        &self,
        c: &UpstreamAccess,
    ) -> Result<CheckedShare<MediaAccess>, RejectedShare> {
        let access = self.link_response(c).await?;
        let resource: MediaAccess = access
            .resource
            .json()
            .await
            .map_err(|_| ApiError::Internal)?;
        Ok(CheckedShare {
            resource,
            credentials: access.credentials,
            change: access.change,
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

    #[tokio::test]
    async fn upstream_capacity_is_held_until_media_is_consumed_or_cancelled() {
        let api = origin(Router::new().route("/play", get(|| async { "media" }))).await;
        let mut security = crate::config::Config::default().security;
        security.max_concurrent_upstream_requests = 2;
        let client = Upstream::new(&api, &[], &security).unwrap();
        let creds = UpstreamAccess::new(ShareRef::Key("album".into()), String::new());
        let read = || {
            client.request(
                Operation::GetMedia,
                "/play",
                &creds,
                &[],
                HeaderMap::new(),
                None,
            )
        };
        let first = background(read()).await.unwrap();
        assert!(matches!(background(read()).await, Err(ApiError::Busy)));
        let second = read().await.unwrap();
        let rejected = read().await.unwrap_err().response();
        assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(rejected.headers()[header::RETRY_AFTER], "1");
        drop(first);
        assert_eq!(
            background(read()).await.unwrap().text().await.unwrap(),
            "media"
        );
        assert_eq!(second.text().await.unwrap(), "media");
        assert!(read().await.is_ok());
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
        let allowed = [storage.clone()];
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
                    get(|uri: Uri, headers: HeaderMap| async move {
                        assert_eq!(uri.query(), Some("key=album"));
                        assert!(!headers.contains_key("x-immich-share-password"));
                        assert_eq!(headers[header::COOKIE], "immich_shared_link_token=fixture");
                        (StatusCode::FOUND, [(header::LOCATION, "/storage")])
                    }),
                )
                .route(
                    "/storage",
                    get(move |headers: HeaderMap| async move {
                        assert!(!headers.contains_key("x-immich-share-password"));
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
        let client =
            Upstream::new(&api, &allowed, &crate::config::Config::default().security).unwrap();
        let creds = UpstreamAccess::new(ShareRef::Key("album".into()), "fixture".into());
        let headers =
            HeaderMap::from_iter([(header::RANGE, HeaderValue::from_static("bytes=0-3"))]);
        for (upstream, operation) in [
            (
                &Upstream::new(&api, &[], &crate::config::Config::default().security).unwrap(),
                Operation::GetMedia,
            ),
            (&client, Operation::GetApi),
        ] {
            assert!(matches!(
                upstream
                    .request(operation, "/play", &creds, &[], headers.clone(), None)
                    .await,
                Err(ApiError::Unavailable)
            ));
        }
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
        let allowed = [storage.clone()];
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
        let upstream =
            Upstream::new(&api, &allowed, &crate::config::Config::default().security).unwrap();
        let creds = UpstreamAccess::new(ShareRef::Key("album".into()), String::new());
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
            let upstream =
                Upstream::new(&api, &[], &crate::config::Config::default().security).unwrap();
            let creds = UpstreamAccess::new(ShareRef::Key("album".into()), "old".into());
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
