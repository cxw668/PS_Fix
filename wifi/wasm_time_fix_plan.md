# WASM `time not implemented` Panic — Fix Plan

## Root Cause
The web build panics at runtime with `time not implemented on this platform` because several files in `crates/ui-egui` use `std::time::Instant::now()` directly in code paths that execute on `wasm32`. The `std::time` module is not implemented for the wasm32 target.

The project already depends on `web-time` crate (in workspace Cargo.toml), which provides cross-platform monotonic time:
- `std::time::Instant` on native targets
- `performance.now()` on wasm32

---

## Files Requiring Fixes (15 files in crates/ui-egui)

| File | Lines | Issue | Fix |
|------|-------|-------|-----|
| `src/app/frame.rs` | 92 | `std::time::Instant::now()` passed to `prefs_ui::tick` | Replace with `web_time::Instant::now()` |
| `src/canvas/background_redraw.rs` | 72, 80 | `std::time::Instant::now()` for deadline timing | Replace with `web_time::Instant::now()` |
| `src/canvas/cam_preview.rs` | 298, 306 | `std::time::Instant::now()` for 300s deadline | Replace with `web_time::Instant::now()` |
| `src/canvas/gpu_canvas/budget.rs` | 169, 174, 193, 205 | `use std::time::{Duration, Instant}` inside function | Replace with `web_time::{Duration, Instant}` |
| `src/canvas/paint_thread.rs` | 249, 253 | `Instant::now()` for deadline calculation | Replace with `web_time::Instant::now()` |
| `src/dialogs/caf_ui.rs` | 16, 232 | `use std::time::Instant` + `Instant::now()` | Replace with `web_time::Instant` |
| `src/dialogs/filter_preview_worker.rs` | 139, 144 | `std::time::Instant::now()` for 5s deadline | Replace with `web_time::Instant::now()` |
| `src/dialogs/select_mask_ui.rs` | 14, 234 | `use std::time::Instant` + `Instant::now()` | Replace with `web_time::Instant` |
| `src/dialogs/vp_ui.rs` | 10, 385 | `use std::time::Instant` + `Instant::now()` | Replace with `web_time::Instant` |
| `src/home_recent_ui.rs` | 64, 90 | `std::time::Instant::now()` for disk stamp | Replace with `web_time::Instant::now()` |
| `src/panels/brush_preview.rs` | 219 | `std::time::Instant::now()` | Replace with `web_time::Instant::now()` |
| `src/prefs/prefs_ui/save.rs` | 3 | `use std::time::Instant` — verify usage | Likely replace with `web_time::Instant` |
| `src/text/cjk_fonts.rs` | 56, 58 | `std::time::Instant::now()` + `SystemCandidates` | Replace with `web_time::Instant::now()` |
| `src/tools/cas_transform.rs` | 316, 318 | `std::time::Instant::now()` for 20s deadline | Replace with `web_time::Instant::now()` |

---

## Files Already Correctly Gated (No Fix Needed)

- `crates/engine-core/src/scratch.rs` — native-only `Runtime` module with `#[cfg(not(target_arch = "wasm32"))]`
- `crates/engine-core/src/link_watch.rs:35-45` — native-only `stamp()` with wasm stub returning `None`
- `crates/raster/src/spill.rs` — uses `std::time` but in native-only background thread
- `crates/io/src/psd_gate.rs` — gated with `#[cfg(any(test, not(target_arch = "wasm32")))]` for `Duration` only
- `crates/io/src/pdf_editable.rs` — uses `Duration` only (no `Instant`)
- `crates/io/src/pdf_import.rs` — uses `Duration` only
- `crates/gpu/src/health.rs:17-18` — gated `use std::time::{Duration, Instant}` with `#[cfg(not(target_arch = "wasm32"))]`
- `crates/ui-egui/src/panels/actions/playback.rs` — already uses `web_time::Instant` ✓

---

## Fix Strategy

For each affected file in `crates/ui-egui` (code that runs on wasm):

1. **Add import:** `use web_time::{Duration, Instant};`
2. **Replace usages:**
   - `std::time::Instant::now()` → `Instant::now()`
   - `std::time::Duration` → `Duration`
   - `std::time::Instant` → `Instant` (in type annotations)

Note: `web_time::Duration` and `web_time::Instant` are re-exports of `std::time` equivalents on native, so the API is identical.

---

## Verification Steps

```bash
# 1. Build web target
cd apps/photocraft-web && trunk build --release

# 2. Run in browser or headless to confirm no panic

# 3. Run native build (no regressions)
cargo build -p photocraft

# 4. Run UI tests
cargo test -p photocraft-ui-egui
```

---

## Priority Order

1. **High impact** (frame loop, canvas rendering):
   - `src/app/frame.rs`
   - `src/canvas/background_redraw.rs`
   - `src/canvas/cam_preview.rs`
   - `src/canvas/gpu_canvas/budget.rs`
   - `src/canvas/paint_thread.rs`

2. **Dialogs & panels** (user interactions):
   - `src/dialogs/caf_ui.rs`
   - `src/dialogs/filter_preview_worker.rs`
   - `src/dialogs/select_mask_ui.rs`
   - `src/dialogs/vp_ui.rs`
   - `src/panels/brush_preview.rs`

3. **Utilities**:
   - `src/home_recent_ui.rs`
   - `src/prefs/prefs_ui/save.rs`
   - `src/text/cjk_fonts.rs`
   - `src/tools/cas_transform.rs`