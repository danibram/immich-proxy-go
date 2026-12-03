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
    match mime {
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
    let name = if resized {
        let leaf = original
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("");
        let leaf = if original.is_empty() {
            "."
        } else if leaf.is_empty() {
            "/"
        } else {
            leaf
        };
        let suffix = split_extension(original.rsplit('/').next().unwrap_or_default()).1;
        let stem = leaf.strip_suffix(suffix).unwrap_or(leaf);
        let extension = mime_extension(content_type);
        format!(
            "{}{}",
            if stem.is_empty() { id } else { stem },
            if extension.is_empty() {
                ".jpg"
            } else {
                extension
            }
        )
    } else if !original.is_empty() {
        original.to_owned()
    } else if let Some(name) = disposition_filename(disposition).filter(|s| !sanitize(s).is_empty())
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

fn token(c: char) -> bool {
    c.is_ascii_graphic() && !special(c)
}

fn special(c: char) -> bool {
    r#"()<>@,;:\"/[]?="#.contains(c)
}

fn parameter(input: &str) -> Option<(String, &str)> {
    if let Some(quoted) = input.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((value, &quoted[i + 1..])),
                '\\' if chars.peek().is_some_and(|(_, next)| special(*next)) => {
                    value.push(chars.next()?.1)
                }
                '\r' | '\n' => return None,
                _ => value.push(c),
            }
        }
        None
    } else {
        let end = input.find(|c| !token(c)).unwrap_or(input.len());
        (end > 0).then(|| (input[..end].to_owned(), &input[end..]))
    }
}

fn extended_filename(value: &str) -> Option<Vec<u8>> {
    let mut fields = value.splitn(3, '\'');
    let charset = fields.next()?;
    if !charset.eq_ignore_ascii_case("utf-8") && !charset.eq_ignore_ascii_case("us-ascii") {
        return None;
    }
    fields.next()?;
    decode_bytes(fields.next()?)
}

fn decode_bytes(input: &str) -> Option<Vec<u8>> {
    let mut bytes = input.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    Some(decoded)
}

fn disposition_filename(header: &str) -> Option<String> {
    let (kind, mut rest) = header.split_once(';')?;
    let valid_token = |s: &str| !s.is_empty() && s.chars().all(token);
    let kind = kind.trim();
    if !(valid_token(kind)
        || kind
            .split_once('/')
            .is_some_and(|(a, b)| valid_token(a) && valid_token(b)))
    {
        return None;
    }
    let mut params = HashMap::new();
    while !rest.trim().is_empty() {
        let (key, tail) = rest.trim_start().split_once('=')?;
        let key = key.trim_end();
        if key.is_empty() || !key.chars().all(token) {
            return None;
        }
        let (value, tail) = parameter(tail.trim_start())?;
        if params
            .insert(key.to_ascii_lowercase(), value.clone())
            .is_some_and(|prev| prev != value)
        {
            return None;
        }
        rest = tail.trim_start();
        if !rest.is_empty() {
            rest = rest.strip_prefix(';')?;
        }
    }
    if let Some(value) = params.get("filename*") {
        return extended_filename(value)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .or_else(|| params.remove("filename"));
    }
    let mut bytes = Vec::new();
    for index in 0.. {
        let key = format!("filename*{index}");
        if let Some(raw) = params.get(&key) {
            bytes.extend_from_slice(raw.as_bytes());
        } else if let Some(encoded) = params.get(&format!("{key}*")) {
            let piece = if index == 0 {
                extended_filename(encoded)
            } else {
                decode_bytes(encoded)
            };
            bytes.extend(piece.unwrap_or_default());
        } else if index == 0 {
            return params.remove("filename");
        } else {
            break;
        }
    }
    String::from_utf8(bytes).ok()
}
