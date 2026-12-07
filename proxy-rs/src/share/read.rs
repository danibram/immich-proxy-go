use axum::{body::to_bytes, extract::Request, http::header, response::Response};
use serde_json::{Value, json};

use crate::{App, error, immich::valid_month, share::Credentials, valid_uuid};

use super::{AuthorizedLink, LinkOperation};

const MAX_PASSWORD_BODY: usize = 8 * 1024;

pub async fn shared(app: App, c: Credentials, req: Request) -> Response {
    if req.uri().query() == Some("accessOnly=1") {
        return match app.check_share(&c).await {
            Ok(access) => crate::json(200, &access),
            Err(error) => error.response(),
        };
    }
    let paged = req
        .headers()
        .get("x-ipp-timeline")
        .is_some_and(|mode| mode == "monthly");
    let query = req.uri().query().unwrap_or_default();
    let month = url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "month");
    if month.as_ref().is_some_and(|(_, month)| !valid_month(month)) {
        return error(400, "Invalid timeline month");
    }
    let AuthorizedLink {
        mut link,
        credentials,
        policy,
    } = match app.authorize_link(&c, LinkOperation::Gallery).await {
        Ok(access) => access,
        Err(response) => return response,
    };
    let creds = credentials.upstream();
    let album_id = link
        .album
        .as_ref()
        .map(|album| album.id.as_str())
        .filter(|id| link.r#type == "ALBUM" && !id.is_empty());
    if let Some((_, month)) = month {
        let Some(id) = album_id else {
            return error(404, "Shared album not found");
        };
        let mut assets = match app.upstream.gallery_month(creds, id, &month).await {
            Ok(assets) => assets,
            Err(err) => return err.response(),
        };
        assets.retain(|asset| !asset.is_trashed);
        for asset in &mut assets {
            asset.redact(policy.show_metadata);
        }
        return crate::json(
            200,
            &json!({"linkId":link.id, "albumId":id, "assets":assets}),
        );
    }
    if let Some(id) = album_id {
        match app.upstream.gallery_album(creds, id, paged).await {
            Ok((details, months)) => {
                link.album = Some(details);
                link.remaining_months = months;
            }
            Err(err) if paged => return err.response(),
            Err(_) => (),
        }
    }
    let link = policy.public_view(link);
    crate::json(200, &link)
}

pub async fn asset(app: App, c: Credentials, _req: Request, id: &str) -> Response {
    if !valid_uuid(id) {
        return error(400, "Invalid asset ID format");
    }
    let access = match app.authorize_link(&c, LinkOperation::View).await {
        Ok(access) => access,
        Err(response) => return response,
    };
    match app
        .upstream
        .asset_info(access.credentials.upstream(), id)
        .await
    {
        Ok(mut asset) => {
            asset.redact(access.policy.show_metadata);
            crate::json(200, &asset)
        }
        Err(err) => err.response(),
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
    match app.sign_in(&c, secure).await {
        Ok(cookie) => {
            let mut response = crate::json(200, &json!({"valid":true}));
            if let Some(cookie) = cookie {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            response
        }
        Err(response) => response,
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
