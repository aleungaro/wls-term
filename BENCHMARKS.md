# wls-term Benchmarks

End-to-end, apples-to-apples performance progression of **`wls-term`** (formerly `niri-term`) across **6 architectural milestone releases** from **`v1.9.1`** through **`v1.17.1`**, rebuilt from git tags with a single compiler (`rustc 1.101.0`) and measured sequentially on a **locked `2.60 GHz` CPU clock** (`intel_pstate/no_turbo=1`, AC power, `taskset -c 2`).

> All prior benchmark reports mixed turbo-boost (`4.07 GHz`) and battery-governed (`~2.0 GHz`) runs across different harnesses. This report replaces them with a single unified, zero-drift dataset where every historical binary executes byte-for-byte identical workloads on the same hardware, clock frequency, font, and filesystem.

---

## 1. Executive Summary (`v1.9.1` → `v1.17.1` @ Locked `2.60 GHz`)

- **3.2×–3.4× Faster Software Rendering:** Full-screen 1080p dense colored+bold rendering (`211×54`) dropped from **`8.29 ms`** (`v1.9.1`, `99.5%` of a 120 Hz frame) to **`2.52 ms`** (`v1.17.1`, **`3.29×` faster** — **`15.1%` of 60 Hz / `30.3%` of 120 Hz** budget, fastest of any release). Interactive 1-row partial dirty typing dropped **`3.23×`** at 1080p (`149.8 → 46.4 µs`, `0.28%` of 60 Hz) and **`3.40×`** at 4K `2.0×` HiDPI (`493.6 → 145.0 µs`, `0.87%` of 60 Hz).
- **1.5×–1.85× Faster VT Throughput:** Plain ASCII bulk floods jumped **`+85.0%`** (`34.99 → 64.74 MB/s`, `74.3 → 40.2 cycles/byte`) and colored truecolor/SGR log streams jumped **`+50.2%`** (`42.75 → 64.21 MB/s`, `60.8 → 40.5 cycles/byte`) — recovering to within `1.3%–2.3%` of the pre-Tier-1/2 `v1.13.2` peak while shipping full Tier 1–3 features.
- **2.10× Faster Worst-Case Search (DoS Hardening):** Replacing naive scrollback substring matching (`v1.16.0`) with linear-time KMP (`v1.17.1`) cut adversarial repeated-prefix 3,000-line search latency from **`11.14 ms` → `5.31 ms`** (`-52.3%`), with only `+2.9%` (`2.48 → 2.55 ms`) overhead on typical literal queries.
- **Flat Private RAM & 88.1% Immediate Scrollback Reclamation:** Normalized private runtime RAM (`Pss_Anon` excluding font backing) stayed at **`288 KiB`** across the entire 8-release span (`0 KiB` net growth from `v1.9.1` to `v1.17.1`). `CSI 3 J` (`\x1b[3J`) immediately returns **`4,152 KiB` (`88.1%`)** of a full 3,000-line scrollback buffer to the OS (vs `0.0%` in `v1.9.1`).
- **Strict Zero-Bloat Ceilings Preserved:** Adding Unicode 16.0 graphemes, Kitty keyboard, SSE2 SWAR blitting, `OSC 8` hyperlinks, dead keys/`~/.XCompose`, `CELL_WRAP` reflow, scrollback search, `OSC 7` CWD, Wayland DnD, `SIGUSR1` live reload, native Wayland IME (`zwp_text_input_v3`), lossless grapheme cluster preservation, and multi-font fallback grew the stripped release binary by only **`+221.2 KiB` (`+16.4%`, `1.32 → 1.53 MiB`)**, with **`54` resolved crates** (unchanged since `v1.9.1`), **`3` `DT_NEEDED` libraries**, **`1` OS thread**, **`12 B` `Cell`**, and **`680 B` `Terminal`**.
- **Explicit Tradeoff Identified (`VT-3` / `VT-4`):** Enabling lossless multi-codepoint grapheme cluster storage (`GraphemeOverflowStore`, `BTreeMap`) in `v1.17.1` reduced emoji/ZWJ-dense TUI stream throughput from `74.54 → 29.63 MB/s` (`VT-3`) and `7,430 → 2,522 FPS` (`VT-4`, still `21×` above 120 Hz) because per-cell overwrite cleanup currently runs once the store initializes; Section 5.3 documents the exact `0 B` `CELL_HAS_GRAPHEME` flag fix planned to reclaim this overhead.

---

## 2. Testbed, Locked-Clock Methodology & Measurement Hygiene

### Hardware & Toolchain

