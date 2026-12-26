//! Reproducible zero-dependency benchmark harness (`cargo run --release --features bench -- --bench`).
//! Compiled out of default release builds (`0 B` overhead when the `bench` feature is disabled).

use std::hint::black_box;
use std::time::{Duration, Instant};

use crate::render::{
    DamageRect, FrameParams, canvas::Canvas, font::FontRenderer, render_frame_into,
    topbar::CloseButtonState,
};
use crate::term::color::{DEFAULT_BG, DEFAULT_FG};
use crate::term::{BoundedVteParser, DirtyState, Terminal};

fn median_min(samples: &mut [Duration]) -> (Duration, Duration) {
    samples.sort_unstable();
    let min = samples[0];
    let med = samples[samples.len() / 2];
    (med, min)
}

fn feed_chunks(parser: &mut BoundedVteParser, term: &mut Terminal, payload: &[u8]) {
    for chunk in payload.chunks(16_384) {
        term.reset_read_budget();
        parser.advance(term, chunk);
    }
}

pub fn run_bench(mem_only: bool) -> Result<(), String> {
    if mem_only {
        return run_mem_bench();
    }

    println!("wls-term {} benchmark suite", env!("CARGO_PKG_VERSION"));
    println!("================================================");

    // 1. Cold Terminal::with_config(120, 40, ..., 3_000)
    {
        for _ in 0..5 {
            black_box(Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000));
        }
        let mut samples = Vec::with_capacity(100);
        for _ in 0..100 {
            let t0 = Instant::now();
            let t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            samples.push(t0.elapsed());
            black_box(t);
        }
        let (med, min) = median_min(&mut samples);
        println!(
            "Terminal::with_config(120x40):  med={:7.2} us  min={:7.2} us",
            med.as_secs_f64() * 1e6,
            min.as_secs_f64() * 1e6
        );
    }

    // 2. VTE: Plain ASCII bulk flood (10,000 x 80B)
    {
        let line = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdef\r\n";
        let payload = line.as_bytes().repeat(10_000);
        let mut parser = BoundedVteParser::new();
        for _ in 0..2 {
            let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            feed_chunks(&mut parser, &mut t, &payload);
            black_box((t.cursor_x, t.cursor_y));
        }
        let mut samples = Vec::with_capacity(7);
        for _ in 0..7 {
            let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            let t0 = Instant::now();
            feed_chunks(&mut parser, &mut t, &payload);
            samples.push(t0.elapsed());
            black_box((t.cursor_x, t.cursor_y));
        }
        let (med, min) = median_min(&mut samples);
        let mb_s = (payload.len() as f64 / 1e6) / med.as_secs_f64();
        println!(
            "VTE plain ASCII (10k lines):    med={:7.2} ms  min={:7.2} ms  ({:6.2} MB/s)",
            med.as_secs_f64() * 1e3,
            min.as_secs_f64() * 1e3,
            mb_s
        );
    }

    // 3. VTE: Colored SGR log stream (10,000 lines)
    {
        let line = "\x1b[1;32m[INFO]\x1b[0m \x1b[38;2;137;180;250m2026-12-26\x1b[0m service=wls-term latency=0.14ms status=200 ok\r\n";
        let payload = line.as_bytes().repeat(10_000);
        let mut parser = BoundedVteParser::new();
        for _ in 0..2 {
            let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            feed_chunks(&mut parser, &mut t, &payload);
            black_box((t.cursor_x, t.cursor_y));
        }
        let mut samples = Vec::with_capacity(7);
        for _ in 0..7 {
            let mut t = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
            let t0 = Instant::now();
            feed_chunks(&mut parser, &mut t, &payload);
            samples.push(t0.elapsed());
            black_box((t.cursor_x, t.cursor_y));
        }
        let (med, min) = median_min(&mut samples);
        let mb_s = (payload.len() as f64 / 1e6) / med.as_secs_f64();
        println!(
            "VTE colored SGR (10k lines):    med={:7.2} ms  min={:7.2} ms  ({:6.2} MB/s)",
            med.as_secs_f64() * 1e3,
            min.as_secs_f64() * 1e3,
            mb_s
        );
    }

    // 4. Software Renderer: 820x540 full frame, 1920x1080 full dense bold, 1920x1080 1-row partial
    let mut font = FontRenderer::with_font(15.0, None)?;
    let mut damage = Vec::with_capacity(64);
    for &(label, w, h, cols, rows, full) in &[
        ("Render 820x540 full", 820usize, 540usize, 89usize, 26usize, true),
        ("Render 1920x1080 full dense", 1920, 1080, 211, 54, true),
        ("Render 1920x1080 1-row dirty", 1920, 1080, 211, 54, false),
    ] {
        let mut term = Terminal::with_config(cols, rows, DEFAULT_FG, DEFAULT_BG, 3_000);
        let mut parser = BoundedVteParser::new();
        for r in 0..rows {
            let row_str = format!(
                "\x1b[{};1H\x1b[1;34mrow{:02}\x1b[0m \x1b[32mthe quick brown fox jumps over the lazy dog 0123456789\x1b[0m",
                r + 1,
                r
            );
            parser.advance(&mut term, row_str.as_bytes());
        }
        let mut buf = vec![0u8; w * h * 4];
        let mut dirty = DirtyState::default();
        if full {
            dirty.all = true;
        } else {
            dirty.rows[0] = 1;
        }
        for _ in 0..10 {
            let mut canvas = Canvas::new(&mut buf, w, h);
            render_frame_into(
                &mut canvas,
                &mut font,
                FrameParams {
                    term: &term,
                    topbar_label: "wls-term",
                    topbar_cwd: Some("~/Projects/wls-term"),
                    has_active_command: false,
                    show_topbar: true,
                    bell_active: false,
                    close_button: CloseButtonState::Normal,
                    focused: true,
                    scale_120: 120,
                    padding_logical: 8,
                    dirty,
                    dirty_topbar: full,
                    hovered_url: None,
                    search_matches: &[],
                    search_active: None,
                    preedit: None,
                },
                &mut damage,
            );
            black_box(damage.len());
        }
        let mut samples = Vec::with_capacity(100);
        for _ in 0..100 {
            let mut canvas = Canvas::new(&mut buf, w, h);
            let t0 = Instant::now();
            render_frame_into(
                &mut canvas,
                &mut font,
                FrameParams {
                    term: &term,
                    topbar_label: "wls-term",
                    topbar_cwd: Some("~/Projects/wls-term"),
                    has_active_command: false,
                    show_topbar: true,
                    bell_active: false,
                    close_button: CloseButtonState::Normal,
                    focused: true,
                    scale_120: 120,
                    padding_logical: 8,
                    dirty,
                    dirty_topbar: full,
                    hovered_url: None,
                    search_matches: &[],
                    search_active: None,
                    preedit: None,
                },
                &mut damage,
            );
            samples.push(t0.elapsed());
            black_box(damage.len());
        }
        let (med, min) = median_min(&mut samples);
        println!(
            "{:<31} med={:7.2} us  min={:7.2} us  ({:8.0} FPS)",
            format!("{label}:"),
            med.as_secs_f64() * 1e6,
            min.as_secs_f64() * 1e6,
            1.0 / med.as_secs_f64()
        );
    }

    Ok(())
}

