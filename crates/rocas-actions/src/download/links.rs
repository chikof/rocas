//! Reading the links out of .url, .webloc, .desktop and text files.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;

use crate::action::Failure;

const LINK_FILE_LIMIT: u64 = 1 << 20;
const MAX_LINKS: usize = 100;

/// The links inside a .url, .desktop, .webloc or text file; unchecked.
pub(super) fn read_links(path: &Path) -> Result<Vec<String>, Failure> {
    let shown = path.display();
    let file = File::open(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound { Failure::Gone } else { error.into() }
    })?;
    let mut bytes = Vec::new();
    file.take(LINK_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LINK_FILE_LIMIT {
        return Err(Failure::Failed(format!("'{shown}' is over 1 MiB, too large for a link file")));
    }
    let extension = path
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let links = parse_links(&extension, &bytes)
        .map_err(|why| Failure::Failed(format!("'{shown}' {why}")))?;
    match links.len() {
        0 => Err(Failure::Failed(format!("'{shown}' has no link in it"))),
        1..=MAX_LINKS => Ok(links),
        _ => Err(Failure::Failed(format!("'{shown}' has more than {MAX_LINKS} links"))),
    }
}

fn parse_links(extension: &str, bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    if extension == "webloc" && bytes.starts_with(b"bplist") {
        return Err("is a binary property list; convert it with `plutil -convert xml1`");
    }
    let text = decode(bytes);
    let one = |link: Option<&str>| -> Vec<String> {
        link.map(str::to_owned)
            .into_iter()
            .collect()
    };
    Ok(match extension {
        "url" => one(ini_value(&text, "InternetShortcut", "URL")),
        "desktop" => {
            if ini_value(&text, "Desktop Entry", "Type") != Some("Link") {
                return Err("is not a link: a .desktop file needs `Type=Link`");
            }
            one(ini_value(&text, "Desktop Entry", "URL"))
        },
        "webloc" => webloc_url(&text).into_iter().collect(),
        _ => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect(),
    })
}

/// UTF-8 with or without BOM, or UTF-16LE with BOM as Windows writes it.
fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Some(wide) = bytes.strip_prefix(b"\xff\xfe") {
        let (pairs, _) = wide.as_chunks();
        let units = pairs
            .iter()
            .map(|&pair| u16::from_le_bytes(pair));
        return char::decode_utf16(units)
            .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
            .into();
    }
    String::from_utf8_lossy(
        bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(bytes),
    )
}

/// The value of `key` in `[section]` of an INI-like file.
fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let is_section = |line: &str| {
        line.strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
            .is_some_and(|name| name.eq_ignore_ascii_case(section))
    };
    text.lines()
        .map(str::trim)
        .skip_while(|line| !is_section(line))
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| {
            name.trim_end()
                .eq_ignore_ascii_case(key)
        })
        .map(|(_, value)| value.trim_start())
        .filter(|value| !value.is_empty())
}

fn webloc_url(text: &str) -> Option<String> {
    let (_, after) = text.split_once("<key>URL</key>")?;
    let (value, _) = after
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?;
    Some(unescape(value.trim())).filter(|url| !url.is_empty())
}

/// Decodes XML entities.
fn unescape(mut text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    while let Some((before, rest)) = text.split_once('&') {
        out.push_str(before);
        let decoded = rest
            .split_once(';')
            .and_then(|(name, after)| Some((entity(name)?, after)));
        if let Some((c, after)) = decoded {
            out.push(c);
            text = after;
        } else {
            out.push('&');
            text = rest;
        }
    }
    out.push_str(text);
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::testing::Dir;
    use super::*;

    fn links(extension: &str, bytes: &[u8]) -> Vec<String> {
        parse_links(extension, bytes).unwrap()
    }

    #[test]
    fn url_file_takes_the_url_of_the_shortcut_section() {
        let text = b"\xef\xbb\xbf[{000214A0}]\r\nURL=https://wrong.example\r\n\
                     [InternetShortcut]\r\nIconIndex=0\r\nURL=https://a.example/?x=1\r\n";

        assert_eq!(links("url", text), ["https://a.example/?x=1"]);
    }

    #[test]
    fn utf16_with_bom_is_read() {
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(
            "[InternetShortcut]\r\nURL=https://a.example/ü\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );

        assert_eq!(links("url", &bytes), ["https://a.example/ü"]);
    }

    #[test]
    fn desktop_file_must_be_of_type_link() {
        let link = b"[Desktop Entry]\nType=Link\nName=x\nURL = https://a.example\n";
        let app = b"[Desktop Entry]\nType=Application\nURL=https://a.example\n";

        assert_eq!(links("desktop", link), ["https://a.example"]);
        assert!(parse_links("desktop", app).is_err());
    }

    #[test]
    fn webloc_decodes_entities_and_refuses_the_binary_form() {
        let xml = b"<?xml version=\"1.0\"?>\n<plist><dict>\n\t<key>URL</key>\n\t\
                    <string>https://a.example/?a=1&amp;b=&#50;&#x33;</string>\n</dict></plist>";

        assert_eq!(links("webloc", xml), ["https://a.example/?a=1&b=23"]);
        assert!(
            parse_links("webloc", b"bplist00\x01")
                .unwrap_err()
                .contains("binary")
        );
    }

    #[test]
    fn text_file_has_one_link_per_line() {
        let text = b"\xef\xbb\xbf# mine\r\n\r\n  https://a.example \r\nhttp://b.example\r\n";

        assert_eq!(links("txt", text), ["https://a.example", "http://b.example"]);
    }

    #[test]
    fn a_link_file_needs_between_one_and_a_hundred_links() {
        let dir = Dir::new();
        let file = dir.0.join("list.txt");

        fs::write(&file, "# nothing\n").unwrap();
        let empty = read_links(&file).unwrap_err();
        fs::write(&file, "https://a.example\n".repeat(101)).unwrap();
        let crowded = read_links(&file).unwrap_err();

        assert!(empty.to_string().contains("no link"));
        assert!(
            crowded
                .to_string()
                .contains("more than 100")
        );
    }
}
