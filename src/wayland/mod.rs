pub mod clipboard_state;
mod handlers;
pub mod pointer_state;
pub mod protocols;

use std::cell::Cell;
use std::collections::VecDeque;
use std::env;
use std::io;
use std::mem;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::rc::Rc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    activation::{ActivationState, RequestData},
    compositor::{CompositorState, FrameCallbackData, Region},
    output::OutputState,
    reexports::{
        calloop::{
            self, EventSource, Interest, LoopHandle, Mode, Poll, PostAction, Readiness,
            RegistrationToken, Token, TokenFactory,
            generic::{Generic, NoIoDrop},
            timer::{TimeoutAction, Timer},
        },
        client::{
            Connection, QueueHandle,
            backend::WaylandError,
            protocol::{wl_keyboard, wl_seat, wl_shm},
        },
        csd_frame::{WindowManagerCapabilities, WindowState},
        protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape,
    },
    registry::RegistryState,
    seat::{
        SeatState,
        keyboard::{KeyEvent, Keysym, Modifiers},
        pointer::{AxisScroll, cursor_shape::CursorShapeManager},
    },
    shell::{
        WaylandSurface,
        xdg::window::{DecorationMode, Window},
    },
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
};

use crate::clipboard::format_paste_payload;
use crate::config::{CliOverrides, CursorStyle, TopbarMode, load_config_file};
use crate::input::{
    ComposeResult, DeadKeyComposer, KeyAction, encode_alt_scroll_key,
    encode_mouse_wheel_with_mods, translate_key,
};
use crate::pty::{Pty, format_display_cwd, sanitize_label};
use crate::render::{
    DamageRect, FrameParams, UrlHintOverlay,
    canvas::Canvas,
    font::FontRenderer,
    render_frame_into,
    topbar::{TopbarTracker, topbar_height_phys},
};
use crate::term::color::Rgb;
use crate::term::{
    BoundedVteParser, CursorShape, DirtyState, MAX_COLS, MAX_ROWS, MouseMode, SearchMatch, Terminal,
};
use crate::url::{DetectedUrl, spawn_url_opener};

use clipboard_state::WaylandClipboard;
use pointer_state::{PointerState, WHEEL_LINES_PER_NOTCH};
use protocols::{FractionalScaleState, TextInputState};

pub const APP_NAME: &str = "wls-term";
pub const INITIAL_WIDTH: u32 = 820;
pub const INITIAL_HEIGHT: u32 = 540;
pub const MAX_LOGICAL_DIM: u32 = 8192;
pub const MAX_PHYS_DIM: u32 = 8192;
pub const MAX_SCALE_FACTOR: i32 = 8;
pub const MIN_SCALE_120: u32 = 120;
pub const MAX_SCALE_120: u32 = 960;

/// Hard byte budget for a single `wl_shm` ARGB8888 buffer (128 MiB, well below SCTK `RawPool`'s `i32::MAX` limit).
const MAX_SHM_BUFFER_BYTES: usize = 128 * 1024 * 1024;
/// Hard byte budget for the entire `wl_shm` `SlotPool` (256 MiB = 2x `MAX_SHM_BUFFER_BYTES`,
/// well below SCTK `RawPool`'s `i32::MAX` limit).
const MAX_SHM_POOL_BYTES: usize = 256 * 1024 * 1024;
/// Maximum number of unreleased (`wl_buffer.release` pending) buffers permitted in flight at once.
const MAX_IN_FLIGHT_BUFFERS: usize = 2;

const ACTIVE_CMD_POLL_INTERVAL: Duration = Duration::from_millis(150);
const ACTIVE_CMD_BACKOFF_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_SETTLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DEBOUNCE_POLL_INTERVAL: Duration = Duration::from_millis(20);
const PROC_POLL_MIN_INTERVAL: Duration = Duration::from_millis(100);
const BELL_FLASH_DURATION: Duration = Duration::from_millis(120);
const SYNC_OUTPUT_TIMEOUT: Duration = Duration::from_millis(150);
const URL_OPEN_COOLDOWN: Duration = Duration::from_millis(300);
const MAX_URL_OPEN_CHILDREN: usize = 4;
const URL_REAP_INTERVAL: Duration = Duration::from_millis(500);
const MAX_URL_REAP_ATTEMPTS: u8 = 8;
const MAX_URL_HINTS: usize = 128;
const RETIRED_CLEANUP_INTERVAL: Duration = Duration::from_millis(250);
const MAX_RETIRED_CLEANUP_ATTEMPTS: u8 = 8;
const WAYLAND_FLUSH_BACKOFF_STEPS_MS: [u64; 3] = [16, 64, 250];
const PTY_DROP_WARN_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum bytes drained from the PTY per calloop dispatch so output floods cannot starve input or vsync.
const MAX_PTY_READ_BYTES: usize = 256 * 1024;
/// Maximum queued outbound bytes waiting for PTY writability (2 MiB cap).
const MAX_PTY_WRITE_QUEUE: usize = 2 * 1024 * 1024;
/// Maximum PTY write-queue occupancy allowed for automated terminal replies (DA/DSR/DECRQM)
/// so a child that stops draining stdin can never starve interactive `Ctrl+C` input.
const MAX_AUTOMATED_REPLY_QUEUE: usize = 64 * 1024;
const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";
const BRACKETED_PASTE_OVERHEAD: usize = BRACKETED_PASTE_START.len() + BRACKETED_PASTE_END.len();

const fn interest_eq(a: Interest, b: Interest) -> bool {
    a.readable == b.readable && a.writable == b.writable
}

/// Returns `true` when the `SlotPool` exceeds `2.5x` the current frame buffer size (`pool_len * 2 > needed * 5`),
/// reclaiming large `Pss_Shmem` allocations after un-maximizing or halving without resize-drag thrash.
#[inline]
const fn should_shrink_pool(pool_len: usize, needed_bytes: usize) -> bool {
    pool_len.saturating_mul(2) > needed_bytes.saturating_mul(5)
}

/// Aligns a buffer byte length up to SCTK `SlotPool`'s 64-byte slot alignment.
#[inline]
const fn align_slot_bytes(bytes: usize) -> usize {
    bytes.saturating_add(63) & !63
}

/// Bounded allocation plan for creating a new `SlotPool` buffer without ever exceeding
/// `MAX_SHM_POOL_BYTES` (even under SCTK's 2x pool doubling) or `MAX_IN_FLIGHT_BUFFERS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotAllocPlan {
    /// Allocate directly via `pool.create_buffer(...)`.
    Direct,
    /// Explicitly `pool.resize(target)` first so SCTK's 2x doubling cannot overshoot `MAX_SHM_POOL_BYTES`.
    ResizeThenAlloc(usize),
    /// Replace the oversized/fragmented `SlotPool` with a fresh `needed_bytes` pool (safe because
    /// `in_flight_buffers < MAX_IN_FLIGHT_BUFFERS` and `live_slot_bytes + aligned <= MAX_SHM_POOL_BYTES`,
    /// avoiding front-buffer release deadlocks on large-window resize or post-shrink double buffering).
    ReplacePool,
    /// Reject allocation: would exceed `MAX_IN_FLIGHT_BUFFERS` or `MAX_SHM_POOL_BYTES`.
    Reject,
}

fn plan_slot_allocation(
    pool_len: usize,
    live_buffers: usize,
    in_flight_buffers: usize,
    live_slot_bytes: usize,
    needed_bytes: usize,
) -> SlotAllocPlan {
    let aligned = align_slot_bytes(needed_bytes);
    if aligned == 0 || aligned > MAX_SHM_BUFFER_BYTES {
        return SlotAllocPlan::Reject;
    }
    if in_flight_buffers >= MAX_IN_FLIGHT_BUFFERS {
        return SlotAllocPlan::Reject;
    }
    if live_slot_bytes.saturating_add(aligned) > MAX_SHM_POOL_BYTES {
        return SlotAllocPlan::Reject;
    }
    if live_buffers == 0 && aligned <= pool_len {
        return SlotAllocPlan::Direct;
    }
    let worst_needed = pool_len.saturating_add(aligned);
    if worst_needed > MAX_SHM_POOL_BYTES {
        return SlotAllocPlan::ReplacePool;
    }
    if pool_len.saturating_mul(2) <= MAX_SHM_POOL_BYTES {
        SlotAllocPlan::Direct
    } else {
        SlotAllocPlan::ResizeThenAlloc(worst_needed)
    }
}

/// Returns the union of two `DirtyState` bitmasks (used for age >= 2 buffer reuse
/// and preserving dirty rows across deferred frame commits).
#[inline]
const fn dirty_state_union(a: DirtyState, b: DirtyState) -> DirtyState {
    DirtyState {
        all: a.all || b.all,
        rows: [
            a.rows[0] | b.rows[0],
            a.rows[1] | b.rows[1],
            a.rows[2] | b.rows[2],
            a.rows[3] | b.rows[3],
        ],
    }
}

#[inline]
const fn dirty_state_has_rows(dirty: DirtyState) -> bool {
    dirty.all || (dirty.rows[0] | dirty.rows[1] | dirty.rows[2] | dirty.rows[3]) != 0
}

/// Updates buffer-ring dirty tracking after committing a frame to `target_idx`:
/// - Same-slot (age-1) reuse accumulates `cur_dirty`/`cur_topbar` into what the other slot missed.
/// - Switching slots resets `prev_frame_dirty`/`prev_frame_topbar` to only what the previous active
///   slot missed on this frame (`cur_dirty`/`cur_topbar`).
fn record_committed_frame_dirty(
    active_buffer_idx: &mut usize,
    prev_frame_dirty: &mut DirtyState,
    prev_frame_topbar: &mut bool,
    target_idx: usize,
    cur_dirty: DirtyState,
    cur_topbar: bool,
) {
    if target_idx != *active_buffer_idx {
        *active_buffer_idx = target_idx;
        *prev_frame_dirty = cur_dirty;
        *prev_frame_topbar = cur_topbar;
    } else {
        *prev_frame_dirty = dirty_state_union(*prev_frame_dirty, cur_dirty);
        *prev_frame_topbar |= cur_topbar;
    }
}

/// Computes the next calloop timer action for foreground `/proc` polling so even idle foreground
/// TUIs (`nvim`, `tmux`, `ssh`, `less`) back off (`150 ms` -> `500 ms` -> `Drop`) to `0.0` wakeups/sec.
fn next_foreground_poll_action(
    has_pending: bool,
    has_active_command: bool,
    idle_poll_ticks_left: &mut u8,
) -> TimeoutAction {
    if has_pending {
        return TimeoutAction::ToDuration(DEBOUNCE_POLL_INTERVAL);
    }
    if *idle_poll_ticks_left > 0 {
        *idle_poll_ticks_left -= 1;
        let delay = if has_active_command {
            if *idle_poll_ticks_left >= 2 {
                ACTIVE_CMD_POLL_INTERVAL
            } else {
                ACTIVE_CMD_BACKOFF_INTERVAL
            }
        } else {
            IDLE_SETTLE_POLL_INTERVAL
        };
        return TimeoutAction::ToDuration(delay);
    }
    TimeoutAction::Drop
}

/// Computes the next calloop timer action for bounded `xdg-open` child reaping so overlapping
/// URL launches refresh the full reap window while idle state always drops to `0.0` wakeups/sec.
fn next_url_reap_action(has_children: bool, attempts_left: &mut u8) -> TimeoutAction {
    *attempts_left = attempts_left.saturating_sub(1);
    if !has_children || *attempts_left == 0 {
        *attempts_left = 0;
        TimeoutAction::Drop
    } else {
        TimeoutAction::ToDuration(URL_REAP_INTERVAL)
    }
}

/// Computes the next calloop timer action for one-shot reclamation of retired SHM buffers so
/// post-resize memory is released promptly while guaranteeing `0.0` idle wakeups/sec once drained.
fn next_retired_cleanup_action(has_retired: bool, attempts_left: &mut u8) -> TimeoutAction {
    if !has_retired {
        *attempts_left = 0;
        return TimeoutAction::Drop;
    }
    *attempts_left = attempts_left.saturating_sub(1);
    if *attempts_left == 0 {
        TimeoutAction::Drop
    } else {
        TimeoutAction::ToDuration(RETIRED_CLEANUP_INTERVAL)
    }
}

