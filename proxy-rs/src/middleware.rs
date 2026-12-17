use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Request},
    http::{HeaderMap, HeaderValue, Method, header},
};

pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

pub fn client_ip(req: &Request, trust_proxy_headers: bool) -> IpAddr {
    if trust_proxy_headers {
        for name in ["x-forwarded-for", "x-real-ip"] {
            let mut values = req.headers().get_all(name).iter();
            let Some(value) = values.next() else { continue };
            if values.next().is_none()
                && let Ok(text) = value.to_str()
                && let Ok(ip) = text.trim().parse::<IpAddr>()
            {
                return ip.to_canonical();
            }
            break;
        }
    }
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|addr| addr.0.ip().to_canonical())
        .unwrap_or(Ipv4Addr::UNSPECIFIED.into())
}

pub struct RateLimiter {
    limit: i64,
    state: Mutex<Visitors>,
}

const VISITOR_CAPACITY: usize = 65_536;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Visitors {
    counts: HashMap<IpAddr, i64>,
    expires: VecDeque<(Instant, IpAddr)>,
}

impl RateLimiter {
    pub fn new(limit: i64) -> Self {
        Self {
            limit,
            state: Mutex::default(),
        }
    }

    pub fn allow(&self, ip: IpAddr) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.allow(ip, self.limit, Instant::now())
    }
}

impl Visitors {
    fn allow(&mut self, ip: IpAddr, limit: i64, now: Instant) -> bool {
        while let Some(&(until, address)) = self.expires.front()
            && until <= now
        {
            self.expires.pop_front();
            self.counts.remove(&address);
        }
        let full = self.counts.len() >= VISITOR_CAPACITY;
        let count = match self.counts.entry(ip) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if full => return false,
            Entry::Vacant(entry) => {
                self.expires.push_back((now + WINDOW, ip));
                entry.insert(0)
            }
        };
        if *count >= limit {
            return false;
        }
        *count += 1;
        true
    }
}

pub fn hotlink_error(headers: &HeaderMap, public_url: &str) -> Option<&'static str> {
    let dest = header_str(headers, "sec-fetch-dest");
    if !dest.is_empty() {
        let site = header_str(headers, "sec-fetch-site");
        if !matches!(dest, "image" | "video" | "audio" | "empty") || matches!(site, "" | "none") {
            return Some("Direct access not allowed");
        }
        return (!matches!(site, "same-origin" | "same-site" | "cross-site"))
            .then_some("Invalid request context");
    }
    let referer = header_str(headers, "referer");
    if referer.is_empty() {
        return Some("Direct access not allowed");
    }
    let host = public_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default();
    if host.is_empty() {
        return Some("Cannot validate request origin");
    }
    let matches = referer.parse::<axum::http::Uri>().ok().is_some_and(|uri| {
        uri.authority()
            .is_some_and(|value| value.as_str().eq_ignore_ascii_case(host))
    });
    (!matches).then_some("Hotlinking not allowed")
}

pub fn share_headers(headers: &mut HeaderMap) {
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    let no_store = HeaderValue::from_static("no-cache, no-store, must-revalidate, max-age=0");
    if headers.contains_key(header::SET_COOKIE) {
        headers.insert(header::CACHE_CONTROL, no_store.clone());
    }
    let cache = headers.entry(header::CACHE_CONTROL).or_insert(no_store);
    if cache
        .as_bytes()
        .split(|b| *b == b',')
        .any(|value| value.trim_ascii() == b"no-store")
    {
        headers
            .entry(header::PRAGMA)
            .or_insert(HeaderValue::from_static("no-cache"));
        headers
            .entry(header::EXPIRES)
            .or_insert(HeaderValue::from_static("0"));
    }
}

pub fn preflight(req: &Request) -> bool {
    req.method() == Method::OPTIONS
        && req.headers().contains_key(header::ORIGIN)
        && !header_str(req.headers(), "access-control-request-method").is_empty()
}

