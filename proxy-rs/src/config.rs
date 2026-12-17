use std::{
    env,
    error::Error,
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::{Value, json};

#[derive(Clone, Deserialize)]
pub struct Config {
    pub immich: ImmichConfig,
    pub proxy: ProxyConfig,
    pub options: OptionsConfig,
    pub security: SecurityConfig,
    pub analytics: AnalyticsConfig,
}

#[derive(Clone, Deserialize)]
pub struct ImmichConfig {
    pub url: String,
    pub media_redirect_origins: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub struct ProxyConfig {
    pub port: u16,
    pub public_url: String,
}

#[derive(Clone, Deserialize)]
pub struct OptionsConfig {
    pub allow_download: bool,
    pub show_metadata: bool,
    pub require_metadata_for_files: bool,
    pub cache_ttl: i64,
    pub max_download_quality: String,
    pub max_zoom_quality: String,
    pub share_media_cache_ttl: i64,
    pub protected_media_cache_ttl: i64,
}

impl OptionsConfig {
    pub(crate) fn download_quality(&self) -> &'static str {
        match self.max_download_quality.as_str() {
            "preview" => "preview",
            "fullsize" => "fullsize",
            _ => "original",
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct SecurityConfig {
    pub rate_limit: i64,
    pub thumbnail_rate_limit: i64,
    pub upstream_requests_per_second: u32,
    pub max_concurrent_upstream_requests: usize,
    pub max_temp_size: i64,
    pub min_free_space: i64,
    pub max_zip_size: i64,
    pub password_rate_limit: i64,
    pub max_upload_size: i64,
    pub allowed_origins: Vec<String>,
    pub enable_hsts: bool,
    pub hotlink_protection: bool,
    pub trust_proxy_headers: bool,
    pub session_ttl_seconds: u64,
    pub media_grant_ttl_seconds: u64,
    pub protected_media_grant_ttl_seconds: u64,
    pub max_concurrent_downloads_per_share: usize,
    pub legacy_password_query: bool,
    pub validate_upload_content: bool,
    pub force_secure_cookies: bool,
    pub max_concurrent_download_jobs: i64,
    pub chunked_upload_enabled: bool,
    pub upload_chunk_size: i64,
    pub max_chunked_upload_size: i64,
    pub upload_spool_dir: String,
    pub max_upload_sessions: i64,
    pub max_upload_sessions_per_share: i64,
    #[serde(deserialize_with = "duration")]
    pub upload_session_ttl: Duration,
}

#[derive(Clone, Deserialize)]
pub struct AnalyticsConfig {
    pub posthog: PostHogConfig,
}

#[derive(Clone, Deserialize)]
pub struct PostHogConfig {
    pub enabled: bool,
    pub api_key: String,
    pub host: String,
    pub disable_session_recording: bool,
    pub autocapture: bool,
}

const POSTHOG_HOST: &str = "https://us.i.posthog.com";

impl PostHogConfig {
    pub fn active(&self) -> bool {
        self.enabled && !self.api_key.trim().is_empty()
    }
    pub fn origins(&self) -> (String, String) {
        let uri = self.host.trim().parse::<axum::http::Uri>().ok();
        let (scheme, host) = uri
            .as_ref()
            .and_then(|u| Some((u.scheme_str()?, u.authority()?.as_str())))
            .filter(|(scheme, host)| matches!(*scheme, "http" | "https") && !host.contains('@'))
            .unwrap_or(("https", "us.i.posthog.com"));
        let api = format!("{scheme}://{host}");
        let assets = host
            .strip_suffix(".i.posthog.com")
            .map(|region| format!("{scheme}://{region}-assets.i.posthog.com"))
            .unwrap_or_else(|| api.clone());
        (api, assets)
    }
}

fn defaults() -> Value {
    json!({
        "immich": {"url": "http://localhost:2283", "media_redirect_origins": []},
        "proxy": {"port": 3000, "public_url": ""},
        "options": {
            "allow_download": true, "show_metadata": true, "require_metadata_for_files": false, "cache_ttl": 3600,
            "max_download_quality": "original", "max_zoom_quality": "preview",
            "share_media_cache_ttl": 0, "protected_media_cache_ttl": 0
        },
        "security": {
            "thumbnail_rate_limit": 1800, "upstream_requests_per_second": 256,
            "max_concurrent_upstream_requests": 64,
            "max_temp_size": 8192, "min_free_space": 1024, "max_zip_size": 2048,
            "rate_limit": 1000, "password_rate_limit": 5, "max_upload_size": 100,
            "allowed_origins": [], "enable_hsts": false,
            "session_ttl_seconds": 86400,
            "media_grant_ttl_seconds": 60,
            "protected_media_grant_ttl_seconds": 15,
            "max_concurrent_downloads_per_share": 3,
            "legacy_password_query": true,
            "validate_upload_content": false,
            "hotlink_protection": false, "trust_proxy_headers": false, "force_secure_cookies": false,
            "max_concurrent_download_jobs": 5, "chunked_upload_enabled": true,
            "upload_chunk_size": 50, "max_chunked_upload_size": 2048, "upload_spool_dir": "",
            "max_upload_sessions": 20, "max_upload_sessions_per_share": 0, "upload_session_ttl": "2h"
        },
        "analytics": {"posthog": {
            "enabled": false, "api_key": "", "host": POSTHOG_HOST,
            "disable_session_recording": true, "autocapture": false
        }}
    })
}

impl Default for Config {
    fn default() -> Self {
        serde_json::from_value(defaults()).expect("valid configuration defaults")
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self, Box<dyn Error>> {
        let file = match path {
            Some(p) if !p.as_os_str().is_empty() => Some(p.to_owned()),
            _ => [".", "/app"]
                .iter()
                .flat_map(|dir| ["config.yaml", "config.yml"].map(|name| Path::new(dir).join(name)))
                .find(|p| p.is_file()),
        };
        let yaml = match file {
            Some(file) => serde_yaml::from_slice(&fs::read(file)?)?,
            None => Value::Null,
        };
        Self::from_sources(yaml, |name| env::var(name).ok())
    }

    fn from_sources(
        yaml: Value,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut settings = defaults();
        overlay(&mut settings, &yaml, "", &lookup)?;
        let mut cfg: Self = serde_json::from_value(settings)?;
        if cfg.analytics.posthog.host.trim().is_empty() {
            cfg.analytics.posthog.host = POSTHOG_HOST.to_owned();
        }
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), Box<dyn Error>> {
        if !matches!(
            self.options.max_download_quality.as_str(),
            "preview" | "fullsize" | "original"
        ) {
            return Err(
                "options.max_download_quality must be preview, fullsize, or original".into(),
            );
        }
        if !matches!(
            self.options.max_zoom_quality.as_str(),
            "preview" | "fullsize"
        ) {
            return Err("options.max_zoom_quality must be preview or fullsize".into());
        }
        let s = &self.security;
        if !(1..=86400).contains(&s.session_ttl_seconds) {
            return Err("security.session_ttl_seconds must be between 1 and 86400".into());
        }
        if s.media_grant_ttl_seconds > 300 || s.protected_media_grant_ttl_seconds > 300 {
            return Err("Media grant lifetimes must be between 0 and 300 seconds".into());
        }
        if !(2..=65536).contains(&s.max_concurrent_upstream_requests) {
            return Err(
                "security.max_concurrent_upstream_requests must be between 2 and 65536".into(),
            );
        }
        if s.upstream_requests_per_second < 2 || s.thumbnail_rate_limit < 1 {
            return Err("security.upstream_requests_per_second must be at least 2 and security.thumbnail_rate_limit must be positive".into());
        }
        for (name, value, min) in [
            ("max_temp_size", s.max_temp_size, 1),
            ("min_free_space", s.min_free_space, 0),
            ("max_zip_size", s.max_zip_size, 1),
        ] {
            if !(min..=i64::MAX / (1024 * 1024)).contains(&value) {
                return Err(format!("invalid size in MiB for security.{name}").into());
            }
        }
        if s.chunked_upload_enabled {
            if !(1..=95).contains(&s.upload_chunk_size) {
                return Err("security.upload_chunk_size must be between 1 and 95 MB".into());
            }
            if !(s.upload_chunk_size..=16384).contains(&s.max_chunked_upload_size) {
                return Err("security.max_chunked_upload_size must be at least one chunk and at most 16384 MB".into());
            }
            if s.max_upload_sessions <= 0 {
                return Err("security.max_upload_sessions must be greater than 0".into());
            }
            if s.max_upload_sessions_per_share < 0 {
                return Err("security.max_upload_sessions_per_share must not be negative".into());
            }
            if s.upload_session_ttl.is_zero() {
                return Err("security.upload_session_ttl must be greater than 0".into());
            }
            if !s.upload_spool_dir.is_empty() {
                let cwd = env::current_dir()?;
                let mut resolved = PathBuf::new();
                for part in cwd.join(&s.upload_spool_dir).components() {
                    match part {
                        Component::ParentDir => {
                            resolved.pop();
                        }
                        Component::CurDir => {}
                        _ => resolved.push(part),
                    }
                }
                let resolved = fs::canonicalize(&resolved).unwrap_or(resolved);
                if resolved.parent().is_none() || resolved == cwd {
                    return Err("security.upload_spool_dir must not be the filesystem root or working directory".into());
                }
            }
        }
        Ok(())
    }
}

fn overlay(
    setting: &mut Value,
    file: &Value,
    path: &str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Result<(), Box<dyn Error>> {
    if let Some(fields) = setting.as_object_mut() {
        if !file.is_null() && !file.is_object() {
            return Err(format!("expected a configuration mapping at {path}").into());
        }
        for (name, field) in fields {
            let child = file
                .as_object()
                .and_then(|map| map.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
                .map(|(_, v)| v)
                .unwrap_or(&Value::Null);
            let name = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            overlay(field, child, &name, lookup)?;
        }
        return Ok(());
    }

    if !path.starts_with("analytics.") {
        let name = format!("IPP_{}", path.replace('.', "_").to_ascii_uppercase());
        let aliases: &[&str] = match path {
            "immich.url" => &["IMMICH_URL"],
            "proxy.port" => &["IPP_PORT", "PORT"],
            "proxy.public_url" => &["PUBLIC_BASE_URL", "PUBLIC_URL"],
            _ => &[],
        };
        if let Some(raw) = std::iter::once(name.as_str())
            .chain(aliases.iter().copied())
            .filter_map(lookup)
            .find(|s| !s.is_empty())
        {
            *setting = scalar(setting, raw).map_err(|e| format!("{path} {e}"))?;
            return Ok(());
        }
    }

    *setting = match file {
        Value::Null => return Ok(()),
        Value::String(s) => scalar(setting, s.clone()).map_err(|e| format!("{path} {e}"))?,
        value if path == "security.upload_session_ttl" && value.is_i64() => {
            Value::String(format!("{value}ns"))
        }
        value if setting.is_string() && (value.is_number() || value.is_boolean()) => {
            Value::String(value.to_string())
        }
        value if std::mem::discriminant(setting) == std::mem::discriminant(value) => value.clone(),
        value if setting.is_boolean() && value.is_i64() => Value::Bool(value.as_i64() != Some(0)),
        _ => return Err(format!("unexpected configuration value type for {path}").into()),
    };
    Ok(())
}

fn scalar(example: &Value, raw: String) -> Result<Value, &'static str> {
    Ok(match example {
        Value::Bool(_) => match raw.as_str() {
            "true" | "True" | "TRUE" | "T" | "t" | "1" => true.into(),
            "false" | "False" | "FALSE" | "F" | "f" | "0" => false.into(),
            _ => return Err("requires a boolean"),
        },
        Value::Number(_) => raw
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| "requires an integer")?,
        Value::Array(_) => Value::Array(raw.split(',').map(|s| Value::from(s.trim())).collect()),
        Value::String(_) => Value::String(raw),
        _ => return Err("requires a mapping"),
    })
}

fn duration<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let raw = String::deserialize(d)?;
    let invalid = || D::Error::custom("invalid security.upload_session_ttl duration");
    let mut rest = raw.strip_prefix('+').unwrap_or(&raw);
    if rest == "0" {
        return Ok(Duration::ZERO);
    }
    let mut nanos = 0u64;
    let negative = rest.starts_with('-');
    if negative {
        rest = &rest[1..];
    }
    if rest.is_empty() {
        return Err(invalid());
    }
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(invalid)?;
        let number: f64 = rest[..end].parse().map_err(|_| invalid())?;
        let (unit, multiplier) = [
            ("ns", 1u64),
            ("us", 1000),
            ("µs", 1000),
            ("μs", 1000),
            ("ms", 1_000_000),
            ("s", 1_000_000_000),
            ("m", 60_000_000_000),
            ("h", 3_600_000_000_000),
        ]
        .into_iter()
        .find(|(unit, _)| rest[end..].starts_with(unit))
        .ok_or_else(invalid)?;
        let part = number * multiplier as f64;
        nanos = nanos
            .checked_add(part as u64)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or_else(invalid)?;
        rest = &rest[end + unit.len()..];
    }
    Ok(if negative {
        Duration::ZERO
    } else {
        Duration::from_nanos(nanos)
    })
}

impl SecurityConfig {
    pub fn upload_chunk_bytes(&self) -> i64 {
        let mb = if (1..=95).contains(&self.upload_chunk_size) {
            self.upload_chunk_size
        } else {
            50
        };
        mb * 1024 * 1024
    }
    pub fn max_chunked_upload_bytes(&self) -> i64 {
        let mb = if self.max_chunked_upload_size > 0 {
            self.max_chunked_upload_size
        } else {
            2048
        };
        mb.saturating_mul(1024 * 1024)
            .max(self.upload_chunk_bytes())
    }
    pub fn max_upload_bytes(&self) -> i64 {
        self.max_upload_size.max(0).saturating_mul(1024 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn yaml_environment_and_legacy_aliases() {
        let yaml = serde_yaml::from_str("proxy:\n  port: invalid\nanalytics:\n  posthog:\n    enabled: true\n    api_key: yaml-key\nsecurity:\n  upload_session_ttl: 1h2m3.5s\n").unwrap();
        let vars = [
            ("PORT", "3001"),
            ("IPP_PORT", "3002"),
            ("IPP_PROXY_PORT", "3003"),
            ("PUBLIC_BASE_URL", "https://share.example"),
            ("PUBLIC_URL", "https://unused.example"),
            ("IMMICH_URL", "http://localhost:3004"),
            ("IPP_ANALYTICS_POSTHOG_API_KEY", "ignored"),
            (
                "IPP_SECURITY_ALLOWED_ORIGINS",
                "https://one.example,https://two.example",
            ),
        ];
        let cfg = Config::from_sources(yaml, |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        })
        .unwrap();
        assert_eq!(cfg.proxy.port, 3003);
        assert_eq!(cfg.proxy.public_url, "https://share.example");
        assert_eq!(cfg.immich.url, "http://localhost:3004");
        assert_eq!(cfg.analytics.posthog.api_key, "yaml-key");
        assert_eq!(cfg.security.allowed_origins.len(), 2);
        assert_eq!(
            cfg.security.upload_session_ttl,
            Duration::from_millis(3_723_500)
        );
    }

    #[test]
    fn validate_public_limits() {
        for security in [
            json!({"thumbnail_rate_limit":0}),
            json!({"upstream_requests_per_second":1}),
            json!({"max_concurrent_upstream_requests":1}),
            json!({"max_temp_size":0}),
            json!({"max_zip_size":-1}),
            json!({"min_free_space":-1}),
            json!({"max_temp_size":i64::MAX}),
        ] {
            assert!(Config::from_sources(json!({"security":security}), |_| None).is_err());
        }
        let cfg = Config::from_sources(Value::Null, |k| {
            (k == "IPP_SECURITY_MAX_TEMP_SIZE").then(|| "64".into())
        })
        .unwrap();
        assert_eq!(cfg.security.max_temp_size, 64);
    }

    #[test]
    fn limited_lifetimes_apply_even_without_chunked_uploads() {
        for security in [
            json!({"session_ttl_seconds":0}),
            json!({"session_ttl_seconds":86401}),
            json!({"media_grant_ttl_seconds":301}),
            json!({"protected_media_grant_ttl_seconds":301}),
        ] {
            let mut file = json!({"security":security});
            file["security"]["chunked_upload_enabled"] = false.into();
            assert!(Config::from_sources(file, |_| None).is_err());
        }
    }

    #[test]
    fn reject_invalid_chunk_config_when_enabled() {
        for security in [
            json!({"upload_chunk_size":96}),
            json!({"max_chunked_upload_size":49}),
            json!({"max_upload_sessions":0}),
            json!({"max_upload_sessions_per_share":-1}),
            json!({"upload_session_ttl":"0"}),
            json!({"upload_spool_dir":"."}),
        ] {
            assert!(Config::from_sources(json!({"security":security}), |_| None).is_err());
        }
        assert!(
            Config::from_sources(
                json!({"security":{"chunked_upload_enabled":false,"upload_chunk_size":0}}),
                |_| None
            )
            .is_ok()
        );
    }
}
