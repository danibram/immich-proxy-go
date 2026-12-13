use axum::{extract::Request, http::header, response::Response};

use crate::{
    App, error,
    immich::{Media, ThumbnailSize, model::SharedLink},
    server::response::passthrough,
    share::{Credentials, LinkOperation, valid_asset_id},
};

fn thumbnail_cache(app: &App, c: &Credentials, deadline: std::time::Instant) -> Option<String> {
    let protected = !c.upstream().password().is_empty();
    let ttl = super::privacy::PrivacyPolicy::cache_seconds(
        &app.config.options,
        protected,
        c.session_remaining(),
        deadline.saturating_duration_since(std::time::Instant::now()),
    );
    let scope = if protected { "private" } else { "public" };
    (ttl > 0).then(|| format!("{scope}, max-age={ttl}"))
}

pub async fn thumbnail(app: App, c: Credentials, req: Request, id: &str, ext: &str) -> Response {
    if !matches!(ext, "webp" | "jpg") {
        return error(404, "404 page not found");
    }
    if !valid_asset_id(id) {
        return error(400, "Invalid asset ID format");
    }
    let size = url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
        .find(|(k, _)| k == "size")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let Some(size) = ThumbnailSize::parse(&size) else {
        return error(400, "Invalid size parameter");
    };
    let fullsize = size == ThumbnailSize::Fullsize;
    let (credentials, deadline) = if fullsize {
        match app.authorize_link(&c, LinkOperation::Fullsize).await {
            Ok(access) => (access.credentials.into_upstream(), None),
            Err(response) => return response,
        }
    } else {
        match app.authorize_preview(&c).await {
            Ok((credentials, deadline)) => (credentials, Some(deadline)),
            Err(err) => return err.response(),
        }
    };
    match app
        .upstream
        .media(&credentials, id, Media::Thumbnail(size))
        .await
    {
        Ok(resp) => {
            let cache = deadline.and_then(|end| thumbnail_cache(&app, &c, end));
            passthrough(resp, cache)
        }
        Err(err) => err.response(),
    }
}

fn raw_asset(link: &SharedLink, policy: super::AccessPolicy) -> (&str, ThumbnailSize) {
    let assets = link.assets.as_deref().unwrap_or_default();
    if link.r#type == "INDIVIDUAL"
        && let [asset] = assets
        && asset.visible()
        && asset.r#type == "IMAGE"
    {
        let size = if policy.fullsize() {
            ThumbnailSize::Fullsize
        } else {
            ThumbnailSize::Preview
        };
        return (&asset.id, size);
    }
    let cover = link
        .album
        .as_ref()
        .and_then(|album| album.cover_id())
        .or_else(|| {
            assets
                .iter()
                .find(|asset| asset.visible())
                .map(|asset| asset.id.as_str())
        })
        .unwrap_or_default();
    (cover, ThumbnailSize::Thumbnail)
}

pub async fn raw(app: App, c: Credentials) -> Response {
    let access = match app.authorize_link(&c, LinkOperation::View).await {
        Ok(access) => access,
        Err(response) => return response,
    };
    let (id, size) = raw_asset(&access.link, access.policy);
    let creds = access.credentials.upstream();
    if !valid_asset_id(id) {
        error(404, "404 page not found")
    } else {
        match app.upstream.media(creds, id, Media::Thumbnail(size)).await {
            Ok(resp) => {
                let cache = if size == ThumbnailSize::Fullsize {
                    None
                } else {
                    let ttl = access
                        .link
                        .expiry
                        .remaining(app.media_limit(&c))
                        .unwrap_or_default();
                    thumbnail_cache(&app, &c, c.started + ttl)
                };
                passthrough(resp, cache)
            }
            Err(err) => err.response(),
        }
    }
}

pub async fn video(app: App, c: Credentials, req: Request, id: &str) -> Response {
    if !valid_asset_id(id) {
        return error(400, "Invalid asset ID format");
    }
    let credentials = if app.config.options.require_metadata_for_files {
        match app.authorize_link(&c, LinkOperation::Playback).await {
            Ok(access) => access.credentials.into_upstream(),
            Err(response) => return response,
        }
    } else {
        match app.authorize_preview(&c).await {
            Ok((credentials, _)) => credentials,
            Err(err) => return err.response(),
        }
    };
    let range = req.headers().get(header::RANGE).cloned();
    match app
        .upstream
        .media(&credentials, id, Media::Video { range })
        .await
    {
        Ok(resp) => passthrough(resp, None),
        Err(err) => err.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn raw_prefers_album_cover_and_honors_fullsize_permission() {
        let mut link: SharedLink = crate::immich::model::decode(
            json!({"type":"INDIVIDUAL","assets":[{"id":"a", "type":"IMAGE"}]}),
        )
        .unwrap();
        let options = crate::config::OptionsConfig {
            max_zoom_quality: "fullsize".into(),
            ..crate::config::Config::default().options
        };
        let raw = |link: &SharedLink| {
            let (id, size) = raw_asset(link, link.policy(&options));
            (id.to_owned(), size)
        };
        assert_eq!(raw(&link), ("a".into(), ThumbnailSize::Preview));
        link.allow_download = true;
        assert_eq!(raw(&link), ("a".into(), ThumbnailSize::Fullsize));
        link.r#type = "ALBUM".into();
        link.album = Some(
            crate::immich::model::decode(
                json!({"albumThumbnailAssetId":"cover","assets":[{"id":"other"}]}),
            )
            .unwrap(),
        );
        assert_eq!(raw(&link), ("cover".into(), ThumbnailSize::Thumbnail));
        link.album = Some(crate::immich::model::decode(json!({
            "albumThumbnailAssetId":"trash", "assets":[{"id":"trash", "isTrashed":true},{"id":"next"}]
        })).unwrap());
        assert_eq!(raw(&link), ("next".into(), ThumbnailSize::Thumbnail));
        let hidden = crate::immich::model::decode(json!({
            "type":"INDIVIDUAL", "assets":[{"id":"trash","type":"IMAGE","isTrashed":true}]
        }))
        .unwrap();
        assert_eq!(raw(&hidden).0, "");
    }
}
