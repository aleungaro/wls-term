# Changelog

Notable highlights for each release of **wls-term** (formerly `niri-term`).

## v1.19.0 (2026-12-29)
- **Critical Reliability & Safety Fixes:**
  - Fixed Wayland flush retry exhaustion render deadlock: `wayland_flush_needed` is never cleared while `conn.flush()` still returns `WouldBlock`; when the `dup_fd` write source hits the 64-retry anti-spin cap (or fallback), it transitions cleanly to a slow capped backoff timer (`16ms → 64ms → 250ms`) until `Flushed` or fatal `Failed`.
  - Fixed `O(N²)` UTF-8 re-validation on non-UTF-8 `~/.XCompose` files: validates once with `std::str::from_utf8()`, trims at most 3 trailing incomplete UTF-8 bytes from the 64 KiB cap, and decodes interior invalid UTF-8 in `O(N)` via `String::from_utf8_lossy()` without discarding valid compose mappings after the bad byte.
  - Made `App::write_pty()` atomic at the queue cap (`data.len() <= available`), dropping an entire sequence with a rate-limited `log_warn!` instead of slicing escape/SGR-mouse/UTF-8 sequences mid-stream.
  - Fixed stale incremental search state after resize, zoom, scale change, or scrollback shrink by marking `search.dirty = true` in `update_grid_geometry()` and `reload_config()` and recomputing at the start of `step_search_match()`.
  - Moved saved alt-screen primary `hyperlink_store` and `grapheme_store` eviction into `Terminal::advance_evicted_rows()` so `set_max_scrollback()` while on the alternate screen evicts stale scrollback metadata too.
  - Checked `waitpid(mid_pid)` exit status (`WIFEXITED && WEXITSTATUS == 0`) in `spawn_detached_sibling()` so grandchild fork failures return `Err`.
  - Aligned `.github/workflows/release.yml` with `ci.yml` (added `.SRCINFO` and `wls-term.1` version parity checks, `cargo-deny`, and post-`sed` `SRC_SHA256` verification on `PKGBUILD` and `.SRCINFO`).
- **Suite Theme Cohesion, Reload Ergonomics & Cross-Suite Urgency:**
  - Auto-loads optional `~/.config/wls/theme.conf` (or `$XDG_CONFIG_HOME/wls/theme.conf`) before user config so `wls-theme dark|light` works out of the box, with unified theme parsing (case-insensitive keys, warn+ignore unknown suite tokens, whitespace-preceded inline `#` comments keeping `#RRGGBB`/`#RRGGBBAA`).
  - Added automatic light-mode readability: when resolved `background` has relative luminance `> 0.5`, unconfigured `ANSI_16` entries switch to a high-contrast Catppuccin Latte-style `ANSI_16_LIGHT` palette and text selection switches to `SELECTION_BG_LIGHT`/`SELECTION_FG_LIGHT`.
  - Added `SIGHUP` to `signalfd` as live config reload alongside `SIGUSR1` (so `pkill -HUP wls-term` reloads safely instead of killing open shells, while resetting/unblocking `SIGHUP` in child `pre_exec`), and reused warm `FontRenderer` caches on color-only reloads when font path/env did not change.
  - Wired end-to-end unfocused `BEL → xdg-activation-v1` urgency using `ActivationState`, so unfocused terminal bells mark windows urgent in `wls-wm` and light the urgent badge in `wls-topbar`.
- **Semantic Prompt Navigation (`OSC 133`):**
  - Tracks `OSC 133;A` prompt-start monotonic rows in a lazily boxed bounded ring buffer (capped at `2048` entries, preserving `size_of::<Cell>() == 12`, `size_of::<Terminal>() <= 680`, and `size_of::<RasterizedGlyph>() == 24`) and binds `Ctrl+Shift+Up` / `Ctrl+Shift+Down` to jump between prompts cleanly on the primary screen.

