//! Builds a selection from mouse operations, applies it to a terminal, and reads the selected text.

use std::ptr;
use std::time::Duration;

use ghostty_vt_sys as sys;

use crate::{Error, Terminal, check};

const REPEAT_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerSurface {
    pub cell_width: f32,
    pub cell_height: f32,
    pub surface_height: f32,
}

/// The pointer position in pixels, with the top-left of the terminal surface as the origin. Outside
/// the surface, values are negative or larger than the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autoscroll {
    None,
    Up,
    Down,
}

/// The range of selected columns within one row, inclusive at both ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSelection {
    pub start_x: u16,
    pub end_x: u16,
}

pub(crate) struct Gesture(sys::GhosttySelectionGesture);

impl Gesture {
    pub(crate) fn new() -> Result<Gesture, Error> {
        let mut raw: sys::GhosttySelectionGesture = ptr::null_mut();
        // SAFETY: Passes NULL (the default) as the allocator, and `raw` is a valid write
        // destination.
        check(unsafe { sys::ghostty_selection_gesture_new(ptr::null(), &mut raw) })?;
        Ok(Gesture(raw))
    }

    /// # Safety
    /// `terminal` must be the last terminal that used this gesture and must not have been freed
    /// yet. Do not use this gesture after calling this.
    pub(crate) unsafe fn free(&mut self, terminal: sys::GhosttyTerminal) {
        // SAFETY: `self.0` is the gesture created by `new`. The caller guarantees that `terminal`
        // is alive.
        unsafe { sys::ghostty_selection_gesture_free(self.0, terminal) };
    }
}

struct Event(sys::GhosttySelectionGestureEvent);

impl Event {
    fn new(kind: sys::GhosttySelectionGestureEventType) -> Result<Event, Error> {
        let mut raw: sys::GhosttySelectionGestureEvent = ptr::null_mut();
        // SAFETY: Passes NULL (the default) as the allocator, and `raw` is a valid write
        // destination.
        check(unsafe { sys::ghostty_selection_gesture_event_new(ptr::null(), &mut raw, kind) })?;
        Ok(Event(raw))
    }

    /// # Safety
    /// `T` must match the value type that `option` requires.
    unsafe fn set<T>(
        &mut self,
        option: sys::GhosttySelectionGestureEventOption,
        value: &T,
    ) -> Result<(), Error> {
        // SAFETY: `self.0` is a valid event, and `value` points to a `T`. The caller guarantees
        // that `T` matches `option`.
        check(unsafe {
            sys::ghostty_selection_gesture_event_set(self.0, option, (value as *const T).cast())
        })
    }

    fn set_ref(&mut self, grid_ref: &sys::GhosttyGridRef) -> Result<(), Error> {
        // SAFETY: The value type of `OPT_REF` is `GhosttyGridRef`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF,
                grid_ref,
            )
        }
    }

    fn set_position(&mut self, pointer: Pointer) -> Result<(), Error> {
        let position = sys::GhosttySurfacePosition {
            x: f64::from(pointer.x),
            y: f64::from(pointer.y),
        };
        // SAFETY: The value type of `OPT_POSITION` is `GhosttySurfacePosition`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_POSITION,
                &position,
            )
        }
    }

    fn set_repeat_distance(&mut self, pixels: f64) -> Result<(), Error> {
        // SAFETY: The value type of `OPT_REPEAT_DISTANCE` is `f64`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_DISTANCE,
                &pixels,
            )
        }
    }

    fn set_time(&mut self, time: Duration) -> Result<(), Error> {
        let nanos = time.as_nanos() as u64;
        // SAFETY: The value type of `OPT_TIME_NS` is `u64`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_TIME_NS,
                &nanos,
            )
        }
    }

    fn set_repeat_interval(&mut self, interval: Duration) -> Result<(), Error> {
        let nanos = interval.as_nanos() as u64;
        // SAFETY: The value type of `OPT_REPEAT_INTERVAL_NS` is `u64`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_INTERVAL_NS,
                &nanos,
            )
        }
    }

    fn set_rectangle(&mut self, rectangle: bool) -> Result<(), Error> {
        // SAFETY: The value type of `OPT_RECTANGLE` is `bool`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_RECTANGLE,
                &rectangle,
            )
        }
    }

    fn set_geometry(
        &mut self,
        geometry: &sys::GhosttySelectionGestureGeometry,
    ) -> Result<(), Error> {
        // SAFETY: The value type of `OPT_GEOMETRY` is `GhosttySelectionGestureGeometry`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_GEOMETRY,
                geometry,
            )
        }
    }

    fn set_viewport(&mut self, coordinate: &sys::GhosttyPointCoordinate) -> Result<(), Error> {
        // SAFETY: The value type of `OPT_VIEWPORT` is `GhosttyPointCoordinate`.
        unsafe {
            self.set(
                sys::GhosttySelectionGestureEventOption_GHOSTTY_SELECTION_GESTURE_EVENT_OPT_VIEWPORT,
                coordinate,
            )
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the event created by `new`, and it is freed here exactly once.
        unsafe { sys::ghostty_selection_gesture_event_free(self.0) };
    }
}

