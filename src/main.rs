#[cfg(feature = "bench")]
mod bench;
mod cli;
mod clipboard;
mod config;
mod input;
mod log;
#[allow(unsafe_code)]
mod pty;
mod render;
mod term;
mod url;
mod wayland;

use std::cell::Cell;
use std::collections::VecDeque;
use std::env;
#[cfg(any(feature = "bench", test))]
use std::ffi::{OsStr, OsString};
use std::process;
use std::rc::Rc;
use std::time::Instant;

use smithay_client_toolkit::{
    activation::ActivationState,
    compositor::CompositorState,
    data_device_manager::DataDeviceManagerState,
    output::OutputState,
    primary_selection::PrimarySelectionManagerState,
    reexports::{
        calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic},
        calloop_wayland_source::WaylandSource,
        client::{Connection, globals::registry_queue_init},
        csd_frame::{WindowManagerCapabilities, WindowState},
    },
    registry::RegistryState,
    seat::{
        SeatState,
        keyboard::Modifiers,
        pointer::cursor_shape::CursorShapeManager,
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell,
            window::{DecorationMode, WindowDecorations},
        },
    },
    shm::Shm,
};

use config::{AppConfig, CliOverrides, CursorStyle};
use pty::Pty;
use render::{font::FontRenderer, topbar::TopbarTracker};
use term::{BoundedVteParser, CursorShape, DirtyState, Terminal};
use wayland::{
    APP_NAME, App, INITIAL_HEIGHT, INITIAL_WIDTH, MIN_SCALE_120, PtyEventSource,
    clipboard_state::WaylandClipboard,
    pointer_state::PointerState,
    protocols::{FractionalScaleState, TextInputState},
};

#[cfg(any(feature = "bench", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BenchMode {
    Full { json: bool },
    Mem { json: bool },
}

/// Detects `--bench` / `--bench-mem` / `--bench-json` ONLY in `wls-term`'s own option prefix:
/// stops immediately at `-e` or `--`, skips values belonging to value-taking CLI flags
/// (e.g. `-t --bench` or `-e prog --bench` are NEVER misclassified as benchmark invocations),
/// and returns `None` cleanly without panicking on invalid UTF-8 `OsStr` arguments.
#[cfg(any(feature = "bench", test))]
fn detect_bench_mode<I, S>(args: I) -> Option<BenchMode>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let collected: Vec<OsString> = args
        .into_iter()
        .map(|s| s.as_ref().to_os_string())
        .collect();
    let mut bench = false;
    let mut bench_mem = false;
    let mut bench_json = false;
    let mut idx = 0;
    while idx < collected.len() {
        let Some(arg) = collected[idx].to_str() else {
            return None;
        };
        match arg {
            "-e" | "--" => break,
            "-c" | "--config" | "-b" | "--bg" | "--background" | "-s" | "--scrollback" | "-D"
            | "--working-directory" | "-t" | "--title" | "--app-id" | "--class" => {
                idx += 2;
                continue;
            }
            "--bench" => bench = true,
            "--bench-mem" => bench_mem = true,
            "--bench-json" => bench_json = true,
            _ => {}
        }
        idx += 1;
    }
    if bench_mem {
        Some(BenchMode::Mem { json: bench_json })
    } else if bench || bench_json {
        Some(BenchMode::Full { json: bench_json })
    } else {
        None
    }
}

fn main() {
    #[cfg(feature = "bench")]
    {
        if let Some(mode) = detect_bench_mode(env::args_os().skip(1)) {
            let (mem_only, json) = match mode {
                BenchMode::Full { json } => (false, json),
                BenchMode::Mem { json } => (true, json),
            };
            if let Err(err) = bench::run_bench(mem_only, json) {
                eprintln!("{APP_NAME}: bench error: {err}");
                process::exit(1);
            }
            return;
        }
    }
    let (cfg, cli_overrides, verbose) = cli::parse_cli_or_exit();
    log::init(verbose);
    match run(cfg, cli_overrides) {
        Ok(0) => {}
        Ok(code) => process::exit(code),
        Err(err) => {
            eprintln!("{APP_NAME}: {err}");
            process::exit(1);
        }
    }
}

