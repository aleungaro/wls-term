use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    shell::WaylandSurface,
    reexports::{
        client::{
            Connection, QueueHandle,
            globals::GlobalList,
            protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
        },
        protocols::wp::{
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::{self, WpFractionalScaleV1},
            },
            text_input::zv3::client::{
                zwp_text_input_manager_v3::ZwpTextInputManagerV3,
                zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
            },
            viewporter::client::{
                wp_viewport::WpViewport,
                wp_viewporter::WpViewporter,
            },
        },
    },
};

use crate::clipboard::MAX_PASTE_BYTES;
use crate::render::PreeditState;

use super::App;

/// Maximum UTF-8 byte length accepted for an IME preedit string.
const MAX_PREEDIT_BYTES: usize = 1024;

/// UserData marker for `wp_fractional_scale_manager_v1`.
pub(crate) struct FractionalScaleManagerData;
/// UserData marker for `wp_fractional_scale_v1`.
pub(crate) struct FractionalScaleData;
/// UserData marker for `wp_viewporter`.
pub(crate) struct ViewporterData;
/// UserData marker for `wp_viewport`.
pub(crate) struct ViewportData;
/// UserData marker for `zwp_text_input_manager_v3`.
pub(crate) struct TextInputManagerData;
/// UserData marker for `zwp_text_input_v3`.
pub(crate) struct TextInputData;

/// Optional fractional-scale + viewporter state attached to the toplevel `wl_surface`.
pub struct FractionalScaleState {
    _manager: Option<WpFractionalScaleManagerV1>,
    fractional_scale: Option<WpFractionalScaleV1>,
    _viewporter: Option<WpViewporter>,
    viewport: Option<WpViewport>,
}

impl FractionalScaleState {
    /// Binds optional `wp_viewporter` and `wp_fractional_scale_manager_v1` globals and attaches
    /// them to `surface`. Fractional scale is only enabled when `wp_viewporter` is also present,
    /// per the `fractional-scale-v1` protocol specification.
    pub fn bind_and_attach(
        globals: &GlobalList,
        qh: &QueueHandle<App>,
        surface: &WlSurface,
    ) -> Self {
        let viewporter: Option<WpViewporter> = globals.bind(qh, 1..=1, ViewporterData).ok();
        let viewport = viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(surface, qh, ViewportData));

        let manager: Option<WpFractionalScaleManagerV1> = if viewport.is_some() {
            globals.bind(qh, 1..=1, FractionalScaleManagerData).ok()
        } else {
            None
        };
        let fractional_scale = manager
            .as_ref()
            .map(|mgr| mgr.get_fractional_scale(surface, qh, FractionalScaleData));

        Self {
            _manager: manager,
            fractional_scale,
            _viewporter: viewporter,
            viewport,
        }
    }

    #[inline]
    pub fn has_fractional_scale(&self) -> bool {
        self.fractional_scale.is_some()
    }

    #[inline]
    pub fn viewport(&self) -> Option<&WpViewport> {
        self.viewport.as_ref()
    }
}

impl Drop for FractionalScaleState {
    fn drop(&mut self) {
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }
}

