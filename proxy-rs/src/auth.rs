use base64::{Engine, engine::general_purpose::URL_SAFE};
use hmac::{Hmac, Mac};
use http::{HeaderMap, header};
use sha2::Sha256;

type Signature = Hmac<Sha256>;

#[derive(Clone, Default)]
pub struct Credentials {
    pub key: String,
    pub slug: bool,
    pub password: String,
    pub(crate) login: tokio::sync::OnceCell<crate::upstream::Login>,
}

impl Credentials {
    pub fn from_headers(key: &str, slug: bool, headers: &HeaderMap, secret: &[u8]) -> Self {
        let header_password = headers
            .get("x-immich-share-password")
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
            .filter(|v| !v.is_empty());
        let password = header_password
            .map(str::to_owned)
            .or_else(|| {
                let cookie = headers
                    .get_all(header::COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|line| line.split(';'))
                    .find_map(|s| s.trim().strip_prefix("immich-share-password="))?;
                verify(secret, cookie.trim_matches('"'))
            })
            .unwrap_or_default();
        Self {
            key: key.to_owned(),
            slug,
            password,
            login: Default::default(),
        }
    }

    pub fn cookie_path(&self) -> String {
        format!("/{}/{}", if self.slug { "s" } else { "share" }, self.key)
    }

    pub fn without_password(&self) -> Self {
        Self {
            password: String::new(),
            login: Default::default(),
            ..self.clone()
        }
    }
}

pub fn sign(secret: &[u8], password: &str) -> String {
    let mut mac = Signature::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(password.as_bytes());
    format!(
        "{}.{}",
        URL_SAFE.encode(password),
        URL_SAFE.encode(mac.finalize().into_bytes())
    )
}

fn verify(secret: &[u8], signed: &str) -> Option<String> {
    let (value, signature) = signed.split_once('.')?;
    let decoded = URL_SAFE.decode(value).ok()?;
    let mut mac = Signature::new_from_slice(secret).ok()?;
    mac.update(&decoded);
    mac.verify_slice(&URL_SAFE.decode(signature).ok()?).ok()?;
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn go_cookie_vector() {
        let secret = b"e2e-cookie-secret-change-me";
        let signed = "ZTJlLXNlY3JldC1wYXNzd29yZA==.dU9FzS-9iBYtJrkHaz-fVSaCT3Jia0KkqcBR5ih1L-g=";
        assert_eq!(sign(secret, "e2e-secret-password"), signed);
        assert_eq!(
            verify(secret, signed).as_deref(),
            Some("e2e-secret-password")
        );
        assert!(verify(b"other", signed).is_none());
    }
}