pub fn cors(req: &Request, origins: &[String], public_url: &str) -> HeaderMap {
    let mut result = HeaderMap::new();
    result.append(header::VARY, HeaderValue::from_static("Origin"));
    let preflight = preflight(req);
    let method = if preflight {
        result.append(
            header::VARY,
            HeaderValue::from_static("Access-Control-Request-Method"),
        );
        result.append(
            header::VARY,
            HeaderValue::from_static("Access-Control-Request-Headers"),
        );
        header_str(req.headers(), "access-control-request-method")
    } else {
        req.method().as_str()
    };
    let method = method.to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "DELETE" | "OPTIONS"
    ) {
        return result;
    }
    let Some(origin) = req.headers().get(header::ORIGIN) else {
        return result;
    };
    let origin_text = origin.to_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = |pattern: &str| {
        let pattern = pattern.to_ascii_lowercase();
        if let Some((prefix, suffix)) = pattern.split_once('*') {
            origin_text.len() >= prefix.len() + suffix.len()
                && origin_text.starts_with(prefix)
                && origin_text.ends_with(suffix)
        } else {
            pattern == origin_text
        }
    };
    let (matches, wildcard) = if origins.is_empty() {
        (
            !public_url.is_empty() && allowed(public_url),
            public_url == "*",
        )
    } else {
        (
            origins.iter().any(|o| allowed(o)),
            origins.iter().any(|o| o == "*"),
        )
    };
    if !matches {
        return result;
    }
    if preflight {
        let mut names = Vec::new();
        const ALLOWED: &[&str] = &[
            "Accept",
            "Authorization",
            "Content-Type",
            "Content-Range",
            "X-Upload-Id",
            "X-Upload-Filename",
            "X-Upload-Filename-UTF8",
            "X-Upload-Content-Type",
            "X-Upload-Created-At",
            "X-Upload-Modified-At",
            "X-Upload-Checksum",
            "X-Immich-Share-Key",
            "X-Immich-Share-Password",
            "X-IPP-Timeline",
            "Origin",
        ];
        for name in header_str(req.headers(), "access-control-request-headers")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let Some(name) = ALLOWED.iter().find(|h| h.eq_ignore_ascii_case(name)) else {
                return result;
            };
            names.push(*name);
        }
        if !names.is_empty() {
            result.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                names.join(", ").parse().unwrap(),
            );
        }
        result.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            method.parse().unwrap(),
        );
        result.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("300"),
        );
    } else {
        result.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("Content-Length, Content-Type"),
        );
    }
    result.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        if wildcard {
            HeaderValue::from_static("*")
        } else {
            origin.clone()
        },
    );
    result.insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    result
}

