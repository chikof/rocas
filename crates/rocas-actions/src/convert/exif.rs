//! Reading and writing the bytes of PNG, JPEG, TIFF and EXIF data.

use std::path::Path;
use std::{fs, io, iter};

/// The bytes every PNG file starts with.
pub(super) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The number of `length` bytes at `at` of a TIFF structure, in its byte order.
/// EXIF data is such a structure too.
fn field(tiff: &[u8], at: usize, length: usize) -> Option<usize> {
    let bytes = tiff.get(at..at.checked_add(length)?)?;
    let join = |number: u64, byte: &u8| number << 8 | u64::from(*byte);
    let number = match tiff.get(..2)? {
        b"II" => bytes.iter().rev().fold(0, join),
        b"MM" => bytes.iter().fold(0, join),
        _ => return None,
    };
    usize::try_from(number).ok()
}

/// Whether a phone put an MP4 behind a JPEG. ffmpeg reads the photo only.
pub(super) fn motion_photo(file: &[u8]) -> bool {
    file.starts_with(&[0xFF, 0xD8])
        && file.windows(8).any(|start| {
            // The first box of an MP4: a small size, then its type.
            matches!(start, [0, 0, 0, 8..=128, b'f', b't', b'y', b'p'])
        })
}

/// Whether a TIFF file has a second image directory: ffmpeg reads the first.
pub(super) fn more_pages(file: &[u8]) -> bool {
    // Where the first directory is, and the widths of its count and entries.
    let (start, count, entry, offset) = match field(file, 2, 2) {
        Some(42) => (4, 2, 12, 4),
        Some(43) => (8, 8, 20, 8),
        _ => return false,
    };
    let next = || -> Option<usize> {
        let directory = field(file, start, offset)?;
        let entries = field(file, directory, count)?.checked_mul(entry)?;
        field(
            file,
            directory
                .checked_add(count)?
                .checked_add(entries)?,
            offset,
        )
    };
    next().is_some_and(|next| next != 0)
}

/// The complete chunks of a PNG file, each with its length, type and checksum.
fn png_chunks(png: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = png
        .strip_prefix(PNG)
        .unwrap_or_default();
    iter::from_fn(move || {
        let length = u32::from_be_bytes(*rest.first_chunk()?);
        let (chunk, after) = rest.split_at_checked((length as usize).saturating_add(12))?;
        rest = after;
        Some(chunk)
    })
}

fn is_exif_chunk(chunk: &[u8]) -> bool {
    chunk.get(4..8) == Some(b"eXIf")
}

/// Whether a picture ends before its format says it does. ffmpeg says nothing
/// about a GIF, APNG or WebP that was cut between two frames.
pub(super) fn cut_short(file: &[u8]) -> bool {
    if file.starts_with(b"GIF8") {
        file.iter().rfind(|byte| **byte != 0) != Some(&b';')
    } else if file.starts_with(PNG) {
        png_chunks(file).all(|chunk| chunk.get(4..8) != Some(b"IEND"))
    } else if let [b'R', b'I', b'F', b'F', a, b, c, d, b'W', b'E', b'B', b'P', ..] = *file {
        file.len() < (u32::from_le_bytes([a, b, c, d]) as usize).saturating_add(8)
    } else {
        false
    }
}

/// The segments of a JPEG file before its picture data, with marker and length.
fn jpeg_segments(jpeg: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = jpeg
        .strip_prefix(&[0xFF, 0xD8])
        .unwrap_or_default();
    iter::from_fn(move || {
        // A marker may be padded with any number of 0xFF.
        while rest.starts_with(&[0xFF, 0xFF]) {
            rest = &rest[1..];
        }
        let &[0xFF, marker, high, low, ..] = rest else {
            return None;
        };
        // The picture data, or the end.
        if matches!(marker, 0xDA | 0xD9) {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([high, low]));
        let (segment, after) = rest.split_at_checked(length + 2)?;
        rest = after;
        Some(segment)
    })
}

/// EXIF data as the segment a JPEG keeps it in; `None` over the 64 KiB that a
/// segment holds.
pub(super) fn app1(tiff: &[u8]) -> Option<Vec<u8>> {
    let length = u16::try_from(tiff.len() + 8).ok()?;
    Some([&[0xFF, 0xE1], length.to_be_bytes().as_slice(), b"Exif\0\0", tiff].concat())
}

/// The EXIF data in the eXIf chunk of a PNG file.
pub(super) fn png_exif(png: &[u8]) -> Option<&[u8]> {
    let chunk = png_chunks(png).find(|chunk| is_exif_chunk(chunk))?;
    chunk.get(8..chunk.len() - 4)
}

