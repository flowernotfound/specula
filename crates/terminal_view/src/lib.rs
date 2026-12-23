//! The terminal screen (cell rendering, key input, mouse, selection, and label).

mod input;
mod layout;
mod terminal_label;
mod texts;

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ghostty_vt::{
    Autoscroll, CursorStyle, Key, KeyEncoder, KeyEvent, Mods, MouseAction, MouseButton,
    MouseEncoder, MouseEvent, PasteOutcome, Pointer, PointerSurface, RenderState, Rgb,
    SemanticPrompt, Terminal, TerminalEvent as VtEvent,
};
use gpui::{
    App, BorderStyle, Bounds, ClipboardItem, Context, DispatchPhase, Div, Entity, EventEmitter,
    FocusHandle, Hsla, InputHandler, InteractiveElement, IntoElement, KeyDownEvent, Keystroke,
    Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    PromptLevel, Render, ScrollEvent, SharedString, StrikethroughStyle, Styled, Task, TextAlign,
    UTF16Selection, UnderlineStyle, Window, canvas, div, fill, outline, point, px, rgb, size,
    underline_y_offset,
};

use session::Session;

use crate::input::{
    KeyInput, ScrollAccumulator, WheelAction, keystroke_to_event, mods_from, mouse_button_from,
    mouse_size, wheel_action,
};
use crate::layout::{
    ComposedChar, CompositionPlan, CursorShape, Plan, TextRun, TextStyle, UnderlineKind,
    UnderlineSpan, layout,
};
use crate::texts::texts;
pub use terminal_label::TerminalLabel;
use ui::mono_font::{Metrics, font};
use ui::shared_actions::{Copy, Paste, SelectAll};
use ui::theme::Theme;

const CURSOR_THICKNESS_PX: f32 = 2.0;
const DECORATION_THICKNESS_PX: f32 = 1.0;
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(40);
const JOB_REREAD_DELAY: Duration = Duration::from_millis(200);

static READ_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static PAINT_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static INPUT_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static RESIZE_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static PASTE_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static TITLE_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static PWD_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static SELECTION_ERROR_LOGGED: AtomicBool = AtomicBool::new(false);
static CLOCK_START: OnceLock<Instant> = OnceLock::new();

/// Sets `flag` so that a log of the same kind is emitted only the first time, and returns `true` if
/// this call was the one that set it.
fn first_time(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::Relaxed)
}

