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

fn check(mut timer: Pin<&mut Sleep>, deadline: Instant, cx: &mut Context<'_>) -> io::Result<()> {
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
                    Body::from_stream(stream::iter(["one", "two", "three", "four", "five"]).then(
                        |piece| async move {
                            tokio::time::sleep(Duration::from_millis(210)).await;
                            Ok::<_, io::Error>(piece)
                        },
                    ))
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
