pub(crate) mod file;
pub(crate) mod response;
mod transport;

use std::{
    env,
    error::Error,
    net::IpAddr,
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::FutureExt;

use crate::{
    App, AppState,
    config::Config,
    download, error,
    middleware::{self, RateLimiter},
    share::{Credentials, ShareRef, media, og, read},
    static_files, upload,
};

struct Server {
    app: App,
    general: RateLimiter,
    passwords: RateLimiter,
    thumbnails: RateLimiter,
    headers: HeaderMap,
}

fn usage() {
    let name = env::args()
        .next()
        .unwrap_or_else(|| "immich-public-proxy".into());
    eprintln!(
        "Usage of {name}:\n  -config string\n    \tPath to config file\n  -web-dir string\n    \tPath to web static files directory (default \"./web/dist\")"
    );
}

fn flag_error(message: String) -> ! {
    eprintln!("{message}");
    usage();
    std::process::exit(2)
}

pub async fn run() -> Result<(), Box<dyn Error>> {
    let mut config_path = None;
    let mut web_dir = PathBuf::from("./web/dist");
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
        let flag = arg
            .strip_prefix("--")
            .or_else(|| arg.strip_prefix('-'))
            .unwrap();
        let (name, value) = flag
            .split_once('=')
            .map_or((flag, None), |(n, v)| (n, Some(v.to_owned())));
        match name {
            "h" | "help" => {
                usage();
                return Ok(());
            }
            "config" | "web-dir" => {
                let v = value
                    .or_else(|| args.next())
                    .unwrap_or_else(|| flag_error(format!("flag needs an argument: -{name}")));
                if name == "config" {
                    config_path = Some(PathBuf::from(v));
                } else {
                    web_dir = PathBuf::from(v);
                }
            }
            _ => flag_error(format!("flag provided but not defined: -{name}")),
        }
    }
    let cfg = Config::load(config_path.as_deref())?;
    if cfg.security.trust_proxy_headers {
        eprintln!(
            "Using forwarded client IPs. The reverse proxy must replace client-supplied forwarding headers."
        );
    }
    let port = cfg.proxy.port;
    let app = AppState::new(cfg, web_dir)?;
    let listener = transport::TcpListener::bind(("0.0.0.0", port))?;
    let weak = Arc::downgrade(&app);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let Some(app) = weak.upgrade() else { break };
            app.share_access.sessions.sweep(Instant::now());
        }
    });
    eprintln!(
        "Listening on {}",
        axum::serve::Listener::local_addr(&listener)?
    );
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<transport::Connection>(),
    )
    .await?;
    Ok(())
}

pub fn router(app: App) -> Router {
    let cfg = &app.config;
    let server = Arc::new(Server {
        general: RateLimiter::new(cfg.security.rate_limit),
        passwords: RateLimiter::new(cfg.security.password_rate_limit),
        thumbnails: RateLimiter::new(cfg.security.thumbnail_rate_limit),
        headers: middleware::security_headers(cfg),
        app,
    });
    Router::new()
        .fallback(dispatch)
        .with_state(server)
        .layer(axum::middleware::from_fn(transport::request))
}

async fn dispatch(State(server): State<Arc<Server>>, req: Request) -> Response {
    let cfg = &server.app.config;
    let started = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let cors = middleware::cors(&req, &cfg.security.allowed_origins, &cfg.proxy.public_url);
    let ip = middleware::client_ip(&req, cfg.security.trust_proxy_headers);
    let remote = if cfg.security.trust_proxy_headers {
        ip.to_string()
    } else {
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|addr| addr.0.to_string())
            .unwrap_or_default()
    };
    let encoding = middleware::header_str(req.headers(), "accept-encoding").to_ascii_lowercase();
    let mut log_route = "unmatched";
    let mut res = if middleware::preflight(&req) {
        log_route = "preflight";
        StatusCode::OK.into_response()
    } else {
        AssertUnwindSafe(route(&server, &path, req, ip, &mut log_route))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| error(500, "Internal Server Error"))
    };
    for (k, v) in &server.headers {
        if k != header::REFERRER_POLICY || !res.headers().contains_key(k) {
            res.headers_mut().insert(k, v.clone());
        }
    }
    for (k, v) in &cors {
        res.headers_mut().append(k, v.clone());
    }
    let res = middleware::compress(res, &encoding).await;
    let status = res.status();
    let log = crate::request_log::RequestLog {
        started,
        method,
        route: log_route,
        remote,
    };
    res.map(|body| log.body(status, body))
}

