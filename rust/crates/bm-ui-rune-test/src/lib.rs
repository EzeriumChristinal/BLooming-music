//! Rune Android spike — minimal view to verify Rune compiles for Android.

use rune::prelude::*;

pub fn spike_view() -> El {
    el().key("spike").size(100.0, 100.0).fill(rune::color::Color::WHITE)
}
