use std::{collections::BTreeMap, fmt::Write};

use crate::immich::model::SharedLink;
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};

use crate::{
    App, error,
    immich::{ApiError, Operation},
    share::Credentials,
    share::read,
    valid_uuid,
};

const PRIVATE: &str = "no-store, no-cache, must-revalidate, private";

fn thumbnail_cache(app: &App, c: &Credentials) -> Option<String> {
    let opts = &app.config.options;
    if c.password.is_empty() {
        (opts.share_media_cache_ttl > 0)
            .then(|| format!("public, max-age={}", opts.share_media_cache_ttl))
    } else {
        (opts.protected_media_cache_ttl > 0)
            .then(|| format!("private, max-age={}", opts.protected_media_cache_ttl))
    }
}

fn passthrough(upstream: reqwest::Response, cache: Option<String>) -> Response {
    let status = upstream.status();
    match status {
        StatusCode::OK | StatusCode::PARTIAL_CONTENT => (),
        StatusCode::UNAUTHORIZED => return ApiError::Password.response(),
        _ => return error(404, "Asset not found"),
    }
    let mut response = Response::builder().status(status);
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_DISPOSITION,
        header::CONTENT_ENCODING,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::LAST_MODIFIED,
        header::ETAG,
    ] {
        for value in upstream.headers().get_all(&name) {
            response = response.header(&name, value);
        }
    }
    if let Some(cache) = cache.filter(|_| status == StatusCode::OK) {
        response = response.header(header::CACHE_CONTROL, cache);
    } else {
        response = response
            .header(header::CACHE_CONTROL, PRIVATE)
            .header(header::PRAGMA, "no-cache");
    }
    response
        .body(Body::from_stream(upstream.bytes_stream()))
        .expect("valid media headers")
}

async fn get_thumbnail(
    app: &App,
    c: &Credentials,
    id: &str,
    size: &str,
) -> Result<reqwest::Response, ApiError> {
    let query = [("size", size)];
    app.upstream
        .request(
            Operation::GetMedia,
            &format!("/api/assets/{id}/thumbnail"),
            c,
            if size.is_empty() { &[] } else { &query },
            HeaderMap::new(),
            None,
        )
        .await
}

pub async fn thumbnail(app: App, c: Credentials, req: Request, id: &str, ext: &str) -> Response {
    if !matches!(ext, "webp" | "jpg") {
        return error(404, "404 page not found");
    }
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let size = url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
        .find(|(k, _)| k == "size")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    if !matches!(size.as_str(), "" | "thumbnail" | "preview" | "fullsize") {
        return error(400, "Invalid size parameter");
    }
    let (credentials, dropped, cache) = if size == "fullsize" {
        if app.config.options.max_zoom_quality != "fullsize" {
            return error(403, "Full-size viewing is disabled");
        }
        let (link, creds, dropped) = match app.upstream.load(&c).await {
            Ok(link) => link,
            Err(err) => return err.response(),
        };
        if link.expired() {
            return error(410, "Shared link has expired");
        }
        if !link.allow_download {
            return read::stale_cookie(
                error(403, "Full-size viewing is disabled for this share"),
                &c,
                dropped,
            );
        }
        (creds, dropped, None)
    } else {
        let (creds, dropped) = match app.upstream.authorize(&c).await {
            Ok(access) => access,
            Err(err) => return err.response(),
        };
        let cache = thumbnail_cache(&app, &c);
        (creds, dropped, cache)
    };
    let response = match get_thumbnail(&app, &credentials, id, &size).await {
        Ok(resp) => passthrough(resp, cache),
        Err(_) => error(500, "Failed to get thumbnail"),
    };
    read::stale_cookie(response, &credentials, dropped)
}

fn raw_asset(link: &SharedLink, fullsize: bool) -> (&str, &str) {
    let assets = link.assets.as_deref().unwrap_or_default();
    if link.r#type == "INDIVIDUAL"
        && let [asset] = assets
        && asset.r#type == "IMAGE"
    {
        let size = if fullsize && link.allow_download {
            "fullsize"
        } else {
            "preview"
        };
        return (&asset.id, size);
    }
    let cover = link
        .album
        .as_ref()
        .and_then(|album| {
            if !album.album_thumbnail_asset_id.is_empty() {
                return Some(album.album_thumbnail_asset_id.as_str());
            }
            let first = album.assets.as_ref()?.first()?;
            (!first.id.is_empty()).then_some(first.id.as_str())
        })
        .or_else(|| assets.first().map(|asset| asset.id.as_str()))
        .unwrap_or_default();
    (cover, "thumbnail")
}