fn run(cfg: AppConfig, cli_overrides: CliOverrides) -> Result<i32, String> {
    let conn = Connection::connect_to_env().map_err(|e| {
        format!("failed to connect to Wayland compositor (is WAYLAND_DISPLAY set?): {e}")
    })?;

    let (globals, event_queue) = registry_queue_init(&conn)
        .map_err(|e| format!("failed to initialize Wayland registry: {e}"))?;
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<'_, App> =
        EventLoop::try_new().map_err(|e| format!("failed to create calloop event loop: {e}"))?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| format!("failed to register Wayland event source: {e}"))?;

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|e| format!("wl_compositor not available: {e}"))?;
    let xdg_shell =
        XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base not available: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm not available: {e}"))?;
    let data_device_manager = DataDeviceManagerState::bind(&globals, &qh).ok();
    let primary_selection_manager = PrimarySelectionManagerState::bind(&globals, &qh).ok();
    let cursor_shape_manager = CursorShapeManager::bind(&globals, &qh).ok();

    let app_id = cfg.app_id.unwrap_or_else(|| APP_NAME.to_string());
    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title(cfg.title.as_deref().unwrap_or(APP_NAME));
    window.set_app_id(&app_id);
    window.set_min_size(Some((160, 100)));

    let activation = ActivationState::bind(&globals, &qh).ok();
    if let Ok(token) = env::var("XDG_ACTIVATION_TOKEN") {
        if !token.is_empty() {
            if let Some(ref activation) = activation {
                activation.activate::<App>(window.wl_surface(), token);
            }
        }
    }

    let fractional_scale =
        FractionalScaleState::bind_and_attach(&globals, &qh, window.wl_surface());
    let text_input = TextInputState::bind(&globals, &qh);
    let wayland_flush_needed = Rc::new(Cell::new(false));
    window.commit();
    let _ = wayland::flush_wayland_with_flag(&conn, &wayland_flush_needed);

    let initial_decoration_mode = DecorationMode::Client;
    let initial_show_topbar = cfg
        .topbar
        .is_shown(initial_decoration_mode == DecorationMode::Server);

    let font = FontRenderer::with_font(cfg.font_size, cfg.font_path.as_deref())?;
    let (init_cols, init_rows) =
        App::initial_grid_size(&font, cfg.padding_logical, initial_show_topbar);
    let (mut pty, pty_poll_fd) = if let Some(ref cmd) = cfg.command {
        let program = cmd.first().map(String::as_str);
        let extra_args: Vec<&str> = cmd.iter().skip(1).map(String::as_str).collect();
        Pty::spawn_with_options(
            program,
            &extra_args,
            cfg.working_dir.as_deref(),
            init_cols as u16,
            init_rows as u16,
        )
    } else {
        Pty::spawn_with_options(
            None,
            &[],
            cfg.working_dir.as_deref(),
            init_cols as u16,
            init_rows as u16,
        )
    }
    .map_err(|e| format!("failed to spawn shell PTY: {e}"))?;

    let pty_interest = Rc::new(Cell::new(Interest::READ));
    let pty_token = loop_handle
        .insert_source(
            PtyEventSource::new(pty_poll_fd, Rc::clone(&pty_interest)),
            |readiness, _fd, app| {
                if readiness.writable {
                    app.on_pty_writable();
                }
                if !app.exit && (readiness.readable || readiness.error) {
                    app.on_pty_readable();
                }
                Ok(if app.exit {
                    PostAction::Remove
                } else {
                    PostAction::Continue
                })
            },
        )
        .map_err(|e| format!("failed to register PTY fd in event loop: {e}"))?;

    match pty::create_signal_fd() {
        Ok(signal_fd) => {
            if let Err(err) = loop_handle.insert_source(
                Generic::new(signal_fd, Interest::READ, Mode::Level),
                |_readiness, fd, app| {
                    let events = pty::drain_signalfd(std::os::fd::AsFd::as_fd(&**fd));
                    if events.terminate {
                        crate::log_info!("received termination signal; shutting down cleanly");
                        app.pty.terminate_process_group();
                        app.exit = true;
                        return Ok(PostAction::Remove);
                    }
                    if events.reload {
                        app.reload_config();
                    }
                    Ok(PostAction::Continue)
                },
            ) {
                pty::unblock_handled_signals();
                crate::log_warn!("failed to register signalfd in event loop: {err}");
            }
        }
        Err(err) => {
            crate::log_warn!("failed to create signalfd for SIGUSR1/SIGHUP/SIGTERM/SIGINT: {err}");
        }
    }

    let initial_cwd = if initial_show_topbar {
        pty.working_directory()
    } else {
        None
    };

    let mut term = Terminal::with_config(
        init_cols,
        init_rows,
        cfg.foreground,
        cfg.background,
        cfg.scrollback_lines,
    );
    term.set_palette(cfg.palette);
    term.set_cursor_color(cfg.cursor_color);
    term.set_osc52_enabled(cfg.osc52);
    term.set_default_cursor_shape(match cfg.cursor_style {
        CursorStyle::Block => CursorShape::Block,
        CursorStyle::Beam => CursorShape::Beam,
        CursorStyle::Underline => CursorShape::Underline,
    });

    let mut app = App {
        conn: conn.clone(),
        qh: qh.clone(),
        registry_state: RegistryState::new(&globals),
        compositor,
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        fractional_scale,
        text_input,
        cursor_shape_manager,
        activation,
        app_id,
        clipboard: WaylandClipboard::new(
            data_device_manager,
            primary_selection_manager,
            Rc::clone(&wayland_flush_needed),
        ),
        pointer_state: PointerState::default(),
        last_serial: 0,
        window,
        window_state: WindowState::empty(),
        window_capabilities: WindowManagerCapabilities::empty(),
        pool: None,
        buffers: [None, None],
        retired_buffers: Vec::new(),
        active_buffer_idx: 0,
        prev_frame_dirty: DirtyState::default(),
        prev_frame_topbar: false,
        pending_dirty: DirtyState::default(),
        buf_dimensions: (0, 0),
        opaque_region_size: None,
        last_viewport_size: None,
        last_buffer_scale: None,
        damage_buf: Vec::new(),
        logical_width: INITIAL_WIDTH,
        logical_height: INITIAL_HEIGHT,
        scale_120: MIN_SCALE_120,
        padding_logical: cfg.padding_logical,
        default_font_px: cfg.font_size,
        topbar_mode: cfg.topbar,
        decoration_mode: initial_decoration_mode,
        show_topbar: initial_show_topbar,
        theme_accent: cfg.theme_accent,
        theme_muted: cfg.theme_muted,
        theme_border: cfg.theme_border,
        pinned_title: cfg.title,
        osc_title: None,
        osc_cwd: None,
        raw_osc_cwd: None,
        config_path: cfg.config_path,
        cli_overrides,
        search: None,
        url_hints: None,
        configured: false,
        dirty: true,
        force_full_redraw: true,
        dirty_topbar: true,
        prev_cursor: None,
        prev_focused: false,
        prev_display_offset: 0,
        frame_pending: false,
        exit: false,
        exit_code: 0,
        shm_exhausted_logged: false,
        wayland_flush_needed,
        wayland_flush_armed: false,
        wayland_flush_token: None,
        keyboard: None,
        keyboard_seat: None,
        pointer_seat: None,
        focused: false,
        modifiers: Modifiers::default(),
        composer: input::DeadKeyComposer::load_default(),
        loop_handle,
        font,
        term,
        parser: BoundedVteParser::new(),
        pty,
        pty_write_queue: VecDeque::new(),
        last_pty_drop_warn: None,
        pty_token,
        pty_interest,
        topbar: TopbarTracker::with_initial_cwd(initial_cwd),
        fg_timer_armed: false,
        idle_poll_ticks_left: 0,
        last_proc_poll: Some(Instant::now()),
        bell_active: false,
        bell_activation_pending: false,
        bell_timer_token: None,
        sync_timed_out: false,
        sync_timer_token: None,
        last_sync_epoch: 0,
        last_pty_size: None,
        hovered_url: None,
        url_open_children: Vec::new(),
        last_url_open: None,
        url_reap_timer_armed: false,
        url_reap_attempts_left: 0,
        retired_cleanup_armed: false,
        retired_cleanup_attempts: 0,
    };

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .map_err(|e| format!("event loop error: {e}"))?;

        if app.exit {
            break;
        }

        if app.configured
            && app.dirty
            && !app.frame_pending
            && (!app.term.sync_update || app.sync_timed_out)
        {
            if app.draw() {
                app.flush_wayland();
            }
        }
        if app.wayland_flush_needed.get() && !app.wayland_flush_armed {
            app.flush_wayland();
        }
    }

    Ok(app.exit_code)
}