## v1.18.0 (2026-12-27)
- **Suite Harmony, Smart SSD Topbar & Shared Theme (`theme = <path>`):**
  - Aligned default dark palette (`#14171E` bg / `#DCE3F0` fg / `#7FC8FF` accent), unified case-insensitive boolean parsing (`true|false|on|off|yes|no|1|0`), `-v`/`-V`/`--version`, `--check-config`, `$WLS_TERM_CONFIG`, and `~/.config/wls-term/config[.conf]` fallback across the `wls` suite.
  - Bound `zxdg_decoration_manager_v1` and added `topbar = auto` (default), automatically hiding the CSD header bar under SSD compositors (`wls-wm`) and showing it under CSD/floating compositors; when hidden, `Ctrl+Shift+F` and `Ctrl+Shift+O` render a compact bottom overlay strip on the canvas.
  - Added `theme = <path>` include (depth = 1, `~/` expansion, flat `bg`/`fg`/`accent`/`muted`/`border` `#RRGGBB`/`#RRGGBBAA` tokens, post-`theme` key overrides, strict 8-hex-digit validation preserving presets like `charcoal`, and atomic `SIGUSR1` reload).
- **Daily-Driver UX & Idle Memory Reclamation:**
  - Added `Ctrl+Shift+N` detached same-CWD sibling window spawning (`OSC 7` → `/proc/<fg_pid>/cwd` → shell CWD fallback, double-fork zero-zombie, `SYS_close_range`, preserves `--config`).
  - Added `Ctrl+Shift+O` keyboard URL hint picker over visible `OSC 8` + plain-text `http(s)://` URLs with strictly prefix-free 1–2 char badges, top-edge wrapped URL clamping, `Shift` to copy, PTY-mutation invalidation, and `0` idle overhead.
  - Added idle memory reclamation: one-shot SHM `retired_buffers` cleanup timer (`0.0` idle wakeups/sec once drained), `FontRenderer::recompute_metrics()` shrinking `raster_scratch` above `64 KiB`, and immediate unpreserved `alt_cells_cache` drop on `?1049l`/`?1047l`.
  - Upgraded `--features bench` (`src/bench.rs`) to all 15+ `BENCHMARKS.md` KPIs (`min`/`median`/`p95` + `--bench-json`) with non-UTF-8-safe `detect_bench_mode()` delimiter parsing.
- **Security, Signal, Wayland & Font Hardening:**
  - Retained `CliOverrides` across atomic `SIGUSR1` reloads (validating `FontRenderer::with_font()` before mutating state so `--no-osc52` and CLI flags are never clobbered); added clean `SIGTERM`/`SIGINT` `signalfd` shutdown signaling `-child_pid` (`SIGHUP`) and async-signal-safe `pre_exec` signal unblocking for `xdg-open`/`fc-match` children.
  - Added zero-dependency `WLS_TERM_LOG` (`--verbose`) with zero-alloc level parsing and bounded `512`-char control/ESC/CRLF/Bidi log sanitization.
  - Validated `WLS_TERM_FONT` and `fc-match` results via `Face::parse()` (preventing bitmap/corrupt font aborts), raised `Owned` CJK fallback cap to `24 MiB`, hardened multi-seat Wayland keyboard/pointer/clipboard failover & stale-event filtering, and guarded dup-fd `Interest::WRITE` flush retries against `readiness.error` and redundant wakeups.
  - Shipped `extra/config.example` (installed to `/usr/share/wls-term/config.example`), updated manpage/README/CI/Release workflows, and expanded test coverage to 250 unit tests including a 2,500-iteration `BoundedVteParser` fuzz test and mid-chunk `grid_op_budget == 0` alt-screen exit regression test.

## v1.17.2 (2026-12-27)
- **Zero-Overhead Grapheme Flag Optimization (`CELL_HAS_GRAPHEME`):**
  - Claimed unused bit 12 (`CELL_HAS_GRAPHEME: u16 = 1 << 12`, `0 B` added to `Cell` or `Terminal`) and folded grapheme overwrite cleanup into the existing wide-cell bitmask check in `print_ascii_fast`, `record_hyperlink_ascii_fast`, `print_with_width`, `clear_wide_overlap_at_cold`, `widen_last_grapheme`, `narrow_last_grapheme`, and `selected_text`, eliminating 100% of spurious `BTreeMap::remove` lookups on non-grapheme cells.
  - Added an `O(N)` `BTreeMap::clear()` fast path in `GraphemeOverflowStore::clear_rows` (eliminating `Vec` allocation and per-key tree rebalancing on full-screen `CSI 2 J` redraws) and replaced `get` + `insert` with in-place `get_mut` in `GraphemeOverflowStore::append_codepoint`.
  - Updated `BENCHMARKS.md` and `README.md` with `v1.17.2` locked `2.60 GHz` benchmark progression.