pub async fn raw(app: App, c: Credentials, _req: Request) -> Response {
    let (link, creds, dropped) = match app.upstream.load(&c).await {
        Ok(link) => link,
        Err(err) => return err.response(),
    };
    if link.expired() {
        return error(410, "Shared link has expired");
    }
    let (id, size) = raw_asset(&link, app.config.options.max_zoom_quality == "fullsize");
    let response = if !valid_uuid(id) {
        error(404, "404 page not found")
    } else {
        match get_thumbnail(&app, &creds, id, size).await {
            Ok(resp) => {
                let cache = if size == "fullsize" {
                    None
                } else {
                    thumbnail_cache(&app, &c)
                };
                passthrough(resp, cache)
            }
            Err(_) => error(500, "Failed to get image"),
        }
    };
    read::stale_cookie(response, &c, dropped)
}

pub async fn video(app: App, c: Credentials, req: Request, id: &str) -> Response {
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let (credentials, dropped) = match app.upstream.authorize(&c).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    let mut headers = HeaderMap::new();
    if let Some(range) = req.headers().get(header::RANGE) {
        headers.insert(header::RANGE, range.clone());
    }
    let response = match app
        .upstream
        .request(
            Operation::GetMedia,
            &format!("/api/assets/{id}/video/playback"),
            &credentials,
            &[],
            headers,
            None,
        )
        .await
    {
        Ok(resp) => passthrough(resp, None),
        Err(_) => error(500, "Failed to get video"),
    };
    read::stale_cookie(response, &c, dropped)
}

fn converted_filename(original: &str, content_type: &str) -> String {
    let leaf = original
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let stem = leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem);
    let name = stem.replace(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c), "_");
    let stem = name.trim_matches([' ', '.']);
    let mut end = stem.len().min(100);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let base = if end == 0 { "photo" } else { &stem[..end] };
    let ext = match content_type.split(';').next().unwrap_or_default().trim() {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        _ => "jpg",
    };
    format!("{base}.{ext}")
}

fn token_byte(b: u8) -> bool {
    b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&b)
}

fn append_parameter(disposition: &mut String, key: &str, value: &str) {
    let _ = write!(disposition, "; {key}");
    if !value
        .bytes()
        .all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
    {
        disposition.push_str("*=utf-8''");
        for b in value.bytes() {
            if token_byte(b) && !b"*'%".contains(&b) {
                disposition.push(char::from(b));
            } else {
                let _ = write!(disposition, "%{b:02X}");
            }
        }
    } else if !value.is_empty() && value.bytes().all(token_byte) {
        disposition.push('=');
        disposition.push_str(value);
    } else {
        disposition.push_str("=\"");
        disposition.push_str(&value.replace('\\', "\\\\").replace('"', "\\\""));
        disposition.push('"');
    }
}

fn parse_parameters(value: &str) -> Option<BTreeMap<String, String>> {
    let (kind, mut rest) = value.split_once(';').unwrap_or((value, ""));
    if kind.trim().is_empty() || !kind.trim().bytes().all(token_byte) {
        return None;
    }
    let mut params = BTreeMap::new();
    while !rest.trim().is_empty() {
        let (key, tail) = rest.trim_start().split_once('=')?;
        let key = key.trim_end().to_ascii_lowercase();
        if key.is_empty() || !key.bytes().all(token_byte) {
            return None;
        }
        let tail = tail.trim_start();
        let val;
        if let Some(quoted) = tail.strip_prefix('"') {
            let mut s = String::new();
            let mut chars = quoted.chars();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' if chars
                        .clone()
                        .next()
                        .is_some_and(|c| c.is_ascii_graphic() && !token_byte(c as u8)) =>
                    {
                        s.push(chars.next()?)
                    }
                    '\r' | '\n' => return None,
                    c => s.push(c),
                }
            }
            val = s;
            rest = chars.as_str().trim_start();
        } else {
            let end = tail
                .bytes()
                .position(|b| !token_byte(b))
                .unwrap_or(tail.len());
            if end == 0 {
                return None;
            }
            val = tail[..end].to_owned();
            rest = tail[end..].trim_start();
        }
        if params.get(&key).is_some_and(|old| old != &val) {
            return None;
        }
        params.insert(key, val);
        if !rest.is_empty() {
            rest = rest.strip_prefix(';')?;
        }
    }
    Some(params)
}

fn decode_part(value: &str, first: bool) -> Option<Vec<u8>> {
    let encoded = if first {
        let (charset, rest) = value.split_once('\'')?;
        if !charset.eq_ignore_ascii_case("us-ascii") && !charset.eq_ignore_ascii_case("utf-8") {
            return None;
        }
        rest.split_once('\'')?.1
    } else {
        value
    };
    let bytes = encoded.as_bytes();
    for (i, _) in encoded.match_indices('%') {
        if !bytes.get(i + 1..i + 3)?.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
    }
    Some(percent_encoding::percent_decode_str(encoded).collect())
}