fn color(color: Rgb) -> Hsla {
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

struct Composition {
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    LabelChanged,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SelectionDrag {
    Select,
    Extend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoscrollStep {
    Continue,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DragPosition {
    pointer: Pointer,
    rectangle: bool,
}

pub struct TerminalView {
    session: Session,
    label: TerminalLabel,
    label_text: String,
    job_reread: Option<Task<()>>,
    state: RenderState,
    metrics: Metrics,
    focus_handle: FocusHandle,
    keys: KeyEncoder,
    mouse: MouseEncoder,
    scroll: ScrollAccumulator,
    grid: (u16, u16),
    bounds: Rc<Cell<Bounds<Pixels>>>,
    composition: Option<Composition>,
    just_committed: bool,
    cursor_cell: Option<(u16, u16)>,
    planned_cols: Vec<u16>,
    paste_prompt_open: bool,
    selection_drag: Option<SelectionDrag>,
    last_drag: Option<DragPosition>,
    autoscroll: Option<Task<()>>,
}

pub struct Engines {
    state: RenderState,
    keys: KeyEncoder,
    mouse: MouseEncoder,
}

impl Engines {
    pub fn new() -> Result<Engines, ghostty_vt::Error> {
        Ok(Engines {
            state: RenderState::new()?,
            keys: KeyEncoder::new()?,
            mouse: MouseEncoder::new()?,
        })
    }
}

impl TerminalView {
    /// `grid` is the column and row counts at the time `session` was started.
    pub fn new(
        engines: Engines,
        session: Session,
        metrics: Metrics,
        grid: (u16, u16),
        label: TerminalLabel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TerminalView {
        cx.observe_global::<Theme>(|view, cx| view.apply_theme(cx))
            .detach();
        TerminalView {
            session,
            label_text: label.label(None),
            label,
            job_reread: None,
            state: engines.state,
            metrics,
            focus_handle: cx.focus_handle(),
            keys: engines.keys,
            mouse: engines.mouse,
            scroll: ScrollAccumulator::default(),
            grid,
            bounds: Rc::new(Cell::new(Bounds::new(
                Point::default(),
                window.viewport_size(),
            ))),
            composition: None,
            just_committed: false,
            cursor_cell: None,
            planned_cols: Vec::new(),
            paste_prompt_open: false,
            selection_drag: None,
            last_drag: None,
            autoscroll: None,
        }
    }

    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let colors = Theme::of(cx).terminal.default_colors();
        let result = self
            .session
            .with_terminal_mut(|terminal| terminal.set_default_colors(&colors));
        if let Err(error) = result {
            log::warn!("failed to replace the terminal default colors: {error}");
        }
        cx.notify();
    }

    pub fn memory_usage(&self) -> Result<ghostty_vt::MemoryUsage, ghostty_vt::Error> {
        self.session
            .with_terminal(|terminal| terminal.memory_usage())
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn label(&self) -> &str {
        &self.label_text
    }

    pub fn tooltip(&self) -> String {
        self.label.tooltip(self.job().as_deref())
    }

    fn job(&self) -> Option<String> {
        self.session.foreground_job_name()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn grid(&self) -> (u16, u16) {
        self.grid
    }

    /// Returns them in the order (foreground, background).
    #[cfg(any(test, feature = "test-support"))]
    pub fn effective_colors(&self) -> (Rgb, Rgb) {
        self.session.with_terminal(|terminal| {
            let mut state = RenderState::new().unwrap();
            state.update(terminal).unwrap();
            let frame = state.frame().unwrap();
            (frame.default_fg, frame.default_bg)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_dragging_selection(&self) -> bool {
        self.selection_drag.is_some()
    }

    pub fn has_foreground_job(&self) -> bool {
        self.session.has_foreground_job()
    }

    pub fn sync_label(&mut self, cx: &mut Context<Self>) {
        let started = self.apply_terminal_events();
        let job = if self.label.needs_job() {
            self.job()
        } else {
            None
        };
        let text = self.label.label(job.as_deref());
        if text != self.label_text {
            self.label_text = text;
            cx.emit(TerminalEvent::LabelChanged);
        }
        if started {
            self.reread_job_later(cx);
        }
    }

    /// The directory the shell reported last, used only after the shell has marked a prompt
    /// (OSC 133). Before that it is the directory the terminal started in.
    pub fn current_dir(&mut self, cx: &mut Context<Self>) -> PathBuf {
        self.sync_label(cx);
        self.label.current_dir().to_path_buf()
    }

    /// Returns `true` when the command-start notification was received.
    fn apply_terminal_events(&mut self) -> bool {
        let label = &mut self.label;
        let mut started = false;
        self.session.with_terminal_mut(|terminal| {
            for event in terminal.take_events() {
                match event {
                    VtEvent::Prompt(prompt) => {
                        started |= prompt == SemanticPrompt::OutputStart;
                        label.prompt(prompt);
                    }
                    VtEvent::TitleChanged => match terminal.title() {
                        Ok(title) => label.title_changed(title),
                        Err(error) => {
                            if first_time(&TITLE_ERROR_LOGGED) {
                                log::warn!("failed to read the title: {error}");
                            }
                        }
                    },
                    VtEvent::PwdChanged => match terminal.pwd() {
                        Ok(pwd) => label.pwd_changed(pwd),
                        Err(error) => {
                            label.pwd_changed("");
                            if first_time(&PWD_ERROR_LOGGED) {
                                log::warn!("failed to read the current folder: {error}");
                            }
                        }
                    },
                }
            }
        });
        started
    }

    fn reread_job_later(&mut self, cx: &mut Context<Self>) {
        self.job_reread = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(JOB_REREAD_DELAY).await;
            let _ = this.update(cx, |view, cx| view.sync_label(cx));
        }));
    }

    pub fn emit_exited(&mut self, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Exited);
    }

    pub(crate) fn current_plan(&mut self) -> Result<Plan, ghostty_vt::Error> {
        let state = &mut self.state;
        self.session
            .with_terminal(|terminal| state.update(terminal))?;
        let composition = self.composition.as_ref().map(|c| c.text.as_str());
        let plan = layout(&state.frame()?, composition);
        self.cursor_cell = plan.cursor_cell;
        self.planned_cols = plan
            .composition
            .iter()
            .flat_map(|composition| composition.chars.iter().map(|c| c.cols))
            .collect();
        Ok(plan)
    }

    fn composition_bounds(&self, start_utf16: usize) -> Option<Bounds<Pixels>> {
        let (row, col) = self.cursor_cell?;
        let mut advance = 0;
        let mut utf16_len = 0;
        let chars = self.composition.iter().flat_map(|c| c.text.chars());
        for (ch, cols) in chars.zip(&self.planned_cols) {
            if utf16_len >= start_utf16 {
                break;
            }
            utf16_len += ch.len_utf16();
            advance += cols;
        }
        let origin = self.bounds.get().origin
            + point(
                px(f32::from(col + advance) * self.metrics.cell_width),
                px(f32::from(row) * self.metrics.cell_height),
            );
        Some(Bounds::new(
            origin,
            size(px(self.metrics.cell_width), px(self.metrics.cell_height)),
        ))
    }

    pub fn fit_grid_to_size(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        let grid = self.metrics.grid_size(width, height);
        if grid == self.grid {
            return;
        }
        self.grid = grid;
        let result = self.session.resize(
            grid.0,
            grid.1,
            self.metrics.cell_width as u32,
            self.metrics.cell_height as u32,
        );
        if let Err(error) = result
            && first_time(&RESIZE_ERROR_LOGGED)
        {
            log::warn!("failed to resize: {error}");
        }
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn write_input(&self, bytes: &[u8]) {
        self.write(bytes);
    }

    fn write(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Err(error) = self.session.write_input(bytes)
            && first_time(&INPUT_ERROR_LOGGED)
        {
            log::warn!("failed to send the input: {error}");
        }
    }

    fn log_input_error(error: ghostty_vt::Error) {
        if first_time(&INPUT_ERROR_LOGGED) {
            log::warn!("failed to convert the input: {error}");
        }
    }

    /// A key that is an `Encode` returns `true`. When it is `false`, the event is passed on to the
    /// next handler.
    fn handle_key_down(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        match keystroke_to_event(keystroke) {
            KeyInput::Encode(event) if self.just_committed && event.text.is_none() => {
                self.just_committed = false;
                true
            }
            KeyInput::Encode(event) => {
                self.prepare_for_typing(cx);
                self.send_key(&event, 1);
                true
            }
            KeyInput::Text | KeyInput::Ignore => false,
        }
    }

    fn prepare_for_typing(&self, cx: &mut Context<Self>) {
        self.session.with_terminal_mut(|terminal| {
            if let Err(error) = terminal.clear_selection() {
                Self::log_selection_error(error);
            }
            terminal.scroll_viewport_to_bottom();
        });
        cx.notify();
    }

    fn send_key(&mut self, event: &KeyEvent, repeat: usize) {
        let keys = &mut self.keys;
        match self
            .session
            .with_terminal(|terminal| keys.encode(terminal, event))
        {
            Ok(bytes) => self.write(&bytes.repeat(repeat)),
            Err(error) => Self::log_input_error(error),
        }
    }

    fn commit_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.composition = None;
        self.prepare_for_typing(cx);
        self.write(text.as_bytes());
    }

    fn send_mouse(
        &mut self,
        action: MouseAction,
        button: Option<MouseButton>,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        repeat: usize,
    ) {
        let bounds = self.bounds.get();
        self.mouse.set_size(mouse_size(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            self.metrics.cell_width,
            self.metrics.cell_height,
        ));
        let relative = position - bounds.origin;
        let event = MouseEvent {
            action,
            button,
            mods: mods_from(modifiers),
            position_px: (f32::from(relative.x), f32::from(relative.y)),
        };
        let mouse = &mut self.mouse;
        match self
            .session
            .with_terminal(|terminal| mouse.encode(terminal, &event))
        {
            Ok(bytes) => self.write(&bytes.repeat(repeat)),
            Err(error) => Self::log_input_error(error),
        }
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let lines = self.scroll.lines(event.delta, px(self.metrics.cell_height));
        if lines == 0 {
            return;
        }
        let state = match self
            .session
            .with_terminal(|terminal| terminal.input_state())
        {
            Ok(state) => state,
            Err(error) => return Self::log_input_error(error),
        };
        let count = lines.unsigned_abs() as usize;
        let up = lines > 0;
        match wheel_action(&state, event.modifiers.shift) {
            WheelAction::Arrows => {
                let key = if up { Key::ArrowUp } else { Key::ArrowDown };
                let key_event = KeyEvent {
                    key,
                    mods: Mods::NONE,
                    text: None,
                    unshifted: None,
                };
                self.send_key(&key_event, count);
            }
            WheelAction::Report => {
                let button = if up {
                    MouseButton::WheelUp
                } else {
                    MouseButton::WheelDown
                };
                self.send_mouse(
                    MouseAction::Press,
                    Some(button),
                    event.position,
                    &event.modifiers,
                    count,
                );
            }
            WheelAction::Scroll => {
                let delta = -(lines as isize);
                self.session
                    .with_terminal_mut(|terminal| terminal.scroll_viewport(delta));
                cx.notify();
            }
        }
    }

    fn paste_text(
        &self,
        text: &str,
        allow_unsafe: bool,
        cx: &mut Context<Self>,
    ) -> Result<PasteOutcome, ghostty_vt::Error> {
        let outcome = self
            .session
            .with_terminal_mut(|terminal| terminal.paste(text, allow_unsafe))?;
        if outcome == PasteOutcome::Sent {
            self.prepare_for_typing(cx);
        }
        Ok(outcome)
    }

    fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.paste_prompt_open {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        match self.paste_text(&text, false, cx) {
            Ok(PasteOutcome::Sent) => {}
            Ok(PasteOutcome::Rejected) => self.confirm_paste(text, window, cx),
            Err(error) => {
                if first_time(&PASTE_ERROR_LOGGED) {
                    log::warn!("failed to paste: {error}");
                }
            }
        }
    }

    fn confirm_paste(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_prompt_open = true;
        let texts = texts(cx);
        let answer = window.prompt(
            PromptLevel::Warning,
            texts.paste_prompt_message,
            Some(texts.paste_prompt_detail),
            &[texts.paste_prompt_confirm, texts.paste_prompt_cancel],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let result = this.update(cx, |this, cx| {
                this.paste_prompt_open = false;
                if answer == Ok(0) {
                    this.paste_text(&text, true, cx).map(|_| ())
                } else {
                    Ok(())
                }
            });
            if let Ok(Err(error)) = result
                && first_time(&PASTE_ERROR_LOGGED)
            {
                log::warn!("failed to paste: {error}");
            }
        })
        .detach();
    }

    fn log_selection_error(error: ghostty_vt::Error) {
        if first_time(&SELECTION_ERROR_LOGGED) {
            log::warn!("failed to operate on the selection: {error}");
        }
    }

    fn with_selection<R>(
        &self,
        f: impl FnOnce(&mut Terminal) -> Result<R, ghostty_vt::Error>,
    ) -> Option<R> {
        self.session
            .with_terminal_mut(f)
            .inspect_err(|error| Self::log_selection_error(*error))
            .ok()
    }

    fn pointer_surface(&self) -> PointerSurface {
        PointerSurface {
            cell_width: self.metrics.cell_width,
            cell_height: self.metrics.cell_height,
            surface_height: f32::from(self.bounds.get().size.height),
        }
    }

    fn pointer_at(&self, position: Point<Pixels>) -> Pointer {
        let relative = position - self.bounds.get().origin;
        Pointer {
            x: f32::from(relative.x),
            y: f32::from(relative.y),
        }
    }

    fn mouse_tracking(&self) -> bool {
        self.session
            .with_terminal(|terminal| terminal.input_state())
            .map(|state| state.mouse_tracking)
            .unwrap_or_else(|error| {
                Self::log_input_error(error);
                false
            })
    }

    fn handle_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let tracking = self.mouse_tracking();
        let selects =
            event.button == gpui::MouseButton::Left && (event.modifiers.shift || !tracking);
        if !selects {
            if tracking {
                self.with_selection(|terminal| terminal.clear_selection());
                cx.notify();
            }
            self.send_mouse(
                MouseAction::Press,
                mouse_button_from(event.button),
                event.position,
                &event.modifiers,
                1,
            );
            return;
        }
        let surface = self.pointer_surface();
        let pointer = self.pointer_at(event.position);
        let extend = event.modifiers.shift
            && self
                .with_selection(|terminal| terminal.extend_selection(surface, pointer))
                .unwrap_or(false);
        self.selection_drag = if extend {
            Some(SelectionDrag::Extend)
        } else {
            let time = CLOCK_START.get_or_init(Instant::now).elapsed();
            self.with_selection(|terminal| terminal.selection_press(surface, pointer, time))
                .map(|()| SelectionDrag::Select)
        };
        self.last_drag = None;
        cx.notify();
    }

    fn handle_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mode) = self.selection_drag else {
            self.send_mouse(
                MouseAction::Motion,
                event.pressed_button.and_then(mouse_button_from),
                event.position,
                &event.modifiers,
                1,
            );
            return;
        };
        let pointer = self.pointer_at(event.position);
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.end_selection_drag(pointer, cx);
            return;
        }
        let drag = DragPosition {
            pointer,
            rectangle: event.modifiers.alt,
        };
        self.last_drag = Some(drag);
        self.drag_selection(mode, drag);
        if mode == SelectionDrag::Select {
            self.start_autoscroll_if_needed(cx);
        }
        cx.notify();
    }

    fn drag_selection(&self, mode: SelectionDrag, drag: DragPosition) {
        let surface = self.pointer_surface();
        match mode {
            SelectionDrag::Select => {
                self.with_selection(|terminal| {
                    terminal.selection_drag(surface, drag.pointer, drag.rectangle)
                });
            }
            SelectionDrag::Extend => {
                self.with_selection(|terminal| terminal.extend_selection(surface, drag.pointer));
            }
        }
    }

    fn handle_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let pointer = self.pointer_at(event.position);
        if event.button == gpui::MouseButton::Left && self.end_selection_drag(pointer, cx) {
            return;
        }
        self.send_mouse(
            MouseAction::Release,
            mouse_button_from(event.button),
            event.position,
            &event.modifiers,
            1,
        );
    }

    /// Returns `true` only when a drag was in progress.
    fn end_selection_drag(&mut self, pointer: Pointer, cx: &mut Context<Self>) -> bool {
        if self.selection_drag.take().is_none() {
            return false;
        }
        let surface = self.pointer_surface();
        self.with_selection(|terminal| terminal.selection_release(surface, pointer));
        self.autoscroll = None;
        self.last_drag = None;
        cx.notify();
        true
    }

    pub fn cancel_selection_drag(&mut self, cx: &mut Context<Self>) {
        let pointer = self
            .last_drag
            .map_or(Pointer { x: 0.0, y: 0.0 }, |drag| drag.pointer);
        self.end_selection_drag(pointer, cx);
    }

    fn start_autoscroll_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.autoscroll.is_some() {
            return;
        }
        let direction = self
            .with_selection(|terminal| terminal.selection_autoscroll())
            .unwrap_or(Autoscroll::None);
        if direction == Autoscroll::None {
            return;
        }
        self.autoscroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_INTERVAL).await;
                let step = this
                    .update(cx, |view, cx| view.autoscroll_tick(cx))
                    .unwrap_or(AutoscrollStep::Stop);
                if step == AutoscrollStep::Stop {
                    return;
                }
            }
        }));
    }

    fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> AutoscrollStep {
        let (Some(SelectionDrag::Select), Some(drag)) = (self.selection_drag, self.last_drag)
        else {
            self.autoscroll = None;
            return AutoscrollStep::Stop;
        };
        let surface = self.pointer_surface();
        let direction = self.with_selection(|terminal| {
            terminal.selection_autoscroll_tick(surface, drag.pointer, drag.rectangle)?;
            terminal.selection_autoscroll()
        });
        cx.notify();
        if direction.is_some_and(|direction| direction != Autoscroll::None) {
            AutoscrollStep::Continue
        } else {
            self.autoscroll = None;
            AutoscrollStep::Stop
        }
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let text = self.with_selection(|terminal| terminal.selected_text());
        if let Some(Some(text)) = text
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&self, cx: &mut Context<Self>) {
        self.with_selection(|terminal| terminal.select_all());
        cx.notify();
    }

    fn with_mouse_handlers(&self, mut root: Div, cx: &mut Context<Self>) -> Div {
        for button in [
            gpui::MouseButton::Left,
            gpui::MouseButton::Middle,
            gpui::MouseButton::Right,
        ] {
            root = root
                .on_mouse_down(
                    button,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.handle_mouse_down(event, cx);
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(|this, event: &MouseUpEvent, _, cx| {
                        this.handle_mouse_up(event, cx);
                    }),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(|this, event: &MouseUpEvent, _, cx| {
                        this.handle_mouse_up(event, cx);
                    }),
                );
        }
        root
    }
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.composition.is_some() {
            window.invalidate_character_coordinates();
        }
        let plan = self
            .current_plan()
            .inspect_err(|error| {
                if first_time(&READ_ERROR_LOGGED) {
                    log::error!("failed to read the screen: {error}");
                }
            })
            .ok();
        let metrics = self.metrics;
        let bounds_cell = Rc::clone(&self.bounds);
        let focus_handle = self.focus_handle.clone();
        let view = cx.entity();
        let root = div()
            .size_full()
            .track_focus(&self.focus_handle)
            .cursor_text()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.handle_key_down(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|this, _: &Paste, window, cx| this.paste_from_clipboard(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.handle_mouse_move(event, cx);
            }))
            .on_scroll(
                cx.listener(|this, event: &ScrollEvent, _, cx| this.handle_scroll(event, cx)),
            );
        self.with_mouse_handlers(root, cx).child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    bounds_cell.set(bounds);
                    view.update(cx, |view, cx| {
                        view.fit_grid_to_size(
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                            cx,
                        )
                    });
                    let drag_view = view.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && !bounds.contains(&event.position) {
                            drag_view.update(cx, |view, cx| {
                                if view.selection_drag.is_some() {
                                    view.handle_mouse_move(event, cx);
                                }
                            });
                        }
                    });
                    window.handle_input(
                        &focus_handle,
                        TerminalInputHandler { view: view.clone() },
                        cx,
                    );
                    match &plan {
                        Some(plan) => paint_plan(plan, &metrics, bounds, window, cx),
                        None => window.paint_quad(fill(bounds, Theme::of(cx).terminal.background)),
                    }
                },
            )
            .size_full(),
        )
    }
}