impl Dispatch2<WpFractionalScaleManagerV1, App> for FractionalScaleManagerData {
    fn event(
        &self,
        _: &mut App,
        _: &WpFractionalScaleManagerV1,
        _: <WpFractionalScaleManagerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpFractionalScaleV1, App> for FractionalScaleData {
    fn event(
        &self,
        state: &mut App,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.on_fractional_scale_changed(scale);
        }
    }
}

impl Dispatch2<WpViewporter, App> for ViewporterData {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewporter,
        _: <WpViewporter as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpViewport, App> for ViewportData {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewport,
        _: <WpViewport as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

/// Pure double-buffered IME state machine (`zwp_text_input_v3`) testable without a live display.
#[derive(Default)]
pub struct TextInputBuffer {
    pub pending_preedit: Option<PreeditState>,
    pub pending_commit: Option<String>,
    pub active_preedit: Option<PreeditState>,
}

/// Outcome of applying a `zwp_text_input_v3.done` event atomically.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TextInputDoneOutcome {
    pub preedit_changed: bool,
    pub commit_text: Option<String>,
}

impl TextInputBuffer {
    pub fn on_preedit_string(&mut self, text: Option<String>, cursor_begin: i32, cursor_end: i32) {
        let Some(raw) = text.filter(|s| !s.is_empty()) else {
            self.pending_preedit = None;
            return;
        };
        let mut clean = String::with_capacity(raw.len().min(MAX_PREEDIT_BYTES));
        for ch in raw.chars() {
            if !ch.is_control() && clean.len() + ch.len_utf8() <= MAX_PREEDIT_BYTES {
                clean.push(ch);
            }
        }
        if clean.is_empty() {
            self.pending_preedit = None;
            return;
        }
        let begin = usize::try_from(cursor_begin)
            .ok()
            .filter(|&b| b <= clean.len() && clean.is_char_boundary(b));
        let end = usize::try_from(cursor_end)
            .ok()
            .filter(|&e| e <= clean.len() && clean.is_char_boundary(e));
        self.pending_preedit = Some(PreeditState {
            text: clean,
            cursor_begin: begin,
            cursor_end: end,
        });
    }

    pub fn on_commit_string(&mut self, text: Option<String>) {
        let Some(raw) = text.filter(|s| !s.is_empty()) else {
            self.pending_commit = None;
            return;
        };
        let mut bounded = String::with_capacity(raw.len().min(MAX_PASTE_BYTES));
        for ch in raw.chars() {
            if bounded.len() + ch.len_utf8() > MAX_PASTE_BYTES {
                break;
            }
            bounded.push(ch);
        }
        self.pending_commit = (!bounded.is_empty()).then_some(bounded);
    }

    pub fn on_done(&mut self) -> TextInputDoneOutcome {
        let next_preedit = self.pending_preedit.take();
        let preedit_changed = self.active_preedit != next_preedit;
        self.active_preedit = next_preedit;
        let commit_text = self.pending_commit.take();
        TextInputDoneOutcome {
            preedit_changed,
            commit_text,
        }
    }

    pub fn reset(&mut self) -> bool {
        self.pending_preedit = None;
        self.pending_commit = None;
        self.active_preedit.take().is_some()
    }
}

/// Optional Wayland `zwp_text_input_v3` IME client attached to the active seat.
pub struct TextInputState {
    manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    seat: Option<WlSeat>,
    entered: bool,
    enabled: bool,
    last_cursor_rect: Option<(i32, i32, i32, i32)>,
    pub buffer: TextInputBuffer,
}

impl TextInputState {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        let manager: Option<ZwpTextInputManagerV3> =
            globals.bind(qh, 1..=1, TextInputManagerData).ok();
        Self {
            manager,
            text_input: None,
            seat: None,
            entered: false,
            enabled: false,
            last_cursor_rect: None,
            buffer: TextInputBuffer::default(),
        }
    }

    pub fn attach_seat(&mut self, qh: &QueueHandle<App>, seat: &WlSeat) {
        if self.text_input.is_some() {
            return;
        }
        if let Some(ref mgr) = self.manager {
            self.text_input = Some(mgr.get_text_input(seat, qh, TextInputData));
            self.seat = Some(seat.clone());
        }
    }

    pub fn detach_seat(&mut self, seat: &WlSeat) -> bool {
        if self.seat.as_ref() != Some(seat) {
            return false;
        }
        self.seat = None;
        if let Some(ti) = self.text_input.take() {
            ti.destroy();
        }
        self.entered = false;
        self.enabled = false;
        self.last_cursor_rect = None;
        self.buffer.reset()
    }

