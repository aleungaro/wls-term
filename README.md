# wls-term

**Wayland Simple Term** — a minimal, fast, security-hardened native Wayland terminal emulator written in Rust.

6 direct crates (`smithay-client-toolkit`, `vte`, `ttf-parser`, `memmap2`, `memchr`, `libc`), `wl_shm` CPU rendering, zero GPU/GTK/FreeType dependencies.

[Changelog](CHANGELOG.md) · [Benchmarks](BENCHMARKS.md) · [Man Page](extra/wls-term.1)

## Highlights

- **Pure Native Wayland:** `wl_shm` double-buffered dirty-row rendering, fractional scaling (`wp_fractional_scale_v1` + `wp_viewporter`), opaque surface hint, native Wayland IME (`zwp_text_input_v3`) with inline preedit and cursor-rectangle tracking, and compositor cursor shapes.
- **Full TUI & Unicode 16.0 Compliance:** `xterm-256color` VT parity, pure-Rust Unicode 16.0 grapheme widths with lazy sparse multi-codepoint grapheme cluster preservation for selection copy, lazy multi-font fallback chain (monospace, symbols, CJK), Kitty keyboard protocol, `modifyOtherKeys`, SGR mouse reporting, synchronized output (`?2026`), `OSC 7` working directory reporting, `CELL_WRAP`-aware resize reflow, and pixel-exact box/block/braille drawing.
- **Clipboard, Selection, Search & Clickable URLs:** Drag, double-click word, and triple-click logical-line selection with primary selection + clipboard, Wayland drag-and-drop file path pasting (`text/uri-list`), incremental scrollback search (`Ctrl+Shift+F`), `OSC 8` hyperlinks and plain-text `http(s)://` `Ctrl+Click` launching via `xdg-open`, opt-in write-only `OSC 52`, and `SIGUSR1` live config reload.
- **Minimal Toggleable Top Bar:** Optional 28 px light/dark-harmonized header showing live CWD, active command, scrollback offset, visual `BEL`, close button (`×`), and Wayland headerbar drag/maximize/menu controls.
- **Lightweight & Quiet:** `1.54 MiB` release binary, `~1.6 MiB` host PSS (`288 KiB` private RAM), `0.0` idle wakeups/sec, 1 OS thread, 3 dynamic libs (`libxkbcommon`, `libgcc_s`, `libc`).
- **Security Hardened:** `#![deny(unsafe_code)]` outside `src/pty.rs` and `src/render/font_mmap.rs`, isolated PTY child FDs, bounded parsers/pools/pipes, strict URL & `OSC 52` validation, and Bidi/control sanitization.

## Install

### Arch Linux (`PKGBUILD`)

```sh
cd extra
makepkg -si
```

### From Source

```sh
cargo build --release
./target/release/wls-term --help
```

## Usage

```sh
wls-term --bg dracula --scrollback 5000
wls-term -c ~/.config/wls-term/config
wls-term -D ~/Projects/wls-term -t "Dev Shell" --app-id wls-term-dev
wls-term --no-topbar --app-id wls-term-float -e btop
wls-term -- nvim README.md
```

