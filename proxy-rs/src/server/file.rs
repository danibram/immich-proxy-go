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
    let number = |s: &str| s.parse::<u64>().map_err(|_| invalid);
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
            let suffix = number(end)?;
            if suffix == 0 || size == 0 {
                outside = true;
                continue;
            }
            size.saturating_sub(suffix)..size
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
                size.min(last.saturating_add(1))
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
    format!("bytes {}-{}/{}", range.start, range.end - 1, size)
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

fn precondition(headers: &HeaderMap, modified: Option<SystemTime>) -> Option<u16> {
    let if_match = header_text(headers, header::IF_MATCH);
    if !if_match.is_empty() {
        if if_match.trim() != "*" {
            return Some(412);
        }
    } else if date(headers, header::IF_UNMODIFIED_SINCE)
        .zip(modified)
        .is_some_and(|(t, modified)| modified > t)
    {
        return Some(412);
    }
    let if_none_match = header_text(headers, header::IF_NONE_MATCH);
    if !if_none_match.is_empty() {
        if if_none_match.trim() == "*" {
            return Some(304);
        }
    } else if date(headers, header::IF_MODIFIED_SINCE)
        .zip(modified)
        .is_some_and(|(t, modified)| modified <= t)
    {
        return Some(304);
    }
    None
}

pub(crate) fn serve(file: File, meta: &std::fs::Metadata, mime: &str, req: &Request) -> Response {
    let size = meta.len();
    let modified = meta.modified().ok().map(|time| {
        UNIX_EPOCH
            + Duration::from_secs(
                time.duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
    });
    let mut builder = Response::builder();
    if let Some(time) = modified {
        builder = builder.header(header::LAST_MODIFIED, httpdate::fmt_http_date(time));
    }
    if let Some(code) = precondition(req.headers(), modified) {
        return builder.status(code).body(Body::empty()).unwrap();
    }
    let mut ranges = Vec::new();
    let requested = header_text(req.headers(), header::RANGE);
    if !requested.is_empty()
        && (header_text(req.headers(), header::IF_RANGE).is_empty()
            || modified.is_some_and(|time| date(req.headers(), header::IF_RANGE) == Some(time)))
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
        mime.to_owned()
    } else {
        let boundary = format!("{:032x}", rand::random::<u128>());
        for (i, range) in ranges.into_iter().enumerate() {
            let prefix = if i == 0 { "" } else { "\r\n" };
            let header = format!(
                "{prefix}--{boundary}\r\nContent-Range: {}\r\nContent-Type: {mime}\r\n\r\n",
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
    } else if code == 200 {
        Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            file.take(size),
            64 * 1024,
        ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_have_a_nonempty_intersection_with_the_file() {
        assert!(parse_ranges("bytes=-0", 10).is_err());
        assert_eq!(parse_ranges("bytes=99-100,-2", 10).unwrap(), vec![8..10]);
        assert_eq!(
            parse_ranges("bytes=5-18446744073709551615", 10).unwrap(),
            vec![5..10]
        );
        assert!(parse_ranges("bytes=0-8,0-8", 10).unwrap().is_empty());
    }
}
