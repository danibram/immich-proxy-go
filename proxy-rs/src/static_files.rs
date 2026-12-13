use std::{io, path::Path};

use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncSeekExt},
};

use crate::{App, config::Config, error};

const NO_STORE: &str = "no-store, no-cache, must-revalidate, max-age=0";

fn disable_cache(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

fn inject(page: &mut String, snippet: &str) {
    let pos = page.find("</head>").unwrap_or_default();
    page.insert_str(pos, snippet);
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

fn render(mut page: String, cfg: &Config, chunked: bool, head: &str) -> String {
    let posthog = &cfg.analytics.posthog;
    let s = &cfg.security;
    let tags = |settings: &[(&str, String)]| {
        settings
            .iter()
            .map(|(key, value)| format!("<meta name=\"ipp-{key}\" content=\"{value}\">\n"))
            .collect::<String>()
    };
    inject(
        &mut page,
        &tags(&[
            ("posthog-enabled", posthog.active().to_string()),
            ("posthog-api-key", escape(&posthog.api_key)),
            ("posthog-host", escape(&posthog.host)),
            (
                "posthog-disable-session-recording",
                posthog.disable_session_recording.to_string(),
            ),
            ("posthog-autocapture", posthog.autocapture.to_string()),
        ]),
    );
    inject(
        &mut page,
        &tags(&[
            ("upload-chunk-size", s.upload_chunk_bytes().to_string()),
            (
                "upload-chunked-max",
                if chunked {
                    s.max_chunked_upload_bytes()
                } else {
                    0
                }
                .to_string(),
            ),
            ("upload-single-max", s.max_upload_bytes().to_string()),
        ]),
    );
    inject(&mut page, head);
    page
}

pub async fn index(app: &App, head: &str) -> Response {
    if app.web_dir.as_os_str().is_empty() {
        return error(404, "Static files not configured");
    }
    let Ok(page) = fs::read_to_string(app.web_dir.join("index.html")).await else {
        return error(404, "File not found");
    };
    let page = render(page, &app.config, app.uploads.available(), head);
    let len = page.len();
    let mut res = ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response();
    res.headers_mut().insert(header::CONTENT_LENGTH, len.into());
    disable_cache(res.headers_mut());
    res
}

pub async fn asset(app: &App, req: Request) -> Response {
    let Ok(root) = fs::canonicalize(&app.web_dir).await else {
        return error(404, "Static files not configured");
    };
    let path = percent_encoding::percent_decode_str(req.uri().path()).decode_utf8_lossy();
    let relative = Path::new(path.trim_start_matches('/'));
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return error(404, "404 page not found");
    }
    let Ok(file_path) = fs::canonicalize(root.join(relative)).await else {
        return index(app, "").await;
    };
    if !file_path.starts_with(&root) {
        return error(404, "404 page not found");
    }
    let Ok(mut file) = File::open(&file_path).await else {
        return error(404, "File not found");
    };
    let Ok(info) = file.metadata().await else {
        return error(500, "Failed to get file info");
    };
    if !info.is_file() || path.ends_with('/') {
        return index(app, "").await;
    }
    if path.ends_with("/index.html") {
        let location = match req.uri().query() {
            Some(q) => format!("./?{q}"),
            None => "./".to_owned(),
        };
        return (
            StatusCode::MOVED_PERMANENTLY,
            [(header::LOCATION, location)],
        )
            .into_response();
    }
    let Ok(mime) = content_type(&file_path, &mut file).await else {
        return error(500, "Failed to read file");
    };
    let mut res = crate::server::file::serve(file, &info, &mime, &req);
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        let ttl = app.config.options.cache_ttl;
        if ttl <= 0 {
            disable_cache(res.headers_mut());
        } else {
            let suffix = if path.starts_with("/assets/") {
                ", immutable"
            } else {
                ""
            };
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                format!("public, max-age={ttl}{suffix}").parse().unwrap(),
            );
        }
    }
    res
}

fn icon_mime() -> Option<&'static str> {
    static TYPE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TYPE.get_or_init(|| {
        for path in ["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"] {
            if let Ok(globs) = std::fs::read_to_string(path) {
                return globs
                    .lines()
                    .filter(|l| !l.starts_with('#'))
                    .find_map(|line| {
                        let mut fields = line.split(':').skip(1);
                        let mime = fields.next()?;
                        (fields.next()? == "*.ico").then(|| mime.to_owned())
                    });
            }
        }
        let mut found = None;
        for path in [
            "/etc/mime.types",
            "/etc/apache2/mime.types",
            "/etc/apache/mime.types",
            "/etc/httpd/conf/mime.types",
        ] {
            if let Ok(types) = std::fs::read_to_string(path) {
                for line in types.lines() {
                    let mut fields = line
                        .split('#')
                        .next()
                        .unwrap_or_default()
                        .split_whitespace();
                    if let Some(mime) = fields.next()
                        && fields.any(|ext| ext.eq_ignore_ascii_case("ico"))
                    {
                        found = Some(mime.to_owned());
                    }
                }
            }
        }
        found
    })
    .as_deref()
}

fn sniff(data: &[u8]) -> &'static str {
    for (signature, mime) in [
        (b"\x00\x00\x01\x00".as_slice(), "image/x-icon"),
        (b"\x00\x00\x02\x00", "image/x-icon"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"BM", "image/bmp"),
        (b"%PDF-", "application/pdf"),
        (b"wOFF", "font/woff"),
        (b"wOF2", "font/woff2"),
    ] {
        if data.starts_with(signature) {
            return mime;
        }
    }
    if data.starts_with(b"RIFF") && data.get(8..14) == Some(b"WEBPVP") {
        return "image/webp";
    }
    let text = data.trim_ascii_start();
    if text.starts_with(b"<?xml") {
        return "text/xml; charset=utf-8";
    }
    if [
        "<!DOCTYPE HTML",
        "<HTML",
        "<HEAD",
        "<BODY",
        "<DIV",
        "<SCRIPT",
        "<P",
    ]
    .iter()
    .any(|tag| {
        text.get(..tag.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(tag.as_bytes()))
            && matches!(text.get(tag.len()), Some(b' ' | b'>'))
    }) {
        return "text/html; charset=utf-8";
    }
    if text
        .iter()
        .any(|b| matches!(b,0..=8 | 11 | 14..=26 | 28..=31))
    {
        "application/octet-stream"
    } else {
        "text/plain; charset=utf-8"
    }
}

async fn content_type(path: &Path, file: &mut File) -> io::Result<String> {
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("js" | "mjs") => Some("text/javascript"),
        Some("ico") => icon_mime(),
        Some("woff") => Some("font/woff"),
        _ => mime_guess::from_path(path).first_raw(),
    };
    Ok(match mime {
        Some(mime) if mime.starts_with("text/") => format!("{mime}; charset=utf-8"),
        Some(mime) => mime.to_owned(),
        None => {
            let mut sample = [0; 512];
            let len = file.read(&mut sample).await?;
            file.rewind().await?;
            sniff(&sample[..len]).to_owned()
        }
    })
}