| Parameter | Value |
| :--- | :--- |
| **CPU** | Intel(R) Core(TM) i7-9750H @ `2.60 GHz` (6C / 12T, `x86_64`) |
| **Power & Clock Lock** | AC online (`ac_online=1`), `intel_pstate/no_turbo=1`, `scaling_governor=powersave`, `energy_performance_preference=balance_power`, `scaling_max_freq=2600000 kHz` |
| **Measured Core Clock** | Verified before & after every tag on pinned core `cpu2`: **`2,599.4–2,603.5 MHz`** (`±0.13%` of `2.60 GHz`) |
| **CPU Affinity** | Single non-0 physical core pinned via `taskset -c 2` (eliminates core migration & IRQ0 noise) |
| **OS / Kernel** | Arch Linux, `7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Filesystem** | `btrfs` (`Pss_Shmem = 0 KiB` verified on all memory runs; avoids `tmpfs` executable accounting skew) |
| **Compiler** | `rustc 1.101.0 (4fe83d837 2026-12-22)` (Arch Linux `rust 1:1.101.0-1`) |
| **Build Profile** | Each tag's native `[profile.release]` (`codegen-units=1`, `panic="abort"`, `strip="symbols"`; `lto="thin"` on `v1.9.1`, `lto="fat"` on `v1.11.0–v1.17.1`), built `--offline --locked` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`; `9×19 px` @ `1.0×`, `18×38 px` @ `2.0×`) |

### Measurement Protocol

