use std::fmt::Write;

use crate::immich::model::Album;
use axum::http::{HeaderMap, header};

fn append_meta(head: &mut String, attribute: &str, name: &str, content: &str) {
    let _ = write!(head, "<meta {attribute}=\"{name}\" content=\"");
    for ch in content.chars() {
        match ch {
            '&' => head.push_str("&amp;"),
            '<' => head.push_str("&lt;"),
            '>' => head.push_str("&gt;"),
            '"' => head.push_str("&#34;"),
            '\'' => head.push_str("&#39;"),
            _ => head.push(ch),
        }
    }
    head.push_str("\">\n");
}

fn render(album: Option<&Album>, share_url: &str) -> String {
    let title = album
        .map(|a| a.album_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Shared Album");
    let description = album
        .map(|a| a.description.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Shared album");
    let has_cover = album.is_some_and(|a| {
        !a.album_thumbnail_asset_id.is_empty()
            || a.assets.as_ref().is_some_and(|assets| !assets.is_empty())
    });

    let mut head = String::new();
    for (name, value) in [
        ("og:type", "website"),
        ("og:site_name", "Immich Public Proxy"),
        ("og:title", title),
        ("og:description", description),
        ("og:url", share_url),
    ] {
        append_meta(&mut head, "property", name, value);
    }
    append_meta(&mut head, "name", "twitter:title", title);
    append_meta(&mut head, "name", "twitter:description", description);
    if has_cover {
        let cover_url = format!("{share_url}/raw");
        append_meta(&mut head, "property", "og:image", &cover_url);
        append_meta(&mut head, "name", "twitter:card", "summary_large_image");
        append_meta(&mut head, "name", "twitter:image", &cover_url);
    } else {
        append_meta(&mut head, "name", "twitter:card", "summary");
    }
    head
}

fn base_url(public_url: &str, uri: &axum::http::Uri, headers: &HeaderMap) -> String {
    if !public_url.is_empty() {
        return public_url.trim_end_matches('/').to_owned();
    }
    let scheme = if uri.scheme_str() == Some("https")
        || headers
            .get("x-forwarded-proto")
            .is_some_and(|proto| proto == "https")
    {
        "https"
    } else {
        "http"
    };
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()))
        .unwrap_or_default();
    format!("{scheme}://{host}")
}

pub async fn head(
    app: &crate::App,
    c: &crate::share::Credentials,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
) -> String {
    let Ok(access) = app
        .authorize_link(c, crate::share::LinkOperation::View)
        .await
    else {
        return String::new();
    };
    let link = access.link;
    let base = base_url(&app.config.proxy.public_url, uri, headers);
    render(
        link.album.as_ref(),
        &format!("{base}{}", c.share().cookie_path()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn album_text_is_escaped_in_both_cards() {
        let album = crate::immich::model::decode(
            json!({"albumName":"A & B","description":"It's \"<winter>\"","assets":[{}]}),
        )
        .unwrap();
        let head = render(Some(&album), "https://gallery.example/s/winter");
        assert_eq!(head.matches("A &amp; B").count(), 2);
        assert_eq!(head.matches("It&#39;s &#34;&lt;winter&gt;&#34;").count(), 2);
        assert_eq!(
            head.matches("https://gallery.example/s/winter/raw").count(),
            2
        );
        assert!(head.contains("summary_large_image"));
    }
}
