# Rune UI Framework Integration Design

Date: 2026-12-25
Author: mavis
Status: Draft (awaiting user review)
Branch: rune-experiment

## Problem

The app currently uses Jetpack Compose for its UI. The product wants to evaluate Rune
(github.com/anomalyco/rune), a native GPU-rendered Rust UI framework, as the UI toolkit,
with Material Design on top and an optional Opencode-style look as a theme switch.

The Rust core (`bm-core`) is already exposed via JNI to the Kotlin app. Moving the UI to
Rust (Rune) lets the UI call `bm-core` directly (Rust-to-Rust) instead of through JNI,
and keeps Material Design through `rune-kit` semantic tokens with `themes/opencode` as
an alternative theme.

## Scope

In scope:
- Add Rune as a Rust dependency for an Android UI module
- Verify Rune compiles for `aarch64-linux-android` with the project NDK
- Verify `bm-core` is callable directly from Rune views (Rust-to-Rust, no JNI)
- Implement a Material-styled Rune home screen (`rune-kit` tokens, Material colors/type)
- Add `themes/opencode` theme switch (Material vs Opencode look)
- Headless verification: render home screen to PNG, dump element tree

Out of scope (this experiment):
- Full rewrite of all Compose screens (settings, player, tag editor, etc.)
- Removing Jetpack Compose or the JNI layer (`bm-jni` stays for any screens still on Compose)
- Changing `bm-core` itself

## Approach

Rune will be added as a new Rust crate `bm-ui` (or similar) in `rust/crates/`, depending
on `bm-core` directly and on `rune` + `rune-kit`. It exposes a small C ABI / JNI entry
point that the existing Kotlin app can launch (or the app can start a Rune Activity for
the home screen only, keeping Compose for everything else during the experiment).

Rune views are plain Rust: `fn view(s: &AppState, cx: &mut Cx<AppState>) -> El`. State is
a plain Rust struct; handlers mutate it with `&mut S` between frames; keyed retained `El`
tree diffs retarget spring tracks.

### Theme strategy
- `rune-kit` provides semantic tokens (`Palette`, `Elevation`, `Type`, `Radius`, `Motion`)
- Material theme: build a `rune-kit` `Kit` from Material Design color tokens
- Opencode theme: reuse `themes/opencode` from the Rune repo (or a local port)
- Theme switch persists a preference; home screen rebuilds with the new kit

### Data flow
```
Rune view (Rust) -> bm-core methods directly (Rust-to-Rust) -> SQLite index
                 -> JNI (bm-jni) only for Compose screens still on Kotlin
```

## Alternatives considered

| Option | Description | Verdict |
|--------|-------------|---------|
| A: Full Rune rewrite | Replace Compose with Rune, Material via rune-kit tokens | Recommended — cleanest long-term, single language |
| B: Rune shell + Compose interop | Rune for home/settings, Compose for rest | Rejected — two frameworks, bridging complexity |
| C: Rune module per screen | Rune screens embedded as Android custom views | Rejected — fragmented UI, inconsistent theming |

## Risks & mitigation

| Risk | Mitigation |
|------|------------|
| Rune Android maturity | Spike first: compile for `aarch64-linux-android`, run a trivial view on device |
| bm-core interop | Call bm-core directly from Rune (Rust-to-Rust); fall back to JNI if needed |
| Theme quality | rune-kit semantic tokens map cleanly to Material tokens |
| Experiment scope creep | Limit this experiment to home screen only; Compose stays for everything else |

## Testing

- `cargo test -p bm-ui` (memory-safe bounded tests for the UI module)
- Headless Rune render of home screen to PNG; assert non-empty output and bounded RSS
- Existing `memory_safe` (bm-core) tests still pass — no core changes

## Timeline

This is an experiment. First spike (Rune Android compile + bm-core interop) must succeed
before any screen is rewritten. If the spike fails, the experiment is abandoned and the
app stays on Jetpack Compose.