fn point(tag: sys::GhosttyPointTag, x: u16, y: u32) -> sys::GhosttyPoint {
    sys::GhosttyPoint {
        tag,
        value: sys::GhosttyPointValue {
            coordinate: sys::GhosttyPointCoordinate { x, y },
        },
    }
}

fn selection_with(
    start: sys::GhosttyGridRef,
    end: sys::GhosttyGridRef,
    rectangle: bool,
) -> sys::GhosttySelection {
    sys::GhosttySelection {
        start,
        end,
        rectangle,
    }
}

impl Terminal {
    fn grid_cells(&self) -> Result<(u16, u16), Error> {
        let cols = self.get_data::<u16>(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_COLS)?;
        let rows = self.get_data::<u16>(sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_ROWS)?;
        Ok((cols, rows))
    }

    fn clamped_viewport_cell(
        &self,
        surface: PointerSurface,
        pointer: Pointer,
    ) -> Result<(u16, u16), Error> {
        let (cols, rows) = self.grid_cells()?;
        let cell = |position: f32, size: f32, count: u16| -> u16 {
            let index = (position / size).floor().max(0.0) as u32;
            index.min(u32::from(count) - 1) as u16
        };
        Ok((
            cell(pointer.x, surface.cell_width, cols),
            cell(pointer.y, surface.cell_height, rows),
        ))
    }

    fn viewport_ref(&self, (col, row): (u16, u16)) -> Result<sys::GhosttyGridRef, Error> {
        // SAFETY: Every field is an integer or a raw pointer, so the all-zero bit pattern is a
        // valid value.
        let mut grid_ref: sys::GhosttyGridRef = unsafe { std::mem::zeroed() };
        // SAFETY: `self.raw` is a valid terminal, and `grid_ref` is a valid write destination.
        check(unsafe {
            sys::ghostty_terminal_grid_ref(
                self.raw,
                point(
                    sys::GhosttyPointTag_GHOSTTY_POINT_TAG_VIEWPORT,
                    col,
                    u32::from(row),
                ),
                &mut grid_ref,
            )
        })?;
        Ok(grid_ref)
    }

    fn geometry(
        &self,
        surface: PointerSurface,
    ) -> Result<sys::GhosttySelectionGestureGeometry, Error> {
        let (cols, _) = self.grid_cells()?;
        Ok(sys::GhosttySelectionGestureGeometry {
            columns: u32::from(cols),
            cell_width: surface.cell_width.round().max(1.0) as u32,
            padding_left: 0,
            screen_height: surface.surface_height.round().max(1.0) as u32,
        })
    }

