use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use crate::{
    App, Credentials, error, model,
    upstream::{ApiError, Operation},
    valid_uuid,
};

pub(crate) async fn asset_info(
    app: &App,
    c: &Credentials,
    id: &str,
) -> Result<model::Asset, ApiError> {
    let resp = app
        .upstream
        .request(
            Operation::GetApi,
            &format!("/api/assets/{id}"),
            c,
            &[],
            HeaderMap::new(),
            None,
        )
        .await?;
    match resp.status() {
        StatusCode::OK => model::decode(resp.json().await.map_err(|_| ApiError::Internal)?),
        StatusCode::UNAUTHORIZED => Err(ApiError::Password),
        StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            Err(ApiError::Asset)
        }
        _ => Err(ApiError::Internal),
    }
}

pub use crate::timeline::album;

fn apply_options(link: &mut model::SharedLink, app: &App) {
    let opts = &app.config.options;
    link.zoom_quality = if link.allow_download && opts.max_zoom_quality == "fullsize" {
        "fullsize"
    } else {
        "preview"
    }
    .into();
    link.show_metadata &= opts.show_metadata;
    link.allow_download &= opts.allow_download;
    link.download_quality = download_quality(app).into();
}

pub(crate) fn download_quality(app: &App) -> &str {
    match app.config.options.max_download_quality.as_str() {
        "preview" => "preview",
        "fullsize" => "fullsize",
        _ => "original",
    }
}

pub(crate) fn stale_cookie(
    mut response: Response,
    credentials: &Credentials,
    dropped: bool,
) -> Response {
    if dropped {
        let clear = format!(
            "immich-share-password=; Path={}; Max-Age=0; HttpOnly; SameSite=Strict",
            credentials.cookie_path()
        );
        if let Ok(value) = HeaderValue::from_str(&clear) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

pub async fn shared(app: App, c: Credentials, req: Request) -> Response {
    if req.uri().query() == Some("accessOnly=1") {
        return match app.upstream.check_access(&c).await {
            Ok((access, _, dropped)) => stale_cookie(crate::json(200, &access), &c, dropped),
            Err(error) => error.response(),
        };
    }
    let (mut link, creds, dropped) = match app.upstream.load(&c).await {
        Ok(link) => link,
        Err(err) => return err.response(),
    };
    if link.expired() {
        return stale_cookie(error(410, "Shared link has expired"), &c, dropped);
    }
    app.upstream.remember_link(&creds, &link);
    if link.r#type == "ALBUM"
        && let Some(id) = link
            .album
            .as_ref()
            .map(|a| a.id.as_str())
            .filter(|id| !id.is_empty())
        && let Ok(details) = album(&app, &creds, id).await
    {
        link.album = Some(details);
    }
    apply_options(&mut link, &app);
    link.redact();
    stale_cookie(crate::json(200, &link), &c, dropped)
}

pub async fn asset(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let (link, creds, dropped) = match app.upstream.load(&c).await {
        Ok(link) => link,
        Err(err) => return err.response(),
    };
    let response = if link.expired() {
        error(410, "Shared link has expired")
    } else {
        match asset_info(&app, &creds, id).await {
            Ok(mut asset) => {
                asset.redact(app.config.options.show_metadata && link.show_metadata);
                crate::json(200, &asset)
            }
            Err(err) => err.response(),
        }
    };
    stale_cookie(response, &c, dropped)
}

fn parse_password(bytes: &[u8]) -> Option<String> {
    let body = serde_json::Deserializer::from_slice(bytes)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    if body.is_null() {
        return Some(String::new());
    }
    let fields = body.as_object()?;
    match fields
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("password"))
        .map(|(_, v)| v)
    {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => Some(String::new()),
        _ => None,
    }
}

pub async fn password(app: App, mut c: Credentials, req: Request) -> Response {
    let secure = app.config.security.force_secure_cookies
        || app.config.proxy.public_url.starts_with("https://")
        || req.uri().scheme_str() == Some("https")
        || (app.config.security.trust_proxy_headers
            && req
                .headers()
                .get("x-forwarded-proto")
                .is_some_and(|p| p.as_bytes().eq_ignore_ascii_case(b"https")));
    let Ok(bytes) = to_bytes(req.into_body(), usize::MAX).await else {
        return error(400, "Invalid request body");
    };
    let Some(password) = parse_password(&bytes) else {
        return error(400, "Invalid request body");
    };
    if password.len() > 256 {
        return error(400, "Password too long");
    }
    c.password = password;
    match app.upstream.load(&c).await {
        Ok(_) => {
            let signed = crate::sign(&app.secret, &c.password);
            let secure_attr = if secure { "; Secure" } else { "" };
            let cookie = format!(
                "immich-share-password={signed}; Path={}; Max-Age=86400; HttpOnly{secure_attr}; SameSite=Strict",
                c.cookie_path()
            );
            let mut response = crate::json(200, &json!({"valid":true}));
            let Ok(value) = HeaderValue::from_str(&cookie) else {
                return ApiError::Internal.response();
            };
            response.headers_mut().insert(header::SET_COOKIE, value);
            response
        }
        Err(ApiError::Password) => error(401, "Invalid password"),
        Err(err) => err.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_link_scrubs_album_and_individual_assets() {
        let asset = json!({"deviceAssetId":"private", "ownerId":"owner", "originalPath":"/private/path", "checksum":"digest",
            "exifInfo":{"latitude":44,"longitude":12,"model":"camera"}, "people":[{"name":"Ada"}], "duplicateId":"other"});
        let raw = json!({"userId":"owner","token":"token","password":"secret","assets":[asset,{"isTrashed":true}],
            "album":{"owner":{"email":"private"},"albumUsers":[{}],"assets":[asset]}});
        let mut typed: model::SharedLink = model::decode(raw).unwrap();
        typed.show_metadata = true;
        typed.redact();
        let link = serde_json::to_value(&typed).unwrap();
        assert!(link.get("token").is_none());
        assert!(link.get("password").is_none());
        assert_eq!(link["assets"].as_array().unwrap().len(), 1);
        assert!(link["album"]["owner"].is_null());
        for a in [&link["assets"][0], &link["album"]["assets"][0]] {
            assert_eq!(a["originalPath"], "");
            assert_eq!(a["exifInfo"], json!({"model":"camera"}));
            assert!(a.get("duplicateId").is_none());
        }
        typed.show_metadata = false;
        typed.redact();
        let link = serde_json::to_value(typed).unwrap();
        assert!(link["assets"][0].get("people").is_none());
        assert!(link["album"]["assets"][0].get("exifInfo").is_none());
    }
}
