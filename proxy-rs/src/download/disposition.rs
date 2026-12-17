use std::{collections::BTreeMap, fmt::Write};

fn token_byte(b: u8) -> bool {
    b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&b)
}

fn append_parameter(disposition: &mut String, key: &str, value: &str) {
    let _ = write!(disposition, "; {key}");
    if !value
        .bytes()
        .all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
    {
        disposition.push_str("*=utf-8''");
        for b in value.bytes() {
            if token_byte(b) && !b"*'%".contains(&b) {
                disposition.push(char::from(b));
            } else {
                let _ = write!(disposition, "%{b:02X}");
            }
        }
    } else if !value.is_empty() && value.bytes().all(token_byte) {
        disposition.push('=');
        disposition.push_str(value);
    } else {
        disposition.push_str("=\"");
        disposition.push_str(&value.replace('\\', "\\\\").replace('"', "\\\""));
        disposition.push('"');
    }
}

fn parse_parameters(mut rest: &str) -> Option<BTreeMap<String, String>> {
    let mut params = BTreeMap::new();
    while !rest.trim().is_empty() {
        let (key, tail) = rest.trim_start().split_once('=')?;
        let key = key.trim_end().to_ascii_lowercase();
        if key.is_empty() || !key.bytes().all(token_byte) {
            return None;
        }
        let tail = tail.trim_start();
        let val;
        if let Some(quoted) = tail.strip_prefix('"') {
            let mut s = String::new();
            let mut chars = quoted.chars();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' if chars
                        .clone()
                        .next()
                        .is_some_and(|c| c.is_ascii_graphic() && !token_byte(c as u8)) =>
                    {
                        s.push(chars.next()?)
                    }
                    '\r' | '\n' => return None,
                    c => s.push(c),
                }
            }
            val = s;
            rest = chars.as_str().trim_start();
        } else {
            let end = tail
                .bytes()
                .position(|b| !token_byte(b))
                .unwrap_or(tail.len());
            if end == 0 {
                return None;
            }
            val = tail[..end].to_owned();
            rest = tail[end..].trim_start();
        }
        if params.get(&key).is_some_and(|old| old != &val) {
            return None;
        }
        params.insert(key, val);
        if !rest.is_empty() {
            rest = rest.strip_prefix(';')?;
        }
    }
    Some(params)
}

fn decode_part(value: &str, first: bool) -> Option<Vec<u8>> {
    let encoded = if first {
        let (charset, rest) = value.split_once('\'')?;
        if !charset.eq_ignore_ascii_case("us-ascii") && !charset.eq_ignore_ascii_case("utf-8") {
            return None;
        }
        rest.split_once('\'')?.1
    } else {
        value
    };
    let bytes = encoded.as_bytes();
    for (i, _) in encoded.match_indices('%') {
        if !bytes.get(i + 1..i + 3)?.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
    }
    Some(percent_encoding::percent_decode_str(encoded).collect())
}

fn extended_value(parts: &BTreeMap<&str, &str>) -> Option<String> {
    if let Some(value) = parts.get("") {
        return String::from_utf8(decode_part(value, true)?).ok();
    }
    let mut bytes = Vec::new();
    for i in 0.. {
        if let Some(value) = parts.get(i.to_string().as_str()) {
            bytes.extend_from_slice(value.as_bytes());
        } else if let Some(value) = parts.get(format!("{i}*").as_str()) {
            bytes.extend(decode_part(value, i == 0).unwrap_or_default());
        } else {
            return (i != 0).then(|| String::from_utf8(bytes).ok()).flatten();
        }
    }
    None
}

fn parameters(rest: &str) -> BTreeMap<String, String> {
    let Some(raw) = parse_parameters(rest) else {
        return BTreeMap::new();
    };
    let mut parameters = BTreeMap::new();
    let mut extended: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for (key, value) in &raw {
        if let Some((name, suffix)) = key.split_once('*') {
            extended.entry(name).or_default().insert(suffix, value);
        } else {
            parameters.insert(key.clone(), value.clone());
        }
    }
    for (name, parts) in extended {
        if let Some(value) = extended_value(&parts) {
            parameters.insert(name.to_owned(), value);
        }
    }
    parameters
}

fn valid_token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(token_byte)
}

pub(super) fn filename(header: &str) -> Option<String> {
    let (kind, rest) = header.split_once(';')?;
    let kind = kind.trim();
    if valid_token(kind)
        || kind
            .split_once('/')
            .is_some_and(|(a, b)| valid_token(a) && valid_token(b))
    {
        parameters(rest).remove("filename")
    } else {
        None
    }
}

pub(super) fn original_disposition(header: &str) -> String {
    let mut result = String::from("attachment");
    if let Some((kind, rest)) = header.split_once(';')
        && valid_token(kind.trim())
    {
        for (key, value) in parameters(rest) {
            append_parameter(&mut result, &key, &value);
        }
    }
    result
}

pub(super) fn attachment(name: &str) -> String {
    let mut result = String::from("attachment");
    append_parameter(&mut result, "filename", name);
    result
}