/// Generates `count` strictly prefix-free lowercase ASCII hint labels (`a..z` for `<= 26`,
/// prefix-free 1- and 2-char combinations like `a..y`, `za..zz` for `> 26`, max `676`).
pub(crate) fn assign_hint_labels(count: usize) -> Vec<String> {
    let n = count.min(26 * 26);
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n);
    if n <= 26 {
        for i in 0..n {
            out.push(((b'a' + i as u8) as char).to_string());
        }
        return out;
    }
    // Choose the smallest number of 2-char prefix buckets `g` such that (26 - g) + 26*g >= n.
    let two_char_groups = (n - 26).div_ceil(25).min(26);
    let single_count = 26 - two_char_groups;
    for i in 0..single_count {
        out.push(((b'a' + i as u8) as char).to_string());
    }
    'outer: for g in 0..two_char_groups {
        let first = (b'a' + (single_count + g) as u8) as char;
        for second_idx in 0..26u8 {
            if out.len() >= n {
                break 'outer;
            }
            let second = (b'a' + second_idx) as char;
            let mut s = String::with_capacity(2);
            s.push(first);
            s.push(second);
            out.push(s);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UrlHint {
    pub label: String,
    pub detected: DetectedUrl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UrlHintAction {
    Continue,
    Open(String),
    Copy(String),
}

/// Lazy keyboard URL hint picker state (allocated only while `Ctrl+Shift+O` mode is active).
#[derive(Clone, Debug, Default)]
pub(crate) struct UrlHintState {
    pub hints: Vec<UrlHint>,
    pub typed: String,
}

impl UrlHintState {
    fn from_urls(urls: Vec<DetectedUrl>) -> Option<Self> {
        if urls.is_empty() {
            return None;
        }
        let labels = assign_hint_labels(urls.len());
        let hints = labels
            .into_iter()
            .zip(urls)
            .map(|(label, detected)| UrlHint { label, detected })
            .collect();
        Some(Self {
            hints,
            typed: String::new(),
        })
    }

    fn feed_ascii_letter(&mut self, ch: char, copy_to_clipboard: bool) -> UrlHintAction {
        let lower = ch.to_ascii_lowercase();
        if !lower.is_ascii_lowercase() {
            return UrlHintAction::Continue;
        }
        let mut candidate = String::with_capacity(self.typed.len() + 1);
        candidate.push_str(&self.typed);
        candidate.push(lower);

        if let Some(hit) = self.hints.iter().find(|h| h.label == candidate) {
            return if copy_to_clipboard {
                UrlHintAction::Copy(hit.detected.url.clone())
            } else {
                UrlHintAction::Open(hit.detected.url.clone())
            };
        }
        if self.hints.iter().any(|h| h.label.starts_with(&candidate)) {
            self.typed = candidate;
        }
        UrlHintAction::Continue
    }

    fn matching_count(&self) -> usize {
        self.hints
            .iter()
            .filter(|h| h.label.starts_with(&self.typed))
            .count()
    }
}

/// Maps a detected URL onto its visible badge anchor `(screen_row, col)`.
/// For wrapped URLs that started above the viewport (`start.abs_row < top_abs <= end.abs_row`),
/// clamps the badge anchor to `(0, 0)` so no active hint shortcut is ever invisible.
fn hint_overlay_anchor(detected: &DetectedUrl, top_abs: usize, rows: usize) -> Option<(usize, usize)> {
    if rows == 0 {
        return None;
    }
    if detected.start.abs_row >= top_abs {
        let screen_row = detected.start.abs_row - top_abs;
        if screen_row < rows {
            Some((screen_row, detected.start.col))
        } else {
            None
        }
    } else if detected.end.abs_row >= top_abs {
        Some((0, 0))
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncTimerAction {
    None,
    Arm,
    DisarmAndRedraw,
}

/// Evaluates `DEC ?2026` synchronized output transitions using `sync_update_epoch` so
/// back-to-back `?2026l` + `?2026h` frames inside a single PTY read batch always reset
/// `sync_timed_out` and arm a fresh safety timer.
fn evaluate_sync_transition(
    was_sync: bool,
    is_sync: bool,
    term_epoch: u64,
    last_epoch: &mut u64,
    sync_timed_out: &mut bool,
    has_timer: bool,
) -> SyncTimerAction {
    let epoch_changed = term_epoch != *last_epoch;
    if is_sync {
        if !was_sync || epoch_changed {
            *last_epoch = term_epoch;
            *sync_timed_out = false;
            return SyncTimerAction::Arm;
        }
        SyncTimerAction::None
    } else {
        *last_epoch = term_epoch;
        if was_sync || epoch_changed || has_timer || *sync_timed_out {
            *sync_timed_out = false;
            return SyncTimerAction::DisarmAndRedraw;
        }
        SyncTimerAction::None
    }
}

/// Converts a logical pixel dimension to physical pixels using half-away-from-zero rounding
/// per the Wayland `wp_fractional_scale_v1` specification (`120` = `1.0x`).
#[inline]
pub fn scale_logical_to_phys(logical: u32, scale_120: u32) -> u32 {
    let scale = u64::from(scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120));
    ((u64::from(logical) * scale + 60) / 120) as u32
}

/// Converts a logical `usize` metric (such as padding) to physical pixels at `scale_120 / 120`.
#[inline]
pub fn scale_logical_to_phys_usize(logical: usize, scale_120: u32) -> usize {
    let scale = u64::from(scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120));
    ((logical as u64 * scale + 60) / 120) as usize
}

/// Computes physical buffer dimensions from logical dimensions and `scale_120`, clamped to
/// `MAX_PHYS_DIM` per axis and proportionally scaled down if needed so `width * height * 4`
/// never exceeds `MAX_SHM_BUFFER_BYTES`.
pub fn physical_dimensions(logical_w: u32, logical_h: u32, scale_120: u32) -> (u32, u32) {
    let mut w = scale_logical_to_phys(logical_w.min(MAX_LOGICAL_DIM), scale_120).min(MAX_PHYS_DIM);
    let mut h = scale_logical_to_phys(logical_h.min(MAX_LOGICAL_DIM), scale_120).min(MAX_PHYS_DIM);
    if (w as usize).saturating_mul(h as usize).saturating_mul(4) > MAX_SHM_BUFFER_BYTES {
        let max_pixels = (MAX_SHM_BUFFER_BYTES / 4) as f64;
        let pixels = f64::from(w) * f64::from(h);
        let ratio = (max_pixels / pixels).sqrt();
        w = (f64::from(w) * ratio).floor().max(1.0) as u32;
        h = (f64::from(h) * ratio).floor().max(1.0) as u32;
        while (w as usize).saturating_mul(h as usize).saturating_mul(4) > MAX_SHM_BUFFER_BYTES {
            if w >= h && w > 1 {
                w -= 1;
            } else if h > 1 {
                h -= 1;
            } else {
                break;
            }
        }
    }
    (w, h)
}

/// Computes physical buffer dimensions for a surface, rounding down to multiples of the integer
/// `wl_surface.set_buffer_scale` factor when `wp_viewporter` is unavailable so compositors never
/// raise `wl_surface::error::invalid_size`.
pub fn physical_dimensions_for_surface(
    logical_w: u32,
    logical_h: u32,
    scale_120: u32,
    has_viewport: bool,
) -> (u32, u32) {
    let (mut w, mut h) = physical_dimensions(logical_w, logical_h, scale_120);
    if !has_viewport {
        let int_scale = (scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120) / 120)
            .clamp(1, MAX_SCALE_FACTOR as u32);
        if w > 0 {
            w = (w / int_scale).max(1) * int_scale;
        }
        if h > 0 {
            h = (h / int_scale).max(1) * int_scale;
        }
    }
    (w, h)
}

fn truncate_utf8_prefix(bytes: &[u8], max_bytes: usize) -> &[u8] {
    if bytes.len() <= max_bytes {
        return bytes;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => {
            let mut end = max_bytes;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            &bytes[..end]
        }
        Err(_) => {
            let mut end = max_bytes;
            while end > 0 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
                end -= 1;
            }
            &bytes[..end]
        }
    }
}

/// Fits a formatted paste payload into `available` remaining bytes of `pty_write_queue`,
/// truncating inner text on a valid UTF-8 boundary before bracketed-paste framing so
/// the closing `\x1b[201~` terminator is never clipped by the queue cap.
fn fit_paste_payload_to_budget(
    payload: Vec<u8>,
    bracketed_paste: bool,
    available: usize,
) -> Option<Vec<u8>> {
    if payload.is_empty() {
        return None;
    }
    if payload.len() <= available {
        return Some(payload);
    }
    if bracketed_paste {
        if available <= BRACKETED_PASTE_OVERHEAD {
            return None;
        }
        let inner = payload
            .strip_prefix(BRACKETED_PASTE_START)
            .and_then(|rest| rest.strip_suffix(BRACKETED_PASTE_END))?;
        let truncated = truncate_utf8_prefix(inner, available - BRACKETED_PASTE_OVERHEAD);
        if truncated.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(BRACKETED_PASTE_OVERHEAD + truncated.len());
        out.extend_from_slice(BRACKETED_PASTE_START);
        out.extend_from_slice(truncated);
        out.extend_from_slice(BRACKETED_PASTE_END);
        Some(out)
    } else {
        if available == 0 {
            return None;
        }
        let truncated = truncate_utf8_prefix(&payload, available);
        if truncated.is_empty() {
            return None;
        }
        Some(truncated.to_vec())
    }
}

/// Level-triggered PTY event source whose read/write interest updates dynamically without `RefCell` panics.
pub(crate) struct PtyEventSource {
    generic: Generic<OwnedFd>,
    desired_interest: Rc<Cell<Interest>>,
}

impl PtyEventSource {
    pub(crate) fn new(fd: OwnedFd, desired_interest: Rc<Cell<Interest>>) -> Self {
        let interest = desired_interest.get();
        Self {
            generic: Generic::new(fd, interest, Mode::Level),
            desired_interest,
        }
    }
}

impl EventSource for PtyEventSource {
    type Event = Readiness;
    type Metadata = NoIoDrop<OwnedFd>;
    type Ret = io::Result<PostAction>;
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        let action = self.generic.process_events(readiness, token, callback)?;
        let want = self.desired_interest.get();
        if action == PostAction::Continue && !interest_eq(self.generic.interest, want) {
            self.generic.interest = want;
            return Ok(PostAction::Reregister);
        }
        Ok(action)
    }

    fn register(&mut self, poll: &mut Poll, token_factory: &mut TokenFactory) -> calloop::Result<()> {
        self.generic.interest = self.desired_interest.get();
        self.generic.register(poll, token_factory)
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.generic.interest = self.desired_interest.get();
        self.generic.reregister(poll, token_factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.generic.unregister(poll)
    }
}

/// Result of flushing outbound Wayland protocol messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlushStatus {
    Flushed,
    WouldBlock,
    Failed,
}

/// Flushes outbound Wayland requests, retrying `EINTR`, flagging `WouldBlock` for async
/// write-readiness retry (never silently dropping queued requests), and logging real I/O errors.
pub(crate) fn flush_wayland_with_flag(conn: &Connection, flush_needed: &Cell<bool>) -> FlushStatus {
    loop {
        match conn.flush() {
            Ok(()) => {
                flush_needed.set(false);
                return FlushStatus::Flushed;
            }
            Err(WaylandError::Io(ref err)) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(WaylandError::Io(ref err)) if err.kind() == io::ErrorKind::WouldBlock => {
                flush_needed.set(true);
                return FlushStatus::WouldBlock;
            }
            Err(err) => {
                flush_needed.set(false);
                crate::log_warn!("Wayland socket flush failed: {err}");
                return FlushStatus::Failed;
            }
        }
    }
}

/// Computes the next backoff timer action for a Wayland flush retry without ever clearing
/// `wayland_flush_needed` while `conn.flush()` still returns `WouldBlock` (`16ms -> 64ms -> 250ms`).
fn next_wayland_flush_backoff(status: FlushStatus, step: &mut u8) -> TimeoutAction {
    match status {
        FlushStatus::Flushed | FlushStatus::Failed => TimeoutAction::Drop,
        FlushStatus::WouldBlock => {
            let max_idx = WAYLAND_FLUSH_BACKOFF_STEPS_MS.len() - 1;
            let idx = (*step as usize).min(max_idx);
            *step = step.saturating_add(1).min(max_idx as u8);
            TimeoutAction::ToDuration(Duration::from_millis(WAYLAND_FLUSH_BACKOFF_STEPS_MS[idx]))
        }
    }
}

/// Atomically enqueues `data` into `queue` only if the entire slice fits within `max_queue`.
/// Returns `false` (dropping the entire sequence) rather than writing a torn prefix of an
/// escape/SGR-mouse/UTF-8 sequence.
fn enqueue_pty_atomic(queue: &mut VecDeque<u8>, max_queue: usize, data: &[u8]) -> bool {
    let available = max_queue.saturating_sub(queue.len());
    if data.len() <= available {
        queue.extend(data);
        true
    } else {
        false
    }
}

/// Lazy scrollback/live search state (allocated only while `Ctrl+Shift+F` search is active).
#[derive(Default)]
pub(crate) struct SearchState {
    pub query: String,
    pub matches: Vec<SearchMatch>,
    pub active_idx: usize,
    pub dirty: bool,
}

impl SearchState {
    pub(crate) fn recompute_with_term(
        &mut self,
        term: &mut Terminal,
        jump_to_match: bool,
    ) -> bool {
        self.dirty = false;
        if self.query.is_empty() {
            let had_matches = !self.matches.is_empty();
            self.matches.clear();
            self.active_idx = 0;
            return had_matches;
        }
        self.matches = term.search_text(&self.query, MAX_SEARCH_MATCHES);
        if self.matches.is_empty() {
            self.active_idx = 0;
        } else if jump_to_match {
            // Default to the bottom-most (most recent) match on incremental query edits.
            self.active_idx = self.matches.len() - 1;
            let row = self.matches[self.active_idx].abs_row;
            term.scroll_to_abs_row(row);
        } else if self.active_idx >= self.matches.len() {
            self.active_idx = self.matches.len() - 1;
        }
        true
    }

    pub(crate) fn step_with_term(&mut self, term: &mut Terminal, forward: bool) -> bool {
        if self.dirty {
            self.recompute_with_term(term, false);
        }
        if self.matches.is_empty() {
            return false;
        }
        let len = self.matches.len();
        self.active_idx = if forward {
            (self.active_idx + 1) % len
        } else {
            (self.active_idx + len - 1) % len
        };
        let row = self.matches[self.active_idx].abs_row;
        term.scroll_to_abs_row(row);
        true
    }
}

const MAX_SEARCH_QUERY_CHARS: usize = 128;
const MAX_SEARCH_MATCHES: usize = 4096;

/// Central application state connecting Wayland windowing, clipboard, PTY, and terminal grid.
pub struct App {
    pub(crate) conn: Connection,
    pub(crate) qh: QueueHandle<App>,
    pub(crate) registry_state: RegistryState,
    pub(crate) compositor: CompositorState,
    pub(crate) seat_state: SeatState,
    pub(crate) output_state: OutputState,
    pub(crate) shm: Shm,
    pub(crate) fractional_scale: FractionalScaleState,
    pub(crate) text_input: TextInputState,
    pub(crate) cursor_shape_manager: Option<CursorShapeManager>,
    pub(crate) activation: Option<ActivationState>,
    pub(crate) app_id: String,
    pub(crate) clipboard: WaylandClipboard,
    pub(crate) pointer_state: PointerState,
    pub(crate) last_serial: u32,

    pub(crate) window: Window,
    pub(crate) window_state: WindowState,
    pub(crate) window_capabilities: WindowManagerCapabilities,
    pub(crate) pool: Option<SlotPool>,
    pub(crate) buffers: [Option<Buffer>; 2],
    pub(crate) retired_buffers: Vec<Buffer>,
    pub(crate) active_buffer_idx: usize,
    pub(crate) prev_frame_dirty: DirtyState,
    pub(crate) prev_frame_topbar: bool,
    pub(crate) pending_dirty: DirtyState,
    pub(crate) buf_dimensions: (u32, u32),
    pub(crate) opaque_region_size: Option<(u32, u32)>,
    pub(crate) last_viewport_size: Option<(i32, i32)>,
    pub(crate) last_buffer_scale: Option<i32>,
    pub(crate) damage_buf: Vec<DamageRect>,
    pub(crate) logical_width: u32,
    pub(crate) logical_height: u32,
    pub(crate) scale_120: u32,
    pub(crate) padding_logical: usize,
    pub(crate) default_font_px: f32,
    pub(crate) topbar_mode: TopbarMode,
    pub(crate) decoration_mode: DecorationMode,
    pub(crate) show_topbar: bool,
    pub(crate) theme_accent: Option<Rgb>,
    pub(crate) theme_muted: Option<Rgb>,
    pub(crate) theme_border: Option<Rgb>,
    pub(crate) pinned_title: Option<String>,
    pub(crate) osc_title: Option<String>,
    pub(crate) osc_cwd: Option<String>,
    pub(crate) raw_osc_cwd: Option<String>,
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) cli_overrides: CliOverrides,
    pub(crate) search: Option<SearchState>,
    pub(crate) url_hints: Option<UrlHintState>,
    pub(crate) configured: bool,
    pub(crate) dirty: bool,
    pub(crate) force_full_redraw: bool,
    pub(crate) dirty_topbar: bool,
    pub(crate) prev_cursor: Option<(usize, usize)>,
    pub(crate) prev_focused: bool,
    pub(crate) prev_display_offset: usize,
    pub(crate) frame_pending: bool,
    pub(crate) exit: bool,
    pub(crate) exit_code: i32,
    pub(crate) shm_exhausted_logged: bool,
    pub(crate) wayland_flush_needed: Rc<Cell<bool>>,
    pub(crate) wayland_flush_armed: bool,
    pub(crate) wayland_flush_token: Option<RegistrationToken>,
    pub(crate) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(crate) keyboard_seat: Option<wl_seat::WlSeat>,
    pub(crate) pointer_seat: Option<wl_seat::WlSeat>,
    pub(crate) focused: bool,
    pub(crate) modifiers: Modifiers,
    pub(crate) composer: DeadKeyComposer,
    pub(crate) loop_handle: LoopHandle<'static, App>,

    pub(crate) font: FontRenderer,
    pub(crate) term: Terminal,
    pub(crate) parser: BoundedVteParser,
    pub(crate) pty: Pty,
    pub(crate) pty_write_queue: VecDeque<u8>,
    pub(crate) last_pty_drop_warn: Option<Instant>,
    pub(crate) pty_token: RegistrationToken,
    pub(crate) pty_interest: Rc<Cell<Interest>>,
    pub(crate) topbar: TopbarTracker,
    pub(crate) fg_timer_armed: bool,
    pub(crate) idle_poll_ticks_left: u8,
    pub(crate) last_proc_poll: Option<Instant>,

    pub(crate) bell_active: bool,
    pub(crate) bell_activation_pending: bool,
    pub(crate) bell_timer_token: Option<RegistrationToken>,
    pub(crate) sync_timed_out: bool,
    pub(crate) sync_timer_token: Option<RegistrationToken>,
    pub(crate) last_sync_epoch: u64,
    pub(crate) last_pty_size: Option<(u16, u16, u16, u16)>,
    pub(crate) hovered_url: Option<DetectedUrl>,
    pub(crate) url_open_children: Vec<Child>,
    pub(crate) last_url_open: Option<Instant>,
    pub(crate) url_reap_timer_armed: bool,
    pub(crate) url_reap_attempts_left: u8,
    pub(crate) retired_cleanup_armed: bool,
    pub(crate) retired_cleanup_attempts: u8,
}

