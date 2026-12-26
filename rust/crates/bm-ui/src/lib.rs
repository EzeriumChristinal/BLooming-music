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
use rune::{col, el, row, text, Cx, El, GrowthSpec, ScrollSpec};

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

/// Opencode-style dark theme color palette.
struct OpencodeColors {
    background: Color,
    surface: Color,
    on_surface: Color,
    primary: Color,
    _on_primary: Color,
    _surface_variant: Color,
}

/// Shared interface so Material and Opencode palettes can be passed to the
/// same view builders without duplicating layout code.
trait ThemeColors {
    fn background(&self) -> Color;
    fn surface(&self) -> Color;
    fn on_surface(&self) -> Color;
    fn primary(&self) -> Color;
}

impl ThemeColors for MaterialColors {
    fn background(&self) -> Color { self.background }
    fn surface(&self) -> Color { self.surface }
    fn on_surface(&self) -> Color { self.on_surface }
    fn primary(&self) -> Color { self.primary }
}

impl ThemeColors for OpencodeColors {
    fn background(&self) -> Color { self.background }
    fn surface(&self) -> Color { self.surface }
    fn on_surface(&self) -> Color { self.on_surface }
    fn primary(&self) -> Color { self.primary }
}

/// Build the home screen, honoring the current theme.
pub fn home_view(_cx: &mut Cx<AppState>, s: &AppState) -> El {
    let colors: &dyn ThemeColors = match s.current_theme {
        Theme::Material => &MaterialColors {
            background: Color::srgb_u8(250, 248, 255),
            surface: Color::WHITE,
            on_surface: Color::srgb_u8(26, 27, 33),
            primary: Color::srgb_u8(77, 92, 146),
            _on_primary: Color::WHITE,
            _surface_variant: Color::srgb_u8(226, 221, 244),
        },
        Theme::Opencode => &OpencodeColors {
            background: Color::srgb_u8(24, 24, 27),
            surface: Color::srgb_u8(32, 32, 36),
            on_surface: Color::srgb_u8(235, 235, 240),
            primary: Color::srgb_u8(99, 102, 241),
            _on_primary: Color::WHITE,
            _surface_variant: Color::srgb_u8(58, 58, 64),
        },
    };

    col()
        .w_full()
        .h_full()
        .fill(colors.background())
        .child(
            col()
                .gap(16.0)
                .min_h(0.0)
                .child(top_app_bar(colors, s))
                .child(text("Songs").color(colors.on_surface()))
                .child(
                    col()
                        .scroll(ScrollSpec { stick_bottom: false })
                        .grow(1.0)
                        .child(songs_list(s, colors)),
                ),
        )
}

/// Top app bar with title and theme toggle.
fn top_app_bar(colors: &dyn ThemeColors, s: &AppState) -> El {
    let _is_opencode = matches!(s.current_theme, Theme::Opencode);

    row()
        .w_full()
        .child(text("BLooming music").color(colors.on_surface()))
        .child(el().w_full())
        .child(
            el()
                .key("theme-toggle")
                .size(32.0, 32.0)
                .fill(colors.primary())
                .on_press(move |s: &mut AppState| {
                    s.current_theme = match s.current_theme {
                        Theme::Material => Theme::Opencode,
                        Theme::Opencode => Theme::Material,
                    };
                }),
        )
        .child(el().key("settings").size(40.0, 40.0).fill(colors.primary()))
}

/// Render the song list with row virtualization so scrolling huge libraries
/// stays cheap: only rows intersecting the viewport (plus overscan) are built.
fn songs_list(s: &AppState, colors: &dyn ThemeColors) -> El {
    let surface = colors.surface();
    let on_surface = colors.on_surface();
    let primary = colors.primary();

    col()
        .key("songs")
        .growth(GrowthSpec::default())
        .gap(8.0)
        .w_full()
        .virtual_rows(
            s.songs.len(),
            56.0,
            |_s: &AppState, i| format!("song-{}", _s.songs[i].id).into(),
            move |s: &AppState, i| {
                let song = &s.songs[i];
                row()
                    .w_full()
                    .fill(surface)
                    .child(
                        col()
                            .gap(4.0)
                            .child(text(&song.title).color(on_surface))
                            .child(text(song.artists.join(", ")).color(on_surface)),
                    )
                    .child(el().w_full())
                    .child(text("▶").color(primary))
            },
        )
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