fn extended_value(parts: &BTreeMap<&str, &str>) -> Option<String> {
    if let Some(value) = parts.get("") {
        return String::from_utf8(decode_part(value, true)?).ok();
    }
    let mut bytes = Vec::new();
    for i in 0.. {
        if let Some(value) = parts.get(i.to_string().as_str()) {
            bytes.extend_from_slice(value.as_bytes());
        } else if let Some(value) = parts.get(format!("{i}*").as_str()) {
            bytes.extend(decode_part(value, i == 0).unwrap_or_default());
        } else {
            return (i != 0).then(|| String::from_utf8(bytes).ok()).flatten();
        }
    }
    None
}

fn original_disposition(header: &str) -> String {
    let mut result = String::from("attachment");
    let Some(raw) = parse_parameters(header) else {
        return result;
    };
    let mut parameters = BTreeMap::new();
    let mut extended: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for (key, value) in &raw {
        if let Some((name, suffix)) = key.split_once('*') {
            extended.entry(name).or_default().insert(suffix, value);
        } else {
            parameters.insert(key.as_str(), value.clone());
        }
    }
    for (name, parts) in extended {
        if let Some(value) = extended_value(&parts) {
            parameters.insert(name, value);
        }
    }
    for (key, value) in parameters {
        append_parameter(&mut result, key, &value);
    }
    result
}

pub async fn original(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let (_, creds) = match super::Transfer::Download.authorize(&app, &c).await {
        Ok(link) => link,
        Err(response) => return response,
    };
    let quality = app.config.options.download_quality();
    let mut converted = None;
    if quality != "original" {
        match app.upstream.asset_info(&creds, id).await {
            Ok(asset) if asset.r#type == "IMAGE" => converted = Some(asset),
            Ok(_) => (),
            Err(err) => return err.response(),
        }
    }
    let response = if converted.is_some() {
        get_thumbnail(&app, &creds, id, quality).await
    } else {
        app.upstream
            .request(
                Operation::GetMedia,
                &format!("/api/assets/{id}/original"),
                &creds,
                &[],
                HeaderMap::new(),
                None,
            )
            .await
    };
    let Ok(mut response) = response else {
        return error(500, "Failed to get original file");
    };
    let disposition = if let Some(asset) = converted {
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let name = converted_filename(&asset.original_file_name, mime);
        let mut attachment = String::from("attachment");
        append_parameter(&mut attachment, "filename", &name);
        Some(attachment)
    } else if quality == "original" {
        let value = response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
            .unwrap_or_default();
        Some(original_disposition(value))
    } else {
        None
    };
    if let Some(value) = disposition {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static("attachment")),
        );
    }
    passthrough(response, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn download_names_match_the_response_bytes() {
        assert_eq!(
            converted_filename("folder/summer.heic", "image/jpeg"),
            "summer.jpg"
        );
        assert_eq!(converted_filename("..", "image/webp"), "photo.webp");
        for (header, expected) in [
            (
                "inline; filename=\"photo.jpg\"",
                "attachment; filename=photo.jpg",
            ),
            (
                "inline; filename*=UTF-8''photo.png",
                "attachment; filename=photo.png",
            ),
            (
                "inline; filename=\"two; photos.jpg\"",
                "attachment; filename=\"two; photos.jpg\"",
            ),
            (
                "inline; filename*=UTF-8''ma%C3%B1ana.jpg",
                "attachment; filename*=utf-8''ma%C3%B1ana.jpg",
            ),
            (
                "inline; filename*0*=utf-8''caf%C3; filename*1*=%A9; filename*2=.jpg",
                "attachment; filename*=utf-8''caf%C3%A9.jpg",
            ),
            (
                "inline; filename=photo; filename*=utf-8''%XY",
                "attachment; filename=photo",
            ),
            (";;;", "attachment"),
        ] {
            assert_eq!(original_disposition(header), expected);
        }
    }

    #[test]
    fn raw_prefers_album_cover_and_honors_fullsize_permission() {
        let mut link: SharedLink = crate::immich::model::decode(
            json!({"type":"INDIVIDUAL","assets":[{"id":"a", "type":"IMAGE"}]}),
        )
        .unwrap();
        assert_eq!(raw_asset(&link, true), ("a", "preview"));
        link.allow_download = true;
        assert_eq!(raw_asset(&link, true), ("a", "fullsize"));
        link.r#type = "ALBUM".into();
        link.album = Some(
            crate::immich::model::decode(
                json!({"albumThumbnailAssetId":"cover","assets":[{"id":"other"}]}),
            )
            .unwrap(),
        );
        assert_eq!(raw_asset(&link, true), ("cover", "thumbnail"));
    }
}