fn print_smaps(tag: &str) {
    if let Ok(text) = std::fs::read_to_string("/proc/self/smaps_rollup") {
        let mut rss = "";
        let mut pss = "";
        let mut anon = "";
        let mut file = "";
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Rss:") {
                rss = v.trim();
            } else if let Some(v) = line.strip_prefix("Pss:") {
                pss = v.trim();
            } else if let Some(v) = line.strip_prefix("Pss_Anon:") {
                anon = v.trim();
            } else if let Some(v) = line.strip_prefix("Pss_File:") {
                file = v.trim();
            }
        }
        println!("{tag:<26} RSS={rss:<10} PSS={pss:<10} Pss_Anon={anon:<10} Pss_File={file}");
    }
}

fn run_mem_bench() -> Result<(), String> {
    let mut font = FontRenderer::with_font(15.0, None)?;
    let mut term = Terminal::with_config(120, 40, DEFAULT_FG, DEFAULT_BG, 3_000);
    let mut parser = BoundedVteParser::new();
    let mut buf = vec![0u8; 820 * 540 * 4];
    let mut canvas = Canvas::new(&mut buf, 820, 540);
    let mut damage: Vec<DamageRect> = Vec::new();
    let mut dirty = DirtyState::default();
    dirty.all = true;
    render_frame_into(
        &mut canvas,
        &mut font,
        FrameParams {
            term: &term,
            topbar_label: "wls-term",
            topbar_cwd: Some("~"),
            has_active_command: false,
            show_topbar: true,
            bell_active: false,
            close_button: CloseButtonState::Normal,
            focused: true,
            scale_120: 120,
            padding_logical: 8,
            dirty,
            dirty_topbar: true,
            hovered_url: None,
            search_matches: &[],
            search_active: None,
            preedit: None,
        },
        &mut damage,
    );
    drop(buf);
    print_smaps("fresh_120x40_warm");

    let line = "X".repeat(118) + "\r\n";
    let payload = line.as_bytes().repeat(3_200);
    feed_chunks(&mut parser, &mut term, &payload);
    print_smaps("full_3000_scrollback");

    parser.advance(&mut term, b"\x1b[3J");
    print_smaps("after_csi_3j_shrink");
    black_box((term.cursor_x, term.cursor_y));
    Ok(())
}
