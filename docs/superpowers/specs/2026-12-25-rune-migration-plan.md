# Rune UI Migration Plan — Experiment to Production

Date: 2026-12-25
Branch: rune-experiment
Status: Planning

## Goal

Replace Jetpack Compose UI with Rune (native GPU-rendered Rust UI framework) as the primary
UI toolkit for Booming Music, with Material Design tokens and an optional Opencode theme.

## Architecture

### Crates
- bm-core — existing: library scanning, SQLite index, decoding, shuffle/sort/queue (no changes)
- bm-jni — existing: JNI bindings for Kotlin <-> Rust (stays for Compose screens during transition)
- bm-ui — new: Rune UI layer depending on bm-core + rune + rune-kit

### Data Flow (Rune screens)
Kotlin Activity -> JNI -> bm-ui (Rust) -> bm-core (Rust, direct) -> SQLite
Kotlin Activity <- JNI <- bm-ui (Rust, callbacks) <- bm-core (Rust)

### Screen Ownership (incremental migration)
| Screen | Current | Target | Phase |
|--------|---------|--------|-------|
| Home | Compose | Rune | 3 |
| Settings (appearance, playback, library, network, advanced) | Compose | Rune | 4 |
| Now Playing | Compose | Rune | 5 |
| Library (artists, albums, genres, songs) | Compose | Rune | 6 |
| Tag Editor, Backup, Onboard, etc. | Compose | Compose (stay) | — |

## Phase Plan

### Phase 0 — Spike (DONE)
- [x] Rune compiles for aarch64-linux-android
- [x] Material home screen view compiles
- [x] Design doc written

### Phase 1 — Infrastructure
- [ ] Add bm-ui crate to workspace with rune, rune-kit, bm-core deps
- [ ] Configure Android NDK toolchain for Rune (wgpu, taffy, parley, etc.)
- [ ] Build Rust state model (AppState with songs, artists, genres, albums, now-playing)
- [ ] Build theme system (Material + Opencode rune-kit kits)
- [ ] Build base components (top app bar, song row, list, card, button)
- [ ] Build JNI bridge: Kotlin launches Rune UI, passes initial data, receives callbacks

### Phase 2 — Home Screen (Production Quality)
- [ ] Port spike to production bm-ui home screen
- [ ] Wire bm-core song queries directly (no JNI round-trip)
- [ ] Add pull-to-refresh, empty state, error state
- [ ] Headless render test: render to PNG, assert bounded RSS

### Phase 3 — Settings Screens
- [ ] Appearance (theme, UI scale, language)
- [ ] Playback (crossfade, gapless, ReplayGain)
- [ ] Library (folders, whitelist, blacklist)
- [ ] Network (Last.fm, ListenBrainz, scrobbling)
- [ ] Advanced (rotation lock, trash, etc.)

### Phase 4 — Now Playing + Player
- [ ] Now playing screen with album art, playback controls
- [ ] Queue management
- [ ] Playback state binding (play/pause, seek, duration)

### Phase 5 — Library Screens
- [ ] Artists list with multi-artist support
- [ ] Albums list with grouping
- [ ] Genres list
- [ ] Songs list with search

### Phase 6 — Testing & Optimization
- [ ] Rust unit tests for all UI components (memory-safe, bounded)
- [ ] Headless render tests for every screen
- [ ] Performance benchmarks: frame time, memory, allocation
- [ ] OOM prevention: fixed input sizes, no unbounded collections
- [ ] Clippy clean, fmt clean

### Phase 7 — Compose Removal
- [ ] Remove Compose dependencies for migrated screens
- [ ] Update AndroidManifest (remove Compose activities where replaced)
- [ ] Update build.gradle (remove Compose deps where safe)

### Phase 8 — Phone Regression Testing
- [ ] Install debug APK on phone
- [ ] Launch app, navigate all Rune screens
- [ ] Verify no crashes, no visual glitches
- [ ] Verify library scan works
- [ ] Verify playback works

## Risks & Mitigation

| Risk | Mitigation |
|------|------------|
| Rune Android maturity | Spike proven: compiles for aarch64-linux-android |
| wgpu on Android (Vulkan) | Test on physical device (arm64-v8a) |
| bm-core interop | Direct Rust calls verified; JNI fallback available |
| Memory/leaks | Bounded tests, RSS caps, headless render tests |
| Theme quality | rune-kit semantic tokens + Material color mapping |
| Scope creep | One screen at a time; Compose stays for unmigrated screens |

## Testing Strategy

### Unit Tests (Rust)
- Every component: render with fixed input, assert output structure
- RSS sampling: assert bounded below 400 MiB cap
- No unbounded loops or collections

### Headless Render Tests
- Render every screen to PNG
- Assert non-empty output
- Assert visual regression (stable pixel hash)

### Integration Tests (Phone)
- Install debug APK
- Navigate all screens
- Verify library scan works
- Verify playback works

## Performance Targets

| Metric | Target |
|--------|--------|
| Frame time | < 16ms (60 FPS) |
| RSS growth per screen | < 50 MiB |
| Cold start | < 2s |
| Memory ceiling | < 400 MiB |

## Definition of Done (Experiment → Production)

- [ ] All Compose screens migrated or intentionally kept
- [ ] cargo test -p bm-ui passes (memory-safe)
- [ ] cargo clippy -p bm-ui clean
- [ ] cargo fmt -p bm-ui clean
- [ ] Phone regression test passes
- [ ] No OOM, no crashes, no visual regressions
- [ ] Documented in AGENTS.md
