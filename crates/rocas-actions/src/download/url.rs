//! Taking a URL apart and checking it.

use std::path::Path;

use crate::kind::Kind;

/// Only plain web links reach a program. The error completes "'https://...' ...".
pub(super) fn check_url(url: &str) -> Result<(), &'static str> {
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("has a space or control character in it");
    }
    let (_, rest) = url
        .split_once("://")
        .filter(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        })
        .ok_or("is not an http or https link")?;
    let authority = authority(rest);
    if authority.contains('@') {
        return Err("has a user name or password in it");
    }
    if authority.is_empty() {
        return Err("has no host");
    }
    Ok(())
}

fn authority(after_scheme: &str) -> &str {
    let end = after_scheme.find(['/', '?', '#']);
    &after_scheme[..end.unwrap_or(after_scheme.len())]
}

pub(super) fn host(url: &str) -> &str {
    let authority = authority(
        url.split_once("://")
            .map_or(url, |(_, rest)| rest),
    );
    match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next(),
        None => authority.split(':').next(),
    }
    .unwrap_or(authority)
}

/// What follows the last `/` of the path, still percent-encoded.
pub(super) fn last_segment(url: &str) -> &str {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest);
    let rest = &rest[..rest
        .find(['?', '#'])
        .unwrap_or(rest.len())];
    rest.rsplit_once('/')
        .map_or("", |(_, name)| name)
}

pub(super) fn percent_decode(text: &str) -> String {
    let hex = |byte: u8| char::from(byte).to_digit(16);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(&[high, low]) = bytes.get(at + 1..at + 3)
            && let (Some(high), Some(low)) = (hex(high), hex(low))
            && let Ok(byte) = u8::try_from(high * 16 + low)
        {
            out.push(byte);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether the link names a file, so that curl can take it as it is.
pub(super) fn is_direct(url: &str) -> bool {
    let name = percent_decode(last_segment(url));
    [Kind::Image, Kind::Video, Kind::Audio, Kind::Document, Kind::Archive, Kind::Installer]
        .into_iter()
        .any(|kind| kind.contains(Path::new(&name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_links_are_accepted() {
        for url in [
            "file:///etc/passwd",
            "ftp://a.example/x",
            "-o",
            "--output=/tmp/x",
            "https://user:secret@a.example/",
            "https://user@a.example/",
            "https://a.example/a b",
            "https://a.example/\n-o",
            "https:///x",
            "a.example",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
        assert_eq!(check_url("HTTPS://a.example/@x?y=@"), Ok(()));
    }

    #[test]
    fn links_to_files_go_to_curl_and_pages_to_yt_dlp() {
        assert!(is_direct("https://a.example/v/clip.MP4?sig=1"));
        assert!(is_direct("https://a.example/a%2Epdf"));
        assert!(!is_direct("https://youtu.be/dQw4w9WgXcQ"));
        assert!(!is_direct("https://a.example/watch?v=x.mp4"));
        assert!(!is_direct("https://a.example/bookmark.url"));
        assert!(!is_direct("https://example.com"));
    }
}
