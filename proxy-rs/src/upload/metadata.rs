use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, SecondsFormat, Utc};

use super::{Fault, MIB};

pub(super) const INVALID_TYPE: &str = "Invalid file type. Only images and videos are allowed";
pub(super) const INVALID_CHECKSUM: &str =
    "Invalid checksum: expected SHA-1 as 40-char hex or base64";

pub(super) fn header<'a>(headers: &'a HeaderMap, key: &str) -> &'a str {
    headers
        .get(key)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .unwrap_or_default()
}

pub(super) fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn valid_checksum(value: &str) -> bool {
    (value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        || (value.len() == 28
            && value.ends_with('=')
            && value.as_bytes()[..27]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
}

pub(super) struct Range {
    pub index: u64,
    pub total: u64,
    pub length: u64,
}

impl Range {
    pub fn parse(headers: &HeaderMap, chunk_size: u64, max_size: u64) -> Result<Self, Fault> {
        fn bounds(value: &str) -> Option<(i64, i64, i64)> {
            let (range, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
            let (start, end) = range.split_once('-')?;
            Some((
                start.trim().parse().ok()?,
                end.trim().parse().ok()?,
                total.trim().parse().ok()?,
            ))
        }
        let (start, end, total) = bounds(header(headers, "content-range"))
            .ok_or_else(|| Fault::bad("Invalid Content-Range: expected bytes start-end/total"))?;
        if start < 0 || end < start || total <= end {
            return Err(Fault::bad("Invalid Content-Range bounds"));
        }
        let (start, end, total) = (start as u64, end as u64, total as u64);
        if total > max_size {
            return Err(Fault::too_large(max_size / MIB));
        }
        let length = end - start + 1;
        if length > chunk_size || start % chunk_size != 0 {
            return Err(Fault::bad("Chunk is not aligned to the chunk size"));
        }
        if length != chunk_size.min(total - start) {
            return Err(Fault::bad("Chunk length does not match the declared range"));
        }
        if headers.contains_key("content-length")
            && header(headers, "content-length").parse::<u64>() != Ok(length)
        {
            return Err(Fault::bad(
                "Content-Length does not match the Content-Range",
            ));
        }
        Ok(Self {
            index: start / chunk_size,
            total,
            length,
        })
    }
}

pub(super) struct Metadata {
    pub size: u64,
    pub name: String,
    pub mime: String,
    pub checksum: String,
    pub created: String,
    pub modified: String,
}

pub(super) fn filename(value: &str) -> Option<&str> {
    let name = value
        .trim()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?
        .trim();
    if matches!(name, "" | "." | "..")
        || name.len() > 255
        || name.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    Some(name)
}

fn timestamp(value: &str) -> String {
    let time = (value.len() <= 64)
        .then(|| DateTime::parse_from_rfc3339(value).ok())
        .flatten()
        .map(|t| t.to_utc())
        .unwrap_or_else(Utc::now);
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

impl Metadata {
    pub fn parse(headers: &HeaderMap, size: u64) -> Result<Self, Fault> {
        let invalid_name = || Fault::bad("Invalid or missing X-Upload-Filename");
        let decoded;
        let raw = if let Some(encoded) = headers.get("x-upload-filename-utf8") {
            decoded = percent_encoding::percent_decode(encoded.as_bytes())
                .decode_utf8()
                .map_err(|_| invalid_name())?;
            decoded.as_ref()
        } else {
            header(headers, "x-upload-filename")
        };
        let name = filename(raw).ok_or_else(invalid_name)?;
        let mime = header(headers, "x-upload-content-type")
            .parse::<mime_guess::Mime>()
            .ok()
            .filter(|m| matches!(m.type_().as_str(), "image" | "video"))
            .ok_or_else(|| Fault::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, INVALID_TYPE))?;
        let checksum = header(headers, "x-upload-checksum");
        if !checksum.is_empty() && !valid_checksum(checksum) {
            return Err(Fault::bad(INVALID_CHECKSUM));
        }
        Ok(Self {
            size,
            name: name.into(),
            mime: mime.essence_str().into(),
            checksum: checksum.into(),
            created: timestamp(header(headers, "x-upload-created-at")),
            modified: timestamp(header(headers, "x-upload-modified-at")),
        })
    }
}
