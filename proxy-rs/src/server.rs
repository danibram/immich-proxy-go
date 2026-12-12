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
    og,
    share::{Credentials, ShareRef},
    share::{media, read},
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
            return method_not_allowed(req.method(), &["GET", "GET"]);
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
        Endpoint::Asset(id) => read::asset(app, c, req, id).await,
        Endpoint::Original(id) => media::original(app, c, req, id).await,
        Endpoint::Video(id) => media::video(app, c, req, id).await,
        Endpoint::Thumbnail(id, ext) => media::thumbnail(app, c, req, id, ext).await,
        Endpoint::Raw => media::raw(app, c, req).await,
        Endpoint::Download => download::create(app, c, req).await,
        Endpoint::Status(id) => download::status(app, c, req, id).await,
        Endpoint::File(id) => download::file(app, c, req, id).await,
        Endpoint::Direct => upload::direct(app, c, req).await,
        Endpoint::Chunk => upload::chunk(app, c, req).await,
        Endpoint::Abort(id) => upload::abort(app, c, req, id).await,
    }
}

mod transport {
    use axum::{
        body::{Body, HttpBody},
        extract::{ConnectInfo, Request, connect_info::Connected},
        http::Method,
        middleware::Next,
        response::Response,
        serve::{IncomingStream, Listener},
    };
    use http_body_util::BodyExt;
    use std::{
        future::Future,
        io,
        net::{Ipv4Addr, Ipv6Addr, SocketAddr},
        pin::Pin,
        sync::{Arc, Mutex},
        task::{Context, Poll},
        time::Duration,
    };
    use tokio::{
        io::{AsyncRead, AsyncWrite, ReadBuf},
        net::{TcpListener as TokioListener, TcpStream},
        time::{Instant, Sleep, sleep_until},
    };

    #[derive(Clone, Copy)]
    struct Limits {
        read: Duration,
        write: Duration,
        upload: Duration,
        idle: Duration,
    }

    const TIMEOUTS: Limits = Limits {
        read: Duration::from_secs(30),
        write: Duration::from_secs(60),
        upload: Duration::from_secs(15 * 60),
        idle: Duration::from_secs(120),
    };

    pub(super) struct TcpListener {
        primary: TokioListener,
        ipv4: Option<TokioListener>,
        limits: Limits,
    }

