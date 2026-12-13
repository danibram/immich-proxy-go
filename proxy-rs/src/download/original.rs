use super::{
    disposition::{attachment, original_disposition},
    names::converted_filename,
};
use crate::{
    App, error,
    immich::{Media, ThumbnailSize},
    server::response::passthrough,
    share::{Credentials, LinkOperation, valid_asset_id},
};
use axum::{
    http::{HeaderValue, header},
    response::Response,
};

pub async fn original(app: App, c: Credentials, id: &str) -> Response {
    crate::immich::background(download_original(app, c, id)).await
}

async fn download_original(app: App, c: Credentials, id: &str) -> Response {
    if !valid_asset_id(id) {
        return error(400, "Invalid asset ID format");
    }
    let access = match app.authorize_link(&c, LinkOperation::Download).await {
        Ok(link) => link,
        Err(response) => return response,
    };
    let permit = match super::reserve_download(&app, &access) {
        Ok(permit) => permit,
        Err(response) => return response,
    };
    let creds = access.credentials.upstream();
    let quality = app.config.options.download_quality();
    let mut converted = None;
    if quality != "original" {
        match app.upstream.asset_info(creds, id).await {
            Ok(asset) if !asset.visible() => return crate::immich::ApiError::Asset.response(),
            Ok(asset) if asset.r#type == "IMAGE" => converted = Some(asset),
            Ok(_) => (),
            Err(err) => return err.response(),
        }
    }
    let media = match ThumbnailSize::parse(quality) {
        Some(size) if converted.is_some() => Media::Thumbnail(size),
        _ => Media::Original,
    };
    let response = app.upstream.media(creds, id, media).await;
    let mut response = match response {
        Ok(response) => response,
        Err(err) => return err.response(),
    };
    let disposition = if let Some(asset) = converted {
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let name = converted_filename(&asset.original_file_name, mime, "photo");
        Some(attachment(&name))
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
    super::hold_until_sent(passthrough(response, None), permit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_match_the_response_bytes() {
        assert_eq!(
            converted_filename("folder/summer.heic", "image/jpeg", "photo"),
            "summer.jpg"
        );
        assert_eq!(
            converted_filename("..", "image/webp", "photo"),
            "photo.webp"
        );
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
}
