//! Reproducible zero-dependency benchmark harness (`cargo run --release --features bench -- --bench`).
//! Compiled out of default release builds (`0 B` overhead when the `bench` feature is disabled).

use std::fmt::Write as _;
use std::hint::black_box;
use std::io::Write as _;
use std::mem::size_of;
use std::time::{Duration, Instant};

use crate::render::{
    DamageRect, FrameParams,
    canvas::Canvas,
    font::FontRenderer,
    raster::RasterizedGlyph,
    render_frame_into,
    topbar::CloseButtonState,
};
use crate::term::color::{DEFAULT_BG, DEFAULT_FG};
use crate::term::{BoundedVteParser, Cell, DirtyState, Terminal};

#[derive(Clone, Copy)]
struct Stats {
    min_us: f64,
    median_us: f64,
    p95_us: f64,
}

fn compute_stats(samples: &mut [Duration]) -> Stats {
    if samples.is_empty() {
        return Stats {
            min_us: 0.0,
            median_us: 0.0,
            p95_us: 0.0,
        };
    }
    samples.sort_unstable();
    let len = samples.len();
    let min_us = samples[0].as_secs_f64() * 1e6;
    let median_us = samples[len / 2].as_secs_f64() * 1e6;
    let p95_idx = ((len * 95).div_ceil(100)).saturating_sub(1).min(len - 1);
    let p95_us = samples[p95_idx].as_secs_f64() * 1e6;
    Stats {
        min_us,
        median_us,
        p95_us,
    }
}

struct KpiRecord {
    id: &'static str,
    label: &'static str,
    stats: Stats,
    bytes: Option<usize>,
    frames: Option<usize>,
    fps: Option<f64>,
    mb_s: Option<f64>,
}

fn feed_chunks(parser: &mut BoundedVteParser, term: &mut Terminal, payload: &[u8]) {
    for chunk in payload.chunks(16_384) {
        term.reset_read_budget();
        parser.advance(term, chunk);
    }
}

fn default_frame_params<'a>(
    term: &'a Terminal,
    scale_120: u32,
    dirty: DirtyState,
    dirty_topbar: bool,
    close_button: CloseButtonState,
) -> FrameParams<'a> {
    FrameParams {
        term,
        topbar_label: "wls-term",
        topbar_cwd: Some("~/Projects/wls-term"),
        has_active_command: false,
        show_topbar: true,
        theme_accent: None,
        theme_muted: None,
        theme_border: None,
        bell_active: false,
        close_button,
        focused: true,
        scale_120,
        padding_logical: 8,
        dirty,
        dirty_topbar,
        hovered_url: None,
        search_banner: None,
        search_matches: &[],
        search_active: None,
        url_hints: &[],
        preedit: None,
    }
}

fn bench_vt_throughput(
    id: &'static str,
    label: &'static str,
    payload: &[u8],
    warmups: usize,
    runs: usize,
    frames: Option<usize>,
) -> KpiRecord {
    let mut parser = BoundedVteParser::new();
    for _ in 0..warmups {
        let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
        feed_chunks(&mut parser, &mut t, payload);
        black_box((t.cursor_x, t.cursor_y));
    }
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
        let t0 = Instant::now();
        feed_chunks(&mut parser, &mut t, payload);
        samples.push(t0.elapsed());
        black_box((t.cursor_x, t.cursor_y));
    }
    let stats = compute_stats(&mut samples);
    let med_s = (stats.median_us / 1e6).max(1e-12);
    let mb_s = Some((payload.len() as f64 / 1e6) / med_s);
    let fps = frames.map(|f| (f as f64) / med_s);
    KpiRecord {
        id,
        label,
        stats,
        bytes: Some(payload.len()),
        frames,
        fps,
        mb_s,
    }
}

