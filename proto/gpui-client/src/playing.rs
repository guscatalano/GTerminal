//! What is playing, for the Now Playing theme and the status bar's item:
//! the app's own nowplaying.rs (build.rs copies it in), which reads
//! Windows' media controls locally and sends nothing anywhere, and the
//! app's nowplaying.ts formatting, ported with its tests.

#[allow(dead_code)]
mod app {
    include!(concat!(env!("OUT_DIR"), "/nowplaying.rs"));
}

use gpui::{Image, ImageFormat};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
}

impl Track {
    fn from(v: &Value) -> Track {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Track { title: s("title"), artist: s("artist"), album: s("album"), playing: v["playing"].as_bool().unwrap_or(false) }
    }

    /// The same song, whatever its play state (the app's sameTrack): the
    /// picture is fetched again only when this changes.
    pub fn same(&self, other: &Track) -> bool {
        self.title == other.title && self.artist == other.artist && self.album == other.album
    }
}

/// The track now, without its picture (cheap), or None when nothing plays.
/// Blocks on WinRT: never on the UI thread.
pub fn current() -> Option<Track> {
    app::current(false).map(|v| Track::from(&v))
}

/// The track with its album art, for when the song changes.
pub fn with_art() -> Option<(Track, Option<Arc<Image>>)> {
    let v = app::current(true)?;
    let art = v["art"].as_str().and_then(from_data_uri);
    Some((Track::from(&v), art))
}

/// The picture in a `data:` URI, as nowplaying.rs writes it.
pub fn from_data_uri(uri: &str) -> Option<Arc<Image>> {
    let rest = uri.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(";base64,")?;
    let format = match mime.trim() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        "image/bmp" => ImageFormat::Bmp,
        _ => return None,
    };
    let bytes = unbase64(data)?;
    (!bytes.is_empty()).then(|| Arc::new(Image::from_bytes(format, bytes)))
}

/// Standard base64, padded or not; None for anything else.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            n |= (val(c)? as u32) << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// "Artist — Title", cut to `max` characters with an ellipsis.
pub fn label(t: &Track, max: usize) -> String {
    let (artist, title) = (t.artist.trim(), t.title.trim());
    let full = if !artist.is_empty() && !title.is_empty() {
        format!("{artist} — {title}")
    } else if !title.is_empty() {
        title.to_string()
    } else if !artist.is_empty() {
        artist.to_string()
    } else {
        "unknown track".to_string()
    };
    if full.chars().count() > max {
        format!("{}…", full.chars().take(max - 1).collect::<String>().trim_end())
    } else {
        full
    }
}

/// The status bar's text: not asked yet, nothing playing, or the track.
pub fn status_text(t: Option<&Track>, fetched: bool) -> String {
    match t {
        None if fetched => "♪ nothing playing".into(),
        None => "♪ …".into(),
        Some(t) => format!("{} {}", if t.playing { "♪" } else { "⏸" }, label(t, 42)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> Track {
        Track { title: "Dreams".into(), artist: "Fleetwood Mac".into(), album: "Rumours".into(), playing: true }
    }

    #[test]
    fn it_reads_as_the_app_writes_it() {
        assert_eq!(status_text(None, false), "♪ …");
        assert_eq!(status_text(None, true), "♪ nothing playing");
        assert_eq!(status_text(Some(&track()), true), "♪ Fleetwood Mac — Dreams");
        assert_eq!(status_text(Some(&Track { playing: false, ..track() }), true), "⏸ Fleetwood Mac — Dreams");
        assert_eq!(label(&Track { artist: "".into(), ..track() }, 42), "Dreams");
        assert_eq!(label(&Track { title: "".into(), artist: "".into(), ..track() }, 42), "unknown track");
        let long = label(&Track { title: "A Very Long Song Title That Runs Well Past The Limit".into(), artist: "Some Artist".into(), ..track() }, 20);
        assert_eq!(long.chars().count(), 20);
        assert!(long.ends_with('…'));
        assert!(track().same(&Track { playing: false, ..track() }));
        assert!(!track().same(&Track { title: "The Chain".into(), ..track() }));
    }

    #[test]
    fn the_picture_comes_back_out_of_its_uri() {
        assert_eq!(unbase64("Zm9v").unwrap(), b"foo");
        assert_eq!(unbase64("Zm9vYg==").unwrap(), b"foob");
        assert_eq!(unbase64("Zm9vYmE").unwrap(), b"fooba");
        assert_eq!(unbase64("").unwrap(), b"");
        assert!(unbase64("Zm9v!").is_none());
        // Through the app's own encoder and back.
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(unbase64(&gterminal_core::mux::b64(&bytes)).unwrap(), bytes);
        assert!(from_data_uri("data:image/png;base64,Zm9v").is_some());
        assert!(from_data_uri("data:text/plain;base64,Zm9v").is_none(), "only pictures");
        assert!(from_data_uri("data:image/png;base64,").is_none(), "no bytes, no picture");
        assert!(from_data_uri("https://example.com/a.png").is_none());
    }
}
