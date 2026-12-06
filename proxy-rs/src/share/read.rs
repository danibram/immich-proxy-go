use axum::{body::to_bytes, extract::Request, http::header, response::Response};
use serde_json::{Value, json};

use crate::{
    App, error,
    immich::{ApiError, CheckedShare},
    share::Credentials,
    valid_uuid,
};

use super::sessions::{MAX_AGE, StartError};

const MAX_PASSWORD_BODY: usize = 8 * 1024;

pub async fn shared(app: App, c: Credentials, req: Request) -> Response {
    if req.uri().query() == Some("accessOnly=1") {
        return match app.check_share(&c).await {
            Ok(access) => crate::json(200, &access),
            Err(error) => error.response(),
        };
    }
    let access = match app.load_gallery(&c).await {
        Ok(link) => link,
        Err(err) => return err.response(),
    };
    if access.resource.expired() {
        return error(410, "Shared link has expired");
    }
    let CheckedShare {
        resource: mut link,
        credentials: creds,
        ..
    } = access;
    if link.r#type == "ALBUM"
        && let Some(id) = link
            .album
            .as_ref()
            .map(|a| a.id.as_str())
            .filter(|id| !id.is_empty())
        && let Ok(details) = app.upstream.album(&creds, id).await
    {
        link.album = Some(details);
    }
    let link = link.into_public_view(&app.config.options);
    crate::json(200, &link)
}

pub async fn asset(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let CheckedShare {
        resource: link,
        credentials: creds,
        ..
    } = match app.load_share(&c).await {
        Ok(link) => link,
        Err(err) => return err.response(),
    };
    if link.expired() {
        error(410, "Shared link has expired")
    } else {
        match app.upstream.asset_info(&creds, id).await {
            Ok(mut asset) => {
                asset.redact(app.config.options.show_metadata && link.show_metadata);
                crate::json(200, &asset)
            }
            Err(err) => err.response(),
        }
    }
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
    let Ok(bytes) = to_bytes(req.into_body(), MAX_PASSWORD_BODY).await else {
        return error(400, "Invalid request body");
    };
    let Some(password) = parse_password(&bytes) else {
        return error(400, "Invalid request body");
    };
    if password.len() > 256 {
        return error(400, "Password too long");
    }
    c.set_password(password);
    match app.load_share(&c).await {
        Ok(access) => {
            let Some(lifetime) = access
                .resource
                .remaining_access(MAX_AGE)
                .map(|ttl| ttl.min(MAX_AGE))
                .filter(|ttl| !ttl.is_zero())
            else {
                return error(410, "Shared link has expired");
            };
            let mut response = crate::json(200, &json!({"valid":true}));
            if access.credentials.password.is_empty() {
                return response;
            }
            let cookie = match app.start_share_session(&c, &access, lifetime, secure) {
                Ok(cookie) => cookie,
                Err(StartError::Rotated) => {
                    return error(409, "Share session changed, retry sign-in");
                }
                Err(StartError::Unavailable) => {
                    return error(503, "Unable to start a share session");
                }
            };
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response
        }
        Err(ApiError::Expired) => error(410, "Shared link has expired"),
        Err(ApiError::Password) => error(401, "Invalid password"),
        Err(err) => err.response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::immich::model;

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
