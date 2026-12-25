//! Rune Material home screen spike.
//!
//! Verifies Rune compiles for Android and renders a Material-styled home
// screen using plain Rust view functions and rune primitives. Song data
// is sourced from bm-core directly (Rust-to-Rust, no JNI).

use rune_core::color::Color;

use rune::{col, el, row, text, Cx, El};

/// Application state shared across frames.
#[derive(Default)]
pub struct AppState {
    pub songs: Vec<Song>,
}

/// A song displayed in the home screen list.
#[derive(Clone, Default)]
pub struct Song {
    pub title: String,
    pub artist: String,
}

/// Material Design color palette (simplified subset).
struct MaterialColors {
    background: Color,
    surface: Color,
    on_surface: Color,
    primary: Color,
    on_primary: Color,
}

/// Build the Material-styled home screen.
pub fn home_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let colors = MaterialColors {
        background: Color::srgb_u8(250, 248, 255),
        surface: Color::WHITE,
        on_surface: Color::srgb_u8(26, 27, 33),
        primary: Color::srgb_u8(77, 92, 146),
        on_primary: Color::WHITE,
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
                        .child(text(&song.artist).color(colors.on_surface)),
                )
                .child(el().w_full())
                .child(text("▶").color(colors.primary)),
        );
    }
    list
}