pub fn security_headers(cfg: &crate::config::Config) -> HeaderMap {
    let posthog = &cfg.analytics.posthog;
    let (mut script, mut connect, mut images) = (
        "'self'".to_string(),
        "'self'".to_string(),
        "'self' data: blob:".to_string(),
    );
    if posthog.active() {
        let (api, assets) = posthog.origins();
        script = format!("'self' {api} {assets}");
        connect = format!("'self' {api} {assets}");
        images = format!("'self' data: blob: {api} {assets}");
    }
    let csp = format!(
        "default-src 'self'; script-src {script}; style-src 'self' 'unsafe-inline'; img-src {images}; media-src 'self' blob:; font-src 'self'; connect-src {connect}; frame-ancestors 'none'; base-uri 'self'; form-action 'self'"
    );
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("x-xss-protection", "1; mode=block"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        (
            "permissions-policy",
            "geolocation=(), microphone=(), camera=()",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        csp.parse().expect("valid origin in CSP"),
    );
    if cfg.security.enable_hsts {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    headers
}

fn compressible(headers: &HeaderMap) -> bool {
    !headers.contains_key(header::CONTENT_ENCODING)
        && matches!(
            header_str(headers, "content-type")
                .split(';')
                .next()
                .unwrap_or_default(),
            "text/html"
                | "text/css"
                | "text/plain"
                | "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "application/json"
                | "application/atom+xml"
                | "application/rss+xml"
                | "application/xml"
                | "text/xml"
                | "image/svg+xml"
        )
}

pub async fn compress(
    mut response: axum::response::Response,
    accept: &str,
) -> axum::response::Response {
    use async_compression::{
        Level,
        tokio::bufread::{DeflateEncoder, GzipEncoder},
    };
    use axum::body::{Body, HttpBody};
    use futures_util::TryStreamExt;
    use std::{io, pin::Pin};
    use tokio::io::{AsyncRead, AsyncReadExt};
    use tokio_util::io::{ReaderStream, StreamReader};

    let Some(encoding) = ["gzip", "deflate"]
        .into_iter()
        .find(|name| accept.contains(name))
    else {
        return response;
    };
    if !compressible(response.headers()) {
        return response;
    }
    let body = std::mem::replace(response.body_mut(), Body::empty());
    let len = body.size_hint().exact().or_else(|| {
        header_str(response.headers(), "content-length")
            .parse()
            .ok()
    });
    let input = StreamReader::new(body.into_data_stream().map_err(io::Error::other));
    let level = Level::Precise(5);
    let mut encoded: Pin<Box<dyn AsyncRead + Send>> = match encoding {
        "gzip" => Box::pin(GzipEncoder::with_quality(input, level)),
        _ => Box::pin(DeflateEncoder::with_quality(input, level)),
    };
    response
        .headers_mut()
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    response.headers_mut().remove(header::CONTENT_LENGTH);
    const BUFFER: u64 = 2048;
    if len.is_some_and(|l| l <= BUFFER) {
        let mut bytes = Vec::new();
        if (&mut encoded)
            .take(BUFFER + 1)
            .read_to_end(&mut bytes)
            .await
            .is_err()
        {
            return crate::error(500, "Failed to read response");
        }
        if bytes.len() as u64 <= BUFFER {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, bytes.len().into());
            *response.body_mut() = Body::from(bytes);
            return response;
        }
        encoded = Box::pin(io::Cursor::new(bytes).chain(encoded));
    }
    *response.body_mut() = Body::from_stream(ReaderStream::new(encoded));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_compression::tokio::bufread::{DeflateDecoder, GzipDecoder};
    use axum::{
        body::{Body, to_bytes},
        response::IntoResponse,
    };
    use tokio::io::{AsyncRead, AsyncReadExt};

    #[test]
    fn analytics_does_not_enable_inline_scripts() {
        let mut cfg = crate::config::Config::default();
        cfg.analytics.posthog.enabled = true;
        cfg.analytics.posthog.api_key = "fixture".into();
        let headers = security_headers(&cfg);
        let script = headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .split(';')
            .map(str::trim)
            .find(|s| s.starts_with("script-src "))
            .unwrap();
        assert!(script.contains("posthog.com"));
        assert!(!script.contains("unsafe-inline"));
    }

    #[test]
    fn accepts_one_canonical_forwarded_address_only_from_a_trusted_proxy() {
        let peer: SocketAddr = "127.0.0.1:1234".parse().unwrap();
        let mut req = Request::new(Body::empty());
        req.extensions_mut().insert(ConnectInfo(peer));
        req.headers_mut()
            .insert("x-real-ip", "2001:0db8::1".parse().unwrap());
        assert_eq!(client_ip(&req, true).to_string(), "2001:db8::1");
        req.headers_mut()
            .insert("x-forwarded-for", "::ffff:192.0.2.1".parse().unwrap());
        assert_eq!(client_ip(&req, false), peer.ip());
        assert_eq!(client_ip(&req, true).to_string(), "192.0.2.1");
        req.headers_mut()
            .append("x-forwarded-for", "192.0.2.2".parse().unwrap());
        assert_eq!(client_ip(&req, true), peer.ip());
        for value in ["192.0.2.1, 192.0.2.2", "unknown", ""] {
            req.headers_mut()
                .insert("x-forwarded-for", value.parse().unwrap());
            assert_eq!(client_ip(&req, true), peer.ip());
        }
    }

    #[test]
    fn visitor_table_rejects_new_ips_at_capacity_and_releases_expired_slots() {
        let now = Instant::now();
        let mut visitors = Visitors::default();
        let ip = |i: usize| IpAddr::from(Ipv4Addr::from(i as u32));
        for i in 0..VISITOR_CAPACITY {
            assert!(visitors.allow(ip(i), 2, now));
        }
        assert!(!visitors.allow(ip(VISITOR_CAPACITY), 2, now));
        assert!(visitors.allow(ip(0), 2, now));
        assert!(!visitors.allow(ip(0), 2, now));
        assert_eq!(visitors.expires.len(), VISITOR_CAPACITY);
        assert!(visitors.allow(ip(VISITOR_CAPACITY), 2, now + WINDOW));
        assert_eq!(visitors.counts.len(), 1);
        assert_eq!(visitors.expires.len(), 1);
    }

    #[test]
    fn chunk_preflight_requires_an_allowed_origin_and_known_headers() {
        let headers = "content-range, x-upload-id, x-upload-filename, x-upload-filename-utf8, x-upload-content-type, x-upload-created-at, x-upload-modified-at, x-upload-checksum";
        let origin = "https://gallery.example";
        let preflight = |site: &str, requested: &str| {
            let req = http::Request::builder()
                .method(Method::OPTIONS)
                .uri("/share/album/api/upload")
                .header(header::ORIGIN, site)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, requested)
                .body(Body::empty())
                .unwrap();
            cors(&req, &[origin.to_owned()], "")
        };
        let response = preflight(origin, headers);
        assert_eq!(response[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
        assert_eq!(
            response[header::ACCESS_CONTROL_ALLOW_HEADERS]
                .to_str()
                .unwrap()
                .to_ascii_lowercase(),
            headers
        );
        for denied in [
            preflight("https://elsewhere.example", headers),
            preflight(origin, "x-upload-id, x-unknown"),
        ] {
            assert!(!denied.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
    }

    #[tokio::test]
    async fn gzip_and_raw_deflate_decode_the_complete_response() {
        for size in [16, 8192] {
            for (accept, expected) in [("deflate, gzip", "gzip"), ("deflate", "deflate")] {
                let plain = "x".repeat(size);
                let response = compress(plain.clone().into_response(), accept).await;
                assert_eq!(response.headers()[header::CONTENT_ENCODING], expected);
                assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
                let len = response.headers().get(header::CONTENT_LENGTH).cloned();
                let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
                if size == 16 {
                    assert_eq!(len.unwrap().to_str().unwrap(), bytes.len().to_string());
                }
                let mut decoder: std::pin::Pin<Box<dyn AsyncRead>> = match expected {
                    "gzip" => Box::pin(GzipDecoder::new(bytes.as_ref())),
                    _ => Box::pin(DeflateDecoder::new(bytes.as_ref())),
                };
                let mut decoded = String::new();
                decoder.read_to_string(&mut decoded).await.unwrap();
                assert_eq!(decoded, plain);
            }
        }
    }
}