pub fn run_bench(mem_only: bool, json: bool) -> Result<(), String> {
    if mem_only {
        return run_mem_bench(json);
    }

    let mut records: Vec<KpiRecord> = Vec::with_capacity(20);

    // S-2: Cold FontRenderer::with_font(15.0, None)
    {
        for _ in 0..2 {
            let f = FontRenderer::with_font(15.0, None)?;
            black_box((f.cell_width, f.cell_height));
        }
        let mut samples = Vec::with_capacity(15);
        for _ in 0..15 {
            let t0 = Instant::now();
            let f = FontRenderer::with_font(15.0, None)?;
            samples.push(t0.elapsed());
            black_box((f.cell_width, f.cell_height));
        }
        records.push(KpiRecord {
            id: "S-2",
            label: "FontRenderer::with_font(15.0)",
            stats: compute_stats(&mut samples),
            bytes: None,
            frames: None,
            fps: None,
            mb_s: None,
        });
    }

    // S-3: Cold Terminal::with_config(120, 40, ..., 3_000)
    {
        for _ in 0..10 {
            black_box(Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000));
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            let t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            samples.push(t0.elapsed());
            black_box(t);
        }
        records.push(KpiRecord {
            id: "S-3",
            label: "Terminal::with_config(120x40)",
            stats: compute_stats(&mut samples),
            bytes: None,
            frames: None,
            fps: None,
            mb_s: None,
        });
    }

    // VT-1: Plain ASCII bulk flood (10,000 x 80 B = 800,000 B)
    {
        let line =
            "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdef\r\n";
        let payload = line.as_bytes().repeat(10_000);
        records.push(bench_vt_throughput(
            "VT-1",
            "Plain ASCII (10k lines)",
            &payload,
            3,
            11,
            None,
        ));
    }

    // VT-2: Colored SGR log stream (10,000 lines = 990,000 B)
    let sgr_payload = {
        let line = "\x1b[1;32m[INFO]\x1b[0m \x1b[38;2;137;180;250m2026-12-26\x1b[0m service=wls-term latency=0.14ms status=200 ok\r\n";
        line.as_bytes().repeat(10_000)
    };
    records.push(bench_vt_throughput(
        "VT-2",
        "Colored SGR (10k lines)",
        &sgr_payload,
        3,
        11,
        None,
    ));

    // VT-3: Unicode/Emoji TUI (~500 KB with combining marks, ZWJ, VS16, flags)
    {
        let line = "\x1b[38;2;127;200;255m●\x1b[0m cafe\u{0301} \u{26a0}\u{fe0f} \u{1f468}\u{200d}\u{1f4bb} \u{1f44d}\u{1f3fd} \u{1f1fa}\u{1f1f8} 日本語テスト status=ok latency=1.2ms\r\n";
        let payload = line.as_bytes().repeat(5_500);
        records.push(bench_vt_throughput(
            "VT-3",
            "Unicode/Emoji TUI",
            &payload,
            3,
            11,
            None,
        ));
    }

    // VT-4: Alt-screen 200-frame TUI redraw
    {
        let mut payload = Vec::with_capacity(1_850_000);
        payload.extend_from_slice(b"\x1b[?1049h");
        for frame in 0..200usize {
            payload.extend_from_slice(b"\x1b[H\x1b[2J");
            for r in 0..38usize {
                let _ = write!(
                    &mut payload,
                    "\x1b[{};1H\x1b[1;34m[{:03}:{:02}]\x1b[0m \u{26a0}\u{fe0f} \u{1f468}\u{200d}\u{1f4bb} worker-{:02} cpu={:02}% mem=42.1MiB status=running",
                    r + 1,
                    frame,
                    r,
                    r,
                    (frame + r) % 100
                );
            }
            payload.extend_from_slice(
                b"\x1b[40;1H\x1b[7m wls-term TUI benchmark  |  200 frames  |  alt-screen \x1b[0m",
            );
        }
        payload.extend_from_slice(b"\x1b[?1049l");
        records.push(bench_vt_throughput(
            "VT-4",
            "Alt-screen TUI (200 frames)",
            &payload,
            2,
            7,
            Some(200),
        ));
    }

    // VT-5a: OSC 8 unique https:// URLs (5,000 lines)
    {
        let mut payload = Vec::with_capacity(550_000);
        for i in 0..5_000usize {
            let _ = write!(
                &mut payload,
                "item {i:04}: \x1b]8;;https://example.com/docs/page/{i:05}?ref=bench\x1b\\link-{i:04}\x1b]8;;\x1b\\ ok\r\n"
            );
        }
        records.push(bench_vt_throughput(
            "VT-5a",
            "OSC 8 unique https:// (5k)",
            &payload,
            3,
            11,
            None,
        ));
    }

    // VT-5b: OSC 8 reused https:// URLs (5,000 lines cycling 200 interned URLs)
    {
        let mut payload = Vec::with_capacity(550_000);
        for i in 0..5_000usize {
            let u = i % 200;
            let _ = write!(
                &mut payload,
                "item {i:04}: \x1b]8;;https://example.com/docs/page/{u:05}?ref=bench\x1b\\link-{i:04}\x1b]8;;\x1b\\ ok\r\n"
            );
        }
        records.push(bench_vt_throughput(
            "VT-5b",
            "OSC 8 reused https:// (5k)",
            &payload,
            3,
            11,
            None,
        ));
    }

    // VT-5c: OSC 8 file:// parse & security reject (5,000 lines)
    {
        let mut payload = Vec::with_capacity(260_000);
        for i in 0..5_000usize {
            let _ = write!(
                &mut payload,
                "\x1b]8;;file://localhost/tmp/file-{i:04}.txt\x1b\\file-{i:04}\x1b]8;;\x1b\\\r\n"
            );
        }
        records.push(bench_vt_throughput(
            "VT-5c",
            "OSC 8 file:// reject (5k)",
            &payload,
            3,
            11,
            None,
        ));
    }

    // VT-6a-typ: Scrollback literal search ("latency=0.14ms" over 3k lines)
    {
        let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
        let mut parser = BoundedVteParser::new();
        feed_chunks(&mut parser, &mut t, &sgr_payload);
        for _ in 0..3 {
            black_box(t.search_text("latency=0.14ms", 4096).len());
        }
        let mut samples = Vec::with_capacity(15);
        for _ in 0..15 {
            let t0 = Instant::now();
            let hits = t.search_text("latency=0.14ms", 4096);
            samples.push(t0.elapsed());
            black_box(hits.len());
        }
        records.push(KpiRecord {
            id: "VT-6a-typ",
            label: "Search literal (3k lines)",
            stats: compute_stats(&mut samples),
            bytes: None,
            frames: None,
            fps: None,
            mb_s: None,
        });
    }

    // VT-6a-adv: Scrollback adversarial repeated-prefix search ("a"*31 + "b" on "a"*118 + "c")
    {
        let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
        let mut parser = BoundedVteParser::new();
        let adv_line = format!("{}c\r\n", "a".repeat(118));
        let adv_payload = adv_line.as_bytes().repeat(3_200);
        feed_chunks(&mut parser, &mut t, &adv_payload);
        let needle = format!("{}b", "a".repeat(31));
        for _ in 0..3 {
            black_box(t.search_text(&needle, 4096).len());
        }
        let mut samples = Vec::with_capacity(15);
        for _ in 0..15 {
            let t0 = Instant::now();
            let hits = t.search_text(&needle, 4096);
            samples.push(t0.elapsed());
            black_box(hits.len());
        }
        records.push(KpiRecord {
            id: "VT-6a-adv",
            label: "Search adversarial (3k lines)",
            stats: compute_stats(&mut samples),
            bytes: None,
            frames: None,
            fps: None,
            mb_s: None,
        });
    }

    // VT-6b: Resize reflow 120 -> 80 -> 120 (200 x 160-col wrapped lines)
    {
        let mut base = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
        let mut parser = BoundedVteParser::new();
        let long_line = format!("{}\r\n", "0123456789abcdef".repeat(10));
        let payload = long_line.as_bytes().repeat(200);
        feed_chunks(&mut parser, &mut base, &payload);
        for _ in 0..5 {
            base.resize(80, 40);
            base.resize(120, 40);
            black_box(base.screen_to_abs_row(0));
        }
        let mut samples = Vec::with_capacity(31);
        for _ in 0..31 {
            let t0 = Instant::now();
            base.resize(80, 40);
            base.resize(120, 40);
            samples.push(t0.elapsed());
            black_box(base.screen_to_abs_row(0));
        }
        records.push(KpiRecord {
            id: "VT-6b",
            label: "Resize reflow 120->80->120",
            stats: compute_stats(&mut samples),
            bytes: None,
            frames: None,
            fps: None,
            mb_s: None,
        });
    }

    // R-1..R-6: Software renderer benchmarks
    let mut font = FontRenderer::with_font(15.0, None)?;
    let mut damage = Vec::with_capacity(64);

    #[derive(Clone, Copy)]
    enum RenderKind {
        FullDense,
        FullTui,
        OneRow,
        TopbarHover,
    }

    let render_cases: [(&str, &str, usize, usize, usize, usize, u32, RenderKind, usize); 6] = [
        ("R-1", "Render 820x540 full text", 820, 540, 89, 26, 120, RenderKind::FullDense, 100),
        ("R-2", "Render 1080p dense bold full", 1920, 1080, 211, 54, 120, RenderKind::FullDense, 100),
        ("R-3", "Render 1080p full TUI", 1920, 1080, 211, 54, 120, RenderKind::FullTui, 100),
        ("R-4", "Render 1080p 1-row partial", 1920, 1080, 211, 54, 120, RenderKind::OneRow, 200),
        ("R-5", "Render 1080p topbar hover", 1920, 1080, 211, 54, 120, RenderKind::TopbarHover, 200),
        ("R-6", "Render 4K 2x 1-row partial", 3840, 2160, 211, 54, 240, RenderKind::OneRow, 100),
    ];

    for (id, label, w, h, cols, rows, scale_120, kind, iters) in render_cases {
        font.set_scale_120(scale_120);
        let mut term = Terminal::with_config(cols, rows, DEFAULT_FG, DEFAULT_BG, 3_000);
        let mut parser = BoundedVteParser::new();
        match kind {
            RenderKind::FullDense | RenderKind::OneRow | RenderKind::TopbarHover => {
                for r in 0..rows {
                    let row_str = format!(
                        "\x1b[{};1H\x1b[1;34mrow{:02}\x1b[0m \x1b[32mthe quick brown fox jumps over the lazy dog 0123456789\x1b[0m \x1b[1;33mABCDEFGH\x1b[0m",
                        r + 1,
                        r
                    );
                    parser.advance(&mut term, row_str.as_bytes());
                }
            }
            RenderKind::FullTui => {
                let top = format!("\x1b[1;1H\x1b[36m┌{}┐\x1b[0m", "─".repeat(cols.saturating_sub(2)));
                parser.advance(&mut term, top.as_bytes());
                for r in 1..rows.saturating_sub(2) {
                    let line = format!(
                        "\x1b[{};1H\x1b[36m│\x1b[0m \x1b[1;32m{:>3}\x1b[0m  fn render_panel_{r:02}() -> Result<(), Error>\x1b[{};{}H\x1b[36m│\x1b[0m",
                        r + 1,
                        r,
                        r + 1,
                        cols
                    );
                    parser.advance(&mut term, line.as_bytes());
                }
                let bot = format!(
                    "\x1b[{};1H\x1b[7m NORMAL  src/main.rs  UTF-8  100% \x1b[0m",
                    rows
                );
                parser.advance(&mut term, bot.as_bytes());
            }
        }

        let mut buf = vec![0u8; w * h * 4];
        let (dirty, dirty_topbar) = match kind {
            RenderKind::FullDense | RenderKind::FullTui => (
                DirtyState {
                    all: true,
                    ..DirtyState::default()
                },
                true,
            ),
            RenderKind::OneRow => {
                let mut d = DirtyState::default();
                d.mark_row(0);
                (d, false)
            }
            RenderKind::TopbarHover => (DirtyState::default(), true),
        };

        for i in 0..15usize {
            let btn = if matches!(kind, RenderKind::TopbarHover) && (i & 1) == 1 {
                CloseButtonState::Hovered
            } else {
                CloseButtonState::Normal
            };
            let mut canvas = Canvas::new(&mut buf, w, h);
            render_frame_into(
                &mut canvas,
                &mut font,
                default_frame_params(&term, scale_120, dirty, dirty_topbar, btn),
                &mut damage,
            );
            black_box(damage.len());
        }

        let mut samples = Vec::with_capacity(iters);
        for i in 0..iters {
            let btn = if matches!(kind, RenderKind::TopbarHover) && (i & 1) == 1 {
                CloseButtonState::Hovered
            } else {
                CloseButtonState::Normal
            };
            let mut canvas = Canvas::new(&mut buf, w, h);
            let t0 = Instant::now();
            render_frame_into(
                &mut canvas,
                &mut font,
                default_frame_params(&term, scale_120, dirty, dirty_topbar, btn),
                &mut damage,
            );
            samples.push(t0.elapsed());
            black_box(damage.len());
        }

        let stats = compute_stats(&mut samples);
        let fps = Some(1e6 / stats.median_us.max(1e-6));
        records.push(KpiRecord {
            id,
            label,
            stats,
            bytes: None,
            frames: None,
            fps,
            mb_s: None,
        });
    }

    if json {
        print_bench_json(&records);
    } else {
        println!("wls-term {} benchmark suite (15-KPI harness)", env!("CARGO_PKG_VERSION"));
        println!(
            "struct sizes: Cell={} B, RasterizedGlyph={} B, Terminal={} B",
            size_of::<Cell>(),
            size_of::<RasterizedGlyph>(),
            size_of::<Terminal>()
        );
        println!("=========================================================================");
        for r in &records {
            let mut extra = String::new();
            if let Some(mb_s) = r.mb_s {
                let _ = write!(&mut extra, "  ({mb_s:6.2} MB/s)");
            }
            if let Some(fps) = r.fps {
                let _ = write!(&mut extra, "  ({fps:8.0} FPS)");
            }
            if r.stats.median_us >= 1_000.0 {
                println!(
                    "{:<9} {:<30} min={:7.2} ms  med={:7.2} ms  p95={:7.2} ms{extra}",
                    r.id,
                    r.label,
                    r.stats.min_us / 1e3,
                    r.stats.median_us / 1e3,
                    r.stats.p95_us / 1e3,
                );
            } else {
                println!(
                    "{:<9} {:<30} min={:7.2} us  med={:7.2} us  p95={:7.2} us{extra}",
                    r.id,
                    r.label,
                    r.stats.min_us,
                    r.stats.median_us,
                    r.stats.p95_us,
                );
            }
        }
    }

    Ok(())
}