#[cfg(test)]
mod tests {
    use super::{BenchMode, detect_bench_mode};
    use std::ffi::OsString;

    #[test]
    fn bench_flag_detection_stops_at_command_delimiters_and_option_values() {
        assert_eq!(detect_bench_mode(["--bench"]), Some(BenchMode::Full { json: false }));
        assert_eq!(
            detect_bench_mode(["--bench", "--bench-json"]),
            Some(BenchMode::Full { json: true })
        );
        assert_eq!(
            detect_bench_mode(["--bench-json"]),
            Some(BenchMode::Full { json: true })
        );
        assert_eq!(
            detect_bench_mode(["--bench-mem"]),
            Some(BenchMode::Mem { json: false })
        );
        assert_eq!(
            detect_bench_mode(["--bench-mem", "--bench-json"]),
            Some(BenchMode::Mem { json: true })
        );
        // Never intercept child command args after `-e` or `--` or option values!
        assert_eq!(detect_bench_mode(["-e", "cargo", "--bench"]), None);
        assert_eq!(detect_bench_mode(["--", "my-tool", "--bench-mem"]), None);
        assert_eq!(detect_bench_mode(["-e", "--bench-json"]), None);
        assert_eq!(detect_bench_mode(["-t", "--bench"]), None);
        assert_eq!(detect_bench_mode(["--title", "--bench-mem", "-D", "--bench"]), None);
        assert_eq!(detect_bench_mode(["--no-topbar", "--", "--bench"]), None);

        // Non-UTF-8 arguments never panic (whether before or after command delimiters).
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        assert_eq!(detect_bench_mode([bad.clone(), OsString::from("--bench")]), None);
        assert_eq!(
            detect_bench_mode([OsString::from("-e"), bad.clone(), OsString::from("--bench")]),
            None
        );
        assert_eq!(
            detect_bench_mode([OsString::from("-t"), bad, OsString::from("--bench")]),
            Some(BenchMode::Full { json: false })
        );
    }
}
