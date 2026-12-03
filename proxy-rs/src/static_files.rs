use std::{
    io::{self, SeekFrom},
    path::Path,
    time::{Duration, SystemTime},
};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncSeekExt},
};
use tokio_util::io::ReaderStream;

use crate::{App, config::Config, error};

const NO_STORE: &str = "no-store, no-cache, must-revalidate, max-age=0";

fn disable_cache(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

fn inject(page: &mut String, snippet: &str) {
    let pos = page.find("</head>").unwrap_or_default();
    page.insert_str(pos, snippet);
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

fn render(mut page: String, cfg: &Config, chunked: bool, head: &str) -> String {
    let posthog = &cfg.analytics.posthog;
    let s = &cfg.security;
    let tags = |settings: &[(&str, String)]| {
        settings
            .iter()
            .map(|(key, value)| format!("<meta name=\"ipp-{key}\" content=\"{value}\">\n"))
            .collect::<String>()
    };
    inject(
        &mut page,
        &tags(&[
            ("posthog-enabled", posthog.active().to_string()),
            ("posthog-api-key", escape(&posthog.api_key)),
            ("posthog-host", escape(&posthog.host)),
            (
                "posthog-disable-session-recording",
                posthog.disable_session_recording.to_string(),
            ),
            ("posthog-autocapture", posthog.autocapture.to_string()),
        ]),
    );
    inject(
        &mut page,
        &tags(&[
            ("upload-chunk-size", s.upload_chunk_bytes().to_string()),
            (
                "upload-chunked-max",
                if chunked {
                    s.max_chunked_upload_bytes()
                } else {
                    0
                }
                .to_string(),
            ),
            ("upload-single-max", s.max_upload_bytes().to_string()),
        ]),
    );
    inject(&mut page, head);
    page
}

pub async fn index(app: &App, head: &str) -> Response {
    if app.web_dir.as_os_str().is_empty() {
        return error(404, "Static files not configured");
    }
    let Ok(page) = fs::read_to_string(app.web_dir.join("index.html")).await else {
        return error(404, "File not found");
    };
    let page = render(page, &app.config, app.uploads.available(), head);
    let len = page.len();
    let mut res = ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response();
    res.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    disable_cache(res.headers_mut());
    res
}

pub async fn asset(app: &App, req: Request) -> Response {
    let Ok(root) = fs::canonicalize(&app.web_dir).await else {
        return error(404, "Static files not configured");
    };
    let path = percent_encoding::percent_decode_str(req.uri().path()).decode_utf8_lossy();
    let relative = Path::new(path.trim_start_matches('/'));
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return error(404, "404 page not found");
    }
    let Ok(file_path) = fs::canonicalize(root.join(relative)).await else {
        return index(app, "").await;
    };
    if !file_path.starts_with(&root) {
        return error(404, "404 page not found");
    }
    let Ok(file) = File::open(&file_path).await else {
        return error(404, "File not found");
    };
    let Ok(info) = file.metadata().await else {
        return error(500, "Failed to get file info");
    };
    if !info.is_file() || path.ends_with('/') {
        return index(app, "").await;
    }
    if path.ends_with("/index.html") {
        let location = match req.uri().query() {
            Some(q) => format!("./?{q}"),
            None => "./".to_owned(),
        };
        return (
            StatusCode::MOVED_PERMANENTLY,
            [(header::LOCATION, location)],
        )
            .into_response();
    }
    let mut res = file_response(
        file,
        &file_path,
        info.len(),
        info.modified().ok(),
        req.headers(),
    )
    .await;
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let ttl = app.config.options.cache_ttl;
        if ttl <= 0 {
            disable_cache(res.headers_mut());
        } else {
            let suffix = if path.starts_with("/assets/") {
                ", immutable"
            } else {
                ""
            };
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                format!("public, max-age={ttl}{suffix}").parse().unwrap(),
            );
        }
    }
    res
}