## v1.17.1 (2026-12-26)
- **Security, Protocol & Performance Hardening:**
  - Replaced `GraphemeOverflowStore`'s `HashMap` full-scan operations with an ordered `BTreeMap<(u64, u16), Box<str>>` with `O(log N)` front eviction, range-scoped `clear_range`/`clear_rows`/`shift_scroll_up`/`shift_scroll_down`, and `grid_op_budget` accounting to eliminate CPU-amplification DoS.
  - Kept `GraphemeOverflowStore` coordinates synchronized across `CSI P` (DCH), `CSI @` (ICH), `clear_wide_overlap_at_cold`, `widen_last_grapheme`/`narrow_last_grapheme`, wrap-padding, and alt-screen/clipped `Terminal::resize`.
  - Sanitized `zwp_text_input_v3.commit_string` (16 KiB cap, stripping control/ESC/CR/LF and Bidi `Cf` characters, UTF-8-boundary-safe PTY queue truncation), gated IME events on active `entered && enabled` state + `Done` serial validation, flushed Wayland connection after `commit()`, remapped preedit cursor byte offsets accurately across stripped characters, and skipped zero-width combining marks in inline preedit rendering.
  - Deferred live scrollback search recomputation to once-per-frame in `draw()` (avoiding synchronous scans on every PTY read and empty-query full redraws) and replaced naive search with linear-time KMP matching in `Terminal::search_text()`.
  - Cached `/proc/sys/kernel/hostname` once in `OnceLock` and skipped hostname reads for empty/`localhost` `OSC 7` URIs.
  - Role-grouped `FALLBACK_FONT_GROUPS` so CJK is never starved by Latin fonts, deduplicated fallback fonts by `(dev, ino)` without `canonicalize()`, capped aggregate `FontBacking::Owned` fallback memory at 8 MiB, eliminated per-frame heap allocation for `GlyphBatch::fallback_faces`, and wrapped `DragOffer` in an RAII guard so timed-out/cancelled DnD offers never leak.

## v1.17.0 (2026-12-26)
- **Tier 3 Strategic IME, Grapheme Cluster Fidelity & Multi-Font Fallback:**
  - **Native Wayland IME (`zwp_text_input_v3`):** Bound `zwp_text_input_manager_v3` per seat with double-buffered `preedit_string`/`commit_string`/`done` handling, logical cursor-rectangle reporting for IME candidate windows, and cold-path inline underlined preedit rendering at the cursor cell (`0` overhead when no IME is active).
  - **Sparse `GraphemeOverflowStore`:** Added a lazily boxed `(mono_row, col) -> Box<str>` overflow store (preserving `size_of::<Cell>() == 12`, `size_of::<Terminal>() <= 680`, and zero allocation on ASCII) that retains full multi-codepoint combining marks, ZWJ emoji sequences, skin-tone modifiers, variation selectors, and regional flags for lossless clipboard selection copy, with bounded eviction on overwrite, erase, scrollback eviction, resize, and `RIS`.
  - **Multi-Font Fallback Chain:** Upgraded `FontRenderer` from a single fallback file to a lazy, deduplicated, RSS-bounded (`<= 6` files) multi-font fallback chain covering broad Unicode monospace, symbols/math, and CJK fonts without adding any new crates (strict 6-crate ceiling preserved; `ttf-parser` → `read-fonts` migration remains deferred pending crates.io dependency update).

