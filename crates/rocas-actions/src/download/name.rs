//! Choosing the file name of a direct download, from the response headers and
//! the URL, and making it safe to create.

use std::path::Path;

use super::url::{host, last_segment, percent_decode};

/// Bytes; file systems allow 255 and a ` (1)` may still be added.
const NAME_LIMIT: usize = 150;

/// The `Content-Disposition` and `Content-Type` of the last response in a
/// header dump; redirects leave theirs before it.
fn last_response(dump: &str) -> (Option<&str>, Option<&str>) {
    let (mut disposition, mut content_type) = (None, None);
    for line in dump.lines() {
        if line.starts_with("HTTP/") {
            (disposition, content_type) = (None, None);
        } else if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-disposition") {
                disposition = Some(value.trim());
            } else if name.eq_ignore_ascii_case("content-type") {
                content_type = Some(value.trim());
            }
        }
    }
    (disposition, content_type)
}

/// The file name a `Content-Disposition` value asks for, not yet cleaned.
fn disposition_name(value: &str) -> Option<String> {
    let mut plain = None;
    let mut rest = value;
    while let Some(at) = rest.find([';', '=']) {
        let key = rest[..at].trim();
        let has_value = rest.as_bytes()[at] == b'=';
        rest = &rest[at + 1..];
        if !has_value {
            continue;
        }
        let text = if let Some(quoted) = rest.trim_start().strip_prefix('"') {
            let (text, after) = unquote(quoted);
            rest = after;
            text
        } else {
            let end = rest.find(';').unwrap_or(rest.len());
            let text = rest[..end].trim().to_owned();
            rest = &rest[end..];
            text
        };
        if key.eq_ignore_ascii_case("filename*") {
            // charset'language'percent-encoded
            let mut parts = text.splitn(3, '\'');
            if let (Some(charset), Some(_), Some(name)) = (parts.next(), parts.next(), parts.next())
                && charset.eq_ignore_ascii_case("utf-8")
                && !name.is_empty()
            {
                return Some(percent_decode(name));
            }
        } else if key.eq_ignore_ascii_case("filename") {
            plain = Some(text);
        }
    }
    plain.filter(|name| !name.is_empty())
}

/// Splits a quoted string, its opening quote already gone, from what follows.
fn unquote(quoted: &str) -> (String, &str) {
    let mut text = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            // Only these are escapes; a lone backslash is part of the name.
            '\\' if chars.as_str().starts_with(['"', '\\']) => text.extend(chars.next()),
            _ => text.push(c),
        }
    }
    (text, chars.as_str())
}

fn extension_for(content_type: &str) -> Option<&'static str> {
    Some(match content_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/heic" => "heic",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/svg+xml" => "svg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/aac" => "aac",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        _ => return None,
    })
}

/// The file name for a download, from curl's header dump and the URL it ended
/// at.
pub(super) fn response_name(dump: &str, url: &str) -> Result<String, &'static str> {
    let (disposition, content_type) = last_response(dump);
    let content_type = content_type
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let disposed = disposition.and_then(disposition_name);
    let segment = percent_decode(last_segment(url));
    let html_name = Path::new(&segment)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    let is_html = matches!(content_type.as_str(), "text/html" | "application/xhtml+xml");
    if is_html && disposed.is_none() && !html_name {
        return Err("the link is a web page, not a file");
    }
    let from_host = disposed.is_none() && segment.is_empty();
    let mut name = clean_name(&match disposed {
        Some(name) => name,
        None if from_host => host(url).to_owned(),
        None => segment,
    });
    // The dots of a host name are no extension.
    if (from_host || Path::new(&name).extension().is_none())
        && let Some(extension) = extension_for(&content_type)
    {
        name = clean_name(&format!("{name}.{extension}"));
    }
    Ok(name)
}

/// Makes a name from the web safe to create on every system.
fn clean_name(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| if c.is_control() || "/\\<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let mut name = replaced
        .trim_start_matches(['.', '-', ' '])
        .trim_end_matches(['.', ' '])
        .to_owned();
    if name.is_empty() {
        name.push_str("download");
    }
    if is_device(&name) {
        name.insert(0, '_');
    }
    if name.len() > NAME_LIMIT {
        let dot = name
            .rfind('.')
            .filter(|dot| name.len() - dot <= 20)
            .unwrap_or(name.len());
        let (stem, extension) = name.split_at(dot);
        let keep = (0..=NAME_LIMIT - extension.len())
            .rfind(|&at| stem.is_char_boundary(at))
            .unwrap_or(0);
        name = format!("{}{extension}", stem[..keep].trim_end_matches(['.', ' ']));
    }
    name
}

/// `CON`, `nul.txt`, `com1`: names Windows keeps for devices, whatever follows
/// the first dot.
fn is_device(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_on_every_system() {
        for (raw, clean) in [
            ("a/b\\c.txt", "a_b_c.txt"),
            ("../../etc/passwd", "_.._etc_passwd"),
            ("-rf", "rf"),
            (".bashrc", "bashrc"),
            ("notes. . ", "notes"),
            ("a<b>:\"|?*\u{7}.txt", "a_b_______.txt"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("com1.tar.gz", "_com1.tar.gz"),
            ("console.log", "console.log"),
            ("", "download"),
            ("..", "download"),
        ] {
            assert_eq!(clean_name(raw), clean, "{raw:?}");
        }
    }

    #[test]
    fn long_names_are_cut_between_characters_and_keep_the_extension() {
        let name = clean_name(&format!("{}.mp4", "é".repeat(200)));

        assert_eq!(name, format!("{}.mp4", "é".repeat(73)));
    }

    #[test]
    fn content_disposition_names() {
        for (value, name) in [
            ("attachment; filename=a.txt", Some("a.txt")),
            ("attachment; filename=\"a; \\\"b\\\".txt\"; size=3", Some("a; \"b\".txt")),
            (
                "attachment; filename=\"plain.txt\"; filename*=UTF-8''%e2%82%ac%20x.txt",
                Some("€ x.txt"),
            ),
            ("attachment; filename*=utf-8'en'y.txt; filename=z.txt", Some("y.txt")),
            ("inline", None),
            ("attachment; filename=\"\"", None),
        ] {
            assert_eq!(disposition_name(value).as_deref(), name, "{value}");
        }
    }

    #[test]
    fn response_names() {
        let name = |headers: &str, url: &str| {
            response_name(&format!("HTTP/1.1 200 OK\r\n{headers}\r\n"), url)
        };

        assert_eq!(
            name("Content-Type: image/png\r\n", "https://a.example/a%20b.jpg?x=/y.gif"),
            Ok("a b.jpg".into())
        );
        assert_eq!(
            name("Content-Type: image/png\r\n", "https://a.example/photo"),
            Ok("photo.png".into())
        );
        assert_eq!(
            name("Content-Type: image/jpeg\r\n", "https://pics.example:8080/"),
            Ok("pics.example.jpg".into())
        );
        assert!(name("Content-Type: text/html; charset=utf-8\r\n", "https://a.example/x").is_err());
        assert!(name("Content-Type: text/html\r\n", "https://a.example/File:x.jpg").is_err());
        assert_eq!(
            name("Content-Type: text/html\r\n", "https://a.example/page.html"),
            Ok("page.html".into())
        );
        // Only the response after the redirects counts.
        let dump = "HTTP/1.1 302 Found\r\nContent-Disposition: attachment; \
                    filename=no\r\n\r\nHTTP/1.1 200 OK\r\n\r\n";
        assert_eq!(response_name(dump, "https://a.example/yes.zip"), Ok("yes.zip".into()));
    }
}