fn method_not_allowed(request_method: &Method, methods: &[&'static str]) -> Response {
    let mut res = StatusCode::METHOD_NOT_ALLOWED.into_response();
    if request_method == Method::HEAD {
        let empty_without_content_length =
            futures_util::stream::empty::<Result<bytes::Bytes, std::convert::Infallible>>();
        *res.body_mut() = axum::body::Body::from_stream(empty_without_content_length);
    }
    for method in methods {
        res.headers_mut()
            .append(header::ALLOW, HeaderValue::from_static(method));
    }
    res
}

fn share_path(path: &str) -> Option<(bool, &str, &str)> {
    let (slug, tail) = path
        .strip_prefix("/s/")
        .map(|v| (true, v))
        .or_else(|| path.strip_prefix("/share/").map(|v| (false, v)))?;
    let (key, rest) = tail.split_once('/').unwrap_or((tail, ""));
    Some((slug, key, rest))
}

async fn route(
    server: &Server,
    path: &str,
    req: Request,
    ip: IpAddr,
    log_route: &mut &'static str,
) -> Response {
    let app = &server.app;
    let get = req.method() == Method::GET;
    if matches!(path, "/s" | "/s/" | "/share" | "/share/") {
        *log_route = "share.redirect";
        if !get {
            return method_not_allowed(req.method(), &["GET"]);
        }
        return (
            StatusCode::TEMPORARY_REDIRECT,
            [
                (header::LOCATION, "/"),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            ],
            "<a href=\"/\">Temporary Redirect</a>.\n\n",
        )
            .into_response();
    }
    if let Some((slug, key, rest)) = share_path(path) {
        *log_route = "share.unmatched";
        if key.is_empty() {
            return error(400, "Share key required");
        }
        if key.len() > 100
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return error(400, "Invalid share key format");
        }
        let reference = if slug {
            ShareRef::Slug(key.into())
        } else {
            ShareRef::Key(key.into())
        };
        let (c, legacy_cookie) = app.share_access.sessions.resolve(reference, req.headers());
        let mut res = share(server, c, rest, req, ip, log_route).await;
        if let Some(expired) = legacy_cookie {
            res.headers_mut().append(header::SET_COOKIE, expired);
        }
        middleware::share_headers(res.headers_mut());
        return res;
    }
    *log_route = match path {
        "/" => "home",
        "/healthcheck" => "healthcheck",
        "/favicon.ico" | "/favicon.svg" => "favicon",
        _ if path.starts_with("/assets/") => "static",
        _ => "unmatched",
    };
    match path {
        "/" if get || req.method() == Method::HEAD => {
            const HOMEPAGE: &str = "https://danibram.github.io/immich-proxy-go/";
            let body = if get {
                axum::body::Body::from(format!("<a href=\"{HOMEPAGE}\">Found</a>.\n\n"))
            } else {
                axum::body::Body::from_stream(futures_util::stream::empty::<
                    Result<bytes::Bytes, std::convert::Infallible>,
                >())
            };
            (
                StatusCode::FOUND,
                [
                    (header::LOCATION, HOMEPAGE),
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "public, max-age=3600"),
                    (header::REFERRER_POLICY, "no-referrer"),
                ],
                body,
            )
                .into_response()
        }
        "/" => method_not_allowed(req.method(), &["GET", "HEAD"]),
        "/healthcheck" | "/favicon.ico" | "/favicon.svg" if !get => {
            method_not_allowed(req.method(), &["GET"])
        }
        "/healthcheck" => crate::json(200, &serde_json::json!({"status":"ok"})),
        "/favicon.ico" | "/favicon.svg" => static_files::asset(app, req).await,
        _ if path.starts_with("/assets/") && get => static_files::asset(app, req).await,
        _ if path.starts_with("/assets/") => method_not_allowed(req.method(), &["GET"]),
        _ => error(404, "404 page not found"),
    }
}

