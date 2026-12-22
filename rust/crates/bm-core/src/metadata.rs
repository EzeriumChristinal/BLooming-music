//! Metadata extraction from audio files.
//!
//! lofty reads container tags (ID3, Vorbis comments, MP4 atoms, ...); symphonia
//! probes stream duration and codec parameters.

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use lofty::file::{FileType, TaggedFileExt};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::ItemKey;

use crate::artist::{primary_artist, split_artists_multi};
use crate::genre::split_genres_multi;
use crate::model::Song;
use crate::replaygain::ReplayGain;

/// Audio file extensions the scanner picks up.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "wav", "wv", "ape", "aif", "aiff",
    "wma", "alac", "mka", "mid", "midi", "aax",
];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Raw tag data pulled out of a file, before normalization.
#[derive(Debug, Default)]
pub struct RawTags {
    pub title: Option<String>,
    /// All artist fields (a file may carry several ARTIST/TPE1 frames).
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artists: Vec<String>,
    pub genres: Vec<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub has_cover: bool,
}

fn push_unique(vec: &mut Vec<String>, value: String) {
    let value = value.trim().to_string();
    if !value.is_empty() && !vec.contains(&value) {
        vec.push(value);
    }
}

fn parse_u32_prefix(value: &str) -> Option<u32> {
    // Tags often store "3/12" (track/disc) or "2021-05-04" (year).
    value
        .split(['/', '-'])
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Read tags from an already-open reader using lofty.
///
/// The caller owns the reader and must seek it back to the start before reuse
/// (e.g. by symphonia). Lets the scanner open each file once for both lofty
/// tags and symphonia duration.
pub(crate) fn read_tags_from<R: Read + Seek>(reader: &mut R, file_type: FileType) -> anyhow::Result<RawTags> {
    let probe = Probe::with_file_type(reader, file_type);
    let tagged = probe.read()?;
    let mut out = RawTags::default();

    // Merge every tag present in the file so multi-value fields (artists,
    // genres) are not lost when a file carries several tag blocks.
    for tag in tagged.tags() {
        if out.title.is_none() {
            if let Some(title) = tag.title() {
                let title = title.trim().to_string();
                if !title.is_empty() {
                    out.title = Some(title);
                }
            }
        }
        if let Some(artist) = tag.artist() {
            push_unique(&mut out.artists, artist.into_owned());
        }
        for v in tag.get_strings(&ItemKey::TrackArtist) {
            push_unique(&mut out.artists, v.to_string());
        }
        if out.album.is_none() {
            if let Some(album) = tag.album() {
                let album = album.trim().to_string();
                if !album.is_empty() {
                    out.album = Some(album);
                }
            }
        }
        for v in tag.get_strings(&ItemKey::AlbumArtist) {
            push_unique(&mut out.album_artists, v.to_string());
        }
        if let Some(genre) = tag.genre() {
            push_unique(&mut out.genres, genre.into_owned());
        }
        for v in tag.get_strings(&ItemKey::Genre) {
            push_unique(&mut out.genres, v.to_string());
        }
        if out.track_number.is_none() {
            out.track_number = tag
                .get_string(&ItemKey::TrackNumber)
                .and_then(parse_u32_prefix);
        }
        if out.disc_number.is_none() {
            out.disc_number = tag
                .get_string(&ItemKey::DiscNumber)
                .and_then(parse_u32_prefix);
        }
        if out.year.is_none() {
            // ID3v2.4 stores dates in TDRC (RecordingDate); older files and
            // Vorbis comments may use YEAR/DATE instead.
            out.year = tag
                .get_string(&ItemKey::Year)
                .or_else(|| tag.get_string(&ItemKey::RecordingDate))
                .or_else(|| tag.get_string(&ItemKey::ReleaseDate))
                .and_then(parse_u32_prefix);
        }
        if !out.has_cover && !tag.pictures().is_empty() {
            out.has_cover = true;
        }
    }

    Ok(out)
}

/// Read all tags from an audio file using lofty.
pub fn read_tags(path: &Path) -> anyhow::Result<RawTags> {
    let file_type = FileType::from_path(path);
    let mut file = File::open(path)?;
    match file_type {
        Some(ft) => read_tags_from(&mut file, ft),
        None => Err(anyhow::anyhow!("unknown file type: {}", path.display())),
    }
}

/// Parse a ReplayGain dB value like "-6.5 dB", "-6.5 DB", "-6.5" or "+3.2dB".
fn parse_gain_db(value: &str) -> Option<f32> {
    let s = value.trim();
    // Strip a case-insensitive trailing "dB" unit.
    let s = if s.len() >= 2 && s.get(s.len() - 2..).is_some_and(|tail| tail.eq_ignore_ascii_case("dB")) {
        &s[..s.len() - 2]
    } else {
        s
    };
    let s = s.trim();
    s.parse().ok()
}

/// Parse a ReplayGain peak value like "0.85".
fn parse_peak(value: &str) -> Option<f32> {
    value.trim().parse().ok()
}

/// Read ReplayGain tags (track/album gain and peak) from an audio file.
/// Missing values fall back to `ReplayGain::EMPTY` defaults (0 dB / 1.0).
pub fn read_replaygain(path: &Path) -> anyhow::Result<ReplayGain> {
    let probe = Probe::open(path)?;
    let tagged = probe.read()?;
    let mut gain = ReplayGain::EMPTY;

    for tag in tagged.tags() {
        if let Some(v) = tag
            .get_string(&ItemKey::ReplayGainTrackGain)
            .and_then(parse_gain_db)
        {
            gain.track_gain = v;
        }
        if let Some(v) = tag
            .get_string(&ItemKey::ReplayGainTrackPeak)
            .and_then(parse_peak)
        {
            gain.track_peak = v;
        }
        if let Some(v) = tag
            .get_string(&ItemKey::ReplayGainAlbumGain)
            .and_then(parse_gain_db)
        {
            gain.album_gain = v;
        }
        if let Some(v) = tag
            .get_string(&ItemKey::ReplayGainAlbumPeak)
            .and_then(parse_peak)
        {
            gain.album_peak = v;
        }
    }
    Ok(gain)
}

/// Probe an already-open file with symphonia to get its duration in milliseconds.
///
/// Returns `None` when the container does not expose a frame count. The caller
/// owns the `File`; it is consumed here (symphonia takes ownership of the
/// stream), so the caller should seek it back to the start first if it will be
/// reused.
pub(crate) fn probe_duration_ms_from_file(ext: &str, file: File) -> Option<u64> {
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::probe::Hint;

    let mut hint = Hint::new();
    hint.with_extension(ext);

    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &symphonia::core::formats::FormatOptions::default(),
            &symphonia::core::meta::MetadataOptions::default(),
        )
        .ok()?;
    let format = probed.format;
    let track = format.tracks().first()?;
    let params = &track.codec_params;
    let frames = params.n_frames?;
    let rate = params.sample_rate? as u64;
    frames.checked_mul(1000)?.checked_div(rate)
}