    #[inline]
    pub fn active_preedit(&self) -> Option<&PreeditState> {
        self.buffer.active_preedit.as_ref()
    }

    pub fn on_enter(&mut self, cursor_rect: (i32, i32, i32, i32)) {
        self.entered = true;
        self.last_cursor_rect = None;
        if let Some(ref ti) = self.text_input {
            ti.enable();
            ti.set_content_type(ContentHint::None, ContentPurpose::Terminal);
            ti.set_cursor_rectangle(cursor_rect.0, cursor_rect.1, cursor_rect.2, cursor_rect.3);
            ti.commit();
            self.enabled = true;
            self.last_cursor_rect = Some(cursor_rect);
        }
    }

    pub fn on_leave(&mut self) -> bool {
        self.entered = false;
        self.last_cursor_rect = None;
        if let Some(ref ti) = self.text_input {
            if self.enabled {
                ti.disable();
                ti.commit();
                self.enabled = false;
            }
        }
        self.buffer.reset()
    }

    pub fn update_cursor_rectangle(&mut self, rect: (i32, i32, i32, i32)) {
        if !self.entered || !self.enabled || self.last_cursor_rect == Some(rect) {
            return;
        }
        if let Some(ref ti) = self.text_input {
            ti.set_cursor_rectangle(rect.0, rect.1, rect.2, rect.3);
            ti.commit();
            self.last_cursor_rect = Some(rect);
        }
    }
}

impl Drop for TextInputState {
    fn drop(&mut self) {
        if let Some(ti) = self.text_input.take() {
            ti.destroy();
        }
    }
}

impl Dispatch2<ZwpTextInputManagerV3, App> for TextInputManagerData {
    fn event(
        &self,
        _: &mut App,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<ZwpTextInputV3, App> for TextInputData {
    fn event(
        &self,
        state: &mut App,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                if state.window.wl_surface() == &surface {
                    let rect = state.ime_cursor_rectangle();
                    state.text_input.on_enter(rect);
                }
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                if state.window.wl_surface() == &surface && state.text_input.on_leave() {
                    state.mark_cursor_row_dirty_for_ime();
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                state
                    .text_input
                    .buffer
                    .on_preedit_string(text, cursor_begin, cursor_end);
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.text_input.buffer.on_commit_string(text);
            }
            zwp_text_input_v3::Event::DeleteSurroundingText { .. } => {}
            zwp_text_input_v3::Event::Done { .. } => {
                let outcome = state.text_input.buffer.on_done();
                if outcome.preedit_changed {
                    state.mark_cursor_row_dirty_for_ime();
                }
                if let Some(committed) = outcome.commit_text {
                    state.on_ime_commit_text(&committed);
                }
                let rect = state.ime_cursor_rectangle();
                state.text_input.update_cursor_rectangle(rect);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_input_buffer_applies_preedit_and_commit_atomically_on_done() {
        let mut buf = TextInputBuffer::default();
        assert!(buf.active_preedit.is_none());

        // Pending preedit is double-buffered until done.
        buf.on_preedit_string(Some("nih\x07on".to_string()), 0, 5);
        assert!(buf.active_preedit.is_none());
        let out = buf.on_done();
        assert!(out.preedit_changed);
        assert!(out.commit_text.is_none());
        assert_eq!(
            buf.active_preedit.as_ref().map(|p| p.text.as_str()),
            Some("nihon")
        );

        // Commit clears preedit when no new preedit_string arrived before done.
        buf.on_commit_string(Some("日本".to_string()));
        let out2 = buf.on_done();
        assert!(out2.preedit_changed);
        assert_eq!(out2.commit_text.as_deref(), Some("日本"));
        assert!(buf.active_preedit.is_none());

        // Reset clears active preedit and reports change.
        buf.on_preedit_string(Some("abc".to_string()), 1, 2);
        let _ = buf.on_done();
        assert!(buf.reset());
        assert!(!buf.reset());
    }
}
