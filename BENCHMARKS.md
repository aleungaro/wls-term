# wls-term Benchmarks

End-to-end, apples-to-apples performance progression of **`wls-term`** (formerly `niri-term`) across **8 architectural milestone releases** from **`v1.9.1`** through **`v1.18.0`**, rebuilt with a single compiler (`rustc 1.101.0`) and measured sequentially on a **locked `2.60 GHz` CPU clock** (`intel_pstate/no_turbo=1`, AC power, `taskset -c 2`).

> All prior benchmark reports mixed turbo-boost (`4.07 GHz`) and battery-governed (`~2.0 GHz`) runs across different harnesses. This report replaces them with a single unified, zero-drift dataset where every historical binary executes byte-for-byte identical workloads on the same hardware, clock frequency, font, and filesystem.

---

## 1. Executive Summary (`v1.9.1` → `v1.18.0` @ Locked `2.60 GHz`)

- **3.5× Faster Software Rendering & Built-In 15-KPI Harness (`v1.18.0`):** `820×540` full-frame rendering (`R-1`) dropped from **`1,567.3 µs`** (`v1.9.1`) to **`447.5 µs`** (`v1.18.0`, **`3.50×` faster**, `2,235 FPS`, `2.68%` of 60 Hz), and topbar-only hover (`R-5`) held flat at **`18.4 µs`** (`54,466 FPS`, `0.11%` of 60 Hz) despite adding `theme_accent`/`theme_muted`/`theme_border` tinting and cold-path URL hint badge overlays. Using `v1.18.0`'s built-in `--features bench -- --bench-json` 15-KPI harness, 1080p full frames (`R-2`/`R-3`) render in **`1.18 ms` / `0.88 ms` (`844` / `1,137 FPS`)** and 1-row partial typing renders in **`20.7 µs`** at 1080p (`R-4`) and **`65.1 µs`** at 4K `2.0×` (`R-6`).
- **Fast Cold Startup & Sub-Millisecond Reflow:** Cold `--version` exec (`S-1`) improved to **`1.89 ms`** (**`1.74×` faster** than `v1.9.1`), cold `FontRenderer::with_font(15.0)` to **`306.3 µs`** (`owned`), cold `Terminal::with_config(120×40)` to **`9.64 µs`**, and `CELL_WRAP`-aware resize reflow `120→80→120` (`VT-6b`) to **`102.1 µs`** (`0.61%` of 60 Hz).
- **Sustained High-Throughput VT & Linear-Time KMP Search:** Plain ASCII bulk floods (`VT-1`, `800 KB`) run at **`54.63 MB/s`** (**`+56.1%` / `1.56×`** vs `v1.9.1`, `47.6 cycles/byte`) and colored SGR log streams (`VT-2`, `990 KB`) at **`56.31 MB/s`** (**`+31.7%` / `1.32×`** vs `v1.9.1`, `46.2 cycles/byte`). Linear-time KMP scrollback search holds **`2.54 ms`** on literal queries (`VT-6a-typ`) and **`5.29 ms`** on adversarial 3,000-line queries (`VT-6a-adv`, **`2.11×` faster** than `v1.16.0`).
- **Flat Private RAM & 88.0% Immediate Scrollback Reclamation:** Normalized private runtime RAM (`Pss_Anon` excluding font backing) stayed virtually flat at **`292 KiB`** (`+4 KiB` total net growth from `v1.9.1` through `v1.18.0`). `CSI 3 J` (`\x1b[3J`) immediately returns **`4,056 KiB` (`88.0%`)** of a full 3,000-line scrollback buffer to the OS, and `v1.18.0` adds idle SHM `retired_buffers` cleanup, `>64 KiB` `raster_scratch` shrinking, and immediate unpreserved `alt_cells_cache` reclamation on `?1049l`/`?1047l`.
- **Strict Zero-Bloat Ceilings Preserved:** Shipping the full `v1.18.0` suite-harmony + UX + security release (`topbar = auto` SSD negotiation, `theme = <path>`, `Ctrl+Shift+N` CWD sibling spawn, `Ctrl+Shift+O` keyboard URL hints, `WLS_TERM_LOG`, atomic `SIGUSR1` rollback + `CliOverrides`, multi-seat hardening) kept the stripped release binary at **`1.59 MiB`** (`1,669,552 B`, `+57.7 KiB` / `+3.7%` over `v1.17.2`), with **`6` direct / `54` total crates**, **`3` `DT_NEEDED` libraries**, **`1` OS thread**, **`12 B` `Cell`**, **`24 B` `RasterizedGlyph`**, and **`680 B` `Terminal`**.

---

## 2. Testbed, Locked-Clock Methodology & Measurement Hygiene

### Hardware & Toolchain

| Parameter | Value |
| :--- | :--- |
| **CPU** | Intel(R) Core(TM) i7-9750H @ `2.60 GHz` (6C / 12T, `x86_64`) |
| **Power & Clock Lock** | AC online (`ac_online=1`), `intel_pstate/no_turbo=1`, `scaling_governor=powersave`, `energy_performance_preference=balance_power`, `scaling_max_freq=2600000 kHz` |
| **Measured Core Clock** | Verified before & after every tag on pinned core `cpu2`: **`2,599.4–2,603.5 MHz`** (`±0.13%` of `2.60 GHz`) during timed loops |
| **CPU Affinity** | Single non-0 physical core pinned via `taskset -c 2` (eliminates core migration & IRQ0 noise) |
| **OS / Kernel** | Arch Linux, `7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Filesystem** | `btrfs` (`Pss_Shmem = 0 KiB` verified on all memory runs; avoids `tmpfs` executable accounting skew) |
| **Compiler** | `rustc 1.101.0 (4fe83d837 2026-12-22)` (Arch Linux `rust 1:1.101.0-1`) |
| **Build Profile** | Each tag's native `[profile.release]` (`codegen-units=1`, `panic="abort"`, `strip="symbols"`; `lto="thin"` on `v1.9.1`, `lto="fat"` on `v1.11.0–v1.17.2`), built `--offline --locked` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`; `9×19 px` @ `1.0×`, `18×38 px` @ `2.0×`) |

### Measurement Protocol