1. **Clean vs. Bench Binary Separation:** Each git tag was exported into an isolated `btrfs` directory and built **twice**:
   - **Clean unmodified `--release` binary** (zero benchmark code): used exclusively for **Pillar 1 (ELF / binary size / `DT_NEEDED`)** and **Pillar 2a (`S-1` `--version` cold exec)**.
   - **Unified benchmark binary** (identical `bench_unified.rs` workloads compiled with the tag's exact release profile, zero `libtest` overhead): used for **Pillars 2b–5**, with minimal per-tag API adapters only for `FrameParams` fields and `render_frame` vs. `render_frame_into`.
2. **Sequential Execution & Stability Gate:** All 6 tags ran strictly sequentially with zero background compilation. Every timed workload reports **median**, **min**, and **p95** (via `Instant::now()` / `time.perf_counter_ns()` with `std::hint::black_box`). A `p95 / median <= 1.05` stability gate automatically retried once after a 2 s pause if OS preemption perturbed any tail sample. Across all 6 tags, typical `p95 / median` was `1.001–1.029`, and `median` vs. `min` stayed within `0.2%–2.0%` on every VT and render KPI.
3. **`mmap` vs. `Owned` Font Backing Normalization:** `v1.9.1` predated `font_mmap.rs`'s hardened `st_uid == 0 && (mode & 0o022) == 0` guard and mapped the font directly (`mmap`). `v1.11.0–v1.17.1` enforce that guard; inside the rootless user-namespace sandbox used for automated execution, host `uid 0` maps to `uid 65534 (nobody)`, triggering the safe `FontBacking::Owned` fallback (`+2,876 KiB` `Pss_Anon` and `+~480 µs` font `read()` in `S-2`). On a standard Linux host (`uid 0`), `v1.11.0–v1.17.1` zero-copy `mmap` the font into OS page cache identically to `v1.9.1`. Section 5.5 reports **both** raw measured `smaps_rollup` values and normalized private runtime RAM (`Pss_Anon - 2,876 KiB` for `Owned`).

---

## 3. Selected Milestone Versions

| # | Tag | Commit | Date | Crate / Binary | Architectural Inflection Point |
| :-: | :--- | :--- | :--- | :--- | :--- |
| 1 | **`v1.9.1`** | `84ae1c6` | 2026-11-29 | `niri-term` | **Pre-optimization security baseline:** `12 B` `Cell`, fractional scaling, partial dirty tracking, `BoundedVteParser`, `lto="thin"`. Predates fat LTO, CSI coalescing, `24 B` `RasterizedGlyph`, Unicode 16.0 graphemes, SSE2 SWAR blitting, and `OSC 8`. |
| 2 | **`v1.11.0`** | `55dfdce` | 2026-12-06 | `niri-term` | **Full TUI & Unicode 16.0 compliance:** switches to `lto="fat"`, adds CSI span coalescing, `24 B` `RasterizedGlyph`, pure-Rust Unicode 16.0 widths, Kitty keyboard + `modifyOtherKeys`, `?2026` sync output, cell-clipped blitting, `CSI 3 J` `shrink_to_fit`, and `v1.10.0` anti-aliased close button. |
| 3 | **`v1.12.1`** | `81b6cc3` | 2026-12-07 | `niri-term` | **Pre-hyperlink micro-optimization peak:** branchless SSE2 SWAR glyph blitting, lazy pre-dilated bold cache, inline `sqrtss` (eliminates `libm.so.6` → `3` `DT_NEEDED`), `memchr`-accelerated VT scanning, `12 B` `GraphemeState`, double-buffered `SlotPool`, `8M`-cell scrollback cap. |
| 4 | **`v1.13.2`** | `2b4d763` | 2026-12-08 | `niri-term` | **Hyperlinks + LTO codegen recovery (final `niri-term` peak):** sparse `OSC 8` `HyperlinkStore` (`O(1)` URL interning), `Pen::eff_cell` zero-spill ASCII fast path, L1i-resident `render_row` (`-67%` code, `520 B` stack), `Terminal <= 680 B`. |
| 5 | **`v1.16.0`** | `d7d4090` | 2026-12-26 | `wls-term` | **Tier 1–2 daily-driver UX + single-pass renderer:** rebranded to `wls-term`; adds dead-key/`~/.XCompose`, zero-alloc `/proc`, `CELL_WRAP` resize reflow, incremental scrollback search, `OSC 7` CWD, Wayland DnD, `SIGUSR1` live reload, plus 4-margin fill + single-pass Pass 1 + persistent `raster_scratch`. |
| 6 | **`v1.17.1`** | `d85f6ea` | 2026-12-26 | `wls-term` | **Tier 3 production release (HEAD):** native Wayland IME (`zwp_text_input_v3`), sparse `BTreeMap` `GraphemeOverflowStore`, role-grouped RSS-capped multi-font fallback chain, linear-time KMP scrollback search, `OnceLock` hostname cache, strict `6`-crate / `3`-lib / `12 B` `Cell` / `680 B` `Terminal` ceilings. |

---

## 4. Master Cross-Version Progression Matrix (`2.60 GHz` Locked)

All latency & throughput entries are **medians** (`v1.9.1 → v1.17.1` delta in final column).

| Pillar / KPI | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.2` | `v1.16.0` | **`v1.17.1`** | `v1.9.1 → v1.17.1` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Binary size** (stripped) | `1.32 MiB` | `1.31 MiB` | `1.33 MiB` | `1.39 MiB` | `1.45 MiB` | **`1.53 MiB`** | `+221.2 KiB` (`+16.4%`) |
| **ELF `.text`** | `990.9 KiB` | `1,025.2 KiB` | `1,044.8 KiB` | `1,099.0 KiB` | `1,147.9 KiB` | **`1,219.4 KiB`** | `+228.5 KiB` (`+23.1%`) |
| **`DT_NEEDED` / Crates (direct/total)** | `3` / `5/54` | `4` / `5/54` | `3` / `6/54` | `3` / `6/54` | `3` / `6/54` | **`3` / `6/54`** | `0` libs / `+1` direct |
| **`Cell` / `Glyph` / `Terminal`** | `12 / 40 / 472 B` | `12 / 24 / 752 B` | `12 / 24 / 784 B` | `12 / 24 / 680 B` | `12 / 24 / 672 B` | **`12 / 24 / 680 B`** | `0 B` / `-16 B` / `+208 B` |
| **`S-1` `--version` cold exec** | `3.29 ms` | `3.40 ms` | `3.24 ms` | `3.33 ms` | `3.16 ms` | **`2.98 ms`** | **`-9.6%` (`1.11×`)** |
| **`S-3` `Terminal::with_config`** | `27.89 µs` | `27.97 µs` | `27.88 µs` | `27.95 µs` | `27.95 µs` | **`27.84 µs`** | **`-0.2%`** (flat) |
| **`VT-1` Plain ASCII** (`800 KB`) | `34.99 MB/s` | `41.95 MB/s` | `57.89 MB/s` | `66.26 MB/s` | `56.90 MB/s` | **`64.74 MB/s`** | **`+85.0%` (`1.85×`)** |
| **`VT-2` Colored SGR** (`990 KB`) | `42.75 MB/s` | `47.22 MB/s` | `59.47 MB/s` | `65.08 MB/s` | `57.62 MB/s` | **`64.21 MB/s`** | **`+50.2%` (`1.50×`)** |
| **`VT-3` Unicode/Emoji TUI** (`500 KB`) | `64.35 MB/s` | `58.21 MB/s` | `77.57 MB/s` | `78.85 MB/s` | `74.54 MB/s` | **`29.63 MB/s`**¹ | `-54.0%` (lossless clusters¹) |
| **`VT-4` Alt-screen TUI** (`200` frames) | `5,711 FPS` | `5,738 FPS` | `7,532 FPS` | `7,755 FPS` | `7,430 FPS` | **`2,522 FPS`**¹ | `-55.8%` (`21×` > 120 Hz¹) |
| **`VT-5a` `OSC 8` Unique URLs** (`5k`) | — | — | — | `43.35 MB/s` | `41.89 MB/s` | **`42.93 MB/s`** | `-1.0%` vs `v1.13.2` |
| **`VT-5b` `OSC 8` Reused URLs** (`5k`) | — | — | — | `48.94 MB/s` | `46.51 MB/s` | **`48.24 MB/s`** | `-1.4%` vs `v1.13.2` |
| **`VT-6a` Search (adversarial 3k)** | — | — | — | — | `11.14 ms` | **`5.31 ms`** | **`2.10×` faster** vs `v1.16.0` |
| **`VT-6b` Resize `120→80→120`** | `25.59 µs`² | `25.56 µs`² | `25.43 µs`² | `25.54 µs`² | `110.56 µs` | **`104.67 µs`** | full `CELL_WRAP` reflow |
| **`R-1` `820×540` full text** | `1,567.3 µs` | `1,429.2 µs` | `493.9 µs` | `488.6 µs` | `492.1 µs` | **`488.2 µs`** | **`3.21×` faster** (`-68.9%`) |
| **`R-2` `1080p` dense bold full** | `8,294.2 µs` | `7,440.6 µs` | `2,624.4 µs` | `2,555.3 µs` | `2,551.4 µs` | **`2,521.4 µs`** | **`3.29×` faster** (`-69.6%`) |
| **`R-3` `1080p` full TUI** | `1,618.7 µs` | `1,591.9 µs` | `1,484.0 µs` | `1,387.3 µs` | `1,436.5 µs` | **`1,524.4 µs`** | **`1.06×` faster** (`-5.8%`) |
| **`R-4` `1080p` 1-row partial** | `149.8 µs` | `136.1 µs` | `46.6 µs` | `46.4 µs` | `47.0 µs` | **`46.4 µs`** | **`3.23×` faster** (`-69.0%`) |
| **`R-5` `1080p` topbar-only hover** | `16.4 µs`³ | `20.5 µs` | `18.1 µs` | `17.7 µs` | `17.8 µs` | **`18.3 µs`** | `0.11%` of 60 Hz |
| **`R-6` `4K 2×` 1-row partial** | `493.6 µs` | `428.8 µs` | `143.2 µs` | `142.4 µs` | `144.4 µs` | **`145.0 µs`** | **`3.40×` faster** (`-70.6%`) |
| **`M-1` Normalized private idle RAM** | `288 KiB` | `288 KiB` | `280 KiB` | `284 KiB` | `272 KiB` | **`288 KiB`** | **`0 KiB`** (flat) |
| **`M-3` `CSI 3 J` scrollback reclaimed** | `0.0%` (`0 KiB`) | `84.2%` | `88.2%` | `88.2%` | `88.1%` | **`88.1%`** | **`+4,152 KiB`** reclaimed |

> ¹ `v1.11.0–v1.16.0` discarded trailing grapheme continuation codepoints (`⚠️`, `👨‍💻`, `👍🏽`, `é`) after computing display width; `v1.17.1` stores full multi-codepoint clusters in `GraphemeOverflowStore` for lossless clipboard copy (see Section 5.3).  
> ² `v1.9.1–v1.13.2` truncated/padded rows on resize without logical-line reflow; `v1.16.0+` performs full `CELL_WRAP`-aware reflow.  
> ³ `v1.9.1` predated the anti-aliased topbar close button (`CloseButtonState::Normal`/`Hovered`).

---

## 5. Pillar Deep-Dives

### 5.1 Binary, ELF Sections, Dependencies & Core Structs

Measured on the **clean, unmodified `--release` binary** of each tag (`stat -c %s`, `readelf -SW`, `readelf -d`, `Cargo.toml`/`Cargo.lock`):

| Version | Binary Size | ELF `.text` | ELF `.rodata` | `.data.rel.ro` | `.eh_frame*` | `DT_NEEDED` | `libm.so.6` | Direct / Total Crates |
| :--- | ---: | ---: | ---: | ---: | ---: | :---: | :---: | :---: |
| **`v1.9.1`** | `1,381,368 B` (`1.32 MiB`) | `990.9 KiB` | `85.5 KiB` | `58.5 KiB` | `95.0 KiB` | `3` | No | `5 / 54` |
| **`v1.11.0`** | `1,374,096 B` (`1.31 MiB`) | `1,025.2 KiB` | `87.9 KiB` | `51.9 KiB` | `82.8 KiB` | `4` | **Yes** | `5 / 54` |
| **`v1.12.1`** | `1,395,904 B` (`1.33 MiB`) | `1,044.8 KiB` | `87.9 KiB` | `52.1 KiB` | `84.0 KiB` | `3` | No | `6 / 54` |
| **`v1.13.2`** | `1,458,360 B` (`1.39 MiB`) | `1,099.0 KiB` | `89.1 KiB` | `52.9 KiB` | `87.9 KiB` | `3` | No | `6 / 54` |
| **`v1.16.0`** | `1,520,896 B` (`1.45 MiB`) | `1,147.9 KiB` | `95.7 KiB` | `53.9 KiB` | `91.2 KiB` | `3` | No | `6 / 54` |
| **`v1.17.1`** | **`1,607,896 B` (`1.53 MiB`)** | **`1,219.4 KiB`** | **`97.9 KiB`** | **`56.9 KiB`** | **`95.2 KiB`** | **`3`** | **No** | **`6 / 54`** |

**Dynamic linkage (`v1.17.1`):** `libxkbcommon.so.0`, `libgcc_s.so.1`, `libc.so.6`. Zero GPU, OpenGL, Vulkan, GTK, Qt, FreeType, HarfBuzz, Fontconfig, or `libm` dependencies (`v1.11.0` temporarily pulled in `libm.so.6` via `f32::sqrt` in the `v1.10.0` anti-aliased close button, which `v1.12.1` eliminated with inline `sqrtss`). Switching `[profile.release]` from `lto="thin"` (`v1.9.1`) to `lto="fat"` (`v1.11.0`) shrank `.eh_frame*` (`-12.2 KiB`) and `.data.rel.ro` (`-6.6 KiB`) enough that `v1.11.0` was `7.1 KiB` smaller than `v1.9.1` despite adding full Unicode 16.0 & Kitty keyboard support.

**Core Struct Ceilings (`std::mem::size_of`):**

| Struct | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.2` | `v1.16.0` | **`v1.17.1`** | Budget / Note |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| `Cell` | `12 B` | `12 B` | `12 B` | `12 B` | `12 B` | **`12 B`** | Strictly locked (`<= 12 B`); `5.33` cells per 64 B cache line |
| `RasterizedGlyph` | `40 B` | `24 B` | `24 B` | `24 B` | `24 B` | **`24 B`** | `-40%` reduction in `v1.11.0` via packed metrics |
| `GraphemeState` | — | `24 B` | `12 B` | `12 B` | `12 B` | **`12 B`** | `-50%` reduction in `v1.12.1` |
| `Terminal` | `472 B` | `752 B` | `784 B` | `680 B` | `672 B` | **`680 B`** | Strictly locked (`<= 680 B`) via boxed cold/sparse stores |

---

### 5.2 Cold Startup & Initialization Latency

| Version | `S-1` `--version` Exec (`30` runs, clean bin) | `S-2` `FontRenderer::with_font(15.0)` (`15` runs) | `S-3` `Terminal::with_config(120×40)` (`200` runs) |
| :--- | :---: | :---: | :---: |
| **`v1.9.1`** | `3.29 ms` (min `2.62` / p95 `4.76`) | `404.0 µs` (`mmap`, min `301.3` / p95 `439.6`) | `27.89 µs` (min `27.68` / p95 `27.99`) |
| **`v1.11.0`** | `3.40 ms` (min `3.09` / p95 `6.49`) | `904.5 µs` (`owned`¹, min `857.1` / p95 `961.7`) | `27.97 µs` (min `27.88` / p95 `28.15`) |
| **`v1.12.1`** | `3.24 ms` (min `2.77` / p95 `4.32`) | `904.8 µs` (`owned`¹, min `858.0` / p95 `947.0`) | `27.88 µs` (min `27.71` / p95 `31.08`) |
| **`v1.13.2`** | `3.33 ms` (min `2.78` / p95 `5.99`) | `882.6 µs` (`owned`¹, min `805.9` / p95 `937.7`) | `27.95 µs` (min `27.88` / p95 `27.98`) |
| **`v1.16.0`** | `3.16 ms` (min `2.86` / p95 `4.46`) | `893.1 µs` (`owned`¹, min `788.3` / p95 `944.3`) | `27.95 µs` (min `27.93` / p95 `27.97`) |
| **`v1.17.1`** | **`2.98 ms`** (min `2.50` / p95 `3.16`) | **`882.1 µs`** (`owned`¹, min `818.3` / p95 `935.2`) | **`27.84 µs`** (min `27.77` / p95 `28.02`) |

> ¹ In the rootless sandbox (`uid 65534`), `S-2` reads the `2.81 MiB` font into `Vec<u8>` (`~480 µs` `read()` copy). On a standard host (`uid 0`), `v1.11.0–v1.17.1` zero-copy `mmap` the primary font at `~400 µs` (`~0.4 ms` @ `2.60 GHz`), and `v1.17.1`'s multi-font fallback chain opens fallback faces lazily on first missing glyph (`0 µs` startup cost).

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
| **`v1.17.1`** | **`12.36 ms` · `64.74 MB/s` (`61.74 MiB/s`) · `40.2 c/B`** | **`15.42 ms` · `64.21 MB/s` (`61.24 MiB/s`) · `40.5 c/B`** | **`16.87 ms` · `29.63 MB/s` · `87.8 c/B`** | **`79.31 ms` · `22.62 MB/s` · `2,522 FPS`** |

#### `OSC 8` Hyperlink Streams (`VT-5a` – `VT-5c`, `v1.13.2+`)

| Version | `VT-5a` Unique `https://` (`510,000 B`, eviction) | `VT-5b` Reused `https://` (`510,000 B`, `200` interned) | `VT-5c` `file://` Parse & Security Reject¹ (`232,000 B`) |
| :--- | :---: | :---: | :---: |
| **`v1.13.2`** | `11.76 ms` · `43.35 MB/s` (`41.34 MiB/s`) · `60.0 c/B` | `10.42 ms` · `48.94 MB/s` (`46.68 MiB/s`) · `53.1 c/B` | `3.28 ms` · `70.69 MB/s` (`67.42 MiB/s`) · `36.8 c/B` |
| **`v1.16.0`** | `12.17 ms` · `41.89 MB/s` (`39.95 MiB/s`) · `62.1 c/B` | `10.97 ms` · `46.51 MB/s` (`44.36 MiB/s`) · `55.9 c/B` | `3.68 ms` · `63.02 MB/s` (`60.10 MiB/s`) · `41.3 c/B` |
| **`v1.17.1`** | **`11.88 ms` · `42.93 MB/s` (`40.94 MiB/s`) · `60.6 c/B`** | **`10.57 ms` · `48.24 MB/s` (`46.00 MiB/s`) · `53.9 c/B`** | **`3.35 ms` · `69.22 MB/s` (`66.01 MiB/s`) · `37.6 c/B`** |

> ¹ `wls-term` intentionally restricts clickable `OSC 8` links to `http(s)://` via `validate_http_url()`. Consequently, `VT-5c` (`file://host/...`) measures `OSC 8` parsing + strict scheme-rejection throughput (`0` stored spans), while `VT-5a` and `VT-5b` measure live `HyperlinkStore` allocation, interning, and span eviction.

#### Tier 2/3 Micro-Benchmarks: Scrollback Search & Soft-Wrap Reflow (`VT-6`)

| Workload | `v1.9.1–v1.13.2` | `v1.16.0` | **`v1.17.1`** | Delta (`v1.16.0 → v1.17.1`) |
| :--- | :---: | :---: | :---: | :---: |
| **`VT-6a-typ` Search literal** (`"latency=0.14ms"`, `3,039` matches / 3k lines) | — | `2,479.2 µs` (`2.48 ms`) | **`2,552.3 µs` (`2.55 ms`)** | `+2.9%` (linear-time KMP) |
| **`VT-6a-adv` Search adversarial** (`"a"*31 + "b"` on `"a"*118 + "c"`, 3k lines) | — | `11,142.8 µs` (`11.14 ms`) | **`5,312.5 µs` (`5.31 ms`)** | **`-52.3%` (`2.10×` faster)** |
| **`VT-6b` Resize `120→80→120`** (`200` × 160-col wrapped lines) | `25.4–25.6 µs` (no reflow) | `110.56 µs` (`0.111 ms`) | **`104.67 µs` (`0.105 ms`)** | **`-5.3%`** (`0.63%` of 60 Hz) |

#### Root-Cause Attribution of VT Inflections

1. **Why `VT-1`/`VT-2` dipped in `v1.16.0` (`66.26 → 56.90 MB/s`) and recovered in `v1.17.1` (`64.74 MB/s`):** The hot ASCII paths (`Perform::print`, `print_ascii_fast`, `scroll_up`, `BoundedVteParser::advance`) were byte-for-byte identical between `v1.13.2` and `v1.16.0`. In `v1.16.0`, growing `Perform::osc_dispatch` with inline `OSC 7` hostname reads (`std::fs::read_to_string("/proc/sys/kernel/hostname")`) perturbed LLVM fat-LTO inlining inside `vte::Parser::advance`. Outlining `cached_local_hostname()` (`OnceLock`) in `v1.17.1` restored clean codegen, recovering `VT-1`/`VT-2` to within `1.3%–2.3%` of `v1.13.2` (the small residual is a single predicted-not-taken `if self.grapheme_store.is_some()` guard).
2. **Why `VT-3`/`VT-4` shifted in `v1.17.1` (`74.54 → 29.63 MB/s`, `7,430 → 2,522 FPS`):** Unlike `v1.11.0–v1.16.0` (which discarded trailing combining marks, VS16, and ZWJ emoji continuations), `v1.17.1` preserves full multi-codepoint clusters in `GraphemeOverflowStore` (`BTreeMap<(u64, u16), Box<str>>`) for lossless selection copy. Currently, once the first multi-codepoint cluster activates `self.grapheme_store = Some(...)`, every subsequent cell overwrite invokes out-of-line `clear_grapheme_cell_cold()` → `BTreeMap::remove`, even for plain ASCII cells and freshly cleared rows (`CSI 2 J`). Even with this unoptimized guard, `VT-4` parses **2,522 full 40×120 emoji frames/sec (`21×` faster than 120 Hz)**. **Tracked optimization:** claiming 1 unused bit in `Cell::flags` (`CELL_HAS_GRAPHEME: u16 = 1 << 12`, `0 B` struct cost) and folding it into the existing `(old_flags & (CELL_WIDE | CELL_WIDE_SPACER | CELL_HAS_GRAPHEME)) != 0` check eliminates 100% of `BTreeMap::remove` calls on non-grapheme cells.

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

#### `v1.17.1` Tail Latency & Display Frame-Budget Headroom (`60 Hz` = `16.67 ms`, `120 Hz` = `8.33 ms`)

| Workload | `min` | `median` | `p95` | `60 Hz` Budget % | `120 Hz` Budget % | Speedup vs `v1.9.1` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **`R-1`** `820×540` full (`89×26`) | `486.0 µs` | **`488.2 µs`** | `493.3 µs` | `2.93%` | `5.86%` | **`3.21×`** (`-68.9%`) |
| **`R-2`** `1080p` dense bold full (`211×54`) | `2,512.6 µs` | **`2,521.4 µs`** | `2,549.7 µs` | **`15.13%`** | **`30.26%`** | **`3.29×`** (`-69.6%`) |
| **`R-3`** `1080p` full TUI (`211×54`) | `1,512.4 µs` | **`1,524.4 µs`** | `1,545.1 µs` | `9.15%` | `18.29%` | **`1.06×`** (`-5.8%`) |
| **`R-4`** `1080p` 1-row partial typing | `46.2 µs` | **`46.4 µs`** | `46.7 µs` | **`0.28%`** | **`0.56%`** | **`3.23×`** (`-69.0%`) |
| **`R-5`** `1080p` topbar-only hover | `16.0 µs` | **`18.3 µs`** | `18.5 µs` | `0.11%` | `0.22%` | `0.90×` (AA `×` button) |
| **`R-6`** `4K 2×` 1-row partial typing | `144.3 µs` | **`145.0 µs`** | `149.2 µs` | **`0.87%`** | **`1.74%`** | **`3.40×`** (`-70.6%`) |

> Note on `R-3` (`1080p` TUI): `v1.17.1` (`1.52 ms`, `656 FPS`) is `+9.9%` over `v1.13.2` (`1.39 ms`) because `v1.17.1` renders real fallback glyphs via its multi-font fallback chain (symbols/emoji faces) rather than drawing empty fallback boxes when the primary font lacks a codepoint. Even on a worst-case full-screen 1080p redraw, `v1.17.1` consumes `< 10%` of a 60 Hz frame.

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
| **`v1.17.1`** | `owned`¹ | `4,511` / `3,164 KiB` | **`288 KiB`** | `9,223` / `7,876 KiB` (`+4,712 KiB`) | `1,570.7 KiB` | `5,071` / `3,724 KiB` (`0`) | **`4,152 KiB` (`88.1%`)** |

> ¹ Inside the rootless user-namespace sandbox (`uid 65534`), `v1.11.0–v1.17.1` use `FontBacking::Owned` (`+2,876 KiB` `Pss_Anon`). On a standard Linux host (`uid 0`), the font zero-copy `mmap`s into `Pss_File`, yielding **`~1.6 MiB` total PSS** (`288 KiB` `Pss_Anon` + `~1,347 KiB` `Pss_File`).  
> ² Normalized private idle RAM = `M-1 Pss_Anon - 2,876 KiB` (for `Owned` backing) = pure terminal grid + glyph cache + Rust runtime heap.  
> ³ Theoretical cell payload for `1,000` full `120`-col lines (`12 B/Cell`) is `1,406.25 KiB`; measured `1,568–1,571 KiB` reflects `11.7%` glibc `ptmalloc2` chunk metadata + `VecDeque` ring overhead.

**`M-4` Grapheme Store Boundedness (`v1.16.0` vs. `v1.17.1`):**  
Feeding `2,000` lines saturated with multi-codepoint ZWJ/combining sequences (`é`, `👨‍💻`, `👍🏽`, `🇺🇸`, `⚠️`, `ä`) hits `GraphemeOverflowStore`'s `8,192`-entry hard cap and adds **`+792 KiB`** bounded private RAM over `v1.16.0` (`+2,848 KiB` vs `+2,056 KiB` above `M-3`, `~99 B/entry`). Following with `RIS` (`\x1bc`) drops `sb_len = 0, sb_cap = 0` and clears `grapheme_store = None` in `v1.17.1`; `Pss_Anon` stays flat in both `v1.16.0` (`5,764 → 5,768 KiB`) and `v1.17.1` (`6,572 → 6,572 KiB`) because `glibc` `ptmalloc2` retains freed sub-`MMAP_THRESHOLD` (`< 128 KiB`) heap chunks in its arena for reuse, whereas bulk `M-3` (`4.7 MiB`) crosses `ptmalloc2`'s trim threshold and returns `88.1%` immediately to the kernel.

---

### 5.6 Derived Efficiency Ratios & Phase-by-Phase Cost of Features

#### Binary & CPU Efficiency Across Releases

| Version | `VT-1` Cycles/Byte | `VT-2` Cycles/Byte | `VT-1` MB/s per MiB Binary | `VT-2` MB/s per MiB Binary | `R-2` `120 Hz` Frame Budget |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **`v1.9.1`** | `74.3` | `60.8` | `26.6` | `32.5` | `99.53%` |
| **`v1.11.0`** | `62.0` | `55.1` | `32.0` | `36.0` | `89.29%` |
| **`v1.12.1`** | `44.9` | `43.7` | `43.5` | `44.7` | `31.49%` |
| **`v1.13.2`** | **`39.2`** | **`40.0`** | **`47.6`** | **`46.8`** | `30.66%` |
| **`v1.16.0`** | `45.7` | `45.1` | `39.2` | `39.7` | `30.62%` |
| **`v1.17.1`** | `40.2` | `40.5` | `42.2` | `41.9` | **`30.26%`** |

#### Phase-by-Phase Feature Cost Attribution

| Transition | `Δ` Binary / `.text` | `Δ VT-1` / `VT-2` | `Δ R-2` (1080p Bold) | `Δ R-4` / `R-6` (1-Row) | `Δ` Idle Priv RAM | Engineering Attribution |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| **`v1.9.1 → v1.11.0`** | `-7.1` / `+34.2 KiB` | `+19.9%` / `+10.5%` | `-10.3%` | `-9.1%` / `-13.1%` | `0 KiB` | Fat LTO + CSI coalescing + `24 B` glyph paid for Unicode 16.0 & Kitty keyboard *while shrinking the binary*; `libm.so.6` added by AA close-button `sqrt`. |
| **`v1.11.0 → v1.12.1`** | `+21.3` / `+19.6 KiB` | **`+38.0%`** / **`+25.9%`** | **`-64.7%`** | **`-65.8%`** / **`-66.6%`** | `-8 KiB` | **Highest-ROI release:** SSE2 SWAR blitter, pre-dilated bold cache, `memchr` scanner, and inline `sqrtss` (`libm.so.6` removed) gave `~3×` faster rendering for `+21 KiB`. |
| **`v1.12.1 → v1.13.2`** | `+61.0` / `+54.1 KiB` | **`+14.5%`** / **`+9.4%`** | `-2.6%` | `-0.5%` / `-0.6%` | `+4 KiB` | Added `OSC 8` + URL detection while *accelerating* ASCII/SGR (`Pen::eff_cell`) and shrinking `Terminal` (`784→680 B`) + L1i `render_row`. |
| **`v1.13.2 → v1.16.0`** | `+61.1` / `+49.0 KiB` | `-14.1%` / `-11.5%` | `-0.2%` | `+1.4%` / `+1.4%` | `-12 KiB` | Tier 1–2 UX (`wls-term` rename, dead keys, `CELL_WRAP` reflow, search, `OSC 7`, DnD, `SIGUSR1`); single-pass Pass 1 held rendering flat while `osc_dispatch` growth caused a temporary LTO VT dip. |
| **`v1.16.0 → v1.17.1`** | `+85.0` / `+71.5 KiB` | **`+13.8%`** / **`+11.4%`** | **`-1.2%`** | **`-1.2%`** / `+0.4%` | `+16 KiB` | Tier 3 (Wayland IME, multi-font fallback, **`2.10×`** KMP search, `OnceLock` hostname) achieved the **fastest `R-1`, `R-2`, and `S-1` ever** and recovered ASCII/SGR VT; explicit `VT-3`/`VT-4` grapheme-store tradeoff documented above. |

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

# 3. Throughput & renderer micro-benchmarks (pinned to CPU 2)
taskset -c 2 cargo run --release --features bench -- --bench

# 4. Isolated memory & CSI 3 J reclamation check (must be run from a non-tmpfs filesystem)
taskset -c 2 cargo run --release --features bench -- --bench-mem
```