## v1.16.0 (2026-12-26)
- **Tier 2 Performance, Daily-Driver UX & Reproducible Benchmarks:**
  - **Renderer & Rasterizer Optimizations:** Eliminated full-repaint framebuffer double-write in `render_frame_into()` (margins painted directly; Pass 1 paints all visible column runs including `default_bg`) and reused a persistent `raster_scratch: Vec<f32>` buffer across `FontRenderer` / `GlyphBatch` / `CoverageBuilder` (`0` per-glyph heap allocations during rasterization).
  - **`CELL_WRAP`-Aware Resize Line Reflow:** Primary-screen column resizes now unwrap and re-wrap soft-wrapped logical lines, tracking cursor and saved-cursor coordinates, preserving wide-char wrap-padding invariants, and pushing top overflow rows into scrollback (alt-screen remains cropped for TUI fidelity).
  - **Incremental Scrollback Search (`Ctrl+Shift+F`):** Zero-idle-RSS lazy search across scrollback and live grid (`Enter`/`Down`/`Ctrl+N` next, `Shift+Enter`/`Up`/`Ctrl+P` previous, `Esc` exit) with cold-path match highlighting and topbar query/counter display.
  - **`OSC 7` Working Directory Support:** Parses validated local `file://[host]/path` URIs (with `%XX` decoding and host/control-char filtering) for instant topbar CWD updates ahead of `/proc/<pid>/cwd` fallback.
  - **Wayland Drag-and-Drop Path Pasting:** Accepts `text/uri-list` and plain text drops via bounded non-blocking pipes, converting `file://` URIs into shell-escaped local paths.
  - **`SIGUSR1` Live Config Reload:** Non-blocking Linux `signalfd(SIGUSR1)` event source reloads colors, ANSI palette, cursor style/color, font/size, padding, scrollback cap, topbar, and `OSC 52` live without restarting the shell.
  - **Reproducible Benchmark Harness:** Checked in `src/bench.rs` behind `--features bench` (`cargo run --release --features bench -- --bench` / `--bench-mem`, `0 B` overhead in default release builds).

## v1.15.2 (2026-12-26)
- **Tier 1 Hardening, Input & VT Fixes:**
  - Hardened `DeadKeyComposer::load_default()` with non-blocking regular-file `OpenOptions` (`O_NONBLOCK | O_CLOEXEC | O_NOCTTY`), 64 KiB cap, and UTF-8-safe truncation; added unmapped dead-key fallback (e.g. `~/` and `'s` on US-Intl); added `Num_Lock`/`Scroll_Lock`/`ISO_Level5_Shift`/`Mode_switch` to `is_modifier_keysym()`; reset composer in `release_keyboard_for_seat()`.
  - Rejoined `params[1..]` with `;` for `OSC 0`/`OSC 2` titles and answered `OSC 4` color queries for indices `16..=255`.
  - Returned POSIX `127`/`126` on `execvpe` failure and used `format_proc_path` in `find_process_in_pgrp()`.
  - Unified multi-distro primary font paths with `Face::parse` validation and added NixOS `fc-match` path.
  - Updated `README.md`, `BENCHMARKS.md`, and `extra/wls-term.1` with `wls-wm`/`wls-topbar` integration, `XCOMPOSEFILE`, and accurate middle-click primary-selection docs; added `.SRCINFO`/manpage version checks and `cargo clippy` to CI.

## v1.15.1 (2026-12-19)
- **Phase 3 Release Checksum Automation:** Updated `.github/workflows/release.yml` to compute the real tag-tarball SHA-256 checksum and attach an AUR-ready `PKGBUILD` to GitHub Releases.

## v1.15.0 (2026-12-19)
- **Phase 2 Performance & Cross-Distro Polish:**
  - Replaced `format!("/proc/{pid}/...")` heap allocations in `read_display_cwd()` and `read_session_comm()` with zero-alloc stack buffer formatting (`format_proc_path()`).
  - Added multi-distro fallback font paths (`FALLBACK_FONT_PATHS` covering Arch, Debian/Ubuntu, Fedora, and Alpine) in `src/render/font.rs`.

## v1.14.1 (2026-12-15)
- **Dead-Key & `~/.XCompose` Composition Support:** Added pure-Rust `DeadKeyComposer` supporting US-International / Latin dead keys (`dead_acute`, `dead_grave`, `dead_circumflex`, `dead_tilde`, `dead_diaeresis`, `dead_cedilla`) and user `$XCOMPOSEFILE` / `~/.XCompose` overrides (e.g., `' + c` → `ç` / `' + C` → `Ç` for Portuguese).