enum Endpoint<'a> {
    Gallery,
    Shared,
    Password,
    Asset(&'a str),
    Original(&'a str),
    Video(&'a str),
    Thumbnail(&'a str, &'a str),
    Download,
    Status(&'a str),
    File(&'a str),
    Direct,
    Chunk,
    Abort(&'a str),
    Raw,
}

impl Endpoint<'_> {
    fn log_route(&self) -> &'static str {
        match self {
            Self::Gallery => "share.gallery",
            Self::Shared => "share.details",
            Self::Password => "share.password",
            Self::Asset(_) => "share.asset",
            Self::Original(_) => "share.original",
            Self::Video(_) => "share.video",
            Self::Thumbnail(..) => "share.thumbnail",
            Self::Download => "share.zip.create",
            Self::Status(_) => "share.zip.status",
            Self::File(_) => "share.zip.file",
            Self::Direct => "share.upload.direct",
            Self::Chunk => "share.upload.chunk",
            Self::Abort(_) => "share.upload.abort",
            Self::Raw => "share.raw",
        }
    }
}

fn api_endpoint<'a>(path: &'a str, method: &Method) -> Result<Endpoint<'a>, Response> {
    use Endpoint::*;
    let segments: Vec<_> = path.splitn(5, '/').collect();
    let (endpoint, allowed) = match segments.as_slice() {
        ["shared-links", "me"] => (Shared, "GET"),
        ["shared-links", "me", "password"] => (Password, "POST"),
        ["assets"] => (Direct, "POST"),
        ["upload"] => (Chunk, "POST"),
        ["upload", id] if !id.is_empty() => (Abort(id), "DELETE"),
        ["assets", "download"] if method == Method::POST => (Download, "POST"),
        ["assets", "download"] if method != Method::GET => {
            return Err(method_not_allowed(method, &["POST", "GET"]));
        }
        ["assets", id] if !id.is_empty() => (Asset(id), "GET"),
        ["assets", id, "original"] => (Original(id), "GET"),
        ["assets", id, "video", "playback"] => (Video(id), "GET"),
        ["assets", id, name]
            if name.starts_with("thumbnail.") && name.len() > "thumbnail.".len() =>
        {
            (Thumbnail(id, &name["thumbnail.".len()..]), "GET")
        }
        ["download", "jobs", id] if !id.is_empty() => (Status(id), "GET"),
        ["download", "jobs", id, "file"] => (File(id), "GET"),
        _ => return Err(error(404, "404 page not found")),
    };
    if method.as_str() != allowed {
        return Err(method_not_allowed(method, &[allowed]));
    }
    Ok(endpoint)
}

fn rate_limited() -> Response {
    let mut res = error(429, "Too many requests");
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    res
}

async fn share(
    server: &Server,
    c: Credentials,
    path: &str,
    req: Request,
    ip: IpAddr,
    log_route: &mut &'static str,
) -> Response {
    let app = &server.app;
    let endpoint = if path == "api" || path.starts_with("api/") {
        *log_route = "share.api";
        if app.config.security.hotlink_protection
            && let Some(message) =
                middleware::hotlink_error(req.headers(), &app.config.proxy.public_url)
        {
            return error(403, message);
        }
        match api_endpoint(path.strip_prefix("api/").unwrap_or(""), req.method()) {
            Ok(endpoint) => endpoint,
            Err(response) => return response,
        }
    } else {
        let endpoint = match path {
            "" => Endpoint::Gallery,
            "raw" => Endpoint::Raw,
            _ => return error(404, "404 page not found"),
        };
        if req.method() != Method::GET {
            return method_not_allowed(req.method(), &["GET"]);
        }
        endpoint
    };
    *log_route = endpoint.log_route();
    let limiter = match endpoint {
        Endpoint::Password => &server.passwords,
        Endpoint::Thumbnail(..) => &server.thumbnails,
        _ => &server.general,
    };
    if !limiter.allow(ip) {
        return rate_limited();
    }
    let app = Arc::clone(app);
    match endpoint {
        Endpoint::Gallery => {
            let head = og::head(&app, &c, req.uri(), req.headers()).await;
            static_files::index(&app, &head).await
        }
        Endpoint::Shared => read::shared(app, c, req).await,
        Endpoint::Password => read::password(app, c, req).await,
        Endpoint::Asset(id) => read::asset(app, c, id).await,
        Endpoint::Original(id) => download::original(app, c, id).await,
        Endpoint::Video(id) => media::video(app, c, req, id).await,
        Endpoint::Thumbnail(id, ext) => media::thumbnail(app, c, req, id, ext).await,
        Endpoint::Raw => media::raw(app, c).await,
        Endpoint::Download => download::create(app, c, req).await,
        Endpoint::Status(id) => download::status(app, c, id).await,
        Endpoint::File(id) => download::file(app, c, req, id).await,
        Endpoint::Direct => upload::direct(app, c, req).await,
        Endpoint::Chunk => upload::chunk(app, c, req).await,
        Endpoint::Abort(id) => upload::abort(app, c, id).await,
    }
}