Part of the **Wayland Simple (`wls`)** suite alongside [wls-wm](https://github.com/aleungaro/wls-wm) (Wayland Simple Window Manager) and [wls-topbar](https://github.com/aleungaro/wls-topbar) (Wayland Simple Topbar).

Example `~/.config/wls-wm/config.conf` integration:

```ini
bind = Mod+Return, spawn wls-term
rule = app_id:wls-term-float, floating=true, width=960px, height=600px
```

Example `~/.config/niri/config.kdl` integration:

```kdl
binds {
    Mod+T { spawn "wls-term"; }
    Mod+Shift+T { spawn "wls-term" "--no-topbar" "--app-id" "wls-term-float" "-D" "~/Projects" "-e" "btop"; }
}

window-rule {
    match app-id=r#"^wls-term-float$"#
    open-floating true
    default-column-width { proportion 0.6; }
    default-window-height { proportion 0.65; }
}
```

## Configuration

Loaded from `$XDG_CONFIG_HOME/wls-term/config` or `~/.config/wls-term/config` (override with `-c` / `--config <PATH>`). All keys are optional and CLI flags override config values:

```ini
# ~/.config/wls-term/config
background = #181825
foreground = #cdd6f4

# Optional 16-color ANSI palette (color0..color7 normal, color8..color15 bright)
# color0 = #45475a
# ...
# color15 = #a6adc8

# Cursor, header bar & clipboard
# cursor_color = #f5e0dc      # auto-adapts when unset
cursor_style = block          # block | beam | underline
topbar = on                   # on | off | true | false
# osc52 = write-only          # default: off; opt-in: write-only | on | off

# Font & layout
# font = ~/.local/share/fonts/JetBrainsMonoNerdFontMono-Regular.ttf
font_size = 15.0              # 9.0..=42.0
scrollback = 3000             # 0..=100000
padding = 8                   # 0..=64 logical px
```

Set `WLS_TERM_FONT=/path/to/font.ttf` to override the primary monospace font via environment variable.

## Shortcuts & Mouse

| Input | Action |
| :--- | :--- |
| `Left Drag` / `Double Click` / `Triple Click` | Select text / word / full logical line to primary selection (`Shift` bypasses TUI mouse reporting) |
| `Middle Click` | Paste primary selection (falls back to clipboard; `Shift+Middle Click` in TUI apps) |
| `Ctrl + Shift + C` / `Ctrl + Shift + V` | Copy / paste via Wayland clipboard |
| `Ctrl + Shift + F` | Incremental case-insensitive scrollback search (`Enter` / `Shift+Enter` next/prev, `Esc` close) |
| `Drag & Drop` | Paste shell-escaped local file paths (`text/uri-list`) or dropped text |
| `Ctrl + Hover` / `Ctrl + Click` | Highlight and open `OSC 8` or `http(s)://` URL via `xdg-open` |
| `Wheel` / `Touchpad` / `Shift + PgUp/PgDn` | Scroll history (or forward wheel to TUI apps) |
| `Shift + Up/Down` / `Shift + Home/End` | Scroll 3 lines / jump to top or bottom (forwarded to TUIs on alt-screen or Kitty/modifyOtherKeys) |
| `Ctrl + Shift + =` / `-` / `0` | Zoom in / out / reset font size |
| `Top Bar` (`Drag` / `Double Click` / `Right Click` / `×`) | Move window / toggle maximize / window menu / close |

## Footprint at a Glance

Measured on Linux `x86_64` (`Intel Core i7-9750H`, locked `2.60 GHz` / `no_turbo=1`, standalone `--release` fat-LTO build — see [BENCHMARKS.md](BENCHMARKS.md) for the full `v1.9.1 → v1.17.2` progression and methodology):

| Metric | Value |
| :--- | :--- |
| **Release Binary** | `1.54 MiB` (`3` dynamic libs, `6` direct / `54` total crates, `1` OS thread) |
| **Cold Startup** | `2.90 ms` exec / `~0.33 ms` font init / `10.1 µs` grid init (`2.60 GHz`) |
| **Idle CPU & Wakeups** | `0.0%` CPU / `0.0` wakeups/sec |
| **Fresh `120×40` Memory** | `288 KiB` normalized private RAM (`~1.6 MiB` host PSS with `mmap` font; `88.1%` `CSI 3 J` reclamation) |
| **Render Latency** | `0.50 ms` (`820×540` full) / `2.61 ms` (`1080p` dense bold) / `48.1 µs` (`1080p` 1-row) / `144.8 µs` (`4K 2×` 1-row) |
| **VTE Throughput** | `62.7–66.4 MB/s` ASCII, SGR & Emoji TUI (`39.2–41.5 cycles/byte` @ `2.60 GHz`) / `43.7–49.3 MB/s` `OSC 8` |

## License

MIT — see [LICENSE](LICENSE).
