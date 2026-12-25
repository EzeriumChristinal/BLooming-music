//! bm-ui — Rune UI layer for Booming Music.
//!
//! Material-styled UI built with Rune (GPU-rendered Rust UI framework),
//! calling bm-core directly (Rust-to-Rust, no JNI needed for UI data).
//!
//! Design goals:
//!   * Material Design via rune-kit semantic tokens
//!   * Optional Opencode theme switch
//!   * Memory-safe: bounded inputs, fixed iteration counts, no unbounded collections
//!   * Direct Rust-to-Rust calls to bm-core (no JNI round-trip for UI data)

use bm_core::model::Song;
use rune::color::Color;
use rune::{col, el, row, text, Cx, El};

/// Application state shared across frames.
#[derive(Default)]
pub struct AppState {
    pub songs: Vec<Song>,
    pub artists: Vec<String>,
    pub genres: Vec<String>,
    pub current_theme: Theme,
    pub now_playing: Option<String>,
}

/// Theme selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Material,
    Opencode,
}

/// Material Design color palette (simplified subset).
struct MaterialColors {
    background: Color,
    surface: Color,
    on_surface: Color,
    primary: Color,
    _on_primary: Color,
    _surface_variant: Color,
}

/// Build the Material-styled home screen.
pub fn home_view(_cx: &mut Cx<AppState>, s: &AppState) -> El {
    let colors = MaterialColors {
        background: Color::srgb_u8(250, 248, 255),
        surface: Color::WHITE,
        on_surface: Color::srgb_u8(26, 27, 33),
        primary: Color::srgb_u8(77, 92, 146),
        _on_primary: Color::WHITE,
        _surface_variant: Color::srgb_u8(226, 221, 244),
    };

    col()
        .w_full()
        .h_full()
        .fill(colors.background)
        .child(
            col()
                .gap(16.0)
                .child(top_app_bar(&colors))
                .child(text("Songs").color(colors.on_surface))
                .child(songs_list(s, &colors)),
        )
}

/// Top app bar with title and settings icon.
fn top_app_bar(colors: &MaterialColors) -> El {
    row()
        .w_full()
        .child(text("BLooming music").color(colors.on_surface))
        .child(el().w_full())
        .child(el().key("settings").size(40.0, 40.0).fill(colors.primary))
}

/// Render the song list.
fn songs_list(s: &AppState, colors: &MaterialColors) -> El {
    let mut list = col().gap(8.0).w_full();
    for song in &s.songs {
        list = list.child(
            row()
                .w_full()
                .fill(colors.surface)
                .child(
                    col()
                        .gap(4.0)
                        .child(text(&song.title).color(colors.on_surface))
                        .child(text(song.artists.join(", ")).color(colors.on_surface)),
                )
                .child(el().w_full())
                .child(text("▶").color(colors.primary)),
        );
    }
    list
}

/// Create initial AppState from bm-core data.
pub fn initial_state() -> AppState {
    AppState {
        songs: vec![],
        artists: vec![],
        genres: vec![],
        current_theme: Theme::default(),
        now_playing: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_state_defaults() {
        let state = AppState::default();
        assert!(state.songs.is_empty());
        assert_eq!(state.current_theme, Theme::Material);
        assert!(state.now_playing.is_none());
    }
}