/// Probe a file with symphonia to get its duration in milliseconds.
/// Returns None when the container does not expose a frame count.
pub fn probe_duration_ms(path: &Path) -> Option<u64> {
    let ext = path.extension()?.to_str()?;
    let file = File::open(path).ok()?;
    probe_duration_ms_from_file(ext, file)
}

/// Build a `Song` from file metadata, applying artist/genre normalization.
/// Falls back to the file name when the title tag is missing.
pub fn song_from_file(
    path: &Path,
    tags: RawTags,
    duration_ms: u64,
    date_added: i64,
    date_modified: i64,
    size: u64,
) -> Song {
    let file_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let title = tags
        .title
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| title_from_file_name(&file_stem));

    let artists = if tags.artists.is_empty() {
        vec!["Unknown".to_string()]
    } else {
        split_artists_multi(&tags.artists)
    };

    let album_artist = tags
        .album_artists
        .first()
        .map(|a| primary_artist(a))
        .filter(|a| !a.is_empty());

    let genres = split_genres_multi(&tags.genres);

    Song {
        id: 0, // assigned by the database
        path: path.to_path_buf(),
        title,
        track_number: tags.track_number.unwrap_or(0) as i32,
        disc_number: tags.disc_number.unwrap_or(0) as i32,
        year: tags.year.unwrap_or(0) as i32,
        size,
        duration_ms,
        date_added,
        date_modified,
        album_id: 0, // assigned by the database
        album: tags.album.unwrap_or_else(|| "Unknown Album".to_string()),
        album_artist,
        artists,
        genres,
        extension: path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default(),
        has_cover: tags.has_cover,
    }
}

/// Derive the display title from a file name: strip extension and leading
/// track numbers like "01 - Title.mp3" -> "Title".
pub fn title_from_file_name(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    static LEADING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = LEADING
        .get_or_init(|| regex::Regex::new(r"^\s*\d{1,3}\s*[-._ ]+\s*").unwrap());
    re.replace(&stem, "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_extension_detection() {
        assert!(is_audio_file(Path::new("song.mp3")));
        assert!(is_audio_file(Path::new("song.FLAC")));
        assert!(is_audio_file(Path::new("song.m4a")));
        assert!(!is_audio_file(Path::new("cover.jpg")));
        assert!(!is_audio_file(Path::new("noext")));
    }

    #[test]
    fn title_from_file_name_strips_track_prefix() {
        assert_eq!(title_from_file_name("01 - Title.mp3"), "Title");
        assert_eq!(title_from_file_name("12.Title.flac"), "Title");
        assert_eq!(title_from_file_name("Title.mp3"), "Title");
    }

    #[test]
    fn parses_tag_number_prefixes() {
        assert_eq!(parse_u32_prefix("3/12"), Some(3));
        assert_eq!(parse_u32_prefix("2021-05-04"), Some(2021));
        assert_eq!(parse_u32_prefix("07"), Some(7));
        assert_eq!(parse_u32_prefix("abc"), None);
    }

    #[test]
    fn parses_replaygain_values() {
        assert_eq!(parse_gain_db("-6.5 dB"), Some(-6.5));
        assert_eq!(parse_gain_db("-6.5"), Some(-6.5));
        assert_eq!(parse_gain_db("+3.2dB"), Some(3.2));
        assert_eq!(parse_gain_db("abc"), None);
        assert_eq!(parse_peak("0.85"), Some(0.85));
        assert_eq!(parse_peak(" 0.9 "), Some(0.9));
        assert_eq!(parse_peak("abc"), None);
    }
}