fn print_bench_json(records: &[KpiRecord]) {
    println!("{{");
    println!("  \"version\": \"{}\",", env!("CARGO_PKG_VERSION"));
    println!("  \"mode\": \"bench\",");
    println!(
        "  \"structs\": {{ \"cell_bytes\": {}, \"glyph_bytes\": {}, \"terminal_bytes\": {} }},",
        size_of::<Cell>(),
        size_of::<RasterizedGlyph>(),
        size_of::<Terminal>()
    );
    println!("  \"kpis\": [");
    for (idx, r) in records.iter().enumerate() {
        let comma = if idx + 1 < records.len() { "," } else { "" };
        let mut fields = format!(
            "\"id\": \"{}\", \"label\": \"{}\", \"min_us\": {:.3}, \"median_us\": {:.3}, \"p95_us\": {:.3}",
            r.id, r.label, r.stats.min_us, r.stats.median_us, r.stats.p95_us
        );
        if let Some(b) = r.bytes {
            let _ = write!(&mut fields, ", \"bytes\": {b}");
        }
        if let Some(f) = r.frames {
            let _ = write!(&mut fields, ", \"frames\": {f}");
        }
        if let Some(mb_s) = r.mb_s {
            let _ = write!(&mut fields, ", \"mb_per_sec\": {mb_s:.3}");
        }
        if let Some(fps) = r.fps {
            let _ = write!(&mut fields, ", \"fps\": {fps:.1}");
        }
        println!("    {{ {fields} }}{comma}");
    }
    println!("  ]");
    println!("}}");
}