fn icon_mime() -> Option<&'static str> {
    static TYPE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TYPE.get_or_init(|| {
        for path in ["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"] {
            if let Ok(globs) = std::fs::read_to_string(path) {
                return globs
                    .lines()
                    .filter(|l| !l.starts_with('#'))
                    .find_map(|line| {
                        let mut fields = line.split(':').skip(1);
                        let mime = fields.next()?;
                        (fields.next()? == "*.ico").then(|| mime.to_owned())
                    });
            }
        }
        let mut found = None;
        for path in [
            "/etc/mime.types",
            "/etc/apache2/mime.types",
            "/etc/apache/mime.types",
            "/etc/httpd/conf/mime.types",
        ] {
            if let Ok(types) = std::fs::read_to_string(path) {
                for line in types.lines() {
                    let mut fields = line
                        .split('#')
                        .next()
                        .unwrap_or_default()
                        .split_whitespace();
                    if let Some(mime) = fields.next()
                        && fields.any(|ext| ext.eq_ignore_ascii_case("ico"))
                    {
                        found = Some(mime.to_owned());
                    }
                }
            }
        }
        found
    })
    .as_deref()
}

fn sniff(data: &[u8]) -> &'static str {
    for (signature, mime) in [
        (b"\x00\x00\x01\x00".as_slice(), "image/x-icon"),
        (b"\x00\x00\x02\x00", "image/x-icon"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"BM", "image/bmp"),
        (b"%PDF-", "application/pdf"),
        (b"wOFF", "font/woff"),
        (b"wOF2", "font/woff2"),
    ] {
        if data.starts_with(signature) {
            return mime;
        }
    }
    if data.starts_with(b"RIFF") && data.get(8..14) == Some(b"WEBPVP") {
        return "image/webp";
    }
    let text = data.trim_ascii_start();
    if text.starts_with(b"<?xml") {
        return "text/xml; charset=utf-8";
    }
    if [
        "<!DOCTYPE HTML",
        "<HTML",
        "<HEAD",
        "<BODY",
        "<DIV",
        "<SCRIPT",
        "<P",
    ]
    .iter()
    .any(|tag| {
        text.get(..tag.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(tag.as_bytes()))
            && matches!(text.get(tag.len()), Some(b' ' | b'>'))
    }) {
        return "text/html; charset=utf-8";
    }
    if text
        .iter()
        .any(|b| matches!(b,0..=8 | 11 | 14..=26 | 28..=31))
    {
        "application/octet-stream"
    } else {
        "text/plain; charset=utf-8"
    }
}

async fn content_type(path: &Path, file: &mut File) -> io::Result<String> {
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("js" | "mjs") => Some("text/javascript"),
        Some("ico") => icon_mime(),
        Some("woff") => Some("font/woff"),
        _ => mime_guess::from_path(path).first_raw(),
    };
    Ok(match mime {
        Some(mime) if mime.starts_with("text/") => format!("{mime}; charset=utf-8"),
        Some(mime) => mime.to_owned(),
        None => {
            let mut sample = [0; 512];
            let len = file.read(&mut sample).await?;
            file.rewind().await?;
            sniff(&sample[..len]).to_owned()
        }
    })
}

#[derive(Clone, Copy)]
struct ByteRange {
    start: u64,
    len: u64,
}

fn ranges(value: &str, size: u64) -> Result<Vec<ByteRange>, &'static str> {
    let invalid = "invalid range";
    let parts = value
        .strip_prefix("bytes=")
        .ok_or(invalid)?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut result = Vec::new();
    let mut outside = false;
    for part in parts {
        let (left, right) = part.split_once('-').ok_or(invalid)?;
        let range = if left.is_empty() {
            let len = right.trim().parse::<u64>().map_err(|_| invalid)?.min(size);
            ByteRange {
                start: size - len,
                len,
            }
        } else {
            let start = left.trim().parse::<u64>().map_err(|_| invalid)?;
            if start >= size {
                outside = true;
                continue;
            }
            let end = if right.trim().is_empty() {
                size - 1
            } else {
                right
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| invalid)?
                    .min(size - 1)
            };
            ByteRange {
                start,
                len: end.checked_sub(start).ok_or(invalid)? + 1,
            }
        };
        result.push(range);
    }
    if result.is_empty() && outside && size > 0 {
        return Err("invalid range: failed to overlap");
    }
    if result.iter().map(|r| r.len as u128).sum::<u128>() > size as u128 {
        result.clear();
    }
    Ok(result)
}

fn range_header(r: ByteRange, size: u64) -> String {
    format!(
        "bytes {}-{}/{size}",
        r.start,
        i128::from(r.start) + i128::from(r.len) - 1
    )
}