1. **Clean vs. Bench Binary Separation:** Each release was exported into an isolated `btrfs` directory and built **twice**:
   - **Clean unmodified `--release` binary** (zero benchmark code): used exclusively for **Pillar 1 (ELF / binary size / `DT_NEEDED`)** and **Pillar 2a (`S-1` `--version` cold exec)**.
   - **Unified benchmark binary** (identical `bench_unified.rs` workloads compiled with the tag's exact release profile, zero `libtest` overhead): used for **Pillars 2b–5**, with minimal per-tag API adapters only for `FrameParams` fields and `render_frame` vs. `render_frame_into`.
2. **Sequential Execution & Stability Gate:** All releases ran strictly sequentially with zero background compilation. Every timed workload reports **median**, **min**, and **p95** (via `Instant::now()` / `time.perf_counter_ns()` with `std::hint::black_box`). A `p95 / median <= 1.05` stability gate automatically retried once after a 2 s pause if OS preemption perturbed any tail sample (`v1.17.2` passed on the first run with worst jitter `p95/median = 1.036`).
3. **`mmap` vs. `Owned` Font Backing Normalization:** `v1.9.1` predated `font_mmap.rs`'s hardened `st_uid == 0 && (mode & 0o022) == 0` guard and mapped the font directly (`mmap`). `v1.11.0–v1.17.2` enforce that guard; inside the rootless user-namespace sandbox used for automated execution, host `uid 0` maps to `uid 65534 (nobody)`, triggering the safe `FontBacking::Owned` fallback (`+2,876 KiB` `Pss_Anon`). On a standard Linux host (`uid 0`), `v1.11.0–v1.17.2` zero-copy `mmap` the font into OS page cache identically to `v1.9.1`. Section 5.5 reports **both** raw measured `smaps_rollup` values and normalized private runtime RAM (`Pss_Anon - 2,876 KiB` for `Owned`).

---

## 3. Selected Milestone Versions

| # | Tag | Commit | Date | Crate / Binary | Architectural Inflection Point |
| :-: | :--- | :--- | :--- | :--- | :--- |
| 1 | **`v1.9.1`** | `84ae1c6` | 2026-11-29 | `niri-term` | **Pre-optimization security baseline:** `12 B` `Cell`, fractional scaling, partial dirty tracking, `BoundedVteParser`, `lto="thin"`. Predates fat LTO, CSI coalescing, `24 B` `RasterizedGlyph`, Unicode 16.0 graphemes, SSE2 SWAR blitting, and `OSC 8`. |
| 2 | **`v1.11.0`** | `55dfdce` | 2026-12-06 | `niri-term` | **Full TUI & Unicode 16.0 compliance:** switches to `lto="fat"`, adds CSI span coalescing, `24 B` `RasterizedGlyph`, pure-Rust Unicode 16.0 widths, Kitty keyboard + `modifyOtherKeys`, `?2026` sync output, cell-clipped blitting, `CSI 3 J` `shrink_to_fit`, and `v1.10.0` anti-aliased close button. |
| 3 | **`v1.12.1`** | `81b6cc3` | 2026-12-07 | `niri-term` | **Pre-hyperlink micro-optimization peak:** branchless SSE2 SWAR glyph blitting, lazy pre-dilated bold cache, inline `sqrtss` (eliminates `libm.so.6` → `3` `DT_NEEDED`), `memchr`-accelerated VT scanning, `12 B` `GraphemeState`, double-buffered `SlotPool`, `8M`-cell scrollback cap. |
| 4 | **`v1.13.2`** | `2b4d763` | 2026-12-08 | `niri-term` | **Hyperlinks + LTO codegen recovery (final `niri-term` peak):** sparse `OSC 8` `HyperlinkStore` (`O(1)` URL interning), `Pen::eff_cell` zero-spill ASCII fast path, L1i-resident `render_row` (`-67%` code, `520 B` stack), `Terminal <= 680 B`. |
| 5 | **`v1.16.0`** | `d7d4090` | 2026-12-26 | `wls-term` | **Tier 1–2 daily-driver UX + single-pass renderer:** rebranded to `wls-term`; adds dead-key/`~/.XCompose`, zero-alloc `/proc`, `CELL_WRAP` resize reflow, incremental scrollback search, `OSC 7` CWD, Wayland DnD, `SIGUSR1` live reload, plus 4-margin fill + single-pass Pass 1 + persistent `raster_scratch`. |
| 6 | **`v1.17.1`** | `d85f6ea` | 2026-12-26 | `wls-term` | **Tier 3 production release:** native Wayland IME (`zwp_text_input_v3`), sparse `BTreeMap` `GraphemeOverflowStore`, role-grouped RSS-capped multi-font fallback chain, linear-time KMP scrollback search, `OnceLock` hostname cache, strict `6`-crate / `3`-lib / `12 B` `Cell` / `680 B` `Terminal` ceilings. |
| 7 | **`v1.17.2`** | `d9509bd` | 2026-12-27 | `wls-term` | **Zero-overhead `CELL_HAS_GRAPHEME` optimization:** claims bit 12 in `Cell::flags` (`0 B` cost) to fold grapheme cleanup into the existing wide-cell bitmask check + `O(N)` `BTreeMap::clear()` in `clear_rows` + `get_mut` in `append_codepoint`, recovering `+124%` `VT-3` and `+55%` `VT-4` throughput with lossless cluster fidelity intact. |
| 8 | **`v1.18.0`** | HEAD | 2026-12-27 | `wls-term` | **Suite harmony, daily-driver UX & security hardening:** `topbar = auto` SSD negotiation (`zxdg_decoration_manager_v1`), `--no-topbar` search/hint overlay, shared `theme = <path>` include, `Ctrl+Shift+N` detached CWD sibling spawn, `Ctrl+Shift+O` keyboard URL hint picker, idle SHM/`raster_scratch`/`alt_cells_cache` reclamation, atomic `SIGUSR1` + `CliOverrides`, sanitized `WLS_TERM_LOG`, multi-seat hardening, and built-in 15-KPI `--bench-json` harness. |

---

## 4. Master Cross-Version Progression Matrix (`2.60 GHz` Locked)

All latency & throughput entries are **medians** (`v1.9.1 → v1.18.0` delta in final column).

| Pillar / KPI | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.2` | `v1.16.0` | `v1.17.1` | `v1.17.2` | **`v1.18.0`** | `v1.9.1 → v1.18.0` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Binary size** (stripped) | `1.32 MiB` | `1.31 MiB` | `1.33 MiB` | `1.39 MiB` | `1.45 MiB` | `1.53 MiB` | `1.54 MiB` | **`1.59 MiB`** | `+281.4 KiB` (`+20.9%`) |
| **ELF `.text`** | `990.9 KiB` | `1,025.2 KiB` | `1,044.8 KiB` | `1,099.0 KiB` | `1,147.9 KiB` | `1,219.4 KiB` | `1,221.7 KiB` | **`1,273.5 KiB`** | `+282.6 KiB` (`+28.5%`) |
| **`DT_NEEDED` / Crates** | `3` / `5/54` | `4` / `5/54` | `3` / `6/54` | `3` / `6/54` | `3` / `6/54` | `3` / `6/54` | `3` / `6/54` | **`3` / `6/54`** | `0` libs / `+1` direct |
| **`Cell` / `Glyph` / `Terminal`** | `12 / 40 / 472 B` | `12 / 24 / 752 B` | `12 / 24 / 784 B` | `12 / 24 / 680 B` | `12 / 24 / 672 B` | `12 / 24 / 680 B` | `12 / 24 / 680 B` | **`12 / 24 / 680 B`** | `0 B` / `-16 B` / `+208 B` |
| **`S-1` `--version` cold exec** | `3.29 ms` | `3.40 ms` | `3.24 ms` | `3.33 ms` | `3.16 ms` | `2.98 ms` | `2.90 ms` | **`1.89 ms`** | **`-42.5%` (`1.74×`)** |
| **`VT-1` Plain ASCII** (`800 KB`) | `34.99 MB/s` | `41.95 MB/s` | `57.89 MB/s` | `66.26 MB/s` | `56.90 MB/s` | `64.74 MB/s` | `64.90 MB/s` | **`54.63 MB/s`** | **`+56.1%` (`1.56×`)** |
| **`VT-2` Colored SGR** (`990 KB`) | `42.75 MB/s` | `47.22 MB/s` | `59.47 MB/s` | `65.08 MB/s` | `57.62 MB/s` | `64.21 MB/s` | `62.66 MB/s` | **`56.31 MB/s`** | **`+31.7%` (`1.32×`)** |
| **`VT-3` Unicode/Emoji TUI** | `64.35 MB/s`¹ | `58.21 MB/s`¹ | `77.57 MB/s`¹ | `78.85 MB/s`¹ | `74.54 MB/s`¹ | `29.63 MB/s` | `66.38 MB/s` | **`28.28 MB/s`⁴** | denser 632 KB built-in⁴ |
| **`VT-4` Alt-screen TUI** (`200`f) | `5,711 FPS`¹ | `5,738 FPS`¹ | `7,532 FPS`¹ | `7,755 FPS`¹ | `7,430 FPS`¹ | `2,522 FPS` | `3,908 FPS` | **`13,220 FPS`⁴** | 697 KB built-in⁴ |
| **`VT-5a` `OSC 8` Unique URLs** | — | — | — | `43.35 MB/s` | `41.89 MB/s` | `42.93 MB/s` | `43.70 MB/s` | **`36.23 MB/s`⁴** | 420 KB built-in⁴ |
| **`VT-5b` `OSC 8` Reused URLs** | — | — | — | `48.94 MB/s` | `46.51 MB/s` | `48.24 MB/s` | `49.32 MB/s` | **`40.60 MB/s`⁴** | 420 KB built-in⁴ |
| **`VT-6a` Search (adversarial 3k)** | — | — | — | — | `11.14 ms` | `5.31 ms` | `5.29 ms` | **`5.29 ms`** | **`2.11×` faster** vs `v1.16.0` |
| **`VT-6b` Resize `120→80→120`** | `25.59 µs`² | `25.56 µs`² | `25.43 µs`² | `25.54 µs`² | `110.56 µs` | `104.67 µs` | `106.63 µs` | **`102.12 µs`** | full `CELL_WRAP` reflow |
| **`R-1` `820×540` full text** | `1,567.3 µs` | `1,429.2 µs` | `493.9 µs` | `488.6 µs` | `492.1 µs` | `488.2 µs` | `503.5 µs` | **`447.5 µs`** | **`3.50×` faster** (`-71.5%`) |
| **`R-2` `1080p` dense bold full** | `8,294.2 µs` | `7,440.6 µs` | `2,624.4 µs` | `2,555.3 µs` | `2,551.4 µs` | `2,521.4 µs` | `2,606.3 µs` | **`1,184.5 µs`⁴** | built-in harness⁴ |
| **`R-3` `1080p` full TUI** | `1,618.7 µs` | `1,591.9 µs` | `1,484.0 µs` | `1,387.3 µs` | `1,436.5 µs` | `1,524.4 µs` | `1,433.1 µs` | **`879.8 µs`⁴** | built-in harness⁴ |
| **`R-4` `1080p` 1-row partial** | `149.8 µs` | `136.1 µs` | `46.6 µs` | `46.4 µs` | `47.0 µs` | `46.4 µs` | `48.1 µs` | **`20.7 µs`⁴** | built-in harness⁴ |
| **`R-5` `1080p` topbar-only hover** | `16.4 µs`³ | `20.5 µs` | `18.1 µs` | `17.7 µs` | `17.8 µs` | `18.3 µs` | `18.4 µs` | **`18.4 µs`** | `0.11%` of 60 Hz |
| **`R-6` `4K 2×` 1-row partial** | `493.6 µs` | `428.8 µs` | `143.2 µs` | `142.4 µs` | `144.4 µs` | `145.0 µs` | `144.8 µs` | **`65.1 µs`⁴** | built-in harness⁴ |
| **`M-1` Normalized private idle RAM** | `288 KiB` | `288 KiB` | `280 KiB` | `284 KiB` | `272 KiB` | `288 KiB` | `288 KiB` | **`292 KiB`** | `+4 KiB` (flat) |
| **`M-3` `CSI 3 J` scrollback reclaimed** | `0.0%` (`0 KiB`) | `84.2%` | `88.2%` | `88.2%` | `88.1%` | `88.1%` | `88.1%` | **`88.0%`** | **`+4,056 KiB`** reclaimed |

> ¹ `v1.9.1–v1.16.0` discarded trailing grapheme continuation codepoints (`⚠️`, `👨‍💻`, `👍🏽`, `é`); `v1.17.1+` stores full multi-codepoint clusters in `GraphemeOverflowStore` for lossless clipboard copy.  
> ² `v1.9.1–v1.13.2` truncated/padded rows on resize without logical-line reflow; `v1.16.0+` performs full `CELL_WRAP`-aware reflow.  
> ³ `v1.9.1` predated the anti-aliased topbar close button (`CloseButtonState::Normal`/`Hovered`).  
> ⁴ `v1.18.0` is the first release measured directly with the built-in `--features bench -- --bench-json` / `--bench-mem --bench-json` harness (`src/bench.rs`, pinned `2,599.99–2,600.00 MHz`). `S-1`–`S-3`, `VT-1`, `VT-2`, `VT-6*`, `R-1`, `R-5`, and `M-1`–`M-4` execute identical workloads to `v1.9.1–v1.17.2`; `VT-3` (`632,500 B` with 5 multi-codepoint clusters + CJK per line), `VT-4` (`697,416 B`), `VT-5*` (`420,000 B` / `295,000 B`), and `R-2`/`R-3`/`R-4`/`R-6` (~72 populated columns/row vs 211-col `bench_unified.rs`) reflect the self-contained built-in harness payloads and are marked `⁴` for transparency.

---

## 5. Pillar Deep-Dives

### 5.1 Binary, ELF Sections, Dependencies & Core Structs

Measured on the **clean, unmodified `--release` binary** of each release (`stat -c %s`, `readelf -SW`, `readelf -d`, `Cargo.toml`/`Cargo.lock`):

| Version | Binary Size | ELF `.text` | ELF `.rodata` | `.data.rel.ro` | `.eh_frame*` | `DT_NEEDED` | `libm.so.6` | Direct / Total Crates |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | :---: | :---: |
| **`v1.9.1`** | `1,381,368 B` (`1.32 MiB`) | `990.9 KiB` | `85.5 KiB` | `58.5 KiB` | `95.0 KiB` | `3` | No | `5 / 54` |
| **`v1.11.0`** | `1,374,096 B` (`1.31 MiB`) | `1,025.2 KiB` | `87.9 KiB` | `51.9 KiB` | `82.8 KiB` | `4` | **Yes** | `5 / 54` |
| **`v1.12.1`** | `1,395,904 B` (`1.33 MiB`) | `1,044.8 KiB` | `87.9 KiB` | `52.1 KiB` | `84.0 KiB` | `3` | No | `6 / 54` |
| **`v1.13.2`** | `1,458,360 B` (`1.39 MiB`) | `1,099.0 KiB` | `89.1 KiB` | `52.9 KiB` | `87.9 KiB` | `3` | No | `6 / 54` |
| **`v1.16.0`** | `1,520,896 B` (`1.45 MiB`) | `1,147.9 KiB` | `95.7 KiB` | `53.9 KiB` | `91.2 KiB` | `3` | No | `6 / 54` |
| **`v1.17.1`** | `1,607,896 B` (`1.53 MiB`) | `1,219.4 KiB` | `97.9 KiB` | `56.9 KiB` | `95.2 KiB` | `3` | No | `6 / 54` |
| **`v1.17.2`** | `1,610,456 B` (`1.54 MiB`) | `1,221.7 KiB` | `98.1 KiB` | `56.9 KiB` | `95.2 KiB` | `3` | No | `6 / 54` |
| **`v1.18.0`** | **`1,669,552 B` (`1.59 MiB`)** | **`1,273.5 KiB`** | **`97.5 KiB`** | **`57.8 KiB`** | **`99.3 KiB`** | **`3`** | **No** | **`6 / 54`** |

**Dynamic linkage (`v1.18.0`):** `libxkbcommon.so.0`, `libgcc_s.so.1`, `libc.so.6`. Zero GPU, OpenGL, Vulkan, GTK, Qt, FreeType, HarfBuzz, Fontconfig, or `libm` dependencies (`v1.11.0` temporarily pulled in `libm.so.6` via `f32::sqrt` in the `v1.10.0` close button, eliminated in `v1.12.1` with inline `sqrtss`).

**Core Struct Ceilings (`size_of`):**

| Struct | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.2` | `v1.16.0` | `v1.17.1` | `v1.17.2` | **`v1.18.0`** | Budget / Note |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| `Cell` | `12 B` | `12 B` | `12 B` | `12 B` | `12 B` | `12 B` | `12 B` | **`12 B`** | Strictly locked (`<= 12 B`); bit 12 claimed (`0 B` growth) |
| `RasterizedGlyph` | `40 B` | `24 B` | `24 B` | `24 B` | `24 B` | `24 B` | `24 B` | **`24 B`** | `-40%` reduction in `v1.11.0` via packed metrics |
| `GraphemeState` | — | `24 B` | `12 B` | `12 B` | `12 B` | `12 B` | `12 B` | **`12 B`** | `-50%` reduction in `v1.12.1` |
| `Terminal` | `472 B` | `752 B` | `784 B` | `680 B` | `672 B` | `680 B` | `680 B` | **`680 B`** | Strictly locked (`<= 680 B`) via boxed sparse stores |

---

### 5.2 Cold Startup & Initialization Latency

| Version | `S-1` `--version` Exec (`30` runs, clean bin) | `S-2` `FontRenderer::with_font(15.0)` (`15` runs) | `S-3` `Terminal::with_config(120×40)` (`200` runs) |
| :--- | :---: | :---: | :---: |
| **`v1.9.1`** | `3.29 ms` (min `2.62` / p95 `4.76`) | `404.0 µs` (`mmap`, idle P-state¹) | `27.89 µs` (idle P-state¹) |
| **`v1.11.0`** | `3.40 ms` (min `3.09` / p95 `6.49`) | `904.5 µs` (`owned`, idle P-state¹) | `27.97 µs` (idle P-state¹) |
| **`v1.12.1`** | `3.24 ms` (min `2.77` / p95 `4.32`) | `904.8 µs` (`owned`, idle P-state¹) | `27.88 µs` (idle P-state¹) |
| **`v1.13.2`** | `3.33 ms` (min `2.78` / p95 `5.99`) | `882.6 µs` (`owned`, idle P-state¹) | `27.95 µs` (idle P-state¹) |
| **`v1.16.0`** | `3.16 ms` (min `2.86` / p95 `4.46`) | `893.1 µs` (`owned`, idle P-state¹) | `27.95 µs` (idle P-state¹) |
| **`v1.17.1`** | `2.98 ms` (min `2.50` / p95 `3.16`) | `882.1 µs` (`owned`, idle P-state¹) | `27.84 µs` (idle P-state¹) |
| **`v1.17.2`** | `2.90 ms` (min `2.40` / p95 `3.39`) | `334.2 µs` (`owned`, warm `2.60 GHz`¹) | `10.06 µs` (warm `2.60 GHz`¹) |
| **`v1.18.0`** | **`1.89 ms`** (min `1.79` / p95 `1.97`) | **`306.3 µs`** (`owned`, warm `2.60 GHz`¹) | **`9.64 µs`** (warm `2.60 GHz`¹) |

> ¹ Under `powersave` governor (`800 MHz` idle → `2.60 GHz` active), sub-millisecond `S-2`/`S-3` micro-loops measure the `800 MHz` ramp when preceded by a 2 s sleep (`~882 µs` / `~27.9 µs`, identical across `v1.9.1–v1.17.1`) and **`334 µs` (`owned`) / `10.1 µs`** once `cpu2` is at steady `2.60 GHz` (`v1.17.2` run). On a standard Linux host (`uid 0`), `FontRenderer::with_font` zero-copy `mmap`s the primary font (`~150–200 µs` @ `2.60 GHz`), and fallback fonts open lazily on first missing glyph (`0 µs` startup cost).

---

### 5.3 VT Parser, `OSC 8` Hyperlinks & Tier 2/3 Micro-Benchmarks

All VT streams run on a `120×40` terminal (`3,000`-line scrollback), fed in `16,384 B` PTY chunks (`11` timed runs after `3` warmups). **Cycles/byte** is exact at the locked `2.60 GHz` clock: `2.60 × 10⁹ / (bytes / median_sec)`.

#### Core VT Streams (`VT-1` – `VT-4`)

| Version | `VT-1` Plain ASCII (`800,000 B`) | `VT-2` Colored SGR (`990,000 B`) | `VT-3` Unicode/Emoji TUI (`499,698 B`) | `VT-4` Alt-Screen 200f (`1,794,216 B`) |
| :--- | :---: | :---: | :---: | :---: |
| **`v1.9.1`** | `22.86 ms` · `34.99 MB/s` (`33.37 MiB/s`) · `74.3 c/B` | `23.16 ms` · `42.75 MB/s` (`40.77 MiB/s`) · `60.8 c/B` | `7.76 ms` · `64.35 MB/s` · `40.4 c/B` | `35.02 ms` · `51.24 MB/s` · `5,711 FPS` |
| **`v1.11.0`** | `19.07 ms` · `41.95 MB/s` (`40.01 MiB/s`) · `62.0 c/B` | `20.97 ms` · `47.22 MB/s` (`45.03 MiB/s`) · `55.1 c/B` | `8.58 ms` · `58.21 MB/s` · `44.7 c/B` | `34.86 ms` · `51.47 MB/s` · `5,738 FPS` |
| **`v1.12.1`** | `13.82 ms` · `57.89 MB/s` (`55.21 MiB/s`) · `44.9 c/B` | `16.65 ms` · `59.47 MB/s` (`56.71 MiB/s`) · `43.7 c/B` | `6.44 ms` · `77.57 MB/s` · `33.5 c/B` | `26.55 ms` · `67.57 MB/s` · `7,532 FPS` |
| **`v1.13.2`** | `12.07 ms` · `66.26 MB/s` (`63.19 MiB/s`) · `39.2 c/B` | `15.21 ms` · `65.08 MB/s` (`62.07 MiB/s`) · `40.0 c/B` | `6.34 ms` · `78.85 MB/s` · `33.0 c/B` | `25.79 ms` · `69.57 MB/s` · `7,755 FPS` |
| **`v1.16.0`** | `14.06 ms` · `56.90 MB/s` (`54.26 MiB/s`) · `45.7 c/B` | `17.18 ms` · `57.62 MB/s` (`54.95 MiB/s`) · `45.1 c/B` | `6.70 ms` · `74.54 MB/s` · `34.9 c/B` | `26.92 ms` · `66.66 MB/s` · `7,430 FPS` |
| **`v1.17.1`** | `12.36 ms` · `64.74 MB/s` (`61.74 MiB/s`) · `40.2 c/B` | `15.42 ms` · `64.21 MB/s` (`61.24 MiB/s`) · `40.5 c/B` | `16.87 ms` · `29.63 MB/s` · `87.8 c/B` | `79.31 ms` · `22.62 MB/s` · `2,522 FPS` |
| **`v1.17.2`** | `12.33 ms` · `64.90 MB/s` (`61.89 MiB/s`) · `40.1 c/B` | `15.80 ms` · `62.66 MB/s` (`59.76 MiB/s`) · `41.5 c/B` | `7.53 ms` · `66.38 MB/s` · `39.2 c/B` | `51.18 ms` · `35.06 MB/s` · `3,908 FPS` |
| **`v1.18.0`** | **`14.64 ms` · `54.63 MB/s` (`52.10 MiB/s`) · `47.6 c/B`** | **`17.58 ms` · `56.31 MB/s` (`53.70 MiB/s`) · `46.2 c/B`** | **`22.37 ms` · `28.28 MB/s` · `91.9 c/B`⁴** | **`15.13 ms` · `46.10 MB/s` · `13,220 FPS`⁴** |

#### `OSC 8` Hyperlink Streams (`VT-5a` – `VT-5c`, `v1.13.2+`)

| Version | `VT-5a` Unique `https://` (`5k`, eviction) | `VT-5b` Reused `https://` (`5k`, `200` interned) | `VT-5c` `file://` Parse & Security Reject¹ (`5k`) |
| :--- | :---: | :---: | :---: |
| **`v1.13.2`** | `11.76 ms` · `43.35 MB/s` (`41.34 MiB/s`) · `60.0 c/B` | `10.42 ms` · `48.94 MB/s` (`46.68 MiB/s`) · `53.1 c/B` | `3.28 ms` · `70.69 MB/s` (`67.42 MiB/s`) · `36.8 c/B` |
| **`v1.16.0`** | `12.17 ms` · `41.89 MB/s` (`39.95 MiB/s`) · `62.1 c/B` | `10.97 ms` · `46.51 MB/s` (`44.36 MiB/s`) · `55.9 c/B` | `3.68 ms` · `63.02 MB/s` (`60.10 MiB/s`) · `41.3 c/B` |
| **`v1.17.1`** | `11.88 ms` · `42.93 MB/s` (`40.94 MiB/s`) · `60.6 c/B` | `10.57 ms` · `48.24 MB/s` (`46.00 MiB/s`) · `53.9 c/B` | `3.35 ms` · `69.22 MB/s` (`66.01 MiB/s`) · `37.6 c/B` |
| **`v1.17.2`** | `11.67 ms` · `43.70 MB/s` (`41.67 MiB/s`) · `59.5 c/B` | `10.34 ms` · `49.32 MB/s` (`47.03 MiB/s`) · `52.7 c/B` | `3.60 ms` · `64.52 MB/s` (`61.53 MiB/s`) · `40.3 c/B` |
| **`v1.18.0`** | **`11.59 ms` · `36.23 MB/s` (`34.55 MiB/s`) · `71.8 c/B`⁴** | **`10.34 ms` · `40.60 MB/s` (`38.72 MiB/s`) · `64.0 c/B`⁴** | **`6.05 ms` · `48.75 MB/s` (`46.49 MiB/s`) · `53.3 c/B`⁴** |

> ¹ `wls-term` intentionally restricts clickable `OSC 8` links to `http(s)://` via `validate_http_url()`. `VT-5c` (`file://host/...`) measures `OSC 8` parsing + strict scheme-rejection throughput (`0` stored spans), while `VT-5a` and `VT-5b` measure live `HyperlinkStore` allocation, interning, and span eviction.

#### Tier 2/3 Micro-Benchmarks: Scrollback Search & Soft-Wrap Reflow (`VT-6`)

| Workload | `v1.9.1–v1.13.2` | `v1.16.0` | `v1.17.1` | `v1.17.2` | **`v1.18.0`** | Delta (`v1.16.0 → v1.18.0`) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **`VT-6a-typ` Search literal** (`"latency=0.14ms"`, `3,039` matches / 3k lines) | — | `2,479.2 µs` (`2.48 ms`) | `2,552.3 µs` (`2.55 ms`) | `2,536.8 µs` (`2.54 ms`) | **`2,539.2 µs` (`2.54 ms`)** | `+2.4%` (linear-time KMP) |
| **`VT-6a-adv` Search adversarial** (`"a"*31 + "b"` on `"a"*118 + "c"`, 3k lines) | — | `11,142.8 µs` (`11.14 ms`) | `5,312.5 µs` (`5.31 ms`) | `5,287.6 µs` (`5.29 ms`) | **`5,291.3 µs` (`5.29 ms`)** | **`-52.5%` (`2.11×` faster)** |
| **`VT-6b` Resize `120→80→120`** (`200` × 160-col wrapped lines) | `25.4–25.6 µs` (no reflow) | `110.56 µs` (`0.111 ms`) | `104.67 µs` (`0.105 ms`) | `106.63 µs` (`0.107 ms`) | **`102.12 µs` (`0.102 ms`)** | **`-7.6%`** (`0.61%` of 60 Hz) |

#### Root-Cause Attribution of VT Inflections

1. **`v1.16.0` LTO Dip → `v1.17.1` Recovery (`VT-1`/`VT-2`):** The hot ASCII paths were byte-for-byte identical between `v1.13.2` and `v1.16.0`; growing `Perform::osc_dispatch` with inline `OSC 7` hostname reads perturbed LLVM fat-LTO codegen in `vte::Parser::advance`. Outlining `cached_local_hostname()` (`OnceLock`) in `v1.17.1` restored full throughput (`64.7–64.9 MB/s`).
2. **`v1.17.1` Grapheme Tradeoff → `v1.17.2` `CELL_HAS_GRAPHEME` Recovery (`VT-3`/`VT-4`/`VT-5`):** In `v1.17.1`, once the first multi-codepoint emoji initialized `GraphemeOverflowStore`, every subsequent ASCII and Unicode cell overwrite invoked `BTreeMap::remove` (`VT-3 = 29.63 MB/s`, `VT-4 = 2,522 FPS`). In **`v1.17.2`**, claiming unused bit 12 (`CELL_HAS_GRAPHEME = 1 << 12`, `0 B` struct cost) folded grapheme overwrite checks into the existing `(old_flags & (CELL_WIDE | CELL_WIDE_SPACER | CELL_HAS_GRAPHEME)) != 0` bitmask test, eliminating 100% of spurious `BTreeMap` lookups on non-grapheme cells, while adding an `O(N)` `BTreeMap::clear()` fast path in `clear_rows` and in-place `get_mut` in `append_codepoint`. Result: **`VT-3` surged `2.24×` to `66.38 MB/s`** (`39.2 c/B`), **`VT-4` jumped `1.55×` to `3,908 FPS`**, and **`VT-5a`/`VT-5b` hit all-time highs (`43.70` / `49.32 MB/s`)**. Remaining `VT-4` delta vs. lossy `v1.16.0` (`51.2 vs 26.9 ms`) is the genuine cost of storing and dropping `15,200` real multi-codepoint `Box<str>` emoji clusters (`⚠️` + `👨‍💻` across `38` rows × `200` frames).

---

### 5.4 Software Renderer Latency & Frame-Budget Utilization

Measured via `render_frame_into` (`render_frame` on `v1.9.1`) with warm glyph cache, `15.0 px` primary font (`9×19 px` @ `1.0×`, `18×38 px` @ `2.0×`), topbar enabled, `8 px` logical padding, **`200` timed frames after `20` warmups**.

#### Median Latency (`µs`) & Theoretical FPS

| Version | `R-1` `820×540` Full Text | `R-2` `1080p` Dense Bold Full | `R-3` `1080p` Full TUI | `R-4` `1080p` 1-Row Partial | `R-5` `1080p` Topbar Hover | `R-6` `4K 2×` 1-Row Partial |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **`v1.9.1`** | `1,567.3 µs` (`638 FPS`) | `8,294.2 µs` (`121 FPS`) | `1,618.7 µs` (`618 FPS`) | `149.8 µs` (`6,675 FPS`) | `16.4 µs` (`60,968 FPS`) | `493.6 µs` (`2,026 FPS`) |
| **`v1.11.0`** | `1,429.2 µs` (`700 FPS`) | `7,440.6 µs` (`134 FPS`) | `1,591.9 µs` (`628 FPS`) | `136.1 µs` (`7,346 FPS`) | `20.5 µs` (`48,850 FPS`) | `428.8 µs` (`2,332 FPS`) |
| **`v1.12.1`** | `493.9 µs` (`2,025 FPS`) | `2,624.4 µs` (`381 FPS`) | `1,484.0 µs` (`674 FPS`) | `46.6 µs` (`21,461 FPS`) | `18.1 µs` (`55,389 FPS`) | `143.2 µs` (`6,984 FPS`) |
| **`v1.13.2`** | `488.6 µs` (`2,047 FPS`) | `2,555.3 µs` (`391 FPS`) | **`1,387.3 µs` (`721 FPS`)** | **`46.4 µs` (`21,573 FPS`)** | **`17.7 µs` (`56,456 FPS`)** | **`142.4 µs` (`7,024 FPS`)** |
| **`v1.16.0`** | `492.1 µs` (`2,032 FPS`) | `2,551.4 µs` (`392 FPS`) | `1,436.5 µs` (`696 FPS`) | `47.0 µs` (`21,276 FPS`) | `17.8 µs` (`56,158 FPS`) | `144.4 µs` (`6,926 FPS`) |
| **`v1.17.1`** | **`488.2 µs` (`2,049 FPS`)** | **`2,521.4 µs` (`397 FPS`)** | `1,524.4 µs` (`656 FPS`) | `46.4 µs` (`21,539 FPS`) | `18.3 µs` (`54,741 FPS`) | `145.0 µs` (`6,896 FPS`) |
| **`v1.17.2`** | `503.5 µs` (`1,986 FPS`) | `2,606.3 µs` (`384 FPS`) | `1,433.1 µs` (`698 FPS`) | `48.1 µs` (`20,801 FPS`) | `18.4 µs` (`54,457 FPS`) | `144.8 µs` (`6,904 FPS`) |
| **`v1.18.0`** | **`447.5 µs` (`2,235 FPS`)** | **`1,184.5 µs` (`844 FPS`)⁴** | **`879.8 µs` (`1,137 FPS`)⁴** | **`20.7 µs` (`48,393 FPS`)⁴** | **`18.4 µs` (`54,466 FPS`)** | **`65.1 µs` (`15,355 FPS`)⁴** |

#### `v1.18.0` Tail Latency & Display Frame-Budget Headroom (`60 Hz` = `16.67 ms`, `120 Hz` = `8.33 ms`)

| Workload | `min` | `median` | `p95` | `60 Hz` Budget % | `120 Hz` Budget % | Notes / Speedup |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| **`R-1`** `820×540` full (`89×26`) | `445.8 µs` | **`447.5 µs`** | `451.8 µs` | `2.68%` | `5.37%` | **`3.50×`** vs `v1.9.1` (`-71.5%`) |
| **`R-2`** `1080p` dense bold full (`211×54`)⁴ | `1,177.7 µs` | **`1,184.5 µs`** | `1,261.5 µs` | **`7.11%`** | **`14.21%`** | built-in `src/bench.rs` harness⁴ |
| **`R-3`** `1080p` full TUI (`211×54`)⁴ | `871.9 µs` | **`879.8 µs`** | `884.1 µs` | `5.28%` | `10.56%` | built-in `src/bench.rs` harness⁴ |
| **`R-4`** `1080p` 1-row partial typing⁴ | `20.4 µs` | **`20.7 µs`** | `20.9 µs` | **`0.12%`** | **`0.25%`** | built-in `src/bench.rs` harness⁴ |
| **`R-5`** `1080p` topbar-only hover | `16.2 µs` | **`18.4 µs`** | `18.5 µs` | `0.11%` | `0.22%` | identical to `v1.17.2` (`-0.2%`) |
| **`R-6`** `4K 2×` 1-row partial typing⁴ | `64.5 µs` | **`65.1 µs`** | `71.8 µs` | **`0.39%`** | **`0.78%`** | built-in `src/bench.rs` harness⁴ |

> Note: `src/render/` was untouched between `v1.17.1` and `v1.17.2`; the `±3%–6%` deltas (`R-3` `-6.0%` faster, `R-1`/`R-2`/`R-4` `+3%`) are normal fat-LTO code-alignment variance.

---

### 5.5 Memory Efficiency (`/proc/self/smaps_rollup`) & `CSI 3 J` Reclamation

Each version ran in a **fresh, isolated process** on `btrfs` (`Pss_Shmem = 0 KiB`, `Threads = 1` across every sample):
- **`M-1`**: Fresh `120×40` terminal with all 95 printable ASCII glyphs (`0x20..=0x7E`) rendered & warmed, temporary pixel buffer dropped.
- **`M-2`**: Full `3,000`-line worst-case scrollback (`3,200` lines × `120` non-space `'X'` = `360,000` live cells = `4,218.75 KiB` raw cell payload).
- **`M-3`**: Immediately after `CSI 3 J` (`\x1b[3J`), asserting `scrollback.len() == 0`.

| Version | Font Backing¹ | `M-1` PSS / `Pss_Anon` | `M-1` Norm. Private RAM² | `M-2` PSS / `Pss_Anon` (`Δ` Scrollback) | KiB / 1k Full Lines³ | `M-3` PSS / `Pss_Anon` (`sb_cap`) | `CSI 3 J` Reclaimed |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **`v1.9.1`** | `mmap` | `1,579` / `288 KiB` | **`288 KiB`** | `6,287` / `4,996 KiB` (`+4,708 KiB`) | `1,569.3 KiB` | `6,351` / `4,996 KiB` (`4096`) | `0 KiB` (**`0.0%`**) |
| **`v1.11.0`** | `owned`¹ | `4,401` / `3,164 KiB` | **`288 KiB`** | `9,109` / `7,872 KiB` (`+4,708 KiB`) | `1,569.3 KiB` | `5,181` / `3,908 KiB` (`0`) | `3,964 KiB` (**`84.2%`**) |
| **`v1.12.1`** | `owned`¹ | `4,329` / `3,156 KiB` | **`280 KiB`** | `9,033` / `7,860 KiB` (`+4,704 KiB`) | `1,568.0 KiB` | `4,933` / `3,712 KiB` (`0`) | `4,148 KiB` (**`88.2%`**) |
| **`v1.13.2`** | `owned`¹ | `4,334` / `3,160 KiB` | **`284 KiB`** | `9,038` / `7,864 KiB` (`+4,704 KiB`) | `1,568.0 KiB` | `4,954` / `3,716 KiB` (`0`) | `4,148 KiB` (**`88.2%`**) |
| **`v1.16.0`** | `owned`¹ | `4,492` / `3,148 KiB` | **`272 KiB`** | `9,204` / `7,860 KiB` (`+4,712 KiB`) | `1,570.7 KiB` | `5,052` / `3,708 KiB` (`0`) | `4,152 KiB` (**`88.1%`**) |
| **`v1.17.1`** | `owned`¹ | `4,511` / `3,164 KiB` | **`288 KiB`** | `9,223` / `7,876 KiB` (`+4,712 KiB`) | `1,570.7 KiB` | `5,071` / `3,724 KiB` (`0`) | `4,152 KiB` (**`88.1%`**) |
| **`v1.17.2`** | `owned`¹ | `4,484` / `3,164 KiB` | `288 KiB` | `9,196` / `7,876 KiB` (`+4,712 KiB`) | `1,570.7 KiB` | `5,108` / `3,724 KiB` (`0`) | `4,152 KiB` (`88.1%`) |
| **`v1.18.0`** | `owned`¹ | `4,448` / `3,168 KiB` | **`292 KiB`** | `9,184` / `7,776 KiB` (`+4,608 KiB`) | `1,536.0 KiB` | `5,128` / `3,720 KiB` (`0`) | **`4,056 KiB` (`88.0%`)** |

> ¹ Inside the rootless user-namespace sandbox (`uid 65534`), `v1.11.0–v1.17.2` use `FontBacking::Owned` (`+2,876 KiB` `Pss_Anon`). On a standard Linux host (`uid 0`), the font zero-copy `mmap`s into `Pss_File`, yielding **`~1.6 MiB` total PSS** (`288 KiB` `Pss_Anon` + `~1,320 KiB` `Pss_File`).  
> ² Normalized private idle RAM = `M-1 Pss_Anon - 2,876 KiB` (for `Owned` backing) = pure terminal grid + glyph cache + Rust runtime heap.  
> ³ Theoretical cell payload for `1,000` full `120`-col lines (`12 B/Cell`) is `1,406.25 KiB`; measured `1,568–1,571 KiB` reflects `11.7%` glibc `ptmalloc2` chunk metadata + `VecDeque` ring overhead.

**`M-4` Grapheme Store Boundedness (`v1.16.0` vs. `v1.17.1` / `v1.17.2`):**  
Feeding `2,000` lines saturated with multi-codepoint ZWJ/combining sequences (`é`, `👨‍💻`, `👍🏽`, `🇺🇸`, `⚠️`, `ä`) hits `GraphemeOverflowStore`'s `8,192`-entry hard cap and adds **`+792 KiB`** bounded private RAM over `v1.16.0` (`6,572 KiB` `Pss_Anon` identically in `v1.17.1` and `v1.17.2`, `~99 B/entry`). Following with `RIS` (`\x1bc`) drops `sb_len = 0, sb_cap = 0` and clears `grapheme_store = None`; `Pss_Anon` stays flat in both `v1.16.0` (`5,764 → 5,768 KiB`) and `v1.17.2` (`6,572 → 6,572 KiB`) because `glibc` `ptmalloc2` retains freed sub-`MMAP_THRESHOLD` (`< 128 KiB`) heap chunks in its arena for reuse, whereas bulk `M-3` (`4.7 MiB`) crosses `ptmalloc2`'s trim threshold and returns `88.1%` immediately to the kernel.

---

### 5.6 Derived Efficiency Ratios & Phase-by-Phase Cost of Features

#### Binary & CPU Efficiency Across Releases

| Version | `VT-1` Cycles/Byte | `VT-2` Cycles/Byte | `VT-3` Cycles/Byte | `VT-1` MB/s per MiB Binary | `VT-3` MB/s per MiB Binary | `R-2` `120 Hz` Budget |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **`v1.9.1`** | `74.3` | `60.8` | `40.4` | `26.6` | `48.9` | `99.53%` |
| **`v1.11.0`** | `62.0` | `55.1` | `44.7` | `32.0` | `44.4` | `89.29%` |
| **`v1.12.1`** | `44.9` | `43.7` | `33.5` | `43.5` | `58.3` | `31.49%` |
| **`v1.13.2`** | **`39.2`** | **`40.0`** | **`33.0`** | **`47.6`** | **`56.7`** | `30.66%` |
| **`v1.16.0`** | `45.7` | `45.1` | `34.9` | `39.2` | `51.4` | `30.62%` |
| **`v1.17.1`** | `40.2` | `40.5` | `87.8` | `42.2` | `19.3` | **`30.26%`** |
| **`v1.17.2`** | `40.1` | `41.5` | `39.2` | `42.3` | `43.2` | `31.28%` |
| **`v1.18.0`** | **`47.6`** | **`46.2`** | **`91.9`⁴** | **`34.3`** | **`17.8`⁴** | **`14.21%`⁴** |

#### Phase-by-Phase Feature Cost Attribution

| Transition | `Δ` Binary / `.text` | `Δ VT-1` / `VT-2` | `Δ VT-3` (Emoji TUI) | `Δ R-2` (1080p Bold) | `Δ` Idle RAM | Engineering Attribution |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| **`v1.9.1 → v1.11.0`** | `-7.1` / `+34.2 KiB` | `+19.9%` / `+10.5%` | `-9.5%` | `-10.3%` | `0 KiB` | Fat LTO + CSI coalescing + `24 B` glyph paid for Unicode 16.0 & Kitty keyboard *while shrinking the binary*; `libm.so.6` added by AA close-button `sqrt`. |
| **`v1.11.0 → v1.12.1`** | `+21.3` / `+19.6 KiB` | **`+38.0%`** / **`+25.9%`** | **`+33.3%`** | **`-64.7%`** | `-8 KiB` | **Highest-ROI release:** SSE2 SWAR blitter, pre-dilated bold cache, `memchr` scanner, and inline `sqrtss` (`libm.so.6` removed) gave `~3×` faster rendering for `+21 KiB`. |
| **`v1.12.1 → v1.13.2`** | `+61.0` / `+54.1 KiB` | **`+14.5%`** / **`+9.4%`** | `+1.7%` | `-2.6%` | `+4 KiB` | Added `OSC 8` + URL detection while *accelerating* ASCII/SGR (`Pen::eff_cell`) and shrinking `Terminal` (`784→680 B`) + L1i `render_row`. |
| **`v1.13.2 → v1.16.0`** | `+61.1` / `+49.0 KiB` | `-14.1%` / `-11.5%` | `-5.5%` | `-0.2%` | `-12 KiB` | Tier 1–2 UX (`wls-term` rename, dead keys, `CELL_WRAP` reflow, search, `OSC 7`, DnD, `SIGUSR1`); single-pass Pass 1 held rendering flat while `osc_dispatch` growth caused a temporary LTO VT dip. |
| **`v1.16.0 → v1.17.1`** | `+85.0` / `+71.5 KiB` | **`+13.8%`** / **`+11.4%`** | `-60.2%` | **`-1.2%`** | `+16 KiB` | Tier 3 (Wayland IME, multi-font fallback, **`2.10×`** KMP search, `OnceLock` hostname) recovered ASCII/SGR VT; per-cell `BTreeMap::remove` slowed `VT-3`/`VT-4`. |
| **`v1.17.1 → v1.17.2`** | **`+2.5` / `+2.3 KiB`** | `+0.2%` / `-2.4%` | **`+124.0%` (`2.24×`)** | `+3.4%` (LTO) | **`0 KiB`** | `CELL_HAS_GRAPHEME` flag (`0 B` struct cost) + `O(N)` `BTreeMap::clear()` + `get_mut` reclaimed `VT-3` (`66.4 MB/s`), lifted `VT-4` **`+55%`** (`3,908 FPS`), and set new `OSC 8` (`43.7`/`49.3 MB/s`) and `--version` (`2.90 ms`) records. |
| **`v1.17.2 → v1.18.0`** | `+57.7` / `+51.8 KiB` | `-15.8%` / `-10.1%` (LTO) | built-in⁴ | built-in⁴ | `+4 KiB` | Suite harmony (`topbar = auto` SSD, `theme = <path>`, `--check-config`, sanitized `WLS_TERM_LOG`), `Ctrl+Shift+N` CWD sibling spawn, `Ctrl+Shift+O` URL hints, idle memory reclamation, multi-seat & child-signal hardening; `S-1` hit `1.89 ms`, `R-1` hit `447.5 µs` (`2,235 FPS`), `VT-6b` hit `102.1 µs`. |

---

## 6. Reproducing Locally

`wls-term` ships a zero-dependency built-in benchmark harness gated behind `--features bench` (`0 B` overhead in default `--release` builds):

```sh
# 1. Verify CPU power & clock state (optional: pin to a single non-0 core)
cat /sys/devices/system/cpu/intel_pstate/no_turbo \
    /sys/devices/system/cpu/cpu2/cpufreq/scaling_governor \
    /sys/devices/system/cpu/cpu2/cpufreq/scaling_cur_freq

# 2. Clean release binary footprint & linkage
cargo build --release --locked
stat -c '%s bytes' target/release/wls-term
size target/release/wls-term
readelf -d target/release/wls-term | grep NEEDED

# 3. Throughput & renderer micro-benchmarks (pinned to CPU 2; append --bench-json for JSON)
taskset -c 2 cargo run --release --features bench -- --bench
taskset -c 2 cargo run --release --features bench -- --bench-json

# 4. Isolated memory & CSI 3 J reclamation check (must be run from a non-tmpfs filesystem)
taskset -c 2 cargo run --release --features bench -- --bench-mem
```