impl Drop for App {
    fn drop(&mut self) {
        self.reap_url_open_children();
    }
}

impl App {
    /// Arms a slow capped backoff timer (`16ms -> 64ms -> 250ms`) to retry Wayland flushes
    /// without clearing `wayland_flush_needed` while `conn.flush()` still returns `WouldBlock`.
    fn arm_wayland_flush_backoff_timer(&mut self) {
        if let Some(old) = self.wayland_flush_token.take() {
            self.loop_handle.remove(old);
        }
        let mut step = 1u8;
        if let Ok(tok) = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(WAYLAND_FLUSH_BACKOFF_STEPS_MS[0])),
            move |_instant, _, app| {
                let status = flush_wayland_with_flag(&app.conn, &app.wayland_flush_needed);
                let action = next_wayland_flush_backoff(status, &mut step);
                if matches!(action, TimeoutAction::Drop) {
                    app.wayland_flush_armed = false;
                    app.wayland_flush_token = None;
                }
                action
            },
        ) {
            self.wayland_flush_armed = true;
            self.wayland_flush_token = Some(tok);
        } else {
            self.wayland_flush_armed = false;
        }
    }

    /// Flushes outbound Wayland requests, arming an on-demand `Interest::WRITE` source on a
    /// duplicated socket FD if the socket send buffer returns `WouldBlock` (transitioning to a
    /// slow capped backoff timer `16ms -> 64ms -> 250ms` if `WouldBlock` spins, and auto-removing
    /// once drained so idle wakeups stay strictly `0.0/sec`).
    pub(crate) fn flush_wayland(&mut self) {
        if flush_wayland_with_flag(&self.conn, &self.wayland_flush_needed) != FlushStatus::WouldBlock
        {
            if let Some(tok) = self.wayland_flush_token.take() {
                self.loop_handle.remove(tok);
            }
            self.wayland_flush_armed = false;
            return;
        }
        if self.wayland_flush_armed {
            return;
        }
        match self.conn.as_fd().try_clone_to_owned() {
            Ok(dup_fd) => {
                let mut consecutive_wouldblock = 0u8;
                if let Ok(tok) = self.loop_handle.insert_source(
                    Generic::new(dup_fd, Interest::WRITE, Mode::Level),
                    move |readiness, _fd, app| {
                        if readiness.error {
                            app.wayland_flush_armed = false;
                            app.wayland_flush_token = None;
                            if flush_wayland_with_flag(&app.conn, &app.wayland_flush_needed)
                                == FlushStatus::WouldBlock
                            {
                                app.arm_wayland_flush_backoff_timer();
                            }
                            return Ok(PostAction::Remove);
                        }
                        if flush_wayland_with_flag(&app.conn, &app.wayland_flush_needed)
                            == FlushStatus::WouldBlock
                        {
                            consecutive_wouldblock = consecutive_wouldblock.saturating_add(1);
                            if consecutive_wouldblock >= 64 {
                                app.wayland_flush_armed = false;
                                app.wayland_flush_token = None;
                                crate::log_warn!(
                                    "Wayland flush write source hit retry cap; switching to backoff timer"
                                );
                                app.arm_wayland_flush_backoff_timer();
                                Ok(PostAction::Remove)
                            } else {
                                Ok(PostAction::Continue)
                            }
                        } else {
                            app.wayland_flush_armed = false;
                            app.wayland_flush_token = None;
                            Ok(PostAction::Remove)
                        }
                    },
                ) {
                    self.wayland_flush_armed = true;
                    self.wayland_flush_token = Some(tok);
                    return;
                }
            }
            Err(err) => {
                crate::log_warn!("failed to duplicate Wayland fd for flush retry: {err}");
            }
        }

        self.arm_wayland_flush_backoff_timer();
    }

    pub fn initial_grid_size(
        font: &FontRenderer,
        padding_logical: usize,
        show_topbar: bool,
    ) -> (usize, usize) {
        let topbar_h = topbar_height_phys(show_topbar, MIN_SCALE_120);
        let usable_w = (INITIAL_WIDTH as usize).saturating_sub(padding_logical * 2);
        let usable_h = (INITIAL_HEIGHT as usize).saturating_sub(topbar_h + padding_logical * 2);
        let cols = (usable_w / font.cell_width).clamp(2, MAX_COLS);
        let rows = (usable_h / font.cell_height).clamp(1, MAX_ROWS);
        (cols, rows)
    }

    pub(crate) fn ime_cursor_rectangle(&self) -> (i32, i32, i32, i32) {
        let scale_120 = self.scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let topbar_phys = topbar_height_phys(self.show_topbar, scale_120);
        let pad_phys = scale_logical_to_phys_usize(self.padding_logical, scale_120);
        let visual_y = self
            .term
            .cursor_y
            .saturating_add(self.term.display_offset)
            .min(self.term.rows.saturating_sub(1));
        let px_x = pad_phys.saturating_add(self.term.cursor_x.saturating_mul(self.font.cell_width));
        let px_y = topbar_phys
            .saturating_add(pad_phys)
            .saturating_add(visual_y.saturating_mul(self.font.cell_height));
        let to_logical = |px: usize| -> i32 {
            let scaled = (px as u64).saturating_mul(120).saturating_add(u64::from(scale_120) / 2)
                / u64::from(scale_120);
            i32::try_from(scaled).unwrap_or(i32::MAX)
        };
        (
            to_logical(px_x),
            to_logical(px_y),
            to_logical(self.font.cell_width).max(1),
            to_logical(self.font.cell_height).max(1),
        )
    }

    pub(crate) fn mark_cursor_row_dirty_for_ime(&mut self) {
        let vy = self.term.cursor_y.saturating_add(self.term.display_offset);
        if vy < self.term.rows {
            self.pending_dirty.mark_row(vy);
        }
        self.dirty = true;
    }

    pub(crate) fn on_ime_commit_text(&mut self, text: &str) {
        if text.is_empty() || self.url_hints.is_some() {
            return;
        }
        if let Some(ref mut st) = self.search {
            let mut appended = false;
            for ch in text.chars() {
                if !ch.is_control() && st.query.chars().count() < MAX_SEARCH_QUERY_CHARS {
                    st.query.push(ch);
                    appended = true;
                }
            }
            if appended {
                self.recompute_search(true);
            }
            return;
        }
        if self.term.scroll_to_bottom() {
            self.dirty_topbar = true;
            self.dirty = true;
        }
        if self.term.selection.is_some() {
            self.term.set_selection(None);
            self.dirty = true;
        }
        let available = MAX_PTY_WRITE_QUEUE.saturating_sub(self.pty_write_queue.len());
        let safe_bytes = truncate_utf8_prefix(text.as_bytes(), available);
        if !safe_bytes.is_empty() {
            self.write_pty(safe_bytes);
        }
        if self.needs_proc_polling() {
            self.wake_foreground_monitor();
        }
    }

    pub(crate) fn on_fractional_scale_changed(&mut self, scale: u32) {
        self.apply_scale_120(scale.clamp(MIN_SCALE_120, MAX_SCALE_120));
    }

    pub(crate) fn apply_scale_120(&mut self, next_scale_120: u32) {
        let clamped = next_scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        if self.scale_120 != clamped {
            self.scale_120 = clamped;
            self.font.set_scale_120(clamped);
            if self.configured {
                self.update_grid_geometry();
            }
            self.update_cursor_shape(false);
        }
    }

    fn desired_cursor_shape(&self) -> Shape {
        let over_topbar = self
            .pointer_state
            .is_over_topbar(self.scale_120, self.show_topbar);
        if !over_topbar && self.hovered_url.is_some() {
            return Shape::Pointer;
        }
        let in_mouse_mode = self.term.mouse_mode != MouseMode::None && !self.modifiers.shift;
        if over_topbar || in_mouse_mode {
            Shape::Default
        } else {
            Shape::Text
        }
    }

    fn mark_abs_span_dirty(&mut self, start_abs: usize, end_abs: usize) {
        if self.term.rows == 0 {
            return;
        }
        let top_abs = self.term.screen_to_abs_row(0);
        if end_abs < top_abs {
            return;
        }
        let r0 = start_abs.saturating_sub(top_abs);
        let r1 = (end_abs - top_abs).min(self.term.rows - 1);
        for row in r0..=r1 {
            self.term.mark_row_dirty(row);
        }
    }

    pub(crate) fn refresh_hovered_url(&mut self) {
        if !self.modifiers.ctrl && self.hovered_url.is_none() {
            return;
        }
        let next = if !self.modifiers.ctrl
            || !self.pointer_state.pointer_inside
            || self
                .pointer_state
                .is_over_topbar(self.scale_120, self.show_topbar)
            || self.pointer_state.is_selecting()
        {
            None
        } else {
            let (col, row) = self.pointer_grid_cell();
            self.term.url_at_screen_pos(row, col)
        };

        let old_span = self.hovered_url.as_ref().map(|h| (h.start, h.end));
        let new_span = next.as_ref().map(|h| (h.start, h.end));
        if old_span != new_span {
            if let Some((start, end)) = old_span {
                self.mark_abs_span_dirty(start.abs_row, end.abs_row);
            }
            if let Some((start, end)) = new_span {
                self.mark_abs_span_dirty(start.abs_row, end.abs_row);
            }
            self.hovered_url = next;
            self.dirty = true;
            self.update_cursor_shape(false);
        } else if self.hovered_url.as_ref().map(|h| h.url.as_str())
            != next.as_ref().map(|h| h.url.as_str())
        {
            self.hovered_url = next;
        }
    }

    pub(crate) fn reap_url_open_children(&mut self) {
        if self.url_open_children.is_empty() {
            return;
        }
        self.url_open_children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }

    pub(crate) fn open_url_safely(&mut self, url: &str) {
        self.reap_url_open_children();
        let now = Instant::now();
        if self
            .last_url_open
            .is_some_and(|prev| now.saturating_duration_since(prev) < URL_OPEN_COOLDOWN)
        {
            return;
        }
        if self.url_open_children.len() >= MAX_URL_OPEN_CHILDREN {
            return;
        }
        if let Some(child) = spawn_url_opener(url) {
            self.url_open_children.push(child);
            self.last_url_open = Some(now);
            self.arm_url_reap_timer();
        }
    }

    fn arm_url_reap_timer(&mut self) {
        self.url_reap_attempts_left = MAX_URL_REAP_ATTEMPTS;
        if self.url_reap_timer_armed {
            return;
        }
        if self
            .loop_handle
            .insert_source(
                Timer::from_duration(URL_REAP_INTERVAL),
                |_instant, _, app| {
                    app.reap_url_open_children();
                    let action = next_url_reap_action(
                        !app.url_open_children.is_empty(),
                        &mut app.url_reap_attempts_left,
                    );
                    if matches!(action, TimeoutAction::Drop) {
                        app.url_reap_timer_armed = false;
                    }
                    action
                },
            )
            .is_ok()
        {
            self.url_reap_timer_armed = true;
        } else {
            self.url_reap_attempts_left = 0;
        }
    }

    pub(crate) fn update_cursor_shape(&mut self, force: bool) {
        let (Some(dev), Some(serial)) = (
            self.pointer_state.cursor_shape_device.as_ref(),
            self.pointer_state.enter_serial,
        ) else {
            return;
        };
        if !self.pointer_state.pointer_inside {
            return;
        }
        let shape = self.desired_cursor_shape();
        if force || self.pointer_state.current_shape != Some(shape) {
            dev.set_shape(serial, shape);
            self.pointer_state.current_shape = Some(shape);
        }
    }

    fn sync_window_title(&self) {
        if self.pinned_title.is_some() {
            return;
        }
        if let Some(ref osc) = self.osc_title {
            self.window.set_title(osc);
        } else if let Some(cmd) = self.topbar.active_command() {
            self.window.set_title(format!("{APP_NAME} — {cmd}"));
        } else {
            self.window.set_title(APP_NAME);
        }
    }

    #[inline]
    fn needs_proc_polling(&self) -> bool {
        self.show_topbar || (self.pinned_title.is_none() && self.osc_title.is_none())
    }

    pub fn on_pty_readable(&mut self) {
        self.term.reset_read_budget();
        let was_sync = self.term.sync_update;
        let prev_mouse_mode = self.term.mouse_mode;

        let mut buf = [0u8; 16384];
        let mut total_read = 0usize;
        while total_read < MAX_PTY_READ_BYTES {
            let max_chunk = (MAX_PTY_READ_BYTES - total_read).min(buf.len());
            match self.pty.read(&mut buf[..max_chunk]) {
                Ok(Some(n)) => {
                    total_read += n;
                    self.parser.advance(&mut self.term, &buf[..n]);
                    self.dirty = true;
                    if self.term.is_read_budget_exhausted() {
                        break;
                    }
                }
                Ok(None) => {
                    self.exit = true;
                    return;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    crate::log_error!("unexpected PTY read error: {e}");
                    self.exit_code = 1;
                    self.exit = true;
                    return;
                }
            }
        }

        if !self.term.pending_reply.is_empty() {
            let reply = mem::take(&mut self.term.pending_reply);
            if self.pty_write_queue.len().saturating_add(reply.len()) <= MAX_AUTOMATED_REPLY_QUEUE {
                self.write_pty(&reply);
            }
        }

        // DEC ?2026 synchronized output safety timer (one-shot, 0 idle wakeups).
        match evaluate_sync_transition(
            was_sync,
            self.term.sync_update,
            self.term.sync_update_epoch,
            &mut self.last_sync_epoch,
            &mut self.sync_timed_out,
            self.sync_timer_token.is_some(),
        ) {
            SyncTimerAction::Arm => {
                self.arm_sync_timeout();
            }
            SyncTimerAction::DisarmAndRedraw => {
                if let Some(tok) = self.sync_timer_token.take() {
                    self.loop_handle.remove(tok);
                }
                self.dirty = true;
            }
            SyncTimerAction::None => {}
        }

        // Update pointer cursor shape if the child entered or exited mouse reporting mode.
        if self.term.mouse_mode != prev_mouse_mode {
            if self.term.mouse_mode == MouseMode::None {
                self.pointer_state.pressed_mouse_button = None;
                self.pointer_state.last_reported_cell = None;
                self.pointer_state.clear_tui_buttons();
            }
            self.update_cursor_shape(false);
        }

        // OSC 52 clipboard write-only integration (only while focused with a valid input serial).
        if let Some(text) = self.term.take_pending_clipboard() {
            if self.focused && self.last_serial != 0 {
                self.clipboard
                    .copy(text, &self.qh, &self.conn, self.last_serial);
            }
        }

        // BEL (0x07) one-shot visual indicator flash (120 ms, 0 idle wakeups).
        if self.term.take_bell() {
            self.trigger_bell();
        }

        // OSC 0 / OSC 2 dynamic title (including explicit clear via empty title or RIS).
        if let Some(next_title) = self.term.take_osc_title_update() {
            let next = next_title
                .map(|raw| sanitize_label(&raw))
                .filter(|clean| !clean.is_empty());
            if self.osc_title != next {
                self.osc_title = next;
                self.sync_window_title();
                if self.show_topbar {
                    self.dirty_topbar = true;
                    self.dirty = true;
                }
            }
        }

        // OSC 7 shell working directory (preferred over /proc/<pid>/cwd when emitted).
        if let Some(next_cwd_raw) = self.term.take_osc_cwd_update() {
            self.raw_osc_cwd = next_cwd_raw.clone().filter(|p| !p.is_empty());
            let next_cwd = next_cwd_raw
                .map(|raw| format_display_cwd(&raw, self.pty.home_dir()))
                .filter(|clean| !clean.is_empty());
            if self.osc_cwd != next_cwd {
                self.osc_cwd = next_cwd.clone();
                if self.show_topbar && self.topbar.update_cwd(next_cwd) {
                    self.dirty_topbar = true;
                    self.dirty = true;
                }
            }
        }

        if total_read > 0 && self.url_hints.is_some() {
            self.url_hints = None;
            self.force_full_redraw = true;
            self.dirty_topbar = true;
        }

        if let Some(ref mut st) = self.search {
            if !st.query.is_empty() {
                st.dirty = true;
            }
        }

        if self.hovered_url.is_some() {
            self.refresh_hovered_url();
        }

        if self.needs_proc_polling() {
            self.refresh_foreground_command(false);
            self.wake_foreground_monitor();
        }
    }

    fn arm_sync_timeout(&mut self) {
        if let Some(old) = self.sync_timer_token.take() {
            self.loop_handle.remove(old);
        }
        if let Ok(tok) = self.loop_handle.insert_source(
            Timer::from_duration(SYNC_OUTPUT_TIMEOUT),
            |_instant, _, app| {
                app.sync_timer_token = None;
                app.sync_timed_out = true;
                app.dirty = true;
                TimeoutAction::Drop
            },
        ) {
            self.sync_timer_token = Some(tok);
        }
    }

    fn trigger_bell(&mut self) {
        if !self.bell_active {
            self.bell_active = true;
            self.dirty_topbar = true;
            self.dirty = true;
        }
        if !self.focused && !self.bell_activation_pending {
            if let Some(ref activation) = self.activation {
                activation.request_token(
                    &self.qh,
                    RequestData {
                        app_id: Some(self.app_id.clone()),
                        seat_and_serial: None,
                        surface: Some(self.window.wl_surface().clone()),
                        udata: (),
                    },
                );
                self.bell_activation_pending = true;
                self.flush_wayland();
            }
        }
        if let Some(old) = self.bell_timer_token.take() {
            self.loop_handle.remove(old);
        }
        if let Ok(tok) = self.loop_handle.insert_source(
            Timer::from_duration(BELL_FLASH_DURATION),
            |_instant, _, app| {
                app.bell_timer_token = None;
                if app.bell_active {
                    app.bell_active = false;
                    app.dirty_topbar = true;
                    app.dirty = true;
                }
                TimeoutAction::Drop
            },
        ) {
            self.bell_timer_token = Some(tok);
        }
    }

    /// Writes bytes to the PTY non-blockingly, queuing any remainder on `WouldBlock` and arming
    /// `Interest::BOTH` only while the outbound queue is non-empty.
    pub(crate) fn write_pty(&mut self, mut data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.pty_write_queue.is_empty() {
            while !data.is_empty() {
                match self.pty.write(data) {
                    Ok(0) => return,
                    Ok(n) => data = &data[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        crate::log_warn!("PTY write error: {e}");
                        return;
                    }
                }
            }
        }
        if !data.is_empty() {
            if !enqueue_pty_atomic(&mut self.pty_write_queue, MAX_PTY_WRITE_QUEUE, data) {
                let now = Instant::now();
                if self
                    .last_pty_drop_warn
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= PTY_DROP_WARN_INTERVAL)
                {
                    self.last_pty_drop_warn = Some(now);
                    crate::log_warn!(
                        "PTY write queue full ({} bytes queued); dropped {}-byte sequence to avoid torn input",
                        self.pty_write_queue.len(),
                        data.len()
                    );
                }
            }
            self.sync_pty_write_interest();
        }
    }

    /// Flushes queued PTY writes when the master FD becomes writable and disarms write interest
    /// immediately once empty.
    pub fn on_pty_writable(&mut self) {
        while !self.pty_write_queue.is_empty() {
            let (front, _back) = self.pty_write_queue.as_slices();
            if front.is_empty() {
                self.pty_write_queue.make_contiguous();
                continue;
            }
            match self.pty.write(front) {
                Ok(0) => {
                    self.pty_write_queue.clear();
                    break;
                }
                Ok(n) => {
                    self.pty_write_queue.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    crate::log_warn!("PTY queued write error: {e}");
                    self.pty_write_queue.clear();
                    break;
                }
            }
        }
        if self.pty_write_queue.is_empty() && self.pty_write_queue.capacity() > 4096 {
            self.pty_write_queue.shrink_to(0);
        }
        self.sync_pty_write_interest();
    }

    fn sync_pty_write_interest(&mut self) {
        let want = if self.pty_write_queue.is_empty() {
            Interest::READ
        } else {
            Interest::BOTH
        };
        if !interest_eq(self.pty_interest.get(), want) {
            self.pty_interest.set(want);
            let _ = self.loop_handle.update(&self.pty_token);
        }
    }

    pub fn refresh_foreground_command(&mut self, force: bool) {
        if !self.needs_proc_polling() {
            return;
        }
        let now = Instant::now();
        if !force
            && self
                .last_proc_poll
                .is_some_and(|last| now.saturating_duration_since(last) < PROC_POLL_MIN_INTERVAL)
        {
            return;
        }
        self.last_proc_poll = Some(now);

        let (current_cmd, current_cwd) = self.pty.foreground_snapshot(self.show_topbar);
        let cmd_changed = self.topbar.observe(current_cmd, now);
        let effective_cwd = self.osc_cwd.clone().or(current_cwd);
        let cwd_changed = if self.show_topbar {
            self.topbar.update_cwd(effective_cwd)
        } else {
            false
        };

        if cmd_changed {
            self.sync_window_title();
        }
        if (cmd_changed || cwd_changed) && self.show_topbar {
            self.dirty_topbar = true;
            self.dirty = true;
        }
    }

    /// Arms an on-demand foreground process timer that automatically drops itself once
    /// the shell settles at an idle prompt (achieving 0 background wakeups/sec at idle).
    pub fn wake_foreground_monitor(&mut self) {
        if !self.needs_proc_polling() {
            return;
        }
        self.idle_poll_ticks_left = 3;
        if self.fg_timer_armed {
            return;
        }
        let initial_delay = if self.topbar.has_pending() {
            DEBOUNCE_POLL_INTERVAL
        } else {
            Duration::from_millis(60)
        };
        if self
            .loop_handle
            .insert_source(Timer::from_duration(initial_delay), |_instant, _, app| {
                app.on_foreground_timer_tick()
            })
            .is_ok()
        {
            self.fg_timer_armed = true;
        }
    }

    fn on_foreground_timer_tick(&mut self) -> TimeoutAction {
        if !self.needs_proc_polling() {
            self.fg_timer_armed = false;
            return TimeoutAction::Drop;
        }
        self.refresh_foreground_command(true);

        let action = next_foreground_poll_action(
            self.topbar.has_pending(),
            self.topbar.active_command().is_some(),
            &mut self.idle_poll_ticks_left,
        );
        if matches!(action, TimeoutAction::Drop) {
            self.fg_timer_armed = false;
        }
        action
    }

    pub(crate) fn current_phys_width(&self) -> usize {
        let scale_120 = self.scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let (phys_w, _) = physical_dimensions_for_surface(
            self.logical_width,
            self.logical_height,
            scale_120,
            self.fractional_scale.viewport().is_some(),
        );
        phys_w as usize
    }

    pub(crate) fn update_grid_geometry(&mut self) {
        let scale_120 = self.scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let (phys_w, phys_h) = physical_dimensions_for_surface(
            self.logical_width,
            self.logical_height,
            scale_120,
            self.fractional_scale.viewport().is_some(),
        );
        let phys_w = phys_w as usize;
        let phys_h = phys_h as usize;
        let pad = scale_logical_to_phys_usize(self.padding_logical, scale_120);
        let topbar_h = topbar_height_phys(self.show_topbar, scale_120);

        let usable_w = phys_w.saturating_sub(pad * 2);
        let usable_h = phys_h.saturating_sub(topbar_h + pad * 2);

        let cols = (usable_w / self.font.cell_width).clamp(2, MAX_COLS);
        let rows = (usable_h / self.font.cell_height).clamp(1, MAX_ROWS);

        if cols != self.term.cols || rows != self.term.rows {
            self.term.resize(cols, rows);
            if let Some(ref mut st) = self.search {
                st.dirty = true;
            }
        }
        let pty_cols = self.term.cols.min(u16::MAX as usize) as u16;
        let pty_rows = self.term.rows.min(u16::MAX as usize) as u16;
        let pty_w = usable_w.min(u16::MAX as usize) as u16;
        let pty_h = usable_h.min(u16::MAX as usize) as u16;
        let next_pty_size = (pty_cols, pty_rows, pty_w, pty_h);
        if self.last_pty_size != Some(next_pty_size) {
            self.pty.resize(pty_cols, pty_rows, pty_w, pty_h);
            self.last_pty_size = Some(next_pty_size);
        }
        self.pointer_state
            .update_close_button_hover(phys_w, scale_120, self.show_topbar);
        if self.hovered_url.is_some() {
            self.refresh_hovered_url();
        }
        self.url_hints = None;
        self.force_full_redraw = true;
        self.dirty_topbar = true;
        self.dirty = true;
    }

    fn spawn_sibling_window(&mut self) {
        let cwd = self
            .raw_osc_cwd
            .as_deref()
            .filter(|p| Path::new(p).is_dir())
            .map(String::from)
            .or_else(|| self.pty.raw_working_directory())
            .or_else(|| {
                env::current_dir()
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
            });
        let exe = match env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                crate::log_warn!("failed to resolve current executable for sibling spawn: {err}");
                return;
            }
        };
        if let Err(err) =
            crate::pty::spawn_detached_sibling(&exe, cwd.as_deref(), self.config_path.as_deref())
        {
            crate::log_warn!("failed to spawn sibling wls-term window: {err}");
        } else {
            crate::log_debug!("spawned sibling wls-term window (cwd={:?})", cwd);
        }
    }

    fn toggle_url_hints(&mut self) {
        if self.url_hints.is_some() {
            self.url_hints = None;
            self.force_full_redraw = true;
            self.dirty_topbar = true;
            self.dirty = true;
            return;
        }
        let urls = self.term.visible_urls(MAX_URL_HINTS);
        if let Some(state) = UrlHintState::from_urls(urls) {
            self.search = None;
            self.url_hints = Some(state);
            self.force_full_redraw = true;
            self.dirty_topbar = true;
            self.dirty = true;
        } else {
            crate::log_debug!("no visible URLs found for hint picker");
        }
    }

    fn handle_url_hint_key(&mut self, event: &KeyEvent) -> bool {
        if self.url_hints.is_none() {
            return false;
        }
        if self.modifiers.logo {
            return true;
        }
        match event.keysym {
            Keysym::Escape => {
                self.url_hints = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::O | Keysym::o if self.modifiers.ctrl && self.modifiers.shift => {
                self.url_hints = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::c | Keysym::C if self.modifiers.ctrl && !self.modifiers.shift => {
                self.url_hints = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::BackSpace => {
                if let Some(ref mut st) = self.url_hints {
                    st.typed.pop();
                }
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            _ => {}
        }

        if !self.modifiers.ctrl && !self.modifiers.alt {
            let letter = event
                .utf8
                .as_deref()
                .and_then(|s| s.chars().next())
                .filter(|c| c.is_ascii_alphabetic())
                .or_else(|| {
                    let raw = event.keysym.raw();
                    if (0x61..=0x7a).contains(&raw) || (0x41..=0x5a).contains(&raw) {
                        char::from_u32(raw)
                    } else {
                        None
                    }
                });
            if let Some(ch) = letter {
                let copy = self.modifiers.shift || ch.is_ascii_uppercase();
                let action = self
                    .url_hints
                    .as_mut()
                    .map_or(UrlHintAction::Continue, |st| {
                        st.feed_ascii_letter(ch, copy)
                    });
                match action {
                    UrlHintAction::Open(url) => {
                        self.url_hints = None;
                        self.force_full_redraw = true;
                        self.dirty_topbar = true;
                        self.dirty = true;
                        self.open_url_safely(&url);
                    }
                    UrlHintAction::Copy(url) => {
                        self.url_hints = None;
                        self.force_full_redraw = true;
                        self.dirty_topbar = true;
                        self.dirty = true;
                        if self.last_serial != 0 {
                            self.clipboard
                                .copy(url, &self.qh, &self.conn, self.last_serial);
                        }
                    }
                    UrlHintAction::Continue => {
                        self.force_full_redraw = true;
                        self.dirty_topbar = true;
                        self.dirty = true;
                    }
                }
            }
        }
        true
    }

    fn reclaim_retired_buffers(&mut self) {
        self.retired_buffers
            .retain(|b| b.slot().has_active_buffers());
        if self.retired_buffers.is_empty() && self.retired_buffers.capacity() > 0 {
            self.retired_buffers.shrink_to_fit();
        }
        let any_active = !self.retired_buffers.is_empty()
            || self
                .buffers
                .iter()
                .flatten()
                .any(|b| b.slot().has_active_buffers());
        if !any_active && self.buf_dimensions.0 > 0 && self.buf_dimensions.1 > 0 {
            let needed_bytes = (self.buf_dimensions.0 as usize)
                .saturating_mul(self.buf_dimensions.1 as usize)
                .saturating_mul(4);
            if needed_bytes > 0
                && self
                    .pool
                    .as_ref()
                    .is_some_and(|pool| should_shrink_pool(pool.len(), needed_bytes))
            {
                self.buffers = [None, None];
                self.active_buffer_idx = 0;
                self.prev_frame_dirty = DirtyState::default();
                self.prev_frame_topbar = false;
                self.force_full_redraw = true;
                if let Ok(new_pool) = SlotPool::new(needed_bytes, &self.shm) {
                    self.pool = Some(new_pool);
                }
            }
        }
    }

    fn arm_retired_cleanup_timer(&mut self) {
        self.retired_cleanup_attempts = MAX_RETIRED_CLEANUP_ATTEMPTS;
        if self.retired_cleanup_armed {
            return;
        }
        if self
            .loop_handle
            .insert_source(
                Timer::from_duration(RETIRED_CLEANUP_INTERVAL),
                |_instant, _, app| {
                    app.reclaim_retired_buffers();
                    let action = next_retired_cleanup_action(
                        !app.retired_buffers.is_empty(),
                        &mut app.retired_cleanup_attempts,
                    );
                    if matches!(action, TimeoutAction::Drop) {
                        app.retired_cleanup_armed = false;
                    }
                    action
                },
            )
            .is_ok()
        {
            self.retired_cleanup_armed = true;
        } else {
            self.retired_cleanup_attempts = 0;
        }
    }

    pub(crate) fn reload_config(&mut self) {
        let mut cfg = match load_config_file(self.config_path.as_deref()) {
            Ok(cfg) => cfg,
            Err(err) => {
                crate::log_error!("config reload failed (keeping current config): {err}");
                return;
            }
        };
        // Re-apply CLI overrides so flags like `--no-osc52` and `--no-topbar` are never clobbered.
        self.cli_overrides.apply_to(&mut cfg);

        // Reuse the warm `FontRenderer` on color/size-only reloads (e.g. `wls-theme`) when the
        // resolved font source path/env did not change; validate new fonts before mutating state.
        let replacement_font = if self.font.matches_source(cfg.font_path.as_deref()) {
            None
        } else {
            let mut next_font = match FontRenderer::with_font(cfg.font_size, cfg.font_path.as_deref())
            {
                Ok(font) => font,
                Err(err) => {
                    crate::log_error!("font reload failed (keeping current config): {err}");
                    return;
                }
            };
            next_font.set_scale_120(self.scale_120);
            Some(next_font)
        };

        let prev_show_topbar = self.show_topbar;
        let prev_default_font_px = self.default_font_px;
        self.term.set_default_colors(cfg.foreground, cfg.background);
        self.term.set_palette(cfg.palette);
        self.term.set_cursor_color(cfg.cursor_color);
        self.term.set_default_cursor_shape(match cfg.cursor_style {
            CursorStyle::Block => CursorShape::Block,
            CursorStyle::Beam => CursorShape::Beam,
            CursorStyle::Underline => CursorShape::Underline,
        });
        self.term.set_osc52_enabled(cfg.osc52);
        self.term.set_max_scrollback(cfg.scrollback_lines);
        if let Some(ref mut st) = self.search {
            st.dirty = true;
        }
        self.padding_logical = cfg.padding_logical;
        self.default_font_px = cfg.font_size;
        self.topbar_mode = cfg.topbar;
        self.show_topbar = self
            .topbar_mode
            .is_shown(self.decoration_mode == DecorationMode::Server);
        self.theme_accent = cfg.theme_accent;
        self.theme_muted = cfg.theme_muted;
        self.theme_border = cfg.theme_border;
        if let Some(next_font) = replacement_font {
            self.font = next_font;
        } else if (cfg.font_size - prev_default_font_px).abs() > 0.1 {
            let _ = self.font.set_base_px(cfg.font_size);
        }

        self.update_grid_geometry();
        if !prev_show_topbar && self.show_topbar {
            self.refresh_foreground_command(true);
        }
        crate::log_info!("reloaded configuration");
    }

    fn recompute_search(&mut self, jump_to_match: bool) {
        let Some(ref mut state) = self.search else {
            return;
        };
        if state.recompute_with_term(&mut self.term, jump_to_match) {
            self.force_full_redraw = true;
        }
        self.dirty_topbar = true;
        self.dirty = true;
    }

    fn step_search_match(&mut self, forward: bool) {
        let Some(ref mut state) = self.search else {
            return;
        };
        if state.step_with_term(&mut self.term, forward) {
            self.force_full_redraw = true;
            self.dirty_topbar = true;
            self.dirty = true;
        }
    }

    fn handle_search_key(&mut self, event: &KeyEvent) -> bool {
        if self.search.is_none() {
            return false;
        }
        if self.modifiers.logo {
            return true;
        }
        match event.keysym {
            Keysym::Escape => {
                self.search = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::F | Keysym::f if self.modifiers.ctrl && self.modifiers.shift => {
                self.search = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::c | Keysym::C if self.modifiers.ctrl && !self.modifiers.shift => {
                self.search = None;
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
                return true;
            }
            Keysym::Return | Keysym::KP_Enter => {
                self.step_search_match(!self.modifiers.shift);
                return true;
            }
            Keysym::Down | Keysym::KP_Down => {
                self.step_search_match(true);
                return true;
            }
            Keysym::Up | Keysym::KP_Up => {
                self.step_search_match(false);
                return true;
            }
            Keysym::n | Keysym::N if self.modifiers.ctrl => {
                self.step_search_match(!self.modifiers.shift);
                return true;
            }
            Keysym::p | Keysym::P if self.modifiers.ctrl => {
                self.step_search_match(false);
                return true;
            }
            Keysym::u | Keysym::U if self.modifiers.ctrl => {
                if let Some(ref mut st) = self.search {
                    st.query.clear();
                }
                self.recompute_search(false);
                return true;
            }
            Keysym::BackSpace => {
                if let Some(ref mut st) = self.search {
                    st.query.pop();
                }
                self.recompute_search(true);
                return true;
            }
            _ => {}
        }

        if !self.modifiers.ctrl && !self.modifiers.alt {
            if let Some(ref text) = event.utf8 {
                let mut appended = false;
                if let Some(ref mut st) = self.search {
                    for ch in text.chars() {
                        if !ch.is_control() && st.query.chars().count() < MAX_SEARCH_QUERY_CHARS {
                            st.query.push(ch);
                            appended = true;
                        }
                    }
                }
                if appended {
                    self.recompute_search(true);
                }
            }
        }
        true
    }

    pub(crate) fn handle_key_input(&mut self, event: KeyEvent) {
        let mut composed_event: Option<KeyEvent> = None;
        match self.composer.feed(event.keysym, self.modifiers) {
            ComposeResult::Consumed => return,
            ComposeResult::Composed(text) => {
                let mut ev = event.clone();
                ev.utf8 = Some(text);
                composed_event = Some(ev);
            }
            ComposeResult::PassThrough => {}
        }
        let active_event = composed_event.as_ref().unwrap_or(&event);

        if self.handle_url_hint_key(active_event) {
            return;
        }

        if self.handle_search_key(active_event) {
            return;
        }

        match translate_key(
            active_event,
            self.modifiers,
            self.term.app_cursor_keys,
            self.term.is_alt_screen(),
            self.term.kitty_keyboard_flags(),
            self.term.modify_other_keys(),
        ) {
            KeyAction::SendBytes(bytes) => {
                if self.term.scroll_to_bottom() {
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
                if self.term.selection.is_some() {
                    self.term.set_selection(None);
                    self.dirty = true;
                }
                self.write_pty(&bytes);
                if self.needs_proc_polling() {
                    self.refresh_foreground_command(false);
                    self.wake_foreground_monitor();
                }
            }
            KeyAction::Copy => {
                if let Some(text) = self.term.selected_text() {
                    self.clipboard
                        .copy(text, &self.qh, &self.conn, self.last_serial);
                }
            }
            KeyAction::Paste => self.paste_from_clipboard(),
            KeyAction::ScrollLines(lines) => {
                if self.term.scroll_display(lines) {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::ScrollPages(pages) => {
                let page_rows = (self.term.rows.saturating_sub(2)).max(1) as isize;
                if self.term.scroll_display(pages.saturating_mul(page_rows)) {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::ScrollTop => {
                if self.term.scroll_to_top() {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::ScrollBottom => {
                if self.term.scroll_to_bottom() {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::ZoomFont(delta) => {
                let next = (self.font.base_px() + delta).clamp(9.0, 42.0);
                if self.font.set_base_px(next) {
                    self.update_grid_geometry();
                }
            }
            KeyAction::ResetFont => {
                if self.font.set_base_px(self.default_font_px) {
                    self.update_grid_geometry();
                }
            }
            KeyAction::ToggleSearch => {
                if self.search.is_some() {
                    self.search = None;
                } else {
                    self.url_hints = None;
                    self.search = Some(SearchState::default());
                }
                self.force_full_redraw = true;
                self.dirty_topbar = true;
                self.dirty = true;
            }
            KeyAction::SpawnSibling => {
                self.spawn_sibling_window();
            }
            KeyAction::ToggleUrlHints => {
                self.toggle_url_hints();
            }
            KeyAction::JumpPrevPrompt => {
                if self.term.jump_to_prev_prompt() {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::JumpNextPrompt => {
                if self.term.jump_to_next_prompt() {
                    self.dirty_topbar = true;
                    self.dirty = true;
                    if self.hovered_url.is_some() {
                        self.refresh_hovered_url();
                    }
                }
            }
            KeyAction::None => {}
        }
    }

    pub(crate) fn paste_from_clipboard(&mut self) {
        if let Some(owned_text) = self.clipboard.request_paste(&self.conn, &self.loop_handle) {
            self.send_pasted_text(&owned_text);
        }
    }

    pub(crate) fn paste_from_primary(&mut self) {
        if let Some(owned_text) = self
            .clipboard
            .request_primary_paste(&self.conn, &self.loop_handle)
        {
            self.send_pasted_text(&owned_text);
        }
    }

    pub(crate) fn send_pasted_text(&mut self, text: &str) {
        let available = MAX_PTY_WRITE_QUEUE.saturating_sub(self.pty_write_queue.len());
        let bracketed = self.term.bracketed_paste;
        let Some(payload) = fit_paste_payload_to_budget(
            format_paste_payload(text, bracketed),
            bracketed,
            available,
        ) else {
            return;
        };
        if self.term.scroll_to_bottom() {
            self.dirty_topbar = true;
            self.dirty = true;
        }
        self.write_pty(&payload);
        if self.needs_proc_polling() {
            self.wake_foreground_monitor();
        }
    }

    pub(crate) fn pointer_grid_cell(&self) -> (usize, usize) {
        self.pointer_state.grid_cell(
            self.scale_120,
            self.show_topbar,
            self.padding_logical,
            self.font.cell_width,
            self.font.cell_height,
            self.term.cols,
            self.term.rows,
        )
    }

    pub(crate) fn handle_vertical_scroll(&mut self, vertical: AxisScroll) {
        let delta = self.pointer_state.accumulate_vertical_scroll(
            vertical,
            self.scale_120,
            self.font.cell_height,
        );

        if self.term.mouse_mode != MouseMode::None {
            let events = if delta.wheel_notches != 0 {
                delta.wheel_notches
            } else {
                delta.smooth_lines
            };
            if events != 0 {
                let (col, row) = self.pointer_grid_cell();
                let seq = encode_mouse_wheel_with_mods(
                    events > 0,
                    col,
                    row,
                    self.modifiers,
                    self.term.sgr_mouse,
                );
                if !seq.is_empty() {
                    for _ in 0..events.unsigned_abs().min(16) {
                        self.write_pty(&seq);
                    }
                }
            }
            return;
        }

        let lines = if delta.wheel_notches != 0 {
            delta.wheel_notches.saturating_mul(WHEEL_LINES_PER_NOTCH)
        } else {
            delta.smooth_lines
        };
        if lines == 0 {
            return;
        }

        if self.term.is_alt_screen() {
            let seq = encode_alt_scroll_key(lines > 0, self.term.app_cursor_keys);
            for _ in 0..lines.unsigned_abs().min(32) {
                self.write_pty(seq);
            }
            return;
        }

        if self.term.scroll_display(lines) {
            self.dirty_topbar = true;
            self.dirty = true;
            if self.hovered_url.is_some() {
                self.refresh_hovered_url();
            }
        }
    }

    /// Renders the top bar + dirty terminal rows into a persistent 2-slot Wayland shared-memory
    /// buffer ring with buffer-age dirty union, hard `MAX_SHM_POOL_BYTES` / in-flight caps,
    /// partial `damage_buffer` rects, opaque region hint, lazy `SlotPool` allocation, and
    /// unreleased-buffer-safe `2.5x` high-water shrinking. Returns `true` only when committed.
    pub fn draw(&mut self) -> bool {
        let scale_120 = self.scale_120.clamp(MIN_SCALE_120, MAX_SCALE_120);
        let logical_w = self.logical_width.min(MAX_LOGICAL_DIM);
        let logical_h = self.logical_height.min(MAX_LOGICAL_DIM);
        let (width, height) = physical_dimensions_for_surface(
            logical_w,
            logical_h,
            scale_120,
            self.fractional_scale.viewport().is_some(),
        );
        if width == 0 || height == 0 {
            return false;
        }
        let Some(needed_bytes) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return false;
        };
        if needed_bytes > MAX_SHM_BUFFER_BYTES || needed_bytes > i32::MAX as usize {
            return false;
        }
        let Ok(width_i32) = i32::try_from(width) else {
            return false;
        };
        let Ok(height_i32) = i32::try_from(height) else {
            return false;
        };
        let Ok(logical_w_i32) = i32::try_from(logical_w) else {
            return false;
        };
        let Ok(logical_h_i32) = i32::try_from(logical_h) else {
            return false;
        };
        let Some(stride) = width_i32.checked_mul(4) else {
            return false;
        };

        // Reclaim any retired buffers from prior sizes once the compositor releases them.
        self.retired_buffers
            .retain(|b| b.slot().has_active_buffers());
        if self.retired_buffers.is_empty() && self.retired_buffers.capacity() > 0 {
            self.retired_buffers.shrink_to_fit();
        }

        if self.buf_dimensions != (width, height) {
            for slot in &mut self.buffers {
                if let Some(buf) = slot.take() {
                    if buf.slot().has_active_buffers() {
                        self.retired_buffers.push(buf);
                    }
                }
            }
            self.active_buffer_idx = 0;
            self.prev_frame_dirty = DirtyState::default();
            self.prev_frame_topbar = false;
            self.buf_dimensions = (width, height);
            self.force_full_redraw = true;
            if !self.retired_buffers.is_empty() {
                self.arm_retired_cleanup_timer();
            }
        }

        // Only replace and shrink the `SlotPool` when zero unreleased buffers pin the old memfd.
        let any_active = !self.retired_buffers.is_empty()
            || self
                .buffers
                .iter()
                .flatten()
                .any(|b| b.slot().has_active_buffers());
        if !any_active {
            if let Some(pool) = self.pool.as_ref() {
                if should_shrink_pool(pool.len(), needed_bytes) {
                    self.buffers = [None, None];
                    self.active_buffer_idx = 0;
                    self.prev_frame_dirty = DirtyState::default();
                    self.prev_frame_topbar = false;
                    self.force_full_redraw = true;
                    if let Ok(new_pool) = SlotPool::new(needed_bytes, &self.shm) {
                        self.pool = Some(new_pool);
                    }
                }
            }
        }

        if self.search.as_ref().is_some_and(|st| st.dirty && !st.query.is_empty()) {
            self.recompute_search(false);
        }

        let mut cur_frame_dirty = dirty_state_union(self.pending_dirty, self.term.take_dirty_state());
        let cur_cursor = if self.term.cursor_visible {
            let vy = self.term.cursor_y.saturating_add(self.term.display_offset);
            (vy < self.term.rows).then_some((self.term.cursor_x, vy))
        } else {
            None
        };

        if self.force_full_redraw {
            cur_frame_dirty.all = true;
        }
        if self.prev_focused != self.focused && self.term.cursor_shape == CursorShape::Block {
            if let Some((_cx, visual_cursor_y)) = cur_cursor {
                cur_frame_dirty.mark_row(visual_cursor_y);
            }
        }
        if self.prev_cursor != cur_cursor {
            if let Some((_ox, oy)) = self.prev_cursor {
                cur_frame_dirty.mark_row(oy);
            }
            if let Some((_nx, ny)) = cur_cursor {
                cur_frame_dirty.mark_row(ny);
            }
        }
        let cur_frame_topbar = self.dirty_topbar
            || self.force_full_redraw
            || self.prev_display_offset != self.term.display_offset;

        let has_any_buffer = self.buffers[0].is_some() || self.buffers[1].is_some();
        if !self.force_full_redraw
            && !cur_frame_topbar
            && !dirty_state_has_rows(cur_frame_dirty)
            && has_any_buffer
        {
            self.pending_dirty = DirtyState::default();
            self.dirty_topbar = false;
            self.prev_cursor = cur_cursor;
            self.prev_focused = self.focused;
            self.prev_display_offset = self.term.display_offset;
            self.dirty = false;
            return false;
        }

        if self.pool.is_none() {
            match SlotPool::new(needed_bytes, &self.shm) {
                Ok(new_pool) => self.pool = Some(new_pool),
                Err(err) => {
                    if !self.shm_exhausted_logged {
                        crate::log_warn!("wl_shm SlotPool allocation failed ({needed_bytes} bytes): {err}");
                        self.shm_exhausted_logged = true;
                    }
                    self.pending_dirty = cur_frame_dirty;
                    self.dirty_topbar = cur_frame_topbar;
                    self.force_full_redraw = true;
                    return false;
                }
            }
        }

        let active_idx = self.active_buffer_idx & 1;
        let other_idx = 1 - active_idx;
        let active_ready = self.buffers[active_idx]
            .as_ref()
            .is_some_and(|b| !b.slot().has_active_buffers());
        let other_ready = self.buffers[other_idx]
            .as_ref()
            .is_some_and(|b| !b.slot().has_active_buffers());

        let (mut target_idx, mut render_dirty, mut render_dirty_topbar, newly_allocated) =
            if active_ready {
                (active_idx, cur_frame_dirty, cur_frame_topbar, false)
            } else if self.buffers[active_idx].is_none() {
                (active_idx, cur_frame_dirty, cur_frame_topbar, true)
            } else if other_ready {
                (
                    other_idx,
                    dirty_state_union(cur_frame_dirty, self.prev_frame_dirty),
                    cur_frame_topbar || self.prev_frame_topbar,
                    false,
                )
            } else if self.buffers[other_idx].is_none() {
                (other_idx, cur_frame_dirty, cur_frame_topbar, true)
            } else {
                // Both slots are still held by the compositor: never allocate a 3rd buffer.
                self.pending_dirty = cur_frame_dirty;
                self.dirty_topbar = cur_frame_topbar;
                self.dirty = true;
                return false;
            };

        if newly_allocated {
            let pool_len = self.pool.as_ref().map_or(0, SlotPool::len);
            let live_buffers = self.buffers.iter().flatten().count() + self.retired_buffers.len();
            let in_flight_buffers = self
                .buffers
                .iter()
                .flatten()
                .chain(self.retired_buffers.iter())
                .filter(|b| b.slot().has_active_buffers())
                .count();
            let live_slot_bytes: usize = self
                .buffers
                .iter()
                .flatten()
                .chain(self.retired_buffers.iter())
                .map(|b| b.slot().len())
                .sum();

            match plan_slot_allocation(
                pool_len,
                live_buffers,
                in_flight_buffers,
                live_slot_bytes,
                needed_bytes,
            ) {
                SlotAllocPlan::Direct => {}
                SlotAllocPlan::ResizeThenAlloc(target_len) => {
                    let Some(pool) = self.pool.as_mut() else {
                        self.pending_dirty = cur_frame_dirty;
                        self.dirty_topbar = cur_frame_topbar;
                        self.dirty = true;
                        return false;
                    };
                    if let Err(err) = pool.resize(target_len) {
                        if !self.shm_exhausted_logged {
                            crate::log_warn!("wl_shm SlotPool resize to {target_len} bytes failed: {err}");
                            self.shm_exhausted_logged = true;
                        }
                        self.pending_dirty = cur_frame_dirty;
                        self.dirty_topbar = cur_frame_topbar;
                        self.dirty = true;
                        return false;
                    }
                }
                SlotAllocPlan::ReplacePool => {
                    let new_pool = match SlotPool::new(needed_bytes, &self.shm) {
                        Ok(p) => p,
                        Err(err) => {
                            if !self.shm_exhausted_logged {
                                crate::log_warn!(
                                    "wl_shm SlotPool replacement failed ({needed_bytes} bytes): {err}"
                                );
                                self.shm_exhausted_logged = true;
                            }
                            self.pending_dirty = cur_frame_dirty;
                            self.dirty_topbar = cur_frame_topbar;
                            self.dirty = true;
                            return false;
                        }
                    };
                    for slot in &mut self.buffers {
                        if let Some(buf) = slot.take() {
                            if buf.slot().has_active_buffers() {
                                self.retired_buffers.push(buf);
                            }
                        }
                    }
                    self.active_buffer_idx = 0;
                    self.prev_frame_dirty = DirtyState::default();
                    self.prev_frame_topbar = false;
                    target_idx = 0;
                    self.pool = Some(new_pool);
                    if !self.retired_buffers.is_empty() {
                        self.arm_retired_cleanup_timer();
                    }
                }
                SlotAllocPlan::Reject => {
                    if !self.shm_exhausted_logged {
                        crate::log_warn!(
                            "wl_shm pool cap/in-flight limit reached (needed={needed_bytes} bytes, in_flight={in_flight_buffers}, live_bytes={live_slot_bytes})"
                        );
                        self.shm_exhausted_logged = true;
                    }
                    self.pending_dirty = cur_frame_dirty;
                    self.dirty_topbar = cur_frame_topbar;
                    self.dirty = true;
                    return false;
                }
            }

            let Some(pool) = self.pool.as_mut() else {
                self.pending_dirty = cur_frame_dirty;
                self.dirty_topbar = cur_frame_topbar;
                self.dirty = true;
                return false;
            };
            let new_buf = match pool.create_buffer(
                width_i32,
                height_i32,
                stride,
                wl_shm::Format::Argb8888,
            ) {
                Ok((buf, _)) => buf,
                Err(err) => {
                    if !self.shm_exhausted_logged {
                        crate::log_warn!("wl_shm create_buffer ({width}x{height}) failed: {err}");
                        self.shm_exhausted_logged = true;
                    }
                    self.pending_dirty = cur_frame_dirty;
                    self.dirty_topbar = cur_frame_topbar;
                    self.force_full_redraw = true;
                    self.dirty = true;
                    return false;
                }
            };
            self.buffers[target_idx] = Some(new_buf);
            render_dirty.all = true;
            render_dirty_topbar = true;
        }

        let Some(pool) = self.pool.as_mut() else {
            self.pending_dirty = cur_frame_dirty;
            self.dirty_topbar = cur_frame_topbar;
            self.dirty = true;
            return false;
        };

        let Some(buffer) = self.buffers[target_idx].as_ref() else {
            self.pending_dirty = cur_frame_dirty;
            self.dirty_topbar = cur_frame_topbar;
            self.dirty = true;
            return false;
        };

        let Some(raw_slice) = pool.canvas(buffer) else {
            self.pending_dirty = cur_frame_dirty;
            self.dirty_topbar = cur_frame_topbar;
            self.dirty = true;
            return false;
        };

        let mut canvas = Canvas::new(raw_slice, width as usize, height as usize);
        let active_cmd = self.topbar.active_command();
        let search_banner = if let Some(ref st) = self.url_hints {
            let count = st.matching_count();
            if st.typed.is_empty() {
                Some(format!("URL hints ({count})  [a-z: open, Shift: copy, Esc: cancel]"))
            } else {
                Some(format!("URL hints ({count})  /{}", st.typed))
            }
        } else {
            self.search.as_ref().map(|st| {
                if st.matches.is_empty() {
                    format!("/ {}  [0/0]", st.query)
                } else {
                    format!("/ {}  [{}/{}]", st.query, st.active_idx + 1, st.matches.len())
                }
            })
        };
        let topbar_label = search_banner
            .as_deref()
            .or(self.pinned_title.as_deref())
            .or(self.osc_title.as_deref())
            .or(active_cmd)
            .unwrap_or(APP_NAME);
        let topbar_cwd = self.topbar.cwd();
        let (search_matches, search_active) = match self.search.as_ref() {
            Some(st) if !st.matches.is_empty() => (st.matches.as_slice(), Some(st.active_idx)),
            _ => (&[][..], None),
        };
        let url_hint_overlays: Vec<UrlHintOverlay<'_>> = match self.url_hints.as_ref() {
            Some(st) => {
                let top_abs = self.term.screen_to_abs_row(0);
                st.hints
                    .iter()
                    .filter(|h| h.label.starts_with(&st.typed))
                    .filter_map(|h| {
                        let (screen_row, col) =
                            hint_overlay_anchor(&h.detected, top_abs, self.term.rows)?;
                        Some(UrlHintOverlay {
                            label: h.label.as_str(),
                            screen_row,
                            col,
                        })
                    })
                    .collect()
            }
            None => Vec::new(),
        };

        render_frame_into(
            &mut canvas,
            &mut self.font,
            FrameParams {
                term: &self.term,
                topbar_label,
                topbar_cwd,
                has_active_command: search_banner.is_some() || active_cmd.is_some(),
                show_topbar: self.show_topbar,
                theme_accent: self.theme_accent,
                theme_muted: self.theme_muted,
                theme_border: self.theme_border,
                bell_active: self.bell_active,
                close_button: self.pointer_state.close_button_state(),
                focused: self.focused,
                scale_120,
                padding_logical: self.padding_logical,
                dirty: render_dirty,
                dirty_topbar: render_dirty_topbar,
                hovered_url: self.hovered_url.as_ref().map(|h| (h.start, h.end)),
                search_banner: search_banner.as_deref(),
                search_matches,
                search_active,
                url_hints: &url_hint_overlays,
                preedit: self.text_input.active_preedit(),
            },
            &mut self.damage_buf,
        );

        if self.damage_buf.is_empty() && !self.force_full_redraw && !newly_allocated {
            self.pending_dirty = DirtyState::default();
            self.force_full_redraw = false;
            self.dirty_topbar = false;
            self.prev_cursor = cur_cursor;
            self.prev_focused = self.focused;
            self.prev_display_offset = self.term.display_offset;
            self.dirty = false;
            return false;
        }

        let surface = self.window.wl_surface();

        if self.opaque_region_size != Some((logical_w, logical_h)) {
            if let Ok(region) = Region::new(&self.compositor) {
                region.add(0, 0, logical_w_i32, logical_h_i32);
                surface.set_opaque_region(Some(region.wl_region()));
                self.opaque_region_size = Some((logical_w, logical_h));
            }
        }

        if let Some(viewport) = self.fractional_scale.viewport() {
            if self.last_viewport_size != Some((logical_w_i32, logical_h_i32)) {
                viewport.set_destination(logical_w_i32, logical_h_i32);
                self.last_viewport_size = Some((logical_w_i32, logical_h_i32));
            }
        } else {
            let int_scale = (scale_120 / 120).clamp(1, MAX_SCALE_FACTOR as u32) as i32;
            if self.last_buffer_scale != Some(int_scale) {
                surface.set_buffer_scale(int_scale);
                self.last_buffer_scale = Some(int_scale);
            }
        }

        for rect in &self.damage_buf {
            if rect.width > 0 && rect.height > 0 {
                surface.damage_buffer(rect.x, rect.y, rect.width, rect.height);
            }
        }

        if buffer.attach_to(surface).is_ok() {
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
            self.frame_pending = true;
            self.window.commit();
            record_committed_frame_dirty(
                &mut self.active_buffer_idx,
                &mut self.prev_frame_dirty,
                &mut self.prev_frame_topbar,
                target_idx,
                cur_frame_dirty,
                cur_frame_topbar,
            );
            self.pending_dirty = DirtyState::default();
            self.force_full_redraw = false;
            self.dirty_topbar = false;
            self.prev_cursor = cur_cursor;
            self.prev_focused = self.focused;
            self.prev_display_offset = self.term.display_offset;
            self.dirty = false;
            self.shm_exhausted_logged = false;
            let ime_rect = self.ime_cursor_rectangle();
            self.text_input
                .update_cursor_rectangle(&self.conn, &self.wayland_flush_needed, ime_rect);
            return true;
        }

        self.pending_dirty = cur_frame_dirty;
        self.dirty_topbar = cur_frame_topbar;
        self.dirty = true;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn scales_logical_dimensions_half_away_from_zero() {
        assert_eq!(scale_logical_to_phys(820, 120), 820);
        assert_eq!(scale_logical_to_phys(100, 150), 125);
        assert_eq!(scale_logical_to_phys(100, 180), 150);
        assert_eq!(scale_logical_to_phys(101, 180), 152); // 151.5 -> 152
        assert_eq!(scale_logical_to_phys(820, 240), 1640);
        // Clamps out-of-range scales safely.
        assert_eq!(scale_logical_to_phys(100, 0), 100);
        assert_eq!(scale_logical_to_phys(100, 5000), 800);
    }

    #[test]
    fn physical_dimensions_respects_axis_and_shm_byte_caps() {
        let (w, h) = physical_dimensions(8192, 8192, 960);
        assert!(w > 0 && h > 0);
        assert!(w <= MAX_PHYS_DIM);
        assert!(h <= MAX_PHYS_DIM);
        let bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .expect("buffer bytes must not overflow");
        assert!(bytes <= MAX_SHM_BUFFER_BYTES);
        assert!(bytes <= i32::MAX as usize);

        // Normal HiDPI sizes pass through unchanged.
        assert_eq!(physical_dimensions(1920, 1080, 240), (3840, 2160));
        // Exact 128 MiB boundary (8192x4096 @ 1x) is preserved.
        assert_eq!(physical_dimensions(8192, 4096, 120), (8192, 4096));
    }

    #[test]
    fn physical_dimensions_for_surface_aligns_non_viewporter_hidpi_to_buffer_scale() {
        let (w, h) = physical_dimensions_for_surface(8192, 8192, 360, false);
        assert!(w > 0 && h > 0);
        assert_eq!(w % 3, 0, "width {w} must be divisible by buffer scale 3");
        assert_eq!(h % 3, 0, "height {h} must be divisible by buffer scale 3");
        assert!(w <= MAX_PHYS_DIM);
        assert!(h <= MAX_PHYS_DIM);
        let bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .expect("buffer bytes must not overflow");
        assert!(bytes <= MAX_SHM_BUFFER_BYTES);

        // Also check higher integer scale (6x) without viewport.
        let (w6, h6) = physical_dimensions_for_surface(8192, 8192, 720, false);
        assert!(w6 > 0 && h6 > 0);
        assert_eq!(w6 % 6, 0);
        assert_eq!(h6 % 6, 0);
        assert!(w6 <= MAX_PHYS_DIM && h6 <= MAX_PHYS_DIM);
        assert!((w6 as usize) * (h6 as usize) * 4 <= MAX_SHM_BUFFER_BYTES);

        // With wp_viewporter present, fractional/downscaled dimensions need no integer-scale rounding.
        assert_eq!(
            physical_dimensions_for_surface(8192, 8192, 360, true),
            physical_dimensions(8192, 8192, 360)
        );
    }

    #[test]
    fn fit_paste_payload_preserves_bracketed_paste_terminator_and_utf8_boundaries() {
        let bracketed = format_paste_payload("ab😀cd", true);
        // Fits comfortably: returned untouched.
        assert_eq!(
            fit_paste_payload_to_budget(bracketed.clone(), true, 64),
            Some(bracketed.clone())
        );

        // Remaining space <= 12 bytes cannot fit brackets + content: dropped cleanly.
        assert_eq!(fit_paste_payload_to_budget(bracketed.clone(), true, 0), None);
        assert_eq!(fit_paste_payload_to_budget(bracketed.clone(), true, 12), None);

        // Remaining space = 12 + 4 = 16 bytes: "ab" (2 bytes) fits, "😀" (4 bytes) would overflow,
        // so it truncates on the UTF-8 boundary and preserves `\x1b[200~...\x1b[201~`.
        let fitted = fit_paste_payload_to_budget(bracketed.clone(), true, 16)
            .expect("truncated bracketed paste should succeed");
        assert!(fitted.len() <= 16);
        assert_eq!(fitted, b"\x1b[200~ab\x1b[201~");

        // Remaining space = 12 + 6 = 18 bytes: "ab😀" (6 bytes) fits completely.
        let fitted_emoji = fit_paste_payload_to_budget(bracketed, true, 18)
            .expect("emoji should fit cleanly at 18 bytes");
        assert_eq!(fitted_emoji, "\x1b[200~ab😀\x1b[201~".as_bytes());

        // First character larger than inner budget (1 byte inner for 4-byte emoji): drop cleanly.
        let emoji_only = format_paste_payload("😀", true);
        assert_eq!(fit_paste_payload_to_budget(emoji_only, true, 13), None);

        // Plain (non-bracketed) paste also respects UTF-8 boundaries and drops on 0 budget.
        let plain = format_paste_payload("a€b", false);
        assert_eq!(fit_paste_payload_to_budget(plain.clone(), false, 0), None);
        assert_eq!(
            fit_paste_payload_to_budget(plain.clone(), false, 2),
            Some(b"a".to_vec())
        );
        assert_eq!(
            fit_paste_payload_to_budget(plain, false, 4),
            Some("a€".as_bytes().to_vec())
        );
    }

    #[test]
    fn pty_event_source_arms_and_disarms_write_interest_cleanly() {
        let mut event_loop: calloop::EventLoop<'_, usize> =
            calloop::EventLoop::try_new().expect("create event loop");
        let handle = event_loop.handle();
        let (a, _b) = UnixStream::pair().expect("unix socket pair");
        let fd: OwnedFd = a.into();

        let interest = Rc::new(Cell::new(Interest::READ));
        let interest_cb = Rc::clone(&interest);
        let token = handle
            .insert_source(PtyEventSource::new(fd, Rc::clone(&interest)), move |readiness, _fd, count| {
                if readiness.writable {
                    *count += 1;
                    // Disarm write interest from inside the callback itself.
                    interest_cb.set(Interest::READ);
                }
                Ok(PostAction::Continue)
            })
            .expect("insert pty event source");

        let mut write_events = 0usize;
        // Initially Interest::READ: socket is writable but must NOT wake the loop.
        event_loop
            .dispatch(Some(Duration::from_millis(10)), &mut write_events)
            .expect("dispatch read-only");
        assert_eq!(write_events, 0);

        // Arm Interest::BOTH from outside the callback: must fire once and self-disarm.
        interest.set(Interest::BOTH);
        handle.update(&token).expect("arm write interest");
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut write_events)
            .expect("dispatch writable");
        assert_eq!(write_events, 1);

        // Next dispatch must NOT fire writable again (zero idle wakeups).
        event_loop
            .dispatch(Some(Duration::from_millis(10)), &mut write_events)
            .expect("dispatch after disarm");
        assert_eq!(write_events, 1);
    }

    #[test]
    fn dup_fd_write_flush_source_coexists_with_read_source_and_self_removes() {
        let mut event_loop: calloop::EventLoop<'_, usize> =
            calloop::EventLoop::try_new().expect("create event loop");
        let handle = event_loop.handle();
        let (sock, _peer) = UnixStream::pair().expect("unix socket pair");
        let dup_fd = sock
            .as_fd()
            .try_clone_to_owned()
            .expect("dup socket fd");

        let _read_tok = handle
            .insert_source(
                Generic::new(sock, Interest::READ, Mode::Level),
                |_, _, _| Ok(PostAction::Continue),
            )
            .expect("insert read source");

        // Registering the dup'd FD with Interest::WRITE must not fail with epoll EEXIST.
        handle
            .insert_source(
                Generic::new(dup_fd, Interest::WRITE, Mode::Level),
                |readiness, _, count| {
                    if readiness.writable {
                        *count += 1;
                    }
                    Ok(PostAction::Remove)
                },
            )
            .expect("insert dup write flush source");

        let mut flushes = 0usize;
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut flushes)
            .expect("dispatch write flush");
        assert_eq!(flushes, 1);

        // Auto-removed after flushing -> 0 further wakeups.
        event_loop
            .dispatch(Some(Duration::from_millis(10)), &mut flushes)
            .expect("dispatch idle");
        assert_eq!(flushes, 1);
    }

    #[test]
    fn pool_shrink_hysteresis_uses_2_5x_threshold() {
        let frame = 1_000_000usize;
        assert!(!should_shrink_pool(frame, frame));
        assert!(!should_shrink_pool(frame * 2, frame));
        assert!(!should_shrink_pool(2_500_000, frame)); // exact 2.5x boundary: keep
        assert!(should_shrink_pool(2_500_001, frame)); // strictly > 2.5x: shrink
        assert!(should_shrink_pool(frame * 3, frame));
        assert!(!should_shrink_pool(usize::MAX, usize::MAX));
    }

    #[test]
    fn foreground_poll_backs_off_active_command_to_zero_idle_wakeups() {
        let mut ticks = 3u8;
        // Pending debounce polls at 20 ms without consuming settle ticks.
        assert!(matches!(
            next_foreground_poll_action(true, false, &mut ticks),
            TimeoutAction::ToDuration(d) if d == DEBOUNCE_POLL_INTERVAL
        ));
        assert_eq!(ticks, 3);

        // Active foreground TUI (`nvim`/`tmux`/`ssh`) backs off 150ms -> 500ms -> 500ms -> Drop.
        assert!(matches!(
            next_foreground_poll_action(false, true, &mut ticks),
            TimeoutAction::ToDuration(d) if d == ACTIVE_CMD_POLL_INTERVAL
        ));
        assert!(matches!(
            next_foreground_poll_action(false, true, &mut ticks),
            TimeoutAction::ToDuration(d) if d == ACTIVE_CMD_BACKOFF_INTERVAL
        ));
        assert!(matches!(
            next_foreground_poll_action(false, true, &mut ticks),
            TimeoutAction::ToDuration(d) if d == ACTIVE_CMD_BACKOFF_INTERVAL
        ));
        assert!(matches!(
            next_foreground_poll_action(false, true, &mut ticks),
            TimeoutAction::Drop
        ));
        assert_eq!(ticks, 0);

        // Idle shell settles in 3 x 100ms ticks then drops.
        let mut idle_ticks = 3u8;
        for _ in 0..3 {
            assert!(matches!(
                next_foreground_poll_action(false, false, &mut idle_ticks),
                TimeoutAction::ToDuration(d) if d == IDLE_SETTLE_POLL_INTERVAL
            ));
        }
        assert!(matches!(
            next_foreground_poll_action(false, false, &mut idle_ticks),
            TimeoutAction::Drop
        ));
    }

    #[test]
    fn url_reap_timer_refreshes_on_overlap_and_drops_to_zero_idle_wakeups() {
        let mut attempts_left = MAX_URL_REAP_ATTEMPTS;

        // Advance 7 ticks (near exhaustion: 1 attempt left).
        for expected_remaining in (1..MAX_URL_REAP_ATTEMPTS).rev() {
            assert!(matches!(
                next_url_reap_action(true, &mut attempts_left),
                TimeoutAction::ToDuration(d) if d == URL_REAP_INTERVAL
            ));
            assert_eq!(attempts_left, expected_remaining);
        }

        // Overlapping second URL launch refreshes the full reap window before tick 8 drops it.
        attempts_left = MAX_URL_REAP_ATTEMPTS;
        for expected_remaining in (1..MAX_URL_REAP_ATTEMPTS).rev() {
            assert!(matches!(
                next_url_reap_action(true, &mut attempts_left),
                TimeoutAction::ToDuration(d) if d == URL_REAP_INTERVAL
            ));
            assert_eq!(attempts_left, expected_remaining);
        }

        // Final tick drops cleanly to 0 idle wakeups/sec.
        assert!(matches!(
            next_url_reap_action(true, &mut attempts_left),
            TimeoutAction::Drop
        ));
        assert_eq!(attempts_left, 0);

        // Once all children exit, timer drops immediately and zeroes remaining attempts.
        let mut early_exit = MAX_URL_REAP_ATTEMPTS;
        assert!(matches!(
            next_url_reap_action(false, &mut early_exit),
            TimeoutAction::Drop
        ));
        assert_eq!(early_exit, 0);
    }

    #[test]
    fn sync_output_transition_rearms_timer_on_back_to_back_epoch_change() {
        let mut last_epoch = 0u64;
        let mut timed_out = false;

        // Normal non-sync read does nothing.
        assert_eq!(
            evaluate_sync_transition(false, false, 0, &mut last_epoch, &mut timed_out, false),
            SyncTimerAction::None
        );

        // Opening Frame 1 (?2026h -> epoch 1) arms timer.
        assert_eq!(
            evaluate_sync_transition(false, true, 1, &mut last_epoch, &mut timed_out, false),
            SyncTimerAction::Arm
        );
        assert_eq!(last_epoch, 1);
        assert!(!timed_out);

        // Another PTY chunk inside the same Frame 1 does NOT re-arm the timer.
        assert_eq!(
            evaluate_sync_transition(true, true, 1, &mut last_epoch, &mut timed_out, true),
            SyncTimerAction::None
        );

        // Simulate Frame 1 timing out, then Frame 1 closing (?2026l) and Frame 2 opening (?2026h,
        // epoch 2) inside the same 256 KiB PTY read batch: must clear timed_out and arm a fresh timer.
        timed_out = true;
        assert_eq!(
            evaluate_sync_transition(true, true, 2, &mut last_epoch, &mut timed_out, false),
            SyncTimerAction::Arm
        );
        assert_eq!(last_epoch, 2);
        assert!(!timed_out);

        // Closing Frame 2 (?2026l) disarms timer and schedules redraw.
        assert_eq!(
            evaluate_sync_transition(true, false, 2, &mut last_epoch, &mut timed_out, true),
            SyncTimerAction::DisarmAndRedraw
        );
        assert_eq!(last_epoch, 2);
        assert!(!timed_out);

        // Complete ?2026h ... ?2026l inside a single read batch updates epoch and triggers redraw.
        assert_eq!(
            evaluate_sync_transition(false, false, 3, &mut last_epoch, &mut timed_out, false),
            SyncTimerAction::DisarmAndRedraw
        );
        assert_eq!(last_epoch, 3);
    }

    #[test]
    fn dirty_state_union_and_ring_buffer_age_tracking() {
        let mut a = DirtyState::empty();
        a.mark_row(2);
        a.mark_row(65);
        let mut b = DirtyState::empty();
        b.mark_row(130);
        b.mark_row(200);

        let u = dirty_state_union(a, b);
        assert!(!u.all);
        assert!(dirty_state_has_rows(u));
        for row in [2, 65, 130, 200] {
            assert!(u.is_row_dirty(row));
        }
        assert!(!u.is_row_dirty(0));
        assert!(!u.is_row_dirty(3));

        let with_all = dirty_state_union(a, DirtyState::all());
        assert!(with_all.all);

        // Simulate age-1 reuse followed by age-N swap to the other slot.
        let mut active_idx = 0usize;
        let mut prev_dirty = DirtyState::empty();
        let mut prev_topbar = false;

        // Frame 1 on slot 1 (swap): slot 0 misses row 3.
        let mut f1 = DirtyState::empty();
        f1.mark_row(3);
        record_committed_frame_dirty(&mut active_idx, &mut prev_dirty, &mut prev_topbar, 1, f1, false);
        assert_eq!(active_idx, 1);
        assert!(prev_dirty.is_row_dirty(3));
        assert!(!prev_topbar);

        // Frame 2 reuses slot 1 (age-1): slot 0 now misses BOTH row 3 and row 5 (plus topbar).
        let mut f2 = DirtyState::empty();
        f2.mark_row(5);
        record_committed_frame_dirty(&mut active_idx, &mut prev_dirty, &mut prev_topbar, 1, f2, true);
        assert_eq!(active_idx, 1);
        assert!(prev_dirty.is_row_dirty(3));
        assert!(prev_dirty.is_row_dirty(5));
        assert!(prev_topbar);

        // Frame 3 switches back to slot 0: render union covers rows 3, 5, and 9 + topbar,
        // and slot 1 now only missed row 9 (not topbar).
        let mut f3 = DirtyState::empty();
        f3.mark_row(9);
        let render_dirty = dirty_state_union(f3, prev_dirty);
        assert!(render_dirty.is_row_dirty(3));
        assert!(render_dirty.is_row_dirty(5));
        assert!(render_dirty.is_row_dirty(9));
        record_committed_frame_dirty(&mut active_idx, &mut prev_dirty, &mut prev_topbar, 0, f3, false);
        assert_eq!(active_idx, 0);
        assert!(!prev_dirty.is_row_dirty(3));
        assert!(!prev_dirty.is_row_dirty(5));
        assert!(prev_dirty.is_row_dirty(9));
        assert!(!prev_topbar);
    }

    #[test]
    fn slot_allocation_plan_enforces_pool_and_in_flight_caps() {
        let fhd = 1920 * 1080 * 4;
        // Initial 1st and 2nd slots at 1080p allocate directly.
        assert_eq!(plan_slot_allocation(fhd, 0, 0, 0, fhd), SlotAllocPlan::Direct);
        assert_eq!(
            plan_slot_allocation(fhd, 1, 1, align_slot_bytes(fhd), fhd),
            SlotAllocPlan::Direct
        );

        // Maximum single buffer (128 MiB) allows 2 slots up to MAX_SHM_POOL_BYTES (256 MiB).
        assert_eq!(
            plan_slot_allocation(MAX_SHM_BUFFER_BYTES, 0, 0, 0, MAX_SHM_BUFFER_BYTES),
            SlotAllocPlan::Direct
        );
        assert_eq!(
            plan_slot_allocation(
                MAX_SHM_BUFFER_BYTES,
                1,
                1,
                MAX_SHM_BUFFER_BYTES,
                MAX_SHM_BUFFER_BYTES
            ),
            SlotAllocPlan::Direct
        );

        // 2 unreleased in-flight buffers ALWAYS block a 3rd allocation (prevents withhold-release DoS).
        assert_eq!(
            plan_slot_allocation(fhd * 2, 2, MAX_IN_FLIGHT_BUFFERS, fhd * 2, fhd),
            SlotAllocPlan::Reject
        );

        // When pool_len > MAX_SHM_POOL_BYTES / 2, explicit resize prevents SCTK's 2x doubling overshoot.
        let pool_160m = 160 * 1024 * 1024;
        let buf_80m = 80 * 1024 * 1024;
        assert_eq!(
            plan_slot_allocation(pool_160m, 1, 1, buf_80m, buf_80m),
            SlotAllocPlan::ResizeThenAlloc(pool_160m + buf_80m)
        );

        // Oversized/fragmented pools with 1 active buffer replace the pool cleanly instead of
        // deadlocking a compositor that holds the front buffer until the next commit.
        let pool_180m = 180 * 1024 * 1024;
        let buf_90m = 90 * 1024 * 1024;
        assert_eq!(
            plan_slot_allocation(pool_180m, 1, 1, buf_90m, buf_90m),
            SlotAllocPlan::ReplacePool
        );
        let buf_103m = 103 * 1024 * 1024;
        assert_eq!(
            plan_slot_allocation(MAX_SHM_POOL_BYTES, 1, 1, buf_103m, buf_103m),
            SlotAllocPlan::ReplacePool
        );

        // Live slot bytes + new buffer exceeding MAX_SHM_POOL_BYTES is still strictly rejected.
        let pool_200m = 200 * 1024 * 1024;
        assert_eq!(
            plan_slot_allocation(pool_200m, 1, 1, pool_200m, buf_80m),
            SlotAllocPlan::Reject
        );

        // Empty pool at MAX_SHM_POOL_BYTES reuses coalesced free space directly.
        assert_eq!(
            plan_slot_allocation(MAX_SHM_POOL_BYTES, 0, 0, 0, MAX_SHM_BUFFER_BYTES),
            SlotAllocPlan::Direct
        );

        // Zero or oversized buffer requests are rejected.
        assert_eq!(plan_slot_allocation(fhd, 0, 0, 0, 0), SlotAllocPlan::Reject);
        assert_eq!(
            plan_slot_allocation(fhd, 0, 0, 0, MAX_SHM_BUFFER_BYTES + 4),
            SlotAllocPlan::Reject
        );
    }

    #[test]
    fn url_hint_labels_are_strictly_prefix_free_for_small_and_large_sets() {
        assert!(assign_hint_labels(0).is_empty());

        let small = assign_hint_labels(26);
        assert_eq!(small.len(), 26);
        assert_eq!(small[0], "a");
        assert_eq!(small[25], "z");

        for count in [27usize, 30, 52, 80, 128] {
            let labels = assign_hint_labels(count);
            assert_eq!(labels.len(), count);
            for (i, a) in labels.iter().enumerate() {
                assert!(!a.is_empty() && a.len() <= 2);
                assert!(a.bytes().all(|b| b.is_ascii_lowercase()));
                for (j, b) in labels.iter().enumerate() {
                    if i != j {
                        assert!(
                            !b.starts_with(a.as_str()),
                            "count={count}: label {a:?} must not be a prefix of {b:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn url_hint_state_machine_opens_copies_filters_and_handles_two_char_hints() {
        use crate::clipboard::GridPoint;

        let make_url = |idx: usize| DetectedUrl {
            start: GridPoint { abs_row: idx, col: 0 },
            end: GridPoint { abs_row: idx, col: 20 },
            url: format!("https://example.com/{idx}"),
        };

        // 1-char mode (3 URLs -> a, b, c): lowercase opens, uppercase/shift copies.
        let mut st = UrlHintState::from_urls((0..3).map(make_url).collect()).expect("hints");
        assert_eq!(st.matching_count(), 3);
        assert_eq!(
            st.feed_ascii_letter('b', false),
            UrlHintAction::Open("https://example.com/1".to_string())
        );
        assert_eq!(
            st.feed_ascii_letter('C', true),
            UrlHintAction::Copy("https://example.com/2".to_string())
        );

        // 2-char mode (30 URLs -> a..y + za..ze): typing 'z' narrows to 5 hints, 'd' selects #28.
        let mut big = UrlHintState::from_urls((0..30).map(make_url).collect()).expect("big hints");
        assert_eq!(big.feed_ascii_letter('z', false), UrlHintAction::Continue);
        assert_eq!(big.typed, "z");
        assert_eq!(big.matching_count(), 5);
        // Invalid second char ('q' not in za..ze) leaves typed prefix untouched.
        assert_eq!(big.feed_ascii_letter('q', false), UrlHintAction::Continue);
        assert_eq!(big.typed, "z");
        // Valid second char with Shift copies the matching URL.
        assert_eq!(
            big.feed_ascii_letter('d', true),
            UrlHintAction::Copy("https://example.com/28".to_string())
        );

        // Top-edge wrapped URLs (start above viewport, end inside viewport) clamp badge to (0, 0).
        let wrapped_top = DetectedUrl {
            start: GridPoint { abs_row: 8, col: 45 },
            end: GridPoint { abs_row: 10, col: 12 },
            url: "https://example.com/wrapped".to_string(),
        };
        assert_eq!(hint_overlay_anchor(&wrapped_top, 10, 24), Some((0, 0)));
        assert_eq!(hint_overlay_anchor(&wrapped_top, 11, 24), None);
        assert_eq!(hint_overlay_anchor(&wrapped_top, 8, 24), Some((0, 45)));
        assert_eq!(hint_overlay_anchor(&wrapped_top, 0, 8), None);
    }

    #[test]
    fn retired_shm_cleanup_timer_drops_immediately_when_drained_or_exhausted() {
        let mut attempts = MAX_RETIRED_CLEANUP_ATTEMPTS;
        assert!(matches!(
            next_retired_cleanup_action(false, &mut attempts),
            TimeoutAction::Drop
        ));
        assert_eq!(attempts, 0);

        let mut bounded = MAX_RETIRED_CLEANUP_ATTEMPTS;
        for _ in 1..MAX_RETIRED_CLEANUP_ATTEMPTS {
            assert!(matches!(
                next_retired_cleanup_action(true, &mut bounded),
                TimeoutAction::ToDuration(d) if d == RETIRED_CLEANUP_INTERVAL
            ));
        }
        assert!(matches!(
            next_retired_cleanup_action(true, &mut bounded),
            TimeoutAction::Drop
        ));
        assert_eq!(bounded, 0);
    }

    #[test]
    fn topbar_auto_and_theme_reload_preserve_cli_overrides() {
        // topbar = auto transitions cleanly between SSD (hidden) and CSD (shown).
        assert!(!TopbarMode::Auto.is_shown(true));
        assert!(TopbarMode::Auto.is_shown(false));
        assert!(TopbarMode::On.is_shown(true));
        assert!(!TopbarMode::Off.is_shown(false));

        // Simulates SIGUSR1 theme reload + CliOverrides re-application.
        let dir = env::temp_dir().join(format!("wls_term_wayland_reload_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let theme_path = dir.join("theme.conf");
        let cfg_path = dir.join("config");
        std::fs::write(
            &theme_path,
            "bg = #101218\nfg = #e0e6f0\naccent = #7fc8ff\nmuted = #7a8396\nborder = #2a3140\n",
        )
        .expect("write theme");
        std::fs::write(
            &cfg_path,
            format!("theme = {}\ntopbar = on\nosc52 = true\n", theme_path.display()),
        )
        .expect("write cfg");

        let mut cfg = load_config_file(Some(&cfg_path)).expect("load config");
        let overrides = CliOverrides {
            topbar: Some(TopbarMode::Off),
            osc52: Some(false),
            background: Some(Rgb(0x01, 0x02, 0x03)),
            ..CliOverrides::default()
        };
        overrides.apply_to(&mut cfg);

        assert_eq!(cfg.background, Rgb(0x01, 0x02, 0x03));
        assert_eq!(cfg.foreground, Rgb(0xe0, 0xe6, 0xf0));
        assert_eq!(cfg.theme_accent, Some(Rgb(0x7f, 0xc8, 0xff)));
        assert_eq!(cfg.theme_muted, Some(Rgb(0x7a, 0x83, 0x96)));
        assert_eq!(cfg.theme_border, Some(Rgb(0x2a, 0x31, 0x40)));
        assert_eq!(cfg.topbar, TopbarMode::Off);
        assert!(!cfg.osc52);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wayland_flush_backoff_caps_at_250ms_and_never_drops_on_wouldblock() {
        let mut step = 0u8;
        assert!(matches!(
            next_wayland_flush_backoff(FlushStatus::WouldBlock, &mut step),
            TimeoutAction::ToDuration(d) if d == Duration::from_millis(16)
        ));
        assert!(matches!(
            next_wayland_flush_backoff(FlushStatus::WouldBlock, &mut step),
            TimeoutAction::ToDuration(d) if d == Duration::from_millis(64)
        ));
        assert!(matches!(
            next_wayland_flush_backoff(FlushStatus::WouldBlock, &mut step),
            TimeoutAction::ToDuration(d) if d == Duration::from_millis(250)
        ));
        // Repeated WouldBlock stays capped at 250 ms indefinitely (never silently drops).
        for _ in 0..10 {
            assert!(matches!(
                next_wayland_flush_backoff(FlushStatus::WouldBlock, &mut step),
                TimeoutAction::ToDuration(d) if d == Duration::from_millis(250)
            ));
        }
        assert!(matches!(
            next_wayland_flush_backoff(FlushStatus::Flushed, &mut step),
            TimeoutAction::Drop
        ));
        assert!(matches!(
            next_wayland_flush_backoff(FlushStatus::Failed, &mut step),
            TimeoutAction::Drop
        ));
    }

    #[test]
    fn write_pty_atomic_enqueue_never_slices_escape_or_utf8_sequences() {
        let mut queue = VecDeque::new();
        let cap = 16usize;

        assert!(enqueue_pty_atomic(&mut queue, cap, b"123456789012")); // 12/16 used, 4 left
        assert_eq!(queue.len(), 12);

        // SGR mouse escape sequence (11 bytes) does NOT fit in 4 remaining bytes -> dropped atomically.
        assert!(!enqueue_pty_atomic(&mut queue, cap, b"\x1b[<0;10;20M"));
        assert_eq!(queue.len(), 12, "queue must stay untouched when atomic sequence does not fit");

        // 4-byte UTF-8 emoji fits exactly in remaining 4 bytes -> enqueued completely.
        assert!(enqueue_pty_atomic(&mut queue, cap, "😀".as_bytes()));
        assert_eq!(queue.len(), 16);

        // Queue full -> subsequent sequence dropped atomically.
        assert!(!enqueue_pty_atomic(&mut queue, cap, b"\x1b[A"));
        assert_eq!(queue.len(), 16);
    }

    #[test]
    fn search_state_recomputes_when_dirty_after_resize_or_scrollback_shrink() {
        let mut term = Terminal::with_config(20, 4, crate::term::color::DEFAULT_FG, crate::term::color::DEFAULT_BG, 50);
        let mut parser = BoundedVteParser::new();
        for i in 0..20 {
            let line = format!("r{i:02} needle\r\n");
            parser.advance(&mut term, line.as_bytes());
        }

        let mut search = SearchState {
            query: "needle".to_string(),
            ..SearchState::default()
        };
        search.recompute_with_term(&mut term, true);
        assert_eq!(search.matches.len(), 20);
        assert!(!search.dirty);

        // Shrink scrollback (simulating reload_config) and mark search dirty.
        term.set_max_scrollback(2);
        search.dirty = true;

        // Stepping while dirty must recompute first rather than jumping to evicted/stale abs_rows.
        assert!(search.step_with_term(&mut term, false));
        assert!(!search.dirty);
        assert!(
            search.matches.len() <= term.scrollback_len() + term.rows,
            "matches must reflect shrunk scrollback"
        );
        for m in &search.matches {
            assert!(m.abs_row < term.scrollback_len() + term.rows);
        }

        // Resize terminal (simulating update_grid_geometry) and mark dirty.
        term.resize(12, 4);
        search.dirty = true;
        assert!(search.step_with_term(&mut term, true));
        assert!(!search.dirty);
        for m in &search.matches {
            assert!(m.end_col < term.cols);
        }

        // Resize narrower than query: stepping while dirty recomputes to empty without panicking.
        term.resize(4, 4);
        search.dirty = true;
        assert!(!search.step_with_term(&mut term, true));
        assert!(!search.dirty);
        assert!(search.matches.is_empty());
    }
}