#[derive(Clone, Copy, Default)]
struct SmapsSnapshot {
    rss_kib: u64,
    pss_kib: u64,
    pss_anon_kib: u64,
    pss_file_kib: u64,
}

fn parse_kib(val: &str) -> u64 {
    val.split_whitespace()
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0)
}

fn read_smaps() -> SmapsSnapshot {
    let mut snap = SmapsSnapshot::default();
    if let Ok(text) = std::fs::read_to_string("/proc/self/smaps_rollup") {
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Rss:") {
                snap.rss_kib = parse_kib(v);
            } else if let Some(v) = line.strip_prefix("Pss:") {
                snap.pss_kib = parse_kib(v);
            } else if let Some(v) = line.strip_prefix("Pss_Anon:") {
                snap.pss_anon_kib = parse_kib(v);
            } else if let Some(v) = line.strip_prefix("Pss_File:") {
                snap.pss_file_kib = parse_kib(v);
            }
        }
    }
    snap
}

fn run_mem_bench(json: bool) -> Result<(), String> {
    let mut font = FontRenderer::with_font(15.0, None)?;
    let mut term = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
    let mut parser = BoundedVteParser::new();

    // Warm all 95 printable ASCII glyphs so M-1 reflects warm glyph cache.
    let ascii: String = (0x20u8..=0x7eu8).map(char::from).collect();
    parser.advance(&mut term, ascii.as_bytes());
    let mut buf = vec![0u8; 820 * 540 * 4];
    let mut canvas = Canvas::new(&mut buf, 820, 540);
    let mut damage: Vec<DamageRect> = Vec::new();
    render_frame_into(
        &mut canvas,
        &mut font,
        default_frame_params(
            &term,
            120,
            DirtyState {
                all: true,
                ..DirtyState::default()
            },
            true,
            CloseButtonState::Normal,
        ),
        &mut damage,
    );
    drop(buf);
    let m1 = read_smaps();

    // M-2: Full 3,000-line scrollback
    let line = "X".repeat(118) + "\r\n";
    let payload = line.as_bytes().repeat(3_200);
    feed_chunks(&mut parser, &mut term, &payload);
    let m2 = read_smaps();

    // M-3: Immediate CSI 3 J scrollback reclamation
    parser.advance(&mut term, b"\x1b[3J");
    let m3 = read_smaps();
    let added = m2.pss_anon_kib.saturating_sub(m1.pss_anon_kib);
    let reclaimed = m2.pss_anon_kib.saturating_sub(m3.pss_anon_kib);
    let reclaimed_pct = if added > 0 {
        (reclaimed as f64 / added as f64) * 100.0
    } else {
        0.0
    };

    // M-4: Bounded GraphemeOverflowStore saturation + RIS reset
    let emoji_line = "e\u{0301} \u{1f468}\u{200d}\u{1f4bb} \u{1f44d}\u{1f3fd} \u{1f1fa}\u{1f1f8} \u{26a0}\u{fe0f} a\u{0308} ".repeat(4) + "\r\n";
    let emoji_payload = emoji_line.as_bytes().repeat(2_000);
    feed_chunks(&mut parser, &mut term, &emoji_payload);
    let m4_sat = read_smaps();
    parser.advance(&mut term, b"\x1bc");
    let m4_ris = read_smaps();
    black_box((term.cursor_x, term.cursor_y, term.screen_to_abs_row(0)));

    let stages: [(&str, &str, SmapsSnapshot); 5] = [
        ("M-1", "fresh_120x40_warm", m1),
        ("M-2", "full_3000_scrollback", m2),
        ("M-3", "after_csi_3j_shrink", m3),
        ("M-4a", "grapheme_saturated", m4_sat),
        ("M-4b", "after_ris_reset", m4_ris),
    ];

    if json {
        println!("{{");
        println!("  \"version\": \"{}\",", env!("CARGO_PKG_VERSION"));
        println!("  \"mode\": \"bench-mem\",");
        println!(
            "  \"csi_3j_reclaimed_kib\": {reclaimed}, \"csi_3j_reclaimed_pct\": {reclaimed_pct:.1},"
        );
        println!("  \"stages\": [");
        for (idx, (id, tag, s)) in stages.iter().enumerate() {
            let comma = if idx + 1 < stages.len() { "," } else { "" };
            println!(
                "    {{ \"id\": \"{id}\", \"stage\": \"{tag}\", \"rss_kib\": {}, \"pss_kib\": {}, \"pss_anon_kib\": {}, \"pss_file_kib\": {} }}{comma}",
                s.rss_kib, s.pss_kib, s.pss_anon_kib, s.pss_file_kib
            );
        }
        println!("  ]");
        println!("}}");
    } else {
        for (id, tag, s) in stages {
            println!(
                "{id:<5} {tag:<24} RSS={:<6} kB  PSS={:<6} kB  Pss_Anon={:<6} kB  Pss_File={} kB",
                s.rss_kib, s.pss_kib, s.pss_anon_kib, s.pss_file_kib
            );
        }
        println!("CSI 3 J reclaimed: {reclaimed} kB ({reclaimed_pct:.1}%)");
    }
    Ok(())
}