    fn install_selection(&mut self, selection: &sys::GhosttySelection) -> Result<(), Error> {
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SELECTION,
            (selection as *const sys::GhosttySelection).cast(),
        )
    }

    pub fn clear_selection(&mut self) -> Result<(), Error> {
        self.set_option(
            sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SELECTION,
            ptr::null(),
        )
    }

    fn selection_snapshot(&self) -> Result<Option<sys::GhosttySelection>, Error> {
        // SAFETY: Every field is an integer, a raw pointer, or a bool, so the all-zero bit pattern
        // is a valid value.
        let mut selection: sys::GhosttySelection = unsafe { std::mem::zeroed() };
        // SAFETY: The output type of `SELECTION` is `GhosttySelection`.
        let result = unsafe {
            sys::ghostty_terminal_get(
                self.raw,
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SELECTION,
                (&mut selection as *mut sys::GhosttySelection).cast(),
            )
        };
        match check(result) {
            Ok(()) => Ok(Some(selection)),
            Err(Error::NoValue) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn has_selection(&self) -> Result<bool, Error> {
        Ok(self.selection_snapshot()?.is_some())
    }

    /// Includes the scrollback.
    pub fn select_all(&mut self) -> Result<(), Error> {
        // SAFETY: Every field is an integer, a raw pointer, or a bool, so the all-zero bit pattern
        // is a valid value.
        let mut selection: sys::GhosttySelection = unsafe { std::mem::zeroed() };
        // SAFETY: `self.raw` is a valid terminal, and `selection` is a valid write destination.
        check(unsafe { sys::ghostty_terminal_select_all(self.raw, &mut selection) })?;
        self.install_selection(&selection)
    }

    /// `None` if there is no selection. Wrapped rows are joined back into one row, and trailing
    /// whitespace is trimmed.
    pub fn selected_text(&self) -> Result<Option<String>, Error> {
        let Some(selection) = self.selection_snapshot()? else {
            return Ok(None);
        };
        self.format(Some(&selection), true).map(Some)
    }

    fn apply_event(
        &mut self,
        gesture_event: &Event,
    ) -> Result<Option<sys::GhosttySelection>, Error> {
        // SAFETY: Every field is an integer, a raw pointer, or a bool, so the all-zero bit pattern
        // is a valid value.
        let mut selection: sys::GhosttySelection = unsafe { std::mem::zeroed() };
        // SAFETY: `self.raw`, `self.gesture`, and `gesture_event` are valid handles, and
        // `selection` is a valid write destination.
        let result = unsafe {
            sys::ghostty_selection_gesture_event(
                self.gesture.0,
                self.raw,
                gesture_event.0,
                &mut selection,
            )
        };
        match check(result) {
            Ok(()) => Ok(Some(selection)),
            Err(Error::NoValue) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `time` increases monotonically.
    pub fn selection_press(
        &mut self,
        surface: PointerSurface,
        pointer: Pointer,
        time: Duration,
    ) -> Result<(), Error> {
        let grid_ref = self.viewport_ref(self.clamped_viewport_cell(surface, pointer)?)?;
        let mut event = Event::new(
            sys::GhosttySelectionGestureEventType_GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_PRESS,
        )?;
        event.set_ref(&grid_ref)?;
        event.set_position(pointer)?;
        event.set_repeat_distance(f64::from(surface.cell_width))?;
        event.set_time(time)?;
        event.set_repeat_interval(REPEAT_INTERVAL)?;
        match self.apply_event(&event)? {
            Some(selection) => self.install_selection(&selection),
            None => self.clear_selection(),
        }
    }

    pub fn selection_drag(
        &mut self,
        surface: PointerSurface,
        pointer: Pointer,
        rectangle: bool,
    ) -> Result<(), Error> {
        let grid_ref = self.viewport_ref(self.clamped_viewport_cell(surface, pointer)?)?;
        let mut event = Event::new(
            sys::GhosttySelectionGestureEventType_GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_DRAG,
        )?;
        event.set_ref(&grid_ref)?;
        self.set_drag_options(&mut event, surface, pointer, rectangle)?;
        match self.apply_event(&event)? {
            Some(selection) => self.install_selection(&selection),
            None => Ok(()),
        }
    }

    fn set_drag_options(
        &self,
        event: &mut Event,
        surface: PointerSurface,
        pointer: Pointer,
        rectangle: bool,
    ) -> Result<(), Error> {
        event.set_position(pointer)?;
        event.set_rectangle(rectangle)?;
        event.set_geometry(&self.geometry(surface)?)
    }

    pub fn selection_release(
        &mut self,
        surface: PointerSurface,
        pointer: Pointer,
    ) -> Result<(), Error> {
        let grid_ref = self.viewport_ref(self.clamped_viewport_cell(surface, pointer)?)?;
        let mut event = Event::new(
            sys::GhosttySelectionGestureEventType_GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_RELEASE,
        )?;
        event.set_ref(&grid_ref)?;
        self.apply_event(&event).map(|_| ())
    }

    /// While a drag is outside the surface, call this from a timer. Each call scrolls by one row.
    pub fn selection_autoscroll_tick(
        &mut self,
        surface: PointerSurface,
        pointer: Pointer,
        rectangle: bool,
    ) -> Result<(), Error> {
        let (col, row) = self.clamped_viewport_cell(surface, pointer)?;
        let mut event = Event::new(sys::GhosttySelectionGestureEventType_GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_AUTOSCROLL_TICK)?;
        event.set_viewport(&sys::GhosttyPointCoordinate {
            x: col,
            y: u32::from(row),
        })?;
        self.set_drag_options(&mut event, surface, pointer, rectangle)?;
        match self.apply_event(&event)? {
            Some(selection) => self.install_selection(&selection),
            None => Ok(()),
        }
    }

    pub fn selection_autoscroll(&self) -> Result<Autoscroll, Error> {
        let mut autoscroll: sys::GhosttySelectionGestureAutoscroll =
            sys::GhosttySelectionGestureAutoscroll_GHOSTTY_SELECTION_GESTURE_AUTOSCROLL_NONE;
        // SAFETY: The output type of `AUTOSCROLL` is `GhosttySelectionGestureAutoscroll`.
        check(unsafe {
            sys::ghostty_selection_gesture_get(
                self.gesture.0,
                self.raw,
                sys::GhosttySelectionGestureData_GHOSTTY_SELECTION_GESTURE_DATA_AUTOSCROLL,
                (&mut autoscroll as *mut sys::GhosttySelectionGestureAutoscroll).cast(),
            )
        })?;
        Ok(match autoscroll {
            sys::GhosttySelectionGestureAutoscroll_GHOSTTY_SELECTION_GESTURE_AUTOSCROLL_UP => {
                Autoscroll::Up
            }
            sys::GhosttySelectionGestureAutoscroll_GHOSTTY_SELECTION_GESTURE_AUTOSCROLL_DOWN => {
                Autoscroll::Down
            }
            _ => Autoscroll::None,
        })
    }

    /// Moves the end of the current selection to the pointer's cell, keeping its start. Returns
    /// `false` and does nothing if there is no selection.
    pub fn extend_selection(
        &mut self,
        surface: PointerSurface,
        pointer: Pointer,
    ) -> Result<bool, Error> {
        let Some(current) = self.selection_snapshot()? else {
            return Ok(false);
        };
        let end = self.viewport_ref(self.clamped_viewport_cell(surface, pointer)?)?;
        let extended = selection_with(current.start, end, current.rectangle);
        self.install_selection(&extended)?;
        Ok(true)
    }
}

pub(crate) fn read_row_selection(
    iterator: sys::GhosttyRenderStateRowIterator,
) -> Result<Option<RowSelection>, Error> {
    let mut selection = sys::GhosttyRenderStateRowSelection {
        size: std::mem::size_of::<sys::GhosttyRenderStateRowSelection>(),
        start_x: 0,
        end_x: 0,
    };
    // SAFETY: `iterator` is positioned on a row, and the output type of `SELECTION` is
    // `GhosttyRenderStateRowSelection` with `size` initialized.
    let result = unsafe {
        sys::ghostty_render_state_row_get(
            iterator,
            sys::GhosttyRenderStateRowData_GHOSTTY_RENDER_STATE_ROW_DATA_SELECTION,
            (&mut selection as *mut sys::GhosttyRenderStateRowSelection).cast(),
        )
    };
    match check(result) {
        Ok(()) => Ok(Some(RowSelection {
            start_x: selection.start_x,
            end_x: selection.end_x,
        })),
        Err(Error::NoValue) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RenderState, TEST_COLORS};

    const CELL_WIDTH: f32 = 10.0;
    const CELL_HEIGHT: f32 = 20.0;
    const ROWS: u16 = 5;

    fn surface() -> PointerSurface {
        PointerSurface {
            cell_width: CELL_WIDTH,
            cell_height: CELL_HEIGHT,
            surface_height: CELL_HEIGHT * f32::from(ROWS),
        }
    }

    fn at(col: u16, row: u16) -> Pointer {
        Pointer {
            x: f32::from(col) * CELL_WIDTH + CELL_WIDTH / 2.0,
            y: f32::from(row) * CELL_HEIGHT + CELL_HEIGHT / 2.0,
        }
    }

    fn terminal_with(bytes: &str) -> Terminal {
        let mut terminal = Terminal::new(20, ROWS, &TEST_COLORS).unwrap();
        terminal.write(bytes.as_bytes());
        terminal
    }

    fn press_at(terminal: &mut Terminal, col: u16, row: u16, millis: u64) {
        terminal
            .selection_press(surface(), at(col, row), Duration::from_millis(millis))
            .unwrap();
    }

    fn release_at(terminal: &mut Terminal, col: u16, row: u16) {
        terminal.selection_release(surface(), at(col, row)).unwrap();
    }

    fn drag_to(terminal: &mut Terminal, col: u16, row: u16, rectangle: bool) {
        let mut pointer = at(col, row);
        pointer.x += CELL_WIDTH / 4.0;
        terminal
            .selection_drag(surface(), pointer, rectangle)
            .unwrap();
    }

    fn click_times(terminal: &mut Terminal, col: u16, row: u16, times: u64) {
        for index in 0..times {
            press_at(terminal, col, row, index * 100);
            release_at(terminal, col, row);
        }
    }

    // Summary: Clicking and dragging to another cell selects the cells in that range.
    #[test]
    fn dragging_selects_cells() {
        // Arrange: Create a terminal with a one-line string written.
        let mut terminal = terminal_with("hello world");

        // Assert: Nothing has been operated on, so there is no selection.
        assert_eq!(terminal.selected_text().unwrap(), None);

        // Act: Press at `x` = 0, `y` = 0, drag to `x` = 4, `y` = 0, and release.
        press_at(&mut terminal, 0, 0, 0);
        drag_to(&mut terminal, 4, 0, false);
        release_at(&mut terminal, 4, 0);

        // Assert: "hello" is selected, including both end cells.
        assert_eq!(terminal.selected_text().unwrap().as_deref(), Some("hello"));
    }

    // Summary: A double-click selects a word and a triple-click selects a row, and dragging extends
    // the selection in that unit.
    #[test]
    fn repeated_clicks_select_word_and_line() {
        // Arrange: Create a terminal with two rows written.
        let mut terminal = terminal_with("hello world\r\nsecond line");

        // Act: Click twice on "world" at `y` = 0.
        click_times(&mut terminal, 7, 0, 2);

        // Assert: The word "world" is selected.
        assert_eq!(terminal.selected_text().unwrap().as_deref(), Some("world"));

        // Act: Press for the third click.
        press_at(&mut terminal, 7, 0, 200);

        // Assert: The whole row at `y` = 0 is selected.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("hello world")
        );

        // Act: Drag to `y` = 1 without releasing.
        drag_to(&mut terminal, 3, 1, false);

        // Assert: The selection extends in units of rows up to the row at `y` = 1.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("hello world\nsecond line")
        );
    }

    // Summary: A run of Japanese characters is selected as one word by a double-click.
    #[test]
    fn double_click_selects_japanese_word() {
        // Arrange: Write a row with Japanese and English side by side.
        let mut terminal = terminal_with("日本語です abc");

        // Act: Click twice in the middle of the Japanese text (`x` = 3, the second cell of the
        // second, double-width character).
        click_times(&mut terminal, 3, 0, 2);

        // Assert: The Japanese text up to the space is selected.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("日本語です")
        );
    }

    // Summary: Dragging with the rectangle option selects only the same column range in each row.
    #[test]
    fn rectangle_drag_selects_a_block() {
        // Arrange: Create a terminal with three rows written.
        let mut terminal = terminal_with("abcdef\r\nghijkl\r\nmnopqr");

        // Act: Drag as a rectangle from `x` = 1, `y` = 0 to `x` = 3, `y` = 1.
        press_at(&mut terminal, 1, 0, 0);
        drag_to(&mut terminal, 3, 1, true);

        // Assert: Only `x` = 1 to 3 in each row is selected.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("bcd\nhij")
        );

        // Act: Drag again to the same position without the rectangle option.
        drag_to(&mut terminal, 3, 1, false);

        // Assert: The result is a contiguous range from the rest of the row at `y` = 0 to the start
        // of the row at `y` = 1.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("bcdef\nghij")
        );
    }

    // Summary: A single click outside the selection clears the selection.
    #[test]
    fn single_click_clears_selection() {
        // Arrange: Create a terminal with a range selected.
        let mut terminal = terminal_with("hello world");
        press_at(&mut terminal, 0, 0, 0);
        drag_to(&mut terminal, 4, 0, false);
        release_at(&mut terminal, 4, 0);

        // Act: Click a distant cell after waiting a while.
        press_at(&mut terminal, 10, 0, 5_000);
        release_at(&mut terminal, 10, 0);

        // Assert: The selection is gone.
        assert!(!terminal.has_selection().unwrap());
    }

    // Summary: Extending the selection to an end point moves only the end while keeping the start,
    // and does nothing when there is no selection.
    #[test]
    fn extend_moves_only_the_end() {
        // Arrange: Create a terminal with one row written and nothing selected yet.
        let mut terminal = terminal_with("hello world foo");

        // Assert: With no selection, nothing is extended and no selection is created.
        assert!(!terminal.extend_selection(surface(), at(10, 0)).unwrap());
        assert!(!terminal.has_selection().unwrap());

        // Act: Select `x` = 0 to 4, then extend to `x` = 10.
        press_at(&mut terminal, 0, 0, 0);
        drag_to(&mut terminal, 4, 0, false);
        release_at(&mut terminal, 4, 0);
        let extended = terminal.extend_selection(surface(), at(10, 0)).unwrap();

        // Assert: The selection is extended, keeping the start at `x` = 0 and covering up to `x` =
        // 10.
        assert!(extended);
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("hello world")
        );
    }

    // Summary: Selecting all selects everything including the scrollback, and clearing removes the
    // selection.
    #[test]
    fn select_all_covers_scrollback_and_can_be_cleared() {
        // Arrange: Create a terminal with more rows written than fit on the screen.
        let lines: Vec<String> = (0..8).map(|i| format!("line{i}")).collect();
        let mut terminal = terminal_with(&lines.join("\r\n"));

        // Act: Select all.
        terminal.select_all().unwrap();

        // Assert: All rows are selected, including those that scrolled off the screen.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some(lines.join("\n").as_str())
        );

        // Act: Clear the selection.
        terminal.clear_selection().unwrap();

        // Assert: The selection is gone.
        assert!(!terminal.has_selection().unwrap());
    }

    // Summary: A wrapped row is joined back into one row in the selected text.
    #[test]
    fn wrapped_line_is_joined_in_selected_text() {
        // Arrange: Write one row longer than 20 columns so that it wraps.
        let mut terminal = terminal_with("abcdefghijklmnopqrstuvwxyz");

        // Act: Select everything.
        terminal.select_all().unwrap();

        // Assert: The result is one row without line breaks.
        assert_eq!(
            terminal.selected_text().unwrap().as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz")
        );
    }

    // Summary: The range of selected columns in each row can be read from the render state, and
    // rows outside the selection are `None`.
    #[test]
    fn frame_reports_selected_columns_per_row() {
        // Arrange: Write two rows and select `x` = 2 to 4 at `y` = 0.
        let mut terminal = terminal_with("hello\r\nworld");
        press_at(&mut terminal, 2, 0, 0);
        drag_to(&mut terminal, 4, 0, false);
        let mut state = RenderState::new().unwrap();

        // Act: Update the render state and read the frame.
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();

        // Assert: Only `y` = 0 has a range, and the other rows are `None`.
        let expected = vec![
            Some(RowSelection {
                start_x: 2,
                end_x: 4,
            }),
            None,
            None,
            None,
            None,
        ];
        assert_eq!(frame.selection, expected);

        // Act: Clear the selection and read again.
        terminal.clear_selection().unwrap();
        state.update(&terminal).unwrap();

        // Assert: No row has a range.
        assert!(state.frame().unwrap().selection.is_empty());
    }

    // Summary: Dragging below the surface requests downward autoscroll, a tick extends the
    // selection to the next row, and moving back inside stops the request.
    #[test]
    fn dragging_below_the_surface_requests_downward_autoscroll() {
        // Arrange: Create a terminal with scrollback, scroll the view to the top, and press at the
        // start.
        let lines: Vec<String> = (0..12).map(|i| format!("line{i}")).collect();
        let mut terminal = terminal_with(&lines.join("\r\n"));
        terminal.scroll_viewport(-100);
        press_at(&mut terminal, 0, 0, 0);

        // Assert: While inside the surface, no autoscroll is requested.
        assert_eq!(terminal.selection_autoscroll().unwrap(), Autoscroll::None);

        // Act: Drag to outside, below the surface.
        let below = Pointer {
            x: CELL_WIDTH * 5.0 + 8.0,
            y: CELL_HEIGHT * f32::from(ROWS) + 30.0,
        };
        terminal.selection_drag(surface(), below, false).unwrap();

        // Assert: Downward autoscroll is requested.
        assert_eq!(terminal.selection_autoscroll().unwrap(), Autoscroll::Down);

        // Act: Send one tick.
        terminal
            .selection_autoscroll_tick(surface(), below, false)
            .unwrap();

        // Assert: The selection has extended to the end of the row after the first five rows (the
        // one with the text `line5`).
        let text = terminal.selected_text().unwrap().unwrap();
        assert!(text.ends_with("line4\nline5"), "{text}");

        // Act: Move back inside the surface.
        terminal.selection_drag(surface(), at(3, 2), false).unwrap();

        // Assert: Autoscroll is no longer requested.
        assert_eq!(terminal.selection_autoscroll().unwrap(), Autoscroll::None);
    }
}