async fn file_response(
    mut file: File,
    path: &Path,
    size: u64,
    modified: Option<SystemTime>,
    headers: &HeaderMap,
) -> Response {
    let modified = modified.map(|t| {
        SystemTime::UNIX_EPOCH
            + Duration::from_secs(
                t.duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
    });
    let mut res = Response::new(Body::empty());
    let date = |key| {
        headers
            .get(key)
            .and_then(|v: &HeaderValue| v.to_str().ok())
            .and_then(|s| httpdate::parse_http_date(s).ok())
    };
    if let Some(t) = modified {
        res.headers_mut().insert(
            header::LAST_MODIFIED,
            httpdate::fmt_http_date(t).parse().unwrap(),
        );
    }
    if headers.get(header::IF_MATCH).is_some_and(|v| v != "*")
        || (!headers.contains_key(header::IF_MATCH)
            && date(header::IF_UNMODIFIED_SINCE)
                .zip(modified)
                .is_some_and(|(since, t)| t > since))
    {
        *res.status_mut() = StatusCode::PRECONDITION_FAILED;
        return res;
    }
    if headers.get(header::IF_NONE_MATCH).is_some_and(|v| v == "*")
        || (!headers.contains_key(header::IF_NONE_MATCH)
            && date(header::IF_MODIFIED_SINCE)
                .zip(modified)
                .is_some_and(|(since, t)| t <= since))
    {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }
    let Ok(mime) = content_type(path, &mut file).await else {
        return error(500, "Failed to read file");
    };
    let mut content_type = mime.clone();
    let mut len = size;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|_| {
            !headers.contains_key(header::IF_RANGE)
                || date(header::IF_RANGE)
                    .zip(modified)
                    .is_some_and(|(since, t)| t == since)
        });
    let selected = match range.map(|value| ranges(value, size)).transpose() {
        Ok(r) => r.unwrap_or_default(),
        Err(e) => {
            let mut res = error(416, e);
            if e.ends_with("failed to overlap") {
                res.headers_mut().insert(
                    header::CONTENT_RANGE,
                    format!("bytes */{size}").parse().unwrap(),
                );
            }
            return res;
        }
    };
    let body = match selected.as_slice() {
        [] => Body::from_stream(ReaderStream::new(file)),
        [r] => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            res.headers_mut().insert(
                header::CONTENT_RANGE,
                range_header(*r, size).parse().unwrap(),
            );
            if file.seek(SeekFrom::Start(r.start)).await.is_err() {
                return error(500, "Failed to seek file");
            }
            len = r.len;
            Body::from_stream(ReaderStream::new(file.take(len)))
        }
        parts => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            let boundary = uuid::Uuid::new_v4().simple().to_string();
            content_type = format!("multipart/byteranges; boundary={boundary}");
            let mut chunks = Vec::new();
            len = 0;
            for r in parts {
                let prefix = format!(
                    "--{boundary}\r\nContent-Range: {}\r\nContent-Type: {mime}\r\n\r\n",
                    range_header(*r, size)
                );
                len += prefix.len() as u64 + r.len + 2;
                chunks.push((prefix, *r));
            }
            let end = format!("--{boundary}--\r\n");
            len += end.len() as u64;
            Body::from_stream(multipart(file, chunks, end))
        }
    };
    *res.body_mut() = body;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    res.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    res.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    res
}

fn multipart(
    file: File,
    chunks: Vec<(String, ByteRange)>,
    end: String,
) -> BoxStream<'static, io::Result<Bytes>> {
    let ranges = stream::try_unfold(
        (file, chunks.into_iter()),
        |(mut file, mut parts)| async move {
            let Some((prefix, range)) = parts.next() else {
                return Ok::<_, io::Error>(None);
            };
            file.seek(SeekFrom::Start(range.start)).await?;
            let reader = ReaderStream::new(file.try_clone().await?.take(range.len));
            let part = stream::iter([Ok(Bytes::from(prefix))])
                .chain(reader)
                .chain(stream::iter([Ok(Bytes::from_static(b"\r\n"))]));
            Ok(Some((part, (file, parts))))
        },
    );
    use futures_util::TryStreamExt;
    ranges
        .try_flatten()
        .chain(stream::iter([Ok(Bytes::from(end))]))
        .boxed()
}