    impl TcpListener {
        pub(super) fn bind((address, port): (&str, u16)) -> io::Result<Self> {
            let ip: Ipv4Addr = address
                .parse()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let ipv4 = |port| std::net::TcpListener::bind((ip, port));
            let (primary, second) = if ip.is_unspecified() {
                match std::net::TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)) {
                    Ok(primary) => {
                        let second = Self::bind_ipv4_if_v6_only(&primary)?;
                        (primary, second)
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
                        ) || e
                            .raw_os_error()
                            .is_some_and(|n| matches!(n, 47 | 97 | 10047)) =>
                    {
                        (ipv4(port)?, None)
                    }
                    Err(e) => return Err(e),
                }
            } else {
                (ipv4(port)?, None)
            };
            let nonblocking = |listener: std::net::TcpListener| {
                listener.set_nonblocking(true)?;
                TokioListener::from_std(listener)
            };
            Ok(Self {
                primary: nonblocking(primary)?,
                ipv4: second.map(nonblocking).transpose()?,
                limits: TIMEOUTS,
            })
        }

        fn bind_ipv4_if_v6_only(
            primary: &std::net::TcpListener,
        ) -> io::Result<Option<std::net::TcpListener>> {
            if socket2::SockRef::from(primary).only_v6()? {
                let port = primary.local_addr()?.port();
                Ok(Some(std::net::TcpListener::bind((
                    Ipv4Addr::UNSPECIFIED,
                    port,
                ))?))
            } else {
                Ok(None)
            }
        }
    }

    impl Listener for TcpListener {
        type Io = DeadlineSocket;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, SocketAddr) {
            let (tcp, addr) = match self.ipv4.as_mut() {
                Some(ipv4) => {
                    tokio::select! { conn = Listener::accept(&mut self.primary) => conn, conn = Listener::accept(ipv4) => conn }
                }
                None => Listener::accept(&mut self.primary).await,
            };
            let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
            let deadline = Instant::now() + self.limits.read;
            let state = Connection {
                addr,
                phase: Arc::new(Mutex::new(Phase::Headers(deadline))),
                limits: self.limits,
            };
            (
                DeadlineSocket {
                    tcp,
                    state,
                    read_timer: Box::pin(sleep_until(deadline)),
                    write_timer: Box::pin(sleep_until(deadline)),
                },
                addr,
            )
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            self.primary.local_addr()
        }
    }

    #[derive(Clone, Copy)]
    enum Phase {
        Headers(Instant),
        Active {
            handler_until: Instant,
            upload: bool,
            read_until: Option<Instant>,
            write_until: Option<Instant>,
            response_done: bool,
        },
        Idle(Instant),
    }

    #[derive(Clone)]
    pub(super) struct Connection {
        addr: SocketAddr,
        phase: Arc<Mutex<Phase>>,
        limits: Limits,
    }

    impl Connected<IncomingStream<'_, TcpListener>> for Connection {
        fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
            stream.io().state.clone()
        }
    }

    impl Connection {
        fn phase(&self) -> std::sync::MutexGuard<'_, Phase> {
            self.phase.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn start_request(&self, req: &Request) -> Instant {
            let now = Instant::now();
            let upload = req.method() == Method::POST
                && matches!(
                    super::share_path(req.uri().path()),
                    Some((_, _, "api/assets" | "api/upload"))
                );
            let handler_until = now
                + if upload {
                    self.limits.upload
                } else {
                    self.limits.write
                };
            let mut phase = self.phase();
            let read_until = match *phase {
                Phase::Headers(t) if !upload => t,
                _ => now + self.limits.read,
            };
            *phase = Phase::Active {
                handler_until,
                upload,
                read_until: (!req.body().is_end_stream()).then_some(read_until),
                write_until: None,
                response_done: false,
            };
            handler_until
        }

        fn end_body(&self, handler_until: Instant, response: bool) {
            if let Phase::Active {
                handler_until: current,
                read_until,
                response_done,
                ..
            } = &mut *self.phase()
                && *current == handler_until
            {
                if response {
                    *response_done = true;
                } else {
                    *read_until = None;
                }
            }
        }
    }

    struct BodyGuard {
        state: Connection,
        handler_until: Instant,
        response: bool,
    }

    impl Drop for BodyGuard {
        fn drop(&mut self) {
            self.state.end_body(self.handler_until, self.response);
        }
    }

    fn track(body: Body, guard: BodyGuard) -> Body {
        if body.is_end_stream() {
            drop(guard);
            return body;
        }
        Body::new(body.map_err(move |err| {
            let _keep_until_body_drops = &guard;
            err
        }))
    }

    pub(super) async fn request(mut req: Request, next: Next) -> Response {
        let Some(ConnectInfo(state)) = req.extensions().get::<ConnectInfo<Connection>>().cloned()
        else {
            return next.run(req).await;
        };
        req.extensions_mut().insert(ConnectInfo(state.addr));
        let handler_until = state.start_request(&req);
        let req = req.map(|body| {
            track(
                body,
                BodyGuard {
                    state: state.clone(),
                    handler_until,
                    response: false,
                },
            )
        });
        let res = tokio::time::timeout_at(handler_until, next.run(req))
            .await
            .unwrap_or_else(|_| crate::error(503, "Request timed out"));
        if let Phase::Active { write_until, .. } = &mut *state.phase() {
            *write_until = Some(Instant::now() + state.limits.write);
        }
        res.map(|body| {
            track(
                body,
                BodyGuard {
                    state,
                    handler_until,
                    response: true,
                },
            )
        })
    }

    pub(super) struct DeadlineSocket {
        tcp: TcpStream,
        state: Connection,
        read_timer: Pin<Box<Sleep>>,
        write_timer: Pin<Box<Sleep>>,
    }

    fn check(
        mut timer: Pin<&mut Sleep>,
        deadline: Instant,
        cx: &mut Context<'_>,
    ) -> io::Result<()> {
        if timer.deadline() != deadline {
            timer.as_mut().reset(deadline);
        }
        if timer.poll(cx).is_ready() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }

    impl AsyncRead for DeadlineSocket {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let phase = *self.state.phase();
            let deadline = match phase {
                Phase::Headers(t) | Phase::Idle(t) => t,
                Phase::Active {
                    handler_until,
                    read_until,
                    write_until,
                    ..
                } => read_until.or(write_until).unwrap_or(handler_until),
            };
            check(self.read_timer.as_mut(), deadline, cx)?;
            let len = buf.filled().len();
            let result = Pin::new(&mut self.tcp).poll_read(cx, buf);
            if buf.filled().len() > len {
                let next = Instant::now() + self.state.limits.read;
                match &mut *self.state.phase() {
                    phase @ Phase::Idle(_) => *phase = Phase::Headers(next),
                    Phase::Active {
                        upload: true,
                        read_until: Some(deadline),
                        ..
                    } => *deadline = next,
                    _ => {}
                }
            }
            result
        }
    }

    impl DeadlineSocket {
        fn check_write(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
            let phase = *self.state.phase();
            if let Phase::Active {
                write_until: Some(write_until),
                ..
            } = phase
            {
                check(self.write_timer.as_mut(), write_until, cx)?;
            }
            Ok(())
        }

        fn record_write(&self, result: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
            if matches!(result, Poll::Ready(Ok(n)) if n > 0)
                && let Phase::Active {
                    write_until: Some(until),
                    ..
                } = &mut *self.state.phase()
            {
                *until = Instant::now() + self.state.limits.write;
            }
            result
        }
    }

    impl AsyncWrite for DeadlineSocket {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.check_write(cx)?;
            let result = Pin::new(&mut self.tcp).poll_write(cx, buf);
            self.record_write(result)
        }
        fn is_write_vectored(&self) -> bool {
            self.tcp.is_write_vectored()
        }
        fn poll_write_vectored(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[io::IoSlice<'_>],
        ) -> Poll<io::Result<usize>> {
            self.check_write(cx)?;
            let result = Pin::new(&mut self.tcp).poll_write_vectored(cx, buf);
            self.record_write(result)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.check_write(cx)?;
            let result = Pin::new(&mut self.tcp).poll_flush(cx);
            if matches!(result, Poll::Ready(Ok(()))) {
                let mut phase = self.state.phase();
                if matches!(
                    *phase,
                    Phase::Active {
                        response_done: true,
                        ..
                    }
                ) {
                    *phase = Phase::Idle(Instant::now() + self.state.limits.idle);
                }
            }
            result
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.tcp).poll_shutdown(cx)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use axum::{
            Router,
            routing::{get, post},
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            time::timeout,
        };

        #[tokio::test]
        async fn wildcard_listener_accepts_loopback_on_each_supported_family() {
            let mut listener = TcpListener::bind(("0.0.0.0", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let _client = TcpStream::connect((Ipv4Addr::LOCALHOST, addr.port()))
                .await
                .unwrap();
            let (_, peer) = timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap();
            assert_eq!(peer.ip(), Ipv4Addr::LOCALHOST);
            if addr.is_ipv6() {
                let _client = TcpStream::connect((Ipv6Addr::LOCALHOST, addr.port()))
                    .await
                    .unwrap();
                let (_, peer) = timeout(Duration::from_secs(2), listener.accept())
                    .await
                    .unwrap();
                assert_eq!(peer.ip(), Ipv6Addr::LOCALHOST);
            }
        }

        #[test]
        fn ipv6_only_listener_gets_an_ipv4_socket_on_its_assigned_port() {
            use socket2::{Domain, Socket, Type};
            if std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_err() {
                return;
            }
            let socket = Socket::new(Domain::IPV6, Type::STREAM, None).unwrap();
            socket.set_only_v6(true).unwrap();
            socket
                .bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())
                .unwrap();
            socket.listen(1).unwrap();
            let primary = std::net::TcpListener::from(socket);
            let second = TcpListener::bind_ipv4_if_v6_only(&primary)
                .unwrap()
                .unwrap();
            let port = primary.local_addr().unwrap().port();
            assert_eq!(second.local_addr().unwrap().port(), port);
            std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            std::net::TcpStream::connect((Ipv6Addr::LOCALHOST, port)).unwrap();
        }

        async fn fixture() -> (SocketAddr, tokio::task::JoinHandle<()>) {
            let primary = TokioListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = primary.local_addr().unwrap();
            let listener = TcpListener {
                primary,
                ipv4: None,
                limits: Limits {
                    read: Duration::from_millis(300),
                    write: Duration::from_millis(700),
                    upload: Duration::from_secs(3),
                    idle: Duration::from_millis(1100),
                },
            };
            let router = Router::new()
                .route("/", get(|| async { "fixture" }))
                .route("/body", post(|body: bytes::Bytes| async move { body }))
                .route(
                    "/s/album/api/assets",
                    post(|body: bytes::Bytes| async move { body }),
                )
                .route(
                    "/share/album/api/upload",
                    post(|body: bytes::Bytes| async move {
                        tokio::time::sleep(Duration::from_millis(850)).await;
                        body
                    }),
                )
                .route(
                    "/flow",
                    get(|| async {
                        use futures_util::{StreamExt, stream};
                        Body::from_stream(
                            stream::iter(["one", "two", "three", "four", "five"]).then(
                                |piece| async move {
                                    tokio::time::sleep(Duration::from_millis(210)).await;
                                    Ok::<_, io::Error>(piece)
                                },
                            ),
                        )
                    }),
                )
                .route(
                    "/later",
                    get(|| async {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        "late"
                    }),
                )
                .route(
                    "/stream",
                    get(|| async {
                        use futures_util::{StreamExt, stream};
                        let start = stream::once(async { Ok::<_, io::Error>("first") });
                        let end = stream::once(async {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            Ok("last")
                        });
                        Body::from_stream(start.chain(end))
                    }),
                )
                .layer(axum::middleware::from_fn(request));
            let handle = tokio::spawn(async move {
                axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<Connection>(),
                )
                .await
                .unwrap();
            });
            (addr, handle)
        }

        #[tokio::test]
        async fn idle_keepalive_starts_a_fresh_read_deadline() {
            let (addr, server) = fixture().await;
            let mut socket = TcpStream::connect(addr).await.unwrap();
            for _ in 0..2 {
                socket
                    .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                    .await
                    .unwrap();
                let mut reply = Vec::new();
                timeout(Duration::from_secs(2), async {
                    while !reply.ends_with(b"fixture") {
                        let n = socket.read_buf(&mut reply).await.unwrap();
                        assert_ne!(n, 0, "unexpected EOF");
                    }
                })
                .await
                .unwrap();
                tokio::time::sleep(Duration::from_millis(450)).await;
            }
            timeout(Duration::from_secs(2), async {
                assert_eq!(
                    socket.read_u8().await.unwrap_err().kind(),
                    io::ErrorKind::UnexpectedEof
                );
            })
            .await
            .unwrap();
            server.abort();
        }

        #[tokio::test]
        async fn write_deadline_covers_streamed_response_body() {
            let (addr, server) = fixture().await;
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(b"GET /stream HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut reply = Vec::new();
            timeout(Duration::from_millis(1500), socket.read_to_end(&mut reply))
                .await
                .unwrap()
                .unwrap();
            let reply = String::from_utf8(reply).unwrap();
            assert!(reply.starts_with("HTTP/1.1 200"));
            assert!(reply.contains("first"));
            assert!(!reply.contains("last"));
            server.abort();
        }

        #[tokio::test]
        async fn writes_in_progress_continue_past_the_original_deadline() {
            let (addr, server) = fixture().await;
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(b"GET /flow HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut reply = String::new();
            timeout(Duration::from_secs(3), socket.read_to_string(&mut reply))
                .await
                .unwrap()
                .unwrap();
            assert!(reply.starts_with("HTTP/1.1 200"));
            assert!(reply.contains("five"));
            assert!(reply.ends_with("0\r\n\r\n"));
            server.abort();
        }

        #[tokio::test]
        async fn upload_progress_extends_read_deadline_and_allows_final_forwarding() {
            let (addr, server) = fixture().await;
            for path in ["/s/album/api/assets", "/share/album/api/upload"] {
                let mut socket = TcpStream::connect(addr).await.unwrap();
                let head = format!(
                    "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                for byte in b"complete" {
                    tokio::time::sleep(Duration::from_millis(110)).await;
                    socket.write_u8(*byte).await.unwrap();
                }
                let mut reply = String::new();
                timeout(Duration::from_secs(3), socket.read_to_string(&mut reply))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(reply.starts_with("HTTP/1.1 200"));
                assert!(reply.ends_with("complete"));
            }
            server.abort();
        }

        #[tokio::test]
        async fn deadlines_cover_headers_body_and_handler() {
            let (addr, server) = fixture().await;
            for message in [
                b"GET / HTTP/1.1\r\nHost: localhost\r\n".as_slice(),
                b"POST /body HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nConnection: close\r\n\r\na",
                b"POST /s/album/api/assets HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nConnection: close\r\n\r\na",
                b"GET /later HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            ] {
                let mut socket=TcpStream::connect(addr).await.unwrap();
                socket.write_all(message).await.unwrap();
                let mut reply=Vec::new();
                timeout(Duration::from_millis(1500),socket.read_to_end(&mut reply)).await.unwrap().unwrap();
                assert!(!reply.starts_with(b"HTTP/1.1 200"));
            }
            server.abort();
        }
    }
}
