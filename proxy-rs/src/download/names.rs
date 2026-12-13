use std::collections::HashMap;

pub(super) fn sanitize(name: &str) -> String {
    let name = name.replace(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c), "_");
    let name = name.trim_matches([' ', '.']);
    let mut end = name.len().min(100);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

pub(super) fn archive_name(album: &str) -> String {
    let safe = sanitize(album);
    if safe.is_empty() {
        "immich-download.zip".to_owned()
    } else {
        format!("{safe}.zip")
    }
}

fn split_extension(name: &str) -> (&str, &str) {
    name.split_at(name.rfind('.').unwrap_or(name.len()))
}

#[derive(Default)]
pub(super) struct EntryNames(HashMap<String, usize>);

impl EntryNames {
    pub(super) fn next(&mut self, name: String) -> String {
        let count = self.0.get(&name).copied().unwrap_or(0) + 1;
        let name = if count > 1 {
            let (stem, extension) = split_extension(&name);
            format!("{stem}_{count}{extension}")
        } else {
            name
        };
        self.0.insert(name.clone(), count);
        name
    }
}

fn mime_extension(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or_default().trim() {
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/heic" => ".heic",
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/webm" => ".webm",
        _ => "",
    }
}

pub(super) fn entry_name(
    id: &str,
    original: &str,
    mime: &str,
    resized: bool,
    content_type: &str,
    disposition: &str,
) -> String {
    if resized {
        return converted_filename(original, content_type, id);
    }
    let name = if !original.is_empty() {
        original.to_owned()
    } else if let Some(name) =
        super::disposition::filename(disposition).filter(|s| !sanitize(s).is_empty())
    {
        name
    } else {
        format!(
            "{id}{}",
            mime_extension(if mime.is_empty() { content_type } else { mime })
        )
    };
    let name = sanitize(&name);
    if name.is_empty() { id.to_owned() } else { name }
}

pub(super) fn converted_filename(original: &str, content_type: &str, fallback: &str) -> String {
    let leaf = original
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let stem = leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem);
    let stem = sanitize(stem);
    let base = if stem.is_empty() { fallback } else { &stem };
    format!("{base}{}", image_extension(content_type))
}

fn image_extension(content_type: &str) -> &'static str {
    match mime_extension(content_type) {
        "" => ".jpg",
        extension => extension,
    }
}