## v1.14.0 (2026-12-14)
- **Rebranded to `wls-term` (Wayland Simple Term):** Clean-break rename across binary, Wayland `app_id`, `~/.config/wls-term/config`, `WLS_TERM_FONT`, `TERM_PROGRAM`, `XTVERSION`, Arch `PKGBUILD`, desktop entry, man page, and CI/Release workflows.
- **Supply-Chain & CI Polish:** Updated `pin-project-lite` off yanked release, added `deny.toml` (`cargo-deny`) and `shellcheck` checks in CI.

## v1.13.0 – v1.13.2
- **Clickable URLs & Triple-Click Selection (`v1.13.0`):** Sparse `OSC 8` hyperlinks and plain-text `http(s)://` URL detection (`Ctrl+Hover` underline + `Ctrl+Click` via `xdg-open`), plus triple-click full logical-line selection.
- **Hardening & Speed Recovery (`v1.13.1` – `v1.13.2`):** Lazy ref-counted `HyperlinkStore` with `grid_op_budget` enforcement, `O(N)` plain-text URL scanning, strict URL/opener validation, 40-char SHA-pinned GitHub Actions, `Pen::eff_cell` fast ASCII path, and `render_row` de-bloating (`-67%` size, zero stack probe).

## v1.12.1
- **Double-Buffered `SlotPool` & Performance:** Persistent 2-slot SHM buffer ring (`256 MiB` / 2-in-flight cap), branchless SSE2 SWAR glyph blitting, lazy pre-dilated bold cache, inline `sqrtss` (eliminating `libm.so.6`), and `memchr`-accelerated parser scanning.
- **Security & CI:** `OSC 52` switched to opt-in (default off), `overlayfs` rejected for font `mmap`, `8M`-cell scrollback cap, and added GitHub Actions CI & release workflows.

## v1.11.0
- **Full TUI Compliance:** Pure-Rust Unicode 16.0 display widths & grapheme-cluster tracking (`VS16`/`VS15`/`ZWJ`/skin-tones/flags/keycaps), `xterm-256color` VT parity, Kitty keyboard protocol + `modifyOtherKeys`, cell-clipped glyph blitting, and epoch-tracked `?2026` synchronized output.
- **Benchmarks:** Added comprehensive [BENCHMARKS.md](BENCHMARKS.md) suite.

## v1.10.0
- **Native Headerbar Controls:** Added anti-aliased top-bar close button (`×`) and Wayland `xdg_toplevel` headerbar move, double-click maximize, and right-click window menu interactions.

## v1.9.0 – v1.9.5
- **Arch Linux Packaging (`v1.9.0`):** Added `extra/PKGBUILD`, `.SRCINFO`, man page, `.desktop` entry, and SVG icon.
- **Security Convergence (`v1.9.1` – `v1.9.4`):** Multi-pass hardening of OSC/VT/grid/rasterizer budgets, non-blocking clipboard pipes, `SYS_close_range` PTY isolation, `fstatfs` font `mmap` checks, and `/proc` inspection limits.
- **Performance & Idle Polish (`v1.9.5`):** CSI span coalescing, 24-byte `RasterizedGlyph`, fat LTO, and `0.0` idle wakeups/sec via foreground-poll backoff.

## v1.8
- Fractional scaling (`wp_fractional_scale_v1` + `wp_viewporter`), primary selection, 12-byte SGR `Cell`, full mouse reporting, partial damage tracking, and CLI exec/window-identity flags.

## v1.0 – v1.0.2
- Pixel-exact procedural Unicode box drawing, block elements, and Braille rendering; live smart-shortened CWD in the top bar; initial Arch packaging and PTY/VT/clipboard fixes.

## v0.1 – v0.8.2
- Initial native Wayland terminal emulator, lazy `ttf-parser` rasterizer + `mmap` fonts (`~90%` RAM reduction), O(1) circular grid & scrollback, native Wayland clipboard/selection, config file support, and async-signal-safe PTY fork hardening.