pub(super) fn exif_segment(jpeg: &[u8]) -> Option<&[u8]> {
    jpeg_segments(jpeg)
        .find(|segment| segment.get(1) == Some(&0xE1) && segment.get(4..10) == Some(b"Exif\0\0"))
}

/// Whether a picture file carries EXIF data. TIFF files are not looked at.
pub(super) fn camera_data(file: &[u8]) -> bool {
    if file.starts_with(&[0xFF, 0xD8]) {
        exif_segment(file).is_some()
    } else if file.starts_with(PNG) {
        png_chunks(file).any(is_exif_chunk)
    } else if file.get(8..16) == Some(b"WEBPVP8X") {
        file.get(20)
            .is_some_and(|flags| flags & 0x08 != 0)
    } else if file.get(4..8) == Some(b"ftyp") {
        // HEIC and AVIF name their items near the start.
        file[..file.len().min(1 << 16)]
            .windows(4)
            .any(|name| name == b"Exif")
    } else {
        false
    }
}

/// Sets the orientation in an EXIF segment to "as stored", for a picture that
/// was turned already, and unlinks the thumbnail, which was not.
pub(super) fn mark_upright(segment: &mut [u8]) {
    // Marker, length and `Exif\0\0` come before the TIFF structure.
    let Some(tiff) = segment.get_mut(10..) else {
        return;
    };
    let Some(directory) = field(tiff, 4, 4) else {
        return;
    };
    let Some(entries) = field(tiff, directory, 2) else {
        return;
    };
    let one: [u8; 2] = if tiff.starts_with(b"II") { [1, 0] } else { [0, 1] };
    let first = directory.saturating_add(2);
    for n in 0..entries {
        let at = first.saturating_add(n * 12);
        if field(tiff, at, 2) == Some(0x0112)
            && let Some(value) = tiff
                .get_mut(at.saturating_add(8)..)
                .and_then(<[u8]>::first_chunk_mut)
        {
            *value = one;
        }
    }
    if let Some(next) = tiff
        .get_mut(first.saturating_add(entries * 12)..)
        .and_then(<[u8]>::first_chunk_mut::<4>)
    {
        next.fill(0);
    }
}

/// Puts the EXIF segment of the source into the JPEG at `output`, which ffmpeg
/// wrote without it, unless that would take it over `max` bytes.
pub(super) fn add_exif(output: &Path, exif: &[u8], max: Option<u64>) -> io::Result<()> {
    let mut jpeg = fs::read(output)?;
    if exif_segment(&jpeg).is_some()
        || max.is_some_and(|max| (jpeg.len() + exif.len()) as u64 > max)
    {
        return Ok(());
    }
    // After the start marker and the JFIF header.
    let at = 2 + jpeg_segments(&jpeg)
        .next()
        .filter(|segment| segment.get(1) == Some(&0xE0))
        .map_or(0, <[u8]>::len);
    jpeg.splice(at..at, exif.iter().copied());
    fs::write(output, jpeg)
}

/// ffmpeg writes EXIF data into a PNG even when told to drop all metadata.
pub(super) fn remove_png_exif(output: &Path) -> io::Result<()> {
    let png = fs::read(output)?;
    if !png_chunks(&png).any(is_exif_chunk) {
        return Ok(());
    }
    let mut bare = PNG.to_vec();
    for chunk in png_chunks(&png).filter(|chunk| !is_exif_chunk(chunk)) {
        bare.extend_from_slice(chunk);
    }
    fs::write(output, bare)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_page_and_a_missing_end_are_seen() {
        let pages = |next: u8| [b"II*\0\x08\0\0\0\0\0".as_slice(), &[next, 0, 0, 0]].concat();
        assert!(more_pages(&pages(14)));
        assert!(!more_pages(&pages(0)));
        assert!(!more_pages(b"II*\0\xff\xff\xff\xff"));

        assert!(!cut_short(b"GIF89a...;"));
        assert!(cut_short(b"GIF89a..."));
        assert!(!cut_short(b"RIFF\x04\0\0\0WEBP"));
        assert!(cut_short(b"RIFF\x40\0\0\0WEBP"));
        assert!(cut_short(PNG));
    }

    #[test]
    fn a_video_behind_a_photo_is_noticed() {
        let photo = [0xFF, 0xD8, 0xFF, 0xD9];
        assert!(!motion_photo(&photo));
        assert!(motion_photo(&[&photo[..], b"\0\0\0\x18ftypmp42"].concat()));
        assert!(!motion_photo(b"\0\0\0\x18ftypheic"));
    }
}
