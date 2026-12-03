use crate::error;
use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, Method, header},
    response::Response,
};
use futures_util::stream;
use std::{
    io::{self, SeekFrom},
    ops::Range,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
};

enum Part {
    Header(Bytes),
    Data(Range<u64>),
}

fn parse_ranges(value: &str, size: u64) -> Result<Vec<Range<u64>>, &'static str> {
    let invalid = "invalid range";
    let mut ranges = Vec::new();
    let mut outside = false;
    let number = |s: &str| {
        s.parse::<i64>()
            .ok()
            .and_then(|i| u64::try_from(i).ok())
            .ok_or(invalid)
    };
    for range in value
        .strip_prefix("bytes=")
        .ok_or(invalid)?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (start, end) = range.split_once('-').ok_or(invalid)?;
        let (start, end) = (start.trim(), end.trim());
        let range = if start.is_empty() {
            size.saturating_sub(number(end)?)..size
        } else {
            let start = number(start)?;
            if start >= size {
                outside = true;
                continue;
            }
            let end = if end.is_empty() {
                size
            } else {
                let last = number(end)?;
                if last < start {
                    return Err(invalid);
                }
                size.min(last + 1)
            };
            start..end
        };
        ranges.push(range);
    }
    if outside && ranges.is_empty() && size > 0 {
        return Err("invalid range: failed to overlap");
    }
    if ranges
        .iter()
        .map(|r| (r.end - r.start) as u128)
        .sum::<u128>()
        > size as u128
    {
        ranges.clear();
    }
    Ok(ranges)
}

fn content_range(range: &Range<u64>, size: u64) -> String {
    format!(
        "bytes {}-{}/{}",
        range.start,
        i128::from(range.end) - 1,
        size
    )
}

fn ranged_body(file: File, parts: Vec<Part>) -> Body {
    let state = (file, parts.into_iter(), 0_u64);
    Body::from_stream(stream::try_unfold(
        state,
        |(mut file, mut parts, mut remaining)| async move {
            while remaining == 0 {
                match parts.next() {
                    None => return Ok::<_, io::Error>(None),
                    Some(Part::Header(bytes)) => return Ok(Some((bytes, (file, parts, 0)))),
                    Some(Part::Data(range)) => {
                        file.seek(SeekFrom::Start(range.start)).await?;
                        remaining = range.end - range.start;
                    }
                }
            }
            let mut bytes = vec![0; remaining.min(64 * 1024) as usize];
            let count = file.read(&mut bytes).await?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            bytes.truncate(count);
            Ok(Some((
                Bytes::from(bytes),
                (file, parts, remaining - count as u64),
            )))
        },
    ))
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

fn date(headers: &HeaderMap, name: header::HeaderName) -> Option<SystemTime> {
    httpdate::parse_http_date(header_text(headers, name)).ok()
}

fn precondition(headers: &HeaderMap, modified: SystemTime) -> Option<u16> {
    let if_match = header_text(headers, header::IF_MATCH);
    if !if_match.is_empty() {
        if if_match.trim() != "*" {
            return Some(412);
        }
    } else if date(headers, header::IF_UNMODIFIED_SINCE).is_some_and(|t| modified > t) {
        return Some(412);
    }
    let if_none_match = header_text(headers, header::IF_NONE_MATCH);
    if !if_none_match.is_empty() {
        if if_none_match.trim() == "*" {
            return Some(304);
        }
    } else if date(headers, header::IF_MODIFIED_SINCE).is_some_and(|t| modified <= t) {
        return Some(304);
    }
    None
}

pub(super) async fn zip(path: &Path, filename: &str, req: Request) -> Response {
    let file = match File::open(path).await {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return error(404, "404 page not found");
        }
        Err(_) => return error(500, "500 Internal Server Error"),
    };
    let Ok(meta) = file.metadata().await else {
        return error(500, "500 Internal Server Error");
    };
    let size = meta.len();
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    let modified = UNIX_EPOCH
        + Duration::from_secs(
            modified
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        );
    let filename = super::names::sanitize(filename);
    let mut builder = Response::builder()
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::LAST_MODIFIED, httpdate::fmt_http_date(modified));
    if let Some(code) = precondition(req.headers(), modified) {
        if code != 304 {
            builder = builder.header(header::CONTENT_TYPE, "application/zip");
        }
        return builder.status(code).body(Body::empty()).unwrap();
    }
    let mut ranges = Vec::new();
    let requested = header_text(req.headers(), header::RANGE);
    if !requested.is_empty()
        && (header_text(req.headers(), header::IF_RANGE).is_empty()
            || date(req.headers(), header::IF_RANGE) == Some(modified))
    {
        ranges = match parse_ranges(requested, size) {
            Ok(ranges) => ranges,
            Err(msg) => {
                let mut response = error(416, msg);
                if msg == "invalid range: failed to overlap" {
                    response.headers_mut().insert(
                        header::CONTENT_RANGE,
                        format!("bytes */{size}").parse().unwrap(),
                    );
                }
                response.headers_mut().insert(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\"")
                        .parse()
                        .unwrap(),
                );
                return response;
            }
        };
    }
    let code = if ranges.is_empty() { 200 } else { 206 };
    let mut parts = Vec::new();
    let mime = if ranges.len() < 2 {
        if let Some(range) = ranges.first() {
            builder = builder.header(header::CONTENT_RANGE, content_range(range, size));
        }
        parts.push(Part::Data(ranges.pop().unwrap_or(0..size)));
        "application/zip".to_owned()
    } else {
        let boundary = format!("{:032x}", rand::random::<u128>());
        for (i, range) in ranges.into_iter().enumerate() {
            let prefix = if i == 0 { "" } else { "\r\n" };
            let header = format!(
                "{prefix}--{boundary}\r\nContent-Range: {}\r\nContent-Type: application/zip\r\n\r\n",
                content_range(&range, size)
            );
            parts.push(Part::Header(header.into()));
            parts.push(Part::Data(range));
        }
        parts.push(Part::Header(format!("\r\n--{boundary}--\r\n").into()));
        format!("multipart/byteranges; boundary={boundary}")
    };
    let length: u64 = parts
        .iter()
        .map(|p| match p {
            Part::Header(bytes) => bytes.len() as u64,
            Part::Data(range) => range.end - range.start,
        })
        .sum();
    let body = if req.method() == Method::HEAD {
        Body::empty()
    } else {
        ranged_body(file, parts)
    };
    builder
        .status(code)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .unwrap()
}