struct TerminalInputHandler {
    view: Entity<TerminalView>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.view
            .read(cx)
            .composition
            .as_ref()
            .map(|composition| 0..composition.text.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let was_composing = self.view.update(cx, |view, cx| {
            let was_composing = view.composition.is_some();
            view.just_committed |= was_composing;
            view.commit_text(text, cx);
            was_composing
        });
        if was_composing {
            let view = self.view.clone();
            window
                .on_next_frame(move |_, cx| view.update(cx, |view, _| view.just_committed = false));
            window.invalidate_character_coordinates();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            let was_composing = view.composition.is_some();
            view.composition = (!new_text.is_empty()).then(|| Composition {
                text: new_text.to_owned(),
            });
            if view.composition.is_some() && !was_composing {
                view.prepare_for_typing(cx);
            } else {
                cx.notify();
            }
            // The IME queries bounds_for_range before redrawing, so the position is updated on the
            // spot.
            if let Err(error) = view.current_plan()
                && first_time(&READ_ERROR_LOGGED)
            {
                log::error!("failed to read the screen: {error}");
            }
        });
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        self.view.update(cx, |view, cx| {
            view.composition = None;
            cx.notify();
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.view.read(cx).composition_bounds(range_utf16.start)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

fn paint_plan(
    plan: &Plan,
    metrics: &Metrics,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let cell_origin = |row: u16, col: u16| -> Point<Pixels> {
        bounds.origin
            + point(
                px(f32::from(col) * metrics.cell_width),
                px(f32::from(row) * metrics.cell_height),
            )
    };

    window.paint_quad(fill(bounds, color(plan.background)));
    for background in &plan.backgrounds {
        let cell_bounds = Bounds::new(
            cell_origin(background.row, background.col),
            size(
                px(f32::from(background.cols) * metrics.cell_width),
                px(metrics.cell_height),
            ),
        );
        window.paint_quad(fill(cell_bounds, color(background.color)));
    }
    for span in &plan.selection {
        let span_bounds = Bounds::new(
            cell_origin(span.row, span.col),
            size(
                px(f32::from(span.cols) * metrics.cell_width),
                px(metrics.cell_height),
            ),
        );
        window.paint_quad(fill(span_bounds, Theme::of(cx).selection.terminal_text));
    }
    for run in &plan.runs {
        paint_text(run, metrics, cell_origin(run.row, run.col), window, cx);
    }
    if let Some(composition) = &plan.composition {
        paint_composition(plan, composition, metrics, bounds, window, cx);
    }
    if let Some(cursor) = &plan.cursor {
        paint_cursor(
            cursor,
            metrics,
            cell_origin(cursor.row, cursor.col),
            window,
            cx,
        );
    }
}

fn paint_composition(
    plan: &Plan,
    composition: &CompositionPlan,
    metrics: &Metrics,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut col = composition.col;
    for composed in &composition.chars {
        let origin = bounds.origin
            + point(
                px(f32::from(col) * metrics.cell_width),
                px(f32::from(composition.row) * metrics.cell_height),
            );
        let cell_bounds = Bounds::new(
            origin,
            size(
                px(f32::from(composed.cols) * metrics.cell_width),
                px(metrics.cell_height),
            ),
        );
        window.paint_quad(fill(cell_bounds, color(plan.background)));
        let run = composition_run(plan.foreground, composition.row, col, composed);
        paint_text(&run, metrics, origin, window, cx);
        col += composed.cols;
    }
    if let Some(span) = composition.underline_span() {
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font(Theme::of(cx), false, false));
        let font_size = px(metrics.font_size);
        let baseline_offset = underline_y_offset(
            px(metrics.cell_height),
            text_system.ascent(font_id, font_size),
            text_system.descent(font_id, font_size),
        );
        let underline = underline_bounds(span, metrics, bounds.origin, baseline_offset);
        window.paint_quad(fill(underline, color(plan.foreground)));
    }
}

/// No underline is drawn. The underline for composition is drawn as one line of the total width,
/// not the glyph widths (`underline_bounds`).
fn composition_run(fg: Rgb, row: u16, col: u16, composed: &ComposedChar) -> TextRun {
    TextRun {
        row,
        col,
        cols: composed.cols,
        text: composed.ch.to_string(),
        style: TextStyle {
            fg,
            fg_alpha: 1.0,
            bold: false,
            italic: false,
            underline: UnderlineKind::None,
            strikethrough: false,
        },
    }
}

/// `baseline_offset` is the distance from the top of the cell to the top of the underline. It
/// equals the position where `ShapedLine::paint` draws the underline.
fn underline_bounds(
    span: UnderlineSpan,
    metrics: &Metrics,
    origin: Point<Pixels>,
    baseline_offset: Pixels,
) -> Bounds<Pixels> {
    Bounds::new(
        origin
            + point(
                px(f32::from(span.col) * metrics.cell_width),
                px(f32::from(span.row) * metrics.cell_height) + baseline_offset,
            ),
        size(
            px(f32::from(span.cols) * metrics.cell_width),
            px(DECORATION_THICKNESS_PX),
        ),
    )
}

fn paint_text(
    run: &TextRun,
    metrics: &Metrics,
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let fg = color(run.style.fg).opacity(run.style.fg_alpha);
    let text_run = gpui::TextRun {
        len: run.text.len(),
        font: font(Theme::of(cx), run.style.bold, run.style.italic),
        color: fg,
        background_color: None,
        underline: match run.style.underline {
            UnderlineKind::None => None,
            kind => Some(UnderlineStyle {
                thickness: px(DECORATION_THICKNESS_PX),
                color: Some(fg),
                wavy: kind == UnderlineKind::Wavy,
            }),
        },
        strikethrough: run.style.strikethrough.then(|| StrikethroughStyle {
            thickness: px(DECORATION_THICKNESS_PX),
            color: Some(fg),
        }),
    };
    let line = window.text_system().shape_line(
        SharedString::from(run.text.clone()),
        px(metrics.font_size),
        &[text_run],
        Some(px(metrics.cell_width)),
    );
    if let Err(error) = line.paint(
        origin,
        px(metrics.cell_height),
        TextAlign::Left,
        None,
        window,
        cx,
    ) && first_time(&PAINT_ERROR_LOGGED)
    {
        log::warn!("failed to draw the character: {error}");
    }
}

fn paint_cursor(
    cursor: &CursorShape,
    metrics: &Metrics,
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let width = px(f32::from(cursor.cols) * metrics.cell_width);
    let height = px(metrics.cell_height);
    let thickness = px(CURSOR_THICKNESS_PX);
    let color = color(cursor.color);
    match cursor.style {
        CursorStyle::Block => {
            window.paint_quad(fill(Bounds::new(origin, size(width, height)), color))
        }
        CursorStyle::Bar => {
            window.paint_quad(fill(Bounds::new(origin, size(thickness, height)), color))
        }
        CursorStyle::Underline => window.paint_quad(fill(
            Bounds::new(
                origin + point(px(0.0), height - thickness),
                size(width, thickness),
            ),
            color,
        )),
        CursorStyle::BlockHollow => window.paint_quad(outline(
            Bounds::new(origin, size(width, height)),
            color,
            BorderStyle::Solid,
        )),
    }
    if let Some(glyph) = &cursor.glyph {
        paint_text(glyph, metrics, origin, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::time::Duration;

    use gpui::{ScrollDelta, TestAppContext, TouchPhase, VisualTestContext, point};
    use session::Command;

    use super::*;
    use crate::layout::SelectionSpan;
    use ui::test_support::{advance_frame, clipboard_text, set_clipboard};

    const CELL_WIDTH: f32 = 8.0;
    const CELL_HEIGHT: f32 = 17.0;
    const RAW_PREFIX: &str = "stty raw -echo;";

    // Summary: The same font as the terminal's has the JetBrains Mono ligatures (calt) turned off.
    #[test]
    fn font_disables_ligatures() {
        // Act: Create the regular and the bold-italic fonts.
        let regular = font(&Theme::DUSK, false, false);
        let bold_italic = font(&Theme::DUSK, true, true);

        // Assert: `calt` is turned off in both.
        assert_eq!(regular.features.is_calt_enabled(), Some(false));
        assert_eq!(bold_italic.features.is_calt_enabled(), Some(false));
    }

    // Summary: A log of the same kind is emitted only the first time for each flag.
    #[test]
    fn first_time_is_true_only_once_per_flag() {
        // Arrange: Create two flags that are not set.
        let (a, b) = (AtomicBool::new(false), AtomicBool::new(false));

        // Act & Assert: a is true only the first time, and b is counted separately from a.
        assert_eq!(
            [first_time(&a), first_time(&a), first_time(&b)],
            [true, false, true]
        );
    }

    fn open_terminal<'a>(
        cx: &'a mut TestAppContext,
        script: &str,
    ) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
        let command = Command::new("/bin/sh").arg("-c").arg(script);
        open_command(cx, command, PathBuf::from("/"))
    }

    fn open_command(
        cx: &mut TestAppContext,
        command: Command,
        start_dir: PathBuf,
    ) -> (Entity<TerminalView>, &mut VisualTestContext) {
        cx.update(ui::test_support::install_defaults);
        cx.update(ui::shared_actions::bind_keys);
        let metrics = Metrics::from_advance(CELL_WIDTH);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let viewport = window.viewport_size();
            let grid = metrics.grid_size(f32::from(viewport.width), f32::from(viewport.height));
            let session = Session::spawn(
                &command,
                &Theme::DUSK.terminal.default_colors(),
                grid.0,
                grid.1,
                || {},
            )
            .unwrap();
            TerminalView::new(
                Engines::new().unwrap(),
                session,
                metrics,
                grid,
                TerminalLabel::new(start_dir, None),
                window,
                cx,
            )
        });
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle().clone());
        cx.update(|window, cx| window.focus(&focus_handle, cx));
        cx.run_until_parked();
        (view, cx)
    }

    fn screen(view: &Entity<TerminalView>, cx: &VisualTestContext) -> String {
        view.read_with(cx, |view, _| {
            view.session
                .with_terminal(|terminal| terminal.plain_text().unwrap())
        })
    }

    fn assert_screen_shows(view: &Entity<TerminalView>, cx: &VisualTestContext, needle: &str) {
        let mut text = String::new();
        assert!(
            test_wait::wait_until(|| {
                text = screen(view, cx);
                let words: Vec<&str> = text.split_whitespace().collect();
                words.join(" ").contains(needle)
            }),
            "{needle:?} did not appear on the screen: {text:?}"
        );
    }

    fn wait_for_terminal_size(view: &Entity<TerminalView>, cx: &VisualTestContext, cols: u16) {
        assert!(
            test_wait::wait_until(|| {
                let current = view.read_with(cx, |view, _| {
                    let mut state = RenderState::new().unwrap();
                    view.session.with_terminal(|terminal| {
                        state.update(terminal).unwrap();
                        state.frame().unwrap().cols
                    })
                });
                current == cols
            }),
            "the Terminal did not become {cols} columns wide"
        );
    }

    fn hex_dump_script(setup: &str, bytes: usize) -> String {
        format!(
            "{RAW_PREFIX} {setup} printf READY; dd bs=1 count={bytes} 2>/dev/null | od -An -tx1; sleep 60"
        )
    }

    fn scroll_event(lines: f32, shift: bool) -> ScrollEvent {
        ScrollEvent {
            position: point(px(10.0), px(10.0)),
            delta: ScrollDelta::Lines(point(0.0, lines)),
            modifiers: Modifiers {
                shift,
                ..Modifiers::none()
            },
            touch_phase: TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        }
    }

    // Summary: current_plan, which rendering uses, returns the result of laying out the current
    // screen of the Session's Terminal.
    #[gpui::test]
    fn current_plan_lays_out_session_terminal(cx: &mut TestAppContext) {
        // Arrange: Create a TerminalView from a Session whose child prints a red A and keeps
        // running.
        let (view, cx) = open_terminal(cx, "printf '\\033[31mA\\033[0m'; exec sleep 60");

        // Act: Call current_plan within the time limit until A appears on the screen.
        let mut plan = view.update(cx, |view, _| view.current_plan().unwrap());
        test_wait::wait_until(|| {
            plan = view.update(cx, |view, _| view.current_plan().unwrap());
            !plan.runs.is_empty()
        });

        // Assert: There is a run for A, its foreground is something other than the default
        // background (red), and the cursor is after A.
        assert_eq!(plan.runs.len(), 1);
        assert_eq!(plan.runs[0].text, "A");
        assert_ne!(plan.runs[0].style.fg, plan.background);
        assert_eq!(plan.cursor.unwrap().col, 1);
    }

    // Summary: Ctrl+C reaches the child as 0x03 from a key-input event through the key encoder.
    #[gpui::test]
    fn ctrl_c_reaches_child_as_etx(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes one byte on a raw terminal and prints it in
        // hexadecimal.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 1));
        assert_screen_shows(&view, cx, "READY");

        // Act: Press Ctrl+C.
        cx.simulate_keystrokes("ctrl-c");

        // Assert: The child receives 0x03.
        assert_screen_shows(&view, cx, "03");
    }

    // Summary: Only CR is sent for Enter, and no line break is sent on top of it through the
    // text-input path.
    #[gpui::test]
    fn enter_is_sent_once_as_carriage_return(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes two bytes on a raw terminal and prints them in
        // hexadecimal.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 2));
        assert_screen_shows(&view, cx, "READY");

        // Act: Press Enter and a.
        cx.simulate_keystrokes("enter a");

        // Assert: The child receives 0x0d and 0x61, in that order.
        assert_screen_shows(&view, cx, "0d 61");
    }

    // Summary: The up arrow is sent according to the Terminal's mode.
    #[gpui::test]
    fn arrow_key_follows_cursor_key_mode(cx: &mut TestAppContext) {
        // Arrange: Enable the cursor-key application mode and start a child that takes three bytes.
        let (view, cx) = open_terminal(cx, &hex_dump_script("printf '\\033[?1h';", 3));
        assert_screen_shows(&view, cx, "READY");

        // Act: Press the up arrow.
        cx.simulate_keystrokes("up");

        // Assert: The child receives ESC O A (1b 4f 41).
        assert_screen_shows(&view, cx, "1b 4f 41");
    }

    // Summary: Keys with text, and characters changed by Option, reach the child as UTF-8 through
    // the text-input path.
    #[gpui::test]
    fn text_input_reaches_child_as_utf8(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes three bytes on a raw terminal and prints them in
        // hexadecimal.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");

        // Act: Press a and press Option+s (ß).
        cx.simulate_keystrokes("a");
        cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse("alt-s->ß").unwrap(), cx);
        });
        cx.run_until_parked();

        // Assert: The child receives a (61) and ß (c3 9f).
        assert_screen_shows(&view, cx, "61 c3 9f");
    }

    // Summary: Characters being composed are not sent, and only the committed characters are sent.
    #[gpui::test]
    fn marked_text_is_held_and_only_commit_is_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes three bytes on a raw terminal and create the input
        // handler.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Compose one character, read the range being composed, and commit with another
        // character.
        let marked = cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, "に", None, window, cx);
            handler.marked_text_range(window, cx)
        });
        let unmarked = cx.update(|window, cx| {
            handler.replace_text_in_range(None, "日", window, cx);
            handler.marked_text_range(window, cx)
        });

        // Assert: The range being composed is one character wide and is gone after the commit, and
        // the child receives only the committed character (e6 97 a5).
        assert_eq!(marked, Some(0..1));
        assert_eq!(unmarked, None);
        assert_screen_shows(&view, cx, "e6 97 a5");
    }

    fn mark_text(handler: &mut TerminalInputHandler, cx: &mut VisualTestContext, text: &str) {
        cx.update(|window, cx| {
            handler.replace_and_mark_text_in_range(None, text, None, window, cx)
        });
    }

    fn commit(handler: &mut TerminalInputHandler, cx: &mut VisualTestContext, text: &str) {
        cx.update(|window, cx| handler.replace_text_in_range(None, text, window, cx));
    }

    fn composed(plan: &Plan) -> Vec<(char, u16)> {
        let composition = plan.composition.as_ref().unwrap();
        composition.chars.iter().map(|c| (c.ch, c.cols)).collect()
    }

    // Summary: Characters being composed are planned at the cursor position and not sent to the
    // child, and only the committed characters are sent.
    #[gpui::test]
    fn composition_is_planned_at_cursor_and_not_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes three bytes and place the cursor after READY (`x` = 5).
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Compose a two-character string (double-width and single-width) and read the plan.
        mark_text(&mut handler, cx, "にa");
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());

        // Assert: They are placed from `x` = 5 with widths 2 and 1, and the cursor is not drawn.
        let composition = plan.composition.as_ref().unwrap();
        assert_eq!((composition.row, composition.col), (0, 5));
        assert_eq!(composed(&plan), [('に', 2), ('a', 1)]);
        assert_eq!(plan.cursor, None);

        // Act: Commit with a different character.
        commit(&mut handler, cx, "日");

        // Assert: The first thing the child receives is the committed character (e6 97 a5), the
        // composing characters disappear from the plan, and the cursor is drawn.
        assert_screen_shows(&view, cx, "e6 97 a5");
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        assert_eq!(plan.composition, None);
        assert!(plan.cursor.is_some());
    }

    // Summary: Composing characters that go past the end of the row are not in the plan, and the
    // rectangle of bounds_for_range does not advance past it either.
    #[gpui::test]
    fn composition_is_cut_at_row_end(cx: &mut TestAppContext) {
        // Arrange: Use a 10-column screen, clear the screen, write eight characters, and place the
        // cursor after them (`x` = 8).
        let script = format!(
            "{RAW_PREFIX} printf READY; dd bs=1 count=1 2>/dev/null; printf '\\033[2J\\033[Habcdefgh'; sleep 60"
        );
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");
        cx.simulate_resize(size(px(CELL_WIDTH * 10.0), px(CELL_HEIGHT * 5.0)));
        wait_for_terminal_size(&view, cx, 10);
        cx.simulate_keystrokes("x");
        assert_screen_shows(&view, cx, "abcdefgh");
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Compose two double-width characters and read the plan and the rectangle at range
        // start 2 (after both characters).
        mark_text(&mut handler, cx, "あい");
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        view.update(cx, |view, _| {
            view.bounds.set(Bounds::new(
                point(px(30.0), px(40.0)),
                size(px(400.0), px(300.0)),
            ));
        });
        let bounds = cx.update(|window, cx| handler.bounds_for_range(2..2, window, cx));

        // Assert: Two cells remain, so only the first character fits, and the rectangle's x stops
        // at `x` = 10 (30 + 10 × 8 = 110).
        assert_eq!(composed(&plan), [('あ', 2)]);
        assert_eq!(bounds.unwrap().origin.x, px(30.0 + 10.0 * CELL_WIDTH));
    }

    // Summary: bounds_for_range returns the rectangle of the cursor's cell, and as the range start
    // advances, it shifts right by the display width.
    #[gpui::test]
    fn bounds_for_range_follows_cursor_and_composition_width(cx: &mut TestAppContext) {
        // Arrange: Start a child, set the origin of the rendering element to (30, 40), and compose
        // two double-width characters.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "にほ");
        view.update(cx, |view, _| {
            view.current_plan().unwrap();
            view.bounds.set(Bounds::new(
                point(px(30.0), px(40.0)),
                size(px(400.0), px(300.0)),
            ));
        });

        // Act: Read the rectangles for range starts 0 and 1 (after the first character).
        let mut bounds = |start: usize| {
            cx.update(|window, cx| handler.bounds_for_range(start..start, window, cx))
        };
        let first = bounds(0);
        let second = bounds(1);

        // Assert: 0 is the cell at `x` = 5 (30 + 5 × 8 = 70, 40), and 1 is `x` = 7 (86), because
        // the first character is double-width.
        assert_eq!(
            first,
            Some(Bounds::new(
                point(px(70.0), px(40.0)),
                size(px(CELL_WIDTH), px(CELL_HEIGHT))
            ))
        );
        assert_eq!(
            second,
            Some(Bounds::new(
                point(px(86.0), px(40.0)),
                size(px(CELL_WIDTH), px(CELL_HEIGHT))
            ))
        );
    }

    // Summary: The y of bounds_for_range is the cursor's row multiplied by the cell height, plus
    // the origin's y.
    #[gpui::test]
    fn bounds_for_range_y_follows_cursor_row(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints two lines and then READY, set the origin of the
        // rendering element to (30, 40), and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("printf 'a\\r\\nb\\r\\n';", 3));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");
        view.update(cx, |view, _| {
            view.current_plan().unwrap();
            view.bounds.set(Bounds::new(
                point(px(30.0), px(40.0)),
                size(px(400.0), px(300.0)),
            ));
        });

        // Act: Read the rectangle for range start 0.
        let bounds = cx.update(|window, cx| handler.bounds_for_range(0..0, window, cx));

        // Assert: The cursor is at `y` = 2, `x` = 5, so the rectangle's origin is (70, 40 + 2 ×
        // cell height).
        assert_eq!(
            bounds,
            Some(Bounds::new(
                point(px(70.0), px(40.0 + 2.0 * CELL_HEIGHT)),
                size(px(CELL_WIDTH), px(CELL_HEIGHT))
            ))
        );
    }

    // Summary: Even when composition starts on a scrolled-back screen, bounds_for_range before the
    // redraw returns the rectangle of the bottom cursor cell.
    #[gpui::test]
    fn bounds_for_range_right_after_mark_follows_bottom_cursor(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints more lines than fit on the screen and then READY, and
        // draw once in the scrolled-back state.
        let (view, cx) = open_terminal(
            cx,
            &hex_dump_script("seq 1 300 | awk '{printf \"%s\\r\\n\", $0}';", 3),
        );
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        view.update(cx, |view, _| {
            view.session
                .with_terminal_mut(|terminal| terminal.scroll_viewport(-100));
            view.current_plan().unwrap();
        });

        // Act: Within a single update (with no redraw in between), set the origin of the rendering
        // element to (30, 40), compose one character, and read the rectangle for range start 0
        // right away.
        let bounds = cx.update(|window, cx| {
            view.update(cx, |view, _| {
                view.bounds.set(Bounds::new(
                    point(px(30.0), px(40.0)),
                    size(px(400.0), px(300.0)),
                ));
            });
            handler.replace_and_mark_text_in_range(None, "に", None, window, cx);
            handler.bounds_for_range(0..0, window, cx)
        });

        // Assert: It is the rectangle of the cursor cell back at the bottom (the same as the value
        // after the redraw).
        let (row, col) = view
            .update(cx, |view, _| view.current_plan().unwrap())
            .cursor_cell
            .unwrap();
        assert_eq!(col, 5);
        assert_eq!(
            bounds,
            Some(Bounds::new(
                point(
                    px(30.0 + f32::from(col) * CELL_WIDTH),
                    px(40.0 + f32::from(row) * CELL_HEIGHT)
                ),
                size(px(CELL_WIDTH), px(CELL_HEIGHT))
            ))
        );
    }

    // Summary: The underline rectangle for composition runs from the first cell of the range at the
    // total width, is 1px thick, and is drawn below the top of the cell by the underline position.
    #[test]
    fn underline_bounds_covers_span_with_decoration_thickness() {
        // Arrange: Prepare a range of five cells from `y` = 2, `x` = 5, the origin (30, 40), and an
        // underline position of 13px.
        let metrics = Metrics::from_advance(CELL_WIDTH);
        let span = UnderlineSpan {
            row: 2,
            col: 5,
            cols: 5,
        };

        // Act: Compute the rectangle.
        let bounds = underline_bounds(span, &metrics, point(px(30.0), px(40.0)), px(13.0));

        // Assert: The origin is (30 + 5 × 8, 40 + 2 × 17 + 13) = (70, 87), and the size is 5 × 8 =
        // 40px × 1px.
        assert_eq!(
            bounds,
            Bounds::new(point(px(70.0), px(87.0)), size(px(40.0), px(1.0)))
        );
    }

    // Summary: Composing characters are drawn one character at a time without an underline, and the
    // underline is not drawn on runs of glyph width.
    #[test]
    fn composition_run_has_no_text_underline() {
        // Act: Build the drawing run for one double-width character.
        let run = composition_run(
            Rgb { r: 1, g: 2, b: 3 },
            4,
            5,
            &ComposedChar { ch: 'に', cols: 2 },
        );

        // Assert: It is width 2 at `y` = 4, `x` = 5, and no underline is drawn.
        assert_eq!((run.row, run.col, run.cols), (4, 5, 2));
        assert_eq!(run.style.underline, UnderlineKind::None);
    }

    // Summary: Even when the cursor is hidden, bounds_for_range returns the rectangle of the same
    // cell.
    #[gpui::test]
    fn bounds_for_range_works_while_cursor_is_hidden(cx: &mut TestAppContext) {
        // Arrange: Start a child that hides the cursor and prints READY, and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("printf '\\033[?25l';", 3));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        view.update(cx, |view, _| {
            view.bounds.set(Bounds::new(
                point(px(30.0), px(40.0)),
                size(px(400.0), px(300.0)),
            ));
        });

        // Act: Read the rectangle for range start 0.
        let bounds = cx.update(|window, cx| handler.bounds_for_range(0..0, window, cx));

        // Assert: The cursor is not drawn, but the rectangle is the cell at `x` = 5 (70, 40).
        assert_eq!(plan.cursor, None);
        assert_eq!(
            bounds,
            Some(Bounds::new(
                point(px(70.0), px(40.0)),
                size(px(CELL_WIDTH), px(CELL_HEIGHT))
            ))
        );
    }

    // Summary: An Enter that arrives with the same key operation right after composing characters
    // are committed is not sent.
    #[gpui::test]
    fn enter_right_after_commit_is_not_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes four bytes and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 4));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");

        // Act: Commit with another character, press Enter before the redraw, and press a.
        commit(&mut handler, cx, "日");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("a");

        // Assert: The child receives the committed character (e6 97 a5) and a (61), and does not
        // receive CR.
        assert_screen_shows(&view, cx, "e6 97 a5 61");
    }

    // Summary: An Enter pressed after redrawing following a commit is sent.
    #[gpui::test]
    fn enter_after_redraw_following_commit_is_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes five bytes and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 5));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");

        // Act: Commit with another character, and press Enter and a after redrawing.
        commit(&mut handler, cx, "日");
        advance_frame(cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("a");

        // Assert: The child receives the committed character (e6 97 a5), CR (0d), and a (61), in
        // that order.
        assert_screen_shows(&view, cx, "e6 97 a5 0d 61");
    }

    // Summary: An Enter right after a commit that was not preceded by composition is sent as is.
    #[gpui::test]
    fn enter_after_commit_without_composition_is_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes four bytes.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 4));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Commit a character without composing in between, and press Enter before the redraw.
        commit(&mut handler, cx, "日");
        cx.simulate_keystrokes("enter");

        // Assert: The child receives the committed character (e6 97 a5) and CR (0d).
        assert_screen_shows(&view, cx, "e6 97 a5 0d");
    }

    // Summary: A Ctrl+character that arrives right after a commit (before the redraw) is sent to
    // the child as an Encode with text.
    #[gpui::test]
    fn ctrl_letter_right_after_commit_is_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes four bytes and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 4));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");

        // Act: Commit with another character, and press Ctrl+C with text before the redraw.
        commit(&mut handler, cx, "日");
        cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse("ctrl-c->c").unwrap(), cx);
        });
        cx.run_until_parked();

        // Assert: The child receives the committed character (e6 97 a5) and ETX (03).
        assert_screen_shows(&view, cx, "e6 97 a5 03");
    }

    // Summary: When a character that was not being composed is committed right after a commit
    // (before the redraw), that character is also sent to the child.
    #[gpui::test]
    fn plain_text_commit_right_after_commit_is_sent(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes four bytes and compose one character.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 4));
        assert_screen_shows(&view, cx, "READY");
        let mut handler = TerminalInputHandler { view: view.clone() };
        mark_text(&mut handler, cx, "に");

        // Act: Commit with another character, and before the redraw, commit a without composing in
        // between.
        commit(&mut handler, cx, "日");
        commit(&mut handler, cx, "a");

        // Assert: The child receives the committed character (e6 97 a5) and a (61).
        assert_screen_shows(&view, cx, "e6 97 a5 61");
    }

    // Summary: Starting composition while scrolled back in the scrollback returns the screen to the
    // bottom.
    #[gpui::test]
    fn composition_start_scrolls_back_to_bottom(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints 200 lines and waits for one byte, and scroll back by
        // three rows with the wheel.
        let (view, cx) = scrolled_up_terminal(cx, 1);
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Start composing one character and read the plan and the position of the candidate
        // window.
        mark_text(&mut handler, cx, "に");
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        let bounds = cx.update(|window, cx| handler.bounds_for_range(0..0, window, cx));

        // Assert: There are a plan for the composing characters and a rectangle for the candidate
        // window.
        assert!(plan.composition.is_some());
        assert!(bounds.is_some());
    }

    // Summary: A Cmd+V paste of a single line reaches the child without confirmation.
    #[gpui::test]
    fn single_line_paste_reaches_child(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes five bytes and put hello on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 5));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "hello");

        // Act: Press Cmd+V.
        cx.simulate_keystrokes("cmd-v");

        // Assert: No confirmation dialog appears, and the child receives hello (68 65 6c 6c 6f).
        assert!(!cx.has_pending_prompt());
        assert_screen_shows(&view, cx, "68 65 6c 6c 6f");
    }

    // Summary: A paste containing a line break shows a confirmation, and nothing is sent if it is
    // canceled.
    #[gpui::test]
    fn multi_line_paste_is_cancelled_by_prompt(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes one byte and put two lines on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 1));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "a\nb");

        // Act: Press Cmd+V, choose cancel, and then press x.
        cx.simulate_keystrokes("cmd-v");
        let prompt = cx.pending_prompt();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.simulate_keystrokes("x");

        // Assert: The dialog text is the English one, and the first thing the child receives is x
        // (78).
        assert_eq!(
            prompt,
            Some((
                "Do you want to paste text that may run as commands?".to_owned(),
                "Because it contains line breaks, the pasted text may be run as commands."
                    .to_owned()
            ))
        );
        assert_screen_shows(&view, cx, "78");
    }

    // Summary: A paste containing a line break is sent with the line break turned into CR only when
    // the confirm button is chosen.
    #[gpui::test]
    fn multi_line_paste_is_sent_after_confirmation(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes three bytes and put two lines on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "a\nb");

        // Act: Press Cmd+V and choose the confirm button.
        cx.simulate_keystrokes("cmd-v");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Paste");
        cx.run_until_parked();

        // Assert: The child receives a, CR, and b (61 0d 62).
        assert_screen_shows(&view, cx, "61 0d 62");
    }

    // Summary: With the screens in Japanese, the paste confirmation and its buttons are in
    // Japanese, and choosing the confirm button by its Japanese label pastes.
    #[gpui::test]
    fn the_paste_confirmation_is_in_japanese(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes three bytes, put two lines on the clipboard, and
        // switch the screens to Japanese.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 3));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "a\nb");
        cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));

        // Act: Press Cmd+V.
        cx.simulate_keystrokes("cmd-v");
        let prompt = cx.pending_prompt();

        // Assert: The dialog text is the Japanese one.
        assert_eq!(
            prompt,
            Some((
                "コマンドとして実行されうる文字列を貼り付けます".to_owned(),
                "改行などを含むため、貼り付けた内容がコマンドとして実行される可能性があります。"
                    .to_owned()
            ))
        );

        // Act: Choose the confirm button by its Japanese label.
        cx.simulate_prompt_answer("貼り付ける");
        cx.run_until_parked();

        // Assert: The child receives a, CR, and b (61 0d 62).
        assert_screen_shows(&view, cx, "61 0d 62");
    }

    // Summary: A paste to a child with bracketed paste enabled arrives wrapped and without
    // confirmation, even if it contains a line break.
    #[gpui::test]
    fn bracketed_paste_needs_no_confirmation(cx: &mut TestAppContext) {
        // Arrange: Enable bracketed paste, start a child that takes fifteen bytes, and put two
        // lines on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("printf '\\033[?2004h';", 15));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "a\nb");

        // Act: Press Cmd+V.
        cx.simulate_keystrokes("cmd-v");

        // Assert: No dialog appears, and ESC [ 200 ~ a LF b ESC [ 201 ~ arrives.
        assert!(!cx.has_pending_prompt());
        assert_screen_shows(&view, cx, "1b 5b 32 30 30 7e 61 0a 62 1b 5b 32 30 31 7e");
    }

    // Summary: Ctrl+[ reaches the child as CSI u (ESC [ 91 ; 5 u) through the key encoder.
    #[gpui::test]
    fn ctrl_left_bracket_reaches_child_as_csi_u(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes seven bytes on a raw terminal and prints them in
        // hexadecimal.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 7));
        assert_screen_shows(&view, cx, "READY");

        // Act: Press Ctrl+[.
        cx.simulate_keystrokes("ctrl-[");

        // Assert: The child receives ESC [ 9 1 ; 5 u (1b 5b 39 31 3b 35 75).
        assert_screen_shows(&view, cx, "1b 5b 39 31 3b 35 75");
    }

    // Summary: While the confirmation for a paste containing a line break is shown, the next paste
    // is not accepted, and once the confirmation ends, it is accepted.
    #[gpui::test]
    fn paste_is_ignored_while_prompt_is_open(cx: &mut TestAppContext) {
        // Arrange: Start a child and put two lines on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 1));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "a\nb");

        // Act: Press Cmd+V twice and cancel the confirmation.
        cx.simulate_keystrokes("cmd-v");
        cx.simulate_keystrokes("cmd-v");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: A second confirmation has not appeared.
        assert!(!cx.has_pending_prompt());

        // Act: After the confirmation has ended, press Cmd+V once more.
        cx.simulate_keystrokes("cmd-v");

        // Assert: The confirmation appears.
        assert!(cx.has_pending_prompt());
    }

    fn scrolled_up_terminal(
        cx: &mut TestAppContext,
        bytes: usize,
    ) -> (Entity<TerminalView>, &mut VisualTestContext) {
        let script = format!(
            "stty -icanon -echo min 1; i=0; while [ $i -lt 200 ]; do echo L$i; i=$((i+1)); done; printf DONE; dd bs=1 count={bytes} >/dev/null 2>&1; sleep 60"
        );
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "DONE");
        cx.simulate_event(scroll_event(3.0, false));
        (view, cx)
    }

    fn top_row(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> i32 {
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        let run = plan.runs.iter().find(|run| run.row == 0).unwrap();
        run.text.trim_start_matches('L').trim().parse().unwrap()
    }

    // Summary: Committing a character after scrolling back in the scrollback returns the screen to
    // the bottom.
    #[gpui::test]
    fn typing_text_scrolls_back_to_bottom(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints 200 lines and waits for one byte, and scroll back by
        // three rows with the wheel.
        let (view, cx) = scrolled_up_terminal(cx, 1);
        let scrolled = top_row(&view, cx);

        // Act: Press the character a.
        cx.simulate_keystrokes("a");

        // Assert: The first row returns toward the present by three rows.
        assert_eq!(top_row(&view, cx), scrolled + 3);
    }

    // Summary: Pressing an Encode key after scrolling back in the scrollback returns the screen to
    // the bottom.
    #[gpui::test]
    fn encoded_key_scrolls_back_to_bottom(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints 200 lines and waits for one byte, and scroll back by
        // three rows with the wheel.
        let (view, cx) = scrolled_up_terminal(cx, 1);
        let scrolled = top_row(&view, cx);

        // Act: Press Ctrl+C.
        cx.simulate_keystrokes("ctrl-c");

        // Assert: The first row returns toward the present by three rows.
        assert_eq!(top_row(&view, cx), scrolled + 3);
    }

    // Summary: Pasting after scrolling back in the scrollback returns the screen to the bottom.
    #[gpui::test]
    fn paste_scrolls_back_to_bottom(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints 200 lines and waits for one byte, scroll back by three
        // rows with the wheel, and put a on the clipboard.
        let (view, cx) = scrolled_up_terminal(cx, 1);
        let scrolled = top_row(&view, cx);
        set_clipboard(cx, "a");

        // Act: Press Cmd+V.
        cx.simulate_keystrokes("cmd-v");

        // Assert: The first row returns toward the present by three rows.
        assert_eq!(top_row(&view, cx), scrolled + 3);
    }

    // Summary: For a child with mouse tracking enabled, a click is reported as a cell with the
    // top-left of the rendering area as the origin.
    #[gpui::test]
    fn click_is_reported_in_cell_coordinates(cx: &mut TestAppContext) {
        // Arrange: Enable tracking and the SGR format, and start a child that takes eighteen bytes.
        let script = hex_dump_script("printf '\\033[?1000h\\033[?1006h';", 18);
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");
        let position = point(px(CELL_WIDTH * 2.0 + 1.0), px(CELL_HEIGHT * 2.0 + 1.0));

        // Act: Left-click the cell at `x` = 2, `y` = 2.
        cx.simulate_click(position, Modifiers::none());

        // Assert: The press arrives as ESC [ < 0 ; 3 ; 3 M, and the release arrives with the same
        // column and row, ending in m.
        assert_screen_shows(
            &view,
            cx,
            "1b 5b 3c 30 3b 33 3b 33 4d 1b 5b 3c 30 3b 33 3b 33 6d",
        );
    }

    // Summary: When the theme global changes, the terminal's default foreground and background
    // become the new theme's values, and a background that a program changed with OSC 11 remains.
    #[gpui::test]
    fn theme_change_replaces_the_default_colors_and_keeps_osc_overrides(cx: &mut TestAppContext) {
        // Arrange: Open a terminal with the dusk theme.
        let (view, cx) = open_terminal(cx, "exec sleep 60");
        let dusk = Theme::DUSK.terminal.default_colors();
        let dawn = Theme::DAWN.terminal.default_colors();
        assert_eq!(
            view.read_with(cx, |view, _| view.effective_colors()),
            (dusk.foreground, dusk.background)
        );

        // Act: Put the dawn theme in the global.
        cx.update(|_, cx| cx.set_global(Theme::DAWN));
        cx.run_until_parked();

        // Assert: The default foreground and background are the dawn values.
        assert_eq!(
            view.read_with(cx, |view, _| view.effective_colors()),
            (dawn.foreground, dawn.background)
        );

        // Arrange: Put it in the state where a program changed the background with OSC 11.
        let osc = Rgb {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        };
        view.read_with(cx, |view, _| {
            view.session
                .with_terminal_mut(|terminal| terminal.write(b"\x1b]11;rgb:11/22/33\x07"))
        });

        // Act: Switch back to the dusk theme.
        cx.update(|_, cx| cx.set_global(Theme::DUSK));
        cx.run_until_parked();

        // Assert: The foreground becomes the dusk value, and the background stays the color changed
        // with OSC 11.
        assert_eq!(
            view.read_with(cx, |view, _| view.effective_colors()),
            (dusk.foreground, osc)
        );
    }

    // Summary: Turning the wheel on the primary screen moves the scrollback.
    #[gpui::test]
    fn wheel_scrolls_viewport_on_primary_screen(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints 200 lines and waits, and read the number of the first
        // row.
        let script =
            "i=0; while [ $i -lt 200 ]; do echo L$i; i=$((i+1)); done; printf DONE; sleep 60";
        let (view, cx) = open_terminal(cx, script);
        assert_screen_shows(&view, cx, "DONE");
        let top_row = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| -> i32 {
            let plan = view.update(cx, |view, _| view.current_plan().unwrap());
            let run = plan.runs.iter().find(|run| run.row == 0).unwrap();
            run.text.trim_start_matches('L').trim().parse().unwrap()
        };
        let before = top_row(&view, cx);

        // Act: Turn the wheel up by three rows.
        cx.simulate_event(scroll_event(3.0, false));

        // Assert: The first row moves into the past by three rows.
        assert_eq!(top_row(&view, cx), before - 3);
    }

    // Summary: When there is no mouse reporting on the alternate screen, the wheel is sent as arrow
    // keys.
    #[gpui::test]
    fn wheel_sends_arrows_on_alternate_screen(cx: &mut TestAppContext) {
        // Arrange: Enter the alternate screen and start a child that takes six bytes.
        let (view, cx) = open_terminal(cx, &hex_dump_script("printf '\\033[?1049h';", 6));
        assert_screen_shows(&view, cx, "READY");

        // Act: Turn the wheel up by two rows.
        cx.simulate_event(scroll_event(2.0, false));

        // Assert: The child receives the up arrow twice (1b 5b 41 1b 5b 41).
        assert_screen_shows(&view, cx, "1b 5b 41 1b 5b 41");
    }

    // Summary: When mouse reporting is enabled, the wheel is sent as reports for buttons 64 and 65.
    #[gpui::test]
    fn wheel_is_reported_when_mouse_tracking_is_on(cx: &mut TestAppContext) {
        // Arrange: Enable tracking and the SGR format, and start a child that takes twenty bytes.
        let script = hex_dump_script("printf '\\033[?1000h\\033[?1006h';", 20);
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");

        // Act: Turn the wheel up by one row and down by one row.
        cx.simulate_event(scroll_event(1.0, false));
        cx.simulate_event(scroll_event(-1.0, false));

        // Assert: The child receives the reports for button 64 (up) and 65 (down) at SGR
        // column 2 (1-based), row 1 (1-based).
        assert_screen_shows(
            &view,
            cx,
            "1b 5b 3c 36 34 3b 32 3b 31 4d 1b 5b 3c 36 35 3b 32 3b 31 4d",
        );
    }

    // Summary: When the window size changes, the child's PTY size also becomes the new rows and
    // columns.
    #[gpui::test]
    fn window_resize_resizes_child(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints its size when it receives SIGWINCH.
        let script = "trap 'stty size' WINCH; printf READY; while :; do sleep 0.05; done";
        let (view, cx) = open_terminal(cx, script);
        assert_screen_shows(&view, cx, "READY");

        // Act: Make the window a size of 50 columns by 10 rows.
        cx.simulate_resize(size(px(CELL_WIDTH * 50.0), px(CELL_HEIGHT * 10.0)));

        // Assert: The child reports 10 rows by 50 columns.
        assert_screen_shows(&view, cx, "10 50");
    }

    const TEXT_SCRIPT: &str = "printf 'hello world\\nsecond line\\nREADY'; sleep 60";

    fn cell_point(col: u16, row: u16, right_side: bool) -> Point<Pixels> {
        let x = f32::from(col) * CELL_WIDTH + if right_side { CELL_WIDTH * 0.75 } else { 1.0 };
        point(px(x), px(f32::from(row) * CELL_HEIGHT + 1.0))
    }

    fn drag_cells(
        cx: &mut VisualTestContext,
        from: (u16, u16),
        to: (u16, u16),
        modifiers: Modifiers,
    ) {
        let start = cell_point(from.0, from.1, false);
        let end = cell_point(to.0, to.1, true);
        hold_modifiers(cx, modifiers);
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), modifiers);
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, modifiers);
        hold_modifiers(cx, Modifiers::none());
    }

    fn hold_modifiers(cx: &mut VisualTestContext, modifiers: Modifiers) {
        cx.simulate_event(gpui::ModifiersChangedEvent {
            modifiers,
            capslock: gpui::Capslock { on: false },
        });
    }

    fn selected_text(view: &Entity<TerminalView>, cx: &VisualTestContext) -> Option<String> {
        view.read_with(cx, |view, _| {
            view.session
                .with_terminal(|terminal| terminal.selected_text().unwrap())
        })
    }

    // Summary: The range selected by dragging becomes the terminal's selection and the highlighted
    // range in the rendering plan.
    #[gpui::test]
    fn drag_selects_and_plans_highlight(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");

        // Act: Drag `x` = 0 to 4 at `y` = 0.
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());

        // Assert: The terminal has a selection of "hello", and the rendering plan has a range of
        // five cells from `y` = 0, `x` = 0.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
        let plan = view.update(cx, |view, _| view.current_plan().unwrap());
        assert_eq!(
            plan.selection,
            [SelectionSpan {
                row: 0,
                col: 0,
                cols: 5
            }]
        );
    }

    // Summary: The text selected with Cmd+C goes onto the clipboard, and the selection remains.
    #[gpui::test]
    fn cmd_c_copies_selection_and_keeps_it(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines, select "hello", and put a different
        // string on the clipboard.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        set_clipboard(cx, "before");

        // Act: Press Cmd+C.
        cx.simulate_keystrokes("cmd-c");

        // Assert: The clipboard is "hello", and the selection remains.
        assert_eq!(clipboard_text(cx).as_deref(), Some("hello"));
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
    }

    // Summary: The ground of the selected text is drawn with the opaque `selection.terminal_text`,
    // through which the cell background does not show.
    #[gpui::test]
    fn selection_is_painted_with_the_opaque_terminal_color(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");

        // Act: Select "hello" and redraw.
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        // Assert: A rectangle in the opaque selection color is drawn, and the rectangle of
        // `selection.text`, whose ground is see-through, is not drawn.
        let painted: Vec<Hsla> = cx.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .filter_map(|quad| quad.background.as_solid())
                .collect()
        });
        assert!(painted.contains(&Hsla::from(Theme::DUSK.selection.terminal_text)));
        assert!(!painted.contains(&Hsla::from(Theme::DUSK.selection.text)));
    }

    // Summary: Cmd+C with no selection does not change the clipboard and sends nothing to the
    // child.
    #[gpui::test]
    fn cmd_c_without_selection_does_nothing(cx: &mut TestAppContext) {
        // Arrange: Start a child that takes one byte and put a string on the clipboard.
        let (view, cx) = open_terminal(cx, &hex_dump_script("", 1));
        assert_screen_shows(&view, cx, "READY");
        set_clipboard(cx, "before");

        // Act: Press Cmd+C and then press x.
        cx.simulate_keystrokes("cmd-c");
        cx.simulate_keystrokes("x");

        // Assert: The clipboard is unchanged, and the first byte the child received is x (78).
        assert_screen_shows(&view, cx, "78");
        assert_eq!(clipboard_text(cx).as_deref(), Some("before"));
    }

    // Summary: A double-click selects a word and a triple-click selects a row.
    #[gpui::test]
    fn double_and_triple_click_select_word_and_line(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        let on_world = cell_point(7, 0, false);

        // Act: Click twice on "world" at `y` = 0.
        cx.simulate_click(on_world, Modifiers::none());
        cx.simulate_click(on_world, Modifiers::none());

        // Assert: The word "world" is selected.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("world"));

        // Act: Click once more.
        cx.simulate_click(on_world, Modifiers::none());

        // Assert: The row at `y` = 0 is selected.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello world"));
    }

    // Summary: Dragging while holding Option selects a rectangle.
    #[gpui::test]
    fn option_drag_selects_a_rectangle(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        let option = Modifiers {
            alt: true,
            ..Modifiers::none()
        };

        // Act: Drag with Option held from `x` = 0, `y` = 0 to `x` = 4, `y` = 1.
        drag_cells(cx, (0, 0), (4, 1), option);

        // Assert: Only `x` = 0 to 4 in each row is selected.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello\nsecon"));
    }

    // Summary: For a child that asks for mouse reports, an ordinary drag arrives as reports, and no
    // selection is made.
    #[gpui::test]
    fn plain_drag_is_reported_to_mouse_tracking_child(cx: &mut TestAppContext) {
        // Arrange: Enable tracking and the SGR format, and start a child that takes eighteen bytes.
        let script = hex_dump_script("printf '\\033[?1000h\\033[?1006h';", 18);
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");

        // Act: Drag without Shift from `x` = 0, `y` = 0 to `x` = 4, `y` = 0.
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());

        // Assert: The child receives the SGR press and release reports at column 1 (1-based) and
        // column 5 (1-based), and there is no selection.
        assert_screen_shows(
            &view,
            cx,
            "1b 5b 3c 30 3b 31 3b 31 4d 1b 5b 3c 30 3b 35 3b 31 6d",
        );
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: Even on a child that asks for mouse reports, dragging with Shift held can select,
    // and nothing is sent to the child.
    #[gpui::test]
    fn shift_drag_selects_while_child_tracks_mouse(cx: &mut TestAppContext) {
        // Arrange: Enable tracking and the SGR format, and start a child that takes one byte.
        let script = hex_dump_script("printf '\\033[?1000h\\033[?1006h';", 1);
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };

        // Act: Hold Shift and drag over "READY".
        drag_cells(cx, (0, 0), (4, 0), shift);

        // Assert: "READY" is selected.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("READY"));

        // Act: Press x.
        cx.simulate_keystrokes("x");

        // Assert: The first byte the child received is x (78).
        assert_screen_shows(&view, cx, "78");
    }

    // Summary: Shift+click extends the current selection to the clicked position, keeping its
    // start.
    #[gpui::test]
    fn shift_click_extends_selection(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines and select `x` = 0 to 4 at `y` = 0.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };

        // Act: Shift+click at `x` = 10, `y` = 0.
        cx.simulate_click(cell_point(10, 0, false), shift);

        // Assert: The start stays, and the selection extends to `x` = 10.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello world"));
    }

    // Summary: Cmd+A selects everything on the screen.
    #[gpui::test]
    fn cmd_a_selects_everything(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");

        // Act: Press Cmd+A.
        cx.simulate_keystrokes("cmd-a");

        // Assert: All three rows are selected.
        assert_eq!(
            selected_text(&view, cx).as_deref(),
            Some("hello world\nsecond line\nREADY")
        );
    }

    // Summary: Typing either a character key or Enter clears the selection.
    #[gpui::test]
    fn typing_clears_selection(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines and select everything.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        cx.simulate_keystrokes("cmd-a");
        assert!(selected_text(&view, cx).is_some());

        // Act: Type x.
        cx.simulate_keystrokes("x");

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);

        // Act: Select everything again and press Enter.
        cx.simulate_keystrokes("cmd-a");
        assert!(selected_text(&view, cx).is_some());
        cx.simulate_keystrokes("enter");

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: An ordinary click outside the selection clears the selection.
    #[gpui::test]
    fn click_outside_selection_clears_it(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines and select `x` = 0 to 4 at `y` = 0.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        assert!(selected_text(&view, cx).is_some());

        // Act: Click `y` = 2.
        cx.simulate_click(cell_point(3, 2, false), Modifiers::none());

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: After a release event is missed, a move with no button pressed does not extend the
    // selection.
    #[gpui::test]
    fn move_without_button_ends_selection_drag(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines, and select "hello" by dragging from `x` =
        // 0 to 4 at `y` = 0 while holding the button.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        cx.simulate_mouse_down(
            cell_point(0, 0, false),
            gpui::MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            cell_point(4, 0, true),
            Some(gpui::MouseButton::Left),
            Modifiers::none(),
        );
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));

        // Act: Move to `x` = 10 with no button, without the release event arriving.
        cx.simulate_mouse_move(cell_point(10, 0, true), None, Modifiers::none());

        // Assert: The selection stays "hello", and no drag state remains.
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
        assert!(!view.read_with(cx, |view, _| view.is_dragging_selection()));
    }

    // Summary: When a click without Shift is sent to a child that asks for mouse reports, the
    // existing selection is cleared.
    #[gpui::test]
    fn click_reported_to_mouse_tracking_child_clears_selection(cx: &mut TestAppContext) {
        // Arrange: Enable tracking and the SGR format, start a child that takes eighteen bytes, and
        // hold Shift to select "READY".
        let script = hex_dump_script("printf '\\033[?1000h\\033[?1006h';", 18);
        let (view, cx) = open_terminal(cx, &script);
        assert_screen_shows(&view, cx, "READY");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        drag_cells(cx, (0, 0), (4, 0), shift);
        assert_eq!(selected_text(&view, cx).as_deref(), Some("READY"));

        // Act: Click `x` = 2, `y` = 2 without Shift.
        cx.simulate_click(cell_point(2, 2, false), Modifiers::none());

        // Assert: The click is reported to the child, and the selection is cleared.
        assert_screen_shows(
            &view,
            cx,
            "1b 5b 3c 30 3b 33 3b 33 4d 1b 5b 3c 30 3b 33 3b 33 6d",
        );
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: Committing a composition clears the selection.
    #[gpui::test]
    fn committing_composed_text_clears_selection(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines and select "hello".
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Commit a character.
        commit(&mut handler, cx, "あ");

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: Starting a composition clears the selection.
    #[gpui::test]
    fn starting_composition_clears_selection(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines and select "hello".
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
        let mut handler = TerminalInputHandler { view: view.clone() };

        // Act: Start composing a character.
        mark_text(&mut handler, cx, "に");

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);
    }

    // Summary: Pasting clears the selection.
    #[gpui::test]
    fn pasting_clears_selection(cx: &mut TestAppContext) {
        // Arrange: Start a child that prints three lines, select "hello", and put a one-line string
        // on the clipboard.
        let (view, cx) = open_terminal(cx, TEXT_SCRIPT);
        assert_screen_shows(&view, cx, "READY");
        drag_cells(cx, (0, 0), (4, 0), Modifiers::none());
        assert_eq!(selected_text(&view, cx).as_deref(), Some("hello"));
        set_clipboard(cx, "abc");

        // Act: Press Cmd+V.
        cx.simulate_keystrokes("cmd-v");

        // Assert: The selection is cleared.
        assert_eq!(selected_text(&view, cx), None);
    }

    const SHELL_TITLE_ZSHRC: &str =
        "unsetopt PROMPT_SP\nPS1='READY> '\nprecmd() { print -Pn '\\e]2;%n@%m:%~\\a' }\n";

    fn open_zsh<'a>(
        cx: &'a mut TestAppContext,
        home: &Path,
    ) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
        fs::write(home.join(".zshrc"), SHELL_TITLE_ZSHRC).unwrap();
        let mut command = Command::new("/bin/zsh")
            .arg("-l")
            .env("HOME", home)
            .env("TERM", "xterm-256color")
            .with_shell_integration(home, None);
        command.cwd = Some(home.to_path_buf());
        open_command(cx, command, home.to_path_buf())
    }

    fn send(view: &Entity<TerminalView>, cx: &VisualTestContext, text: &str) {
        view.read_with(cx, |view, _| {
            view.session.write_input(text.as_bytes()).unwrap();
        });
    }

    fn sync_label(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
        view.update(cx, |view, cx| {
            view.sync_label(cx);
            view.label().to_owned()
        })
    }

    fn assert_label_becomes(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        expected: &str,
    ) {
        let mut label = String::new();
        assert!(
            test_wait::wait_until(|| {
                label = sync_label(view, cx);
                label == expected
            }),
            "the name did not become {expected:?} (now {label:?})"
        );
    }

    // Summary: The tab name for zsh is the current folder's name while waiting, changes on cd, and
    // does not show the title that the shell's configuration sends.
    #[gpui::test]
    fn zsh_label_is_folder_name_and_follows_cd(cx: &mut TestAppContext) {
        // Arrange: Open zsh with the integration in a HOME that holds a .zshrc that sets the title
        // at every prompt.
        let home = tempfile::tempdir().unwrap();
        let home_name = home
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (view, cx) = open_zsh(cx, home.path());

        // Assert: The name at the first prompt is the name of the folder where it started.
        assert_screen_shows(&view, cx, "READY>");
        assert_label_becomes(&view, cx, &home_name);

        // Act: Create a folder whose name contains a space and Japanese characters, and cd into it.
        send(&view, cx, "mkdir -p 'a b/日本 語' && cd 'a b/日本 語'\n");

        // Assert: The name is that folder's name.
        assert_label_becomes(&view, cx, "日本 語");

        // Assert: The tooltip is that folder's absolute path and does not contain the shell's
        // title.
        let tooltip = view.read_with(cx, |view, _| view.tooltip());
        assert!(tooltip.ends_with("/a b/日本 語"), "{tooltip:?}");
        assert!(!tooltip.contains('@'), "{tooltip:?}");
    }

    // Summary: A directory that the shell reports is the current directory only after the shell has
    // marked a prompt, and the start directory is the current directory before that.
    #[gpui::test]
    fn current_dir_is_the_start_directory_until_a_prompt_is_marked(cx: &mut TestAppContext) {
        // Arrange: A shell that reports a directory other than the start directory, and marks a
        // prompt only after a line of input.
        let start = tempfile::tempdir().unwrap();
        let reported = tempfile::tempdir().unwrap();
        let script = format!(
            "printf '\\033]7;file://localhost{}\\007'; printf REPORTED; read line; \
             printf '\\033]133;A\\007'; printf MARKED; sleep 60",
            reported.path().display()
        );
        let command = Command::new("/bin/sh").arg("-c").arg(script);
        let (view, cx) = open_command(cx, command, start.path().to_path_buf());
        assert_screen_shows(&view, cx, "REPORTED");

        // Act: Read the current directory.
        let before = view.update(cx, |view, cx| view.current_dir(cx));

        // Assert: It is the start directory.
        assert_eq!(before, start.path());

        // Act: Let the shell mark a prompt.
        send(&view, cx, "\n");
        assert_screen_shows(&view, cx, "MARKED");
        let after = view.update(cx, |view, cx| view.current_dir(cx));

        // Assert: It is the reported directory.
        assert_eq!(after, reported.path());
    }

    // Summary: The current directory follows cd in zsh.
    #[gpui::test]
    fn current_dir_follows_cd(cx: &mut TestAppContext) {
        // Arrange: Open zsh with the integration and wait for the first prompt.
        let home = tempfile::tempdir().unwrap();
        let (view, cx) = open_zsh(cx, home.path());
        assert_screen_shows(&view, cx, "READY>");

        // Act: Create a folder whose name contains a space and Japanese characters, and cd into it.
        send(&view, cx, "mkdir -p 'a b/日本 語' && cd 'a b/日本 語'\n");

        // Assert: The directory becomes that folder.
        let mut now = PathBuf::new();
        assert!(
            test_wait::wait_until(|| {
                now = view.update(cx, |view, cx| view.current_dir(cx));
                now.ends_with("a b/日本 語")
            }),
            "the directory did not follow cd (now {now:?})"
        );
    }

    // Summary: While a command runs in zsh, the title that was set or the command name becomes the
    // tab name, and it returns to the folder name when the command ends.
    #[gpui::test]
    fn zsh_label_shows_title_or_command_while_running(cx: &mut TestAppContext) {
        // Arrange: Open zsh with the integration and wait for the name at the first prompt.
        let home = tempfile::tempdir().unwrap();
        let home_name = home
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (view, cx) = open_zsh(cx, home.path());
        assert_screen_shows(&view, cx, "READY>");
        assert_label_becomes(&view, cx, &home_name);

        // Act: Run a command that sets a title and then sleeps.
        send(&view, cx, "printf '\\033]2;job-title\\007'; sleep 2\n");

        // Assert: While it runs, the title that was set is the name.
        assert_label_becomes(&view, cx, "job-title");

        // Assert: When it ends, the name returns to the folder name.
        assert_label_becomes(&view, cx, &home_name);

        // Act: Run a sleep that does not set a title.
        send(&view, cx, "sleep 2\n");

        // Assert: While it runs, the name is the command name, and when it ends, it returns to the
        // folder name.
        assert_label_becomes(&view, cx, "sleep");
        assert_label_becomes(&view, cx, &home_name);
    }

    fn wait_for_foreground_job(view: &Entity<TerminalView>, cx: &VisualTestContext, name: &str) {
        test_wait::assert_eventually(&format!("{name} did not come to the front"), || {
            view.read_with(cx, |view, _| view.job().as_deref() == Some(name))
        });
    }

    fn start_command_without_reading_label(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) {
        assert!(
            test_wait::wait_until(|| {
                view.update(cx, |view, cx| {
                    let started = view.apply_terminal_events();
                    if started {
                        view.reread_job_later(cx);
                    }
                    started
                })
            }),
            "the command start was not received"
        );
    }

    // Summary: After a command starts, the name is not re-read until `JOB_REREAD_DELAY` passes, and
    // once it passes, the name of a command with no output also appears.
    #[gpui::test]
    fn zsh_label_rereads_command_name_after_a_delay(cx: &mut TestAppContext) {
        // Arrange: Open zsh with the integration and wait for the name at the first prompt.
        let home = tempfile::tempdir().unwrap();
        let home_name = home
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (view, cx) = open_zsh(cx, home.path());
        assert_screen_shows(&view, cx, "READY>");
        assert_label_becomes(&view, cx, &home_name);
        send(&view, cx, "sleep 3\n");

        // Act: Receive only the command start and wait for sleep to move to the foreground. The
        // clock is not advanced.
        start_command_without_reading_label(&view, cx);
        wait_for_foreground_job(&view, cx, "sleep");
        cx.run_until_parked();

        // Assert: Even after sleep moves to the foreground, the name stays the folder name.
        let label = view.read_with(cx, |view, _| view.label().to_owned());
        assert_eq!(label, home_name);

        // Act: Advance by `JOB_REREAD_DELAY`.
        cx.executor().advance_clock(JOB_REREAD_DELAY);
        cx.run_until_parked();

        // Assert: The name is the command name.
        let label = view.read_with(cx, |view, _| view.label().to_owned());
        assert_eq!(label, "sleep");
    }

    // Summary: The command name is re-read 200ms after the command starts, and not before that.
    #[gpui::test]
    fn zsh_label_is_reread_200ms_after_the_command_starts(cx: &mut TestAppContext) {
        // Arrange: Open zsh with the integration, wait for the name at the first prompt, and then
        // start sleep.
        let home = tempfile::tempdir().unwrap();
        let home_name = home
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (view, cx) = open_zsh(cx, home.path());
        assert_screen_shows(&view, cx, "READY>");
        assert_label_becomes(&view, cx, &home_name);
        send(&view, cx, "sleep 3\n");

        // Act: Receive only the command start, wait for sleep to move to the foreground, and
        // advance the clock by 199ms.
        start_command_without_reading_label(&view, cx);
        wait_for_foreground_job(&view, cx, "sleep");
        cx.executor().advance_clock(Duration::from_millis(199));
        cx.run_until_parked();

        // Assert: At the point of advancing 199ms, the name is still the folder name.
        let label = view.read_with(cx, |view, _| view.label().to_owned());
        assert_eq!(label, home_name);

        // Act: Advance by another 2ms.
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();

        // Assert: The name is the command name.
        let label = view.read_with(cx, |view, _| view.label().to_owned());
        assert_eq!(label, "sleep");
    }

    // Summary: `TerminalEvent::LabelChanged` is emitted only when the name changes, and not on a
    // re-read where it does not change.
    #[gpui::test]
    fn label_change_emits_an_event_only_when_the_name_changes(cx: &mut TestAppContext) {
        // Arrange: Open an sh that sets a title and waits, and count `LabelChanged`.
        let (view, cx) =
            open_terminal(cx, "printf READY; printf '\\033]2;my-title\\007'; sleep 60");
        let changes = Rc::new(Cell::new(0));
        cx.update(|_, cx| {
            let changes = changes.clone();
            cx.subscribe(&view, move |_, event: &TerminalEvent, _| {
                if *event == TerminalEvent::LabelChanged {
                    changes.set(changes.get() + 1);
                }
            })
            .detach();
        });

        // Act: Re-read until the name becomes the title.
        assert_label_becomes(&view, cx, "my-title");

        // Assert: It was emitted once when it changed.
        assert_eq!(changes.get(), 1);

        // Act: Re-read once more with the name unchanged.
        sync_label(&view, cx);

        // Assert: The number of events does not grow.
        assert_eq!(changes.get(), 1);
    }
}
