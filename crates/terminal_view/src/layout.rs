use ghostty_vt::{Cell, CellWidth, CursorStyle, Frame, Rgb, Underline};
use unicode_width::UnicodeWidthChar;

const FAINT_ALPHA: f32 = 0.5;
const BLANK: &str = " ";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UnderlineKind {
    None,
    Straight,
    Wavy,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub fg: Rgb,
    pub fg_alpha: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: UnderlineKind,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Background {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
    pub color: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionSpan {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
}

/// `cols` is the number of cells this run covers (a double-width character is two cells).
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
    pub text: String,
    pub style: TextStyle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CursorShape {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
    pub style: CursorStyle,
    pub color: Rgb,
    /// The character to redraw in the background color on top of the block cursor.
    pub glyph: Option<TextRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposedChar {
    pub ch: char,
    pub cols: u16,
}

/// `chars` are placed in order starting from `y` = `row` and `x` = `col`. Characters that go past
/// the end of the row are not included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionPlan {
    pub row: u16,
    pub col: u16,
    pub chars: Vec<ComposedChar>,
}

/// The range of the underline drawn under the characters being composed. The position and width are
/// in cells, and `y` and `x` are 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderlineSpan {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
}

impl CompositionPlan {
    /// Combines the widths of all the characters in the plan into one unbroken range. `None` if not
    /// even one character fits.
    pub fn underline_span(&self) -> Option<UnderlineSpan> {
        let cols: u16 = self.chars.iter().map(|c| c.cols).sum();
        (cols > 0).then_some(UnderlineSpan {
            row: self.row,
            col: self.col,
            cols,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub background: Rgb,
    pub foreground: Rgb,
    pub backgrounds: Vec<Background>,
    pub selection: Vec<SelectionSpan>,
    pub runs: Vec<TextRun>,
    /// `None` when the cursor is hidden or composition is in progress.
    pub cursor: Option<CursorShape>,
    /// The cursor's (`y`, `x`), both 0-based. `Some` even when the cursor is hidden, as long as it
    /// is inside the screen.
    pub cursor_cell: Option<(u16, u16)>,
    pub composition: Option<CompositionPlan>,
}

/// Returns 1 for a zero-width character.
pub fn composed_cols(ch: char) -> u16 {
    if ch.width() == Some(2) { 2 } else { 1 }
}

fn composition_plan(frame: &Frame, text: &str) -> Option<CompositionPlan> {
    let cursor = frame.cursor?;
    let mut remaining = frame.cols.saturating_sub(cursor.x);
    let mut chars = Vec::new();
    for ch in text.chars() {
        let cols = composed_cols(ch);
        if cols > remaining {
            break;
        }
        remaining -= cols;
        chars.push(ComposedChar { ch, cols });
    }
    Some(CompositionPlan {
        row: cursor.y,
        col: cursor.x,
        chars,
    })
}

pub fn layout(frame: &Frame, composition: Option<&str>) -> Plan {
    let mut backgrounds = Vec::new();
    let mut runs = Vec::new();
    for row in 0..frame.rows {
        let mut background: Option<Background> = None;
        let mut run: Option<TextRun> = None;
        for col in 0..frame.cols {
            let Some(cell) = frame.cell(col, row) else {
                continue;
            };
            push_background(&mut backgrounds, &mut background, frame, cell, row, col);
            push_text(&mut runs, &mut run, frame, cell, row, col);
        }
        backgrounds.extend(background);
        runs.extend(run);
    }
    let composition = composition.and_then(|text| composition_plan(frame, text));
    let cursor = frame
        .cursor
        .filter(|cursor| cursor.visible && composition.is_none())
        .map(|cursor| cursor_shape(frame, cursor));
    Plan {
        background: frame.default_bg,
        foreground: frame.default_fg,
        backgrounds,
        selection: selection_spans(frame),
        runs,
        cursor,
        cursor_cell: frame.cursor.map(|cursor| (cursor.y, cursor.x)),
        composition,
    }
}

fn selection_spans(frame: &Frame) -> Vec<SelectionSpan> {
    frame
        .selection
        .iter()
        .zip(0..frame.rows)
        .filter_map(|(range, row)| {
            let range = (*range)?;
            Some(SelectionSpan {
                row,
                col: range.start_x,
                cols: range.end_x.saturating_sub(range.start_x) + 1,
            })
        })
        .collect()
}

fn effective_bg(frame: &Frame, cell: &Cell) -> Option<Rgb> {
    let color = if cell.flags.inverse {
        Some(cell.fg.unwrap_or(frame.default_fg))
    } else {
        cell.bg
    };
    color.filter(|color| *color != frame.default_bg)
}

fn effective_fg(frame: &Frame, cell: &Cell) -> Rgb {
    if cell.flags.inverse {
        cell.bg.unwrap_or(frame.default_bg)
    } else {
        cell.fg.unwrap_or(frame.default_fg)
    }
}

fn text_style(frame: &Frame, cell: &Cell) -> TextStyle {
    TextStyle {
        fg: effective_fg(frame, cell),
        fg_alpha: if cell.flags.faint { FAINT_ALPHA } else { 1.0 },
        bold: cell.flags.bold,
        italic: cell.flags.italic,
        underline: match cell.underline {
            Underline::None => UnderlineKind::None,
            Underline::Curly => UnderlineKind::Wavy,
            Underline::Single | Underline::Double | Underline::Dotted | Underline::Dashed => {
                UnderlineKind::Straight
            }
        },
        strikethrough: cell.flags.strikethrough,
    }
}

fn push_background(
    backgrounds: &mut Vec<Background>,
    current: &mut Option<Background>,
    frame: &Frame,
    cell: &Cell,
    row: u16,
    col: u16,
) {
    let Some(color) = effective_bg(frame, cell) else {
        backgrounds.extend(current.take());
        return;
    };
    match current {
        Some(open) if open.color == color => open.cols += 1,
        _ => {
            backgrounds.extend(current.take());
            *current = Some(Background {
                row,
                col,
                cols: 1,
                color,
            });
        }
    }
}

fn drawn_text(cell: &Cell, style: &TextStyle) -> Option<String> {
    if cell.flags.invisible || matches!(cell.width, CellWidth::SpacerTail | CellWidth::SpacerHead) {
        return None;
    }
    let decorated = style.underline != UnderlineKind::None || style.strikethrough;
    match cell.text.as_str() {
        "" | BLANK if !decorated => None,
        "" => Some(BLANK.to_owned()),
        text => Some(text.to_owned()),
    }
}

fn push_text(
    runs: &mut Vec<TextRun>,
    current: &mut Option<TextRun>,
    frame: &Frame,
    cell: &Cell,
    row: u16,
    col: u16,
) {
    let style = text_style(frame, cell);
    let Some(text) = drawn_text(cell, &style) else {
        runs.extend(current.take());
        return;
    };
    if cell.width == CellWidth::Wide {
        runs.extend(current.take());
        runs.push(TextRun {
            row,
            col,
            cols: 2,
            text,
            style,
        });
        return;
    }
    match current {
        Some(open) if open.style == style && open.col + open.cols == col => {
            open.text.push_str(&text);
            open.cols += 1;
        }
        _ => {
            runs.extend(current.take());
            *current = Some(TextRun {
                row,
                col,
                cols: 1,
                text,
                style,
            });
        }
    }
}

fn cursor_shape(frame: &Frame, cursor: ghostty_vt::Cursor) -> CursorShape {
    let glyph = match (cursor.style, frame.cell(cursor.x, cursor.y)) {
        (CursorStyle::Block, Some(cell)) => {
            let mut style = text_style(frame, cell);
            style.fg = frame.default_bg;
            drawn_text(cell, &style).map(|text| TextRun {
                row: cursor.y,
                col: cursor.x,
                cols: if cursor.wide { 2 } else { 1 },
                text,
                style,
            })
        }
        _ => None,
    };
    CursorShape {
        row: cursor.y,
        col: cursor.x,
        cols: if cursor.wide { 2 } else { 1 },
        style: cursor.style,
        color: frame.default_fg,
        glyph,
    }
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{RenderState, Terminal};

    use super::*;
    use ui::theme::Theme;

    fn plan_after_writing(cols: u16, rows: u16, bytes: &str) -> (Plan, Frame) {
        let mut terminal =
            Terminal::new(cols, rows, &Theme::DUSK.terminal.default_colors()).unwrap();
        terminal.write(bytes.as_bytes());
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        let frame = state.frame().unwrap();
        (layout(&frame, None), frame)
    }

    fn plan_with_composition(cols: u16, rows: u16, bytes: &str, composition: &str) -> Plan {
        let mut terminal =
            Terminal::new(cols, rows, &Theme::DUSK.terminal.default_colors()).unwrap();
        terminal.write(bytes.as_bytes());
        let mut state = RenderState::new().unwrap();
        state.update(&terminal).unwrap();
        layout(&state.frame().unwrap(), Some(composition))
    }

    fn texts(plan: &Plan) -> Vec<(u16, u16, u16, &str)> {
        plan.runs
            .iter()
            .map(|run| (run.row, run.col, run.cols, run.text.as_str()))
            .collect()
    }

    // Summary: Adjacent cells with the same format are combined into one run.
    #[test]
    fn adjacent_cells_with_same_style_form_one_run() {
        // Act: Write three undecorated characters and call layout.
        let (plan, _) = plan_after_writing(10, 2, "abc");

        // Assert: It is one run covering three cells.
        assert_eq!(texts(&plan), [(0, 0, 3, "abc")]);
    }

    // Summary: Cells with different foreground colors become separate runs.
    #[test]
    fn different_colors_split_runs() {
        // Act: Write two red characters and then one green character.
        let (plan, frame) = plan_after_writing(10, 2, "\x1b[31mab\x1b[32mc");

        // Assert: It splits into two runs, and the foregrounds are the colors of the respective
        // cells.
        assert_eq!(texts(&plan), [(0, 0, 2, "ab"), (0, 2, 1, "c")]);
        assert_eq!(plan.runs[0].style.fg, frame.cells[0].fg.unwrap());
        assert_eq!(plan.runs[1].style.fg, frame.cells[2].fg.unwrap());
        assert_ne!(plan.runs[0].style.fg, plan.runs[1].style.fg);
    }

    // Summary: Differences in formats other than color, such as bold and italic, also split runs.
    #[test]
    fn different_attributes_split_runs() {
        // Act: Write one character each in this order: normal, bold, italic, and strikethrough.
        let (plan, _) = plan_after_writing(10, 2, "a\x1b[1mb\x1b[0m\x1b[3mc\x1b[0m\x1b[9md");

        // Assert: There are four runs, and each one has its attribute set.
        assert_eq!(plan.runs.len(), 4);
        assert!(plan.runs[1].style.bold);
        assert!(plan.runs[2].style.italic);
        assert!(plan.runs[3].style.strikethrough);
        assert!(!plan.runs[0].style.bold && !plan.runs[0].style.italic);
    }

    // Summary: An inverted cell swaps its foreground and background.
    #[test]
    fn inverse_swaps_foreground_and_background() {
        // Act: Write one character inverted with the default colors.
        let (plan, frame) = plan_after_writing(10, 2, "\x1b[7mX");

        // Assert: The foreground is the default background, and the background rectangle is the
        // default foreground color.
        assert_eq!(plan.runs[0].style.fg, frame.default_bg);
        assert_eq!(
            plan.backgrounds,
            [Background {
                row: 0,
                col: 0,
                cols: 1,
                color: frame.default_fg
            }]
        );
    }

    // Summary: Inverting a colored cell puts the original background in the foreground and the
    // original foreground in the background.
    #[test]
    fn inverse_swaps_explicit_colors() {
        // Act: Write one character inverted with a red foreground and a green background.
        let (plan, frame) = plan_after_writing(10, 2, "\x1b[31;42;7mX");

        // Assert: The foreground is the original background (green), and the background rectangle
        // is the original foreground (red).
        assert_eq!(plan.runs[0].style.fg, frame.cells[0].bg.unwrap());
        assert_eq!(plan.backgrounds[0].color, frame.cells[0].fg.unwrap());
    }

    // Summary: The SpacerTail cell of a double-width character does not enter a run.
    #[test]
    fn spacer_tail_is_not_in_any_run() {
        // Act: Write a double-width character followed by another character.
        let (plan, frame) = plan_after_writing(10, 2, "あa");

        // Assert: The double-width character is a run covering two cells, and a starts at `x` = 2.
        assert_eq!(frame.cells[1].width, CellWidth::SpacerTail);
        assert_eq!(texts(&plan), [(0, 0, 2, "あ"), (0, 2, 1, "a")]);
    }

    // Summary: Even with an underline, the SpacerTail cell of a double-width character does not
    // enter a run.
    #[test]
    fn underlined_spacer_tail_is_not_in_any_run() {
        // Act: Write a double-width character with an underline, followed by another character.
        let (plan, frame) = plan_after_writing(10, 2, "\x1b[4mあa");

        // Assert: The double-width character is a run covering two cells, and a starts at `x` = 2.
        assert_eq!(frame.cells[1].width, CellWidth::SpacerTail);
        assert_eq!(texts(&plan), [(0, 0, 2, "あ"), (0, 2, 1, "a")]);
    }

    // Summary: Even with an underline, the SpacerHead cell of a double-width character that wrapped
    // at the end of the row does not enter a run.
    #[test]
    fn underlined_spacer_head_is_not_in_any_run() {
        // Act: On a three-column screen, write two characters and a double-width character with an
        // underline.
        let (plan, frame) = plan_after_writing(3, 2, "\x1b[4mabあ");

        // Assert: The cell at the end of the row is a SpacerHead, `y` = 0 is a run of only ab, and
        // the double-width character appears at `y` = 1.
        assert_eq!(frame.cells[2].width, CellWidth::SpacerHead);
        assert_eq!(texts(&plan), [(0, 0, 2, "ab"), (1, 0, 2, "あ")]);
    }

    // Summary: Cells with no character and cells with a space break a run.
    #[test]
    fn blank_cells_split_runs() {
        // Act: Write characters with a space between them.
        let (plan, _) = plan_after_writing(10, 2, "a b");

        // Assert: It becomes two runs with the space between.
        assert_eq!(texts(&plan), [(0, 0, 1, "a"), (0, 2, 1, "b")]);
    }

    // Summary: An underlined space stays in a run so that the underline is visible.
    #[test]
    fn underlined_blank_is_kept() {
        // Act: Write characters with an underlined space between them.
        let (plan, _) = plan_after_writing(10, 2, "\x1b[4ma b");

        // Assert: One run contains the space, and the underline is straight.
        assert_eq!(texts(&plan), [(0, 0, 3, "a b")]);
        assert_eq!(plan.runs[0].style.underline, UnderlineKind::Straight);
    }

    // Summary: Underline kinds are divided into curly and other straight lines.
    #[test]
    fn underline_kinds_map_to_straight_or_wavy() {
        // Act: Write one character each, with a space between them, in this order: curly, double,
        // and dotted.
        let (plan, _) = plan_after_writing(10, 2, "\x1b[4:3ma\x1b[0m \x1b[4:2mb\x1b[0m \x1b[4:4mc");

        // Assert: a is curly, and b and c are straight.
        let kinds: Vec<_> = plan.runs.iter().map(|run| run.style.underline).collect();
        assert_eq!(
            kinds,
            [
                UnderlineKind::Wavy,
                UnderlineKind::Straight,
                UnderlineKind::Straight
            ]
        );
    }

    // Summary: Faint text halves the foreground opacity, and an invisible cell draws no character.
    #[test]
    fn faint_halves_alpha_and_invisible_is_not_drawn() {
        // Act: Write a faint character and an invisible character.
        let (plan, _) = plan_after_writing(10, 2, "\x1b[2ma\x1b[0m\x1b[8mb");

        // Assert: Only the faint run exists, and its opacity is 0.5.
        assert_eq!(texts(&plan), [(0, 0, 1, "a")]);
        assert_eq!(plan.runs[0].style.fg_alpha, 0.5);
    }

    // Summary: For backgrounds, adjacent cells of the same color become one rectangle, and the
    // default background is not drawn.
    #[test]
    fn backgrounds_merge_adjacent_cells_and_skip_default() {
        // Act: Write, in this order: two green cells, one red cell, one character with no
        // background, and one green cell.
        let (plan, frame) = plan_after_writing(10, 2, "\x1b[42m  \x1b[41m \x1b[0mx\x1b[42m ");

        // Assert: There are three rectangles, and none for the cell with the default background.
        let green = frame.cells[0].bg.unwrap();
        let red = frame.cells[2].bg.unwrap();
        let rect = |col, cols, color| Background {
            row: 0,
            col,
            cols,
            color,
        };
        assert_eq!(
            plan.backgrounds,
            [rect(0, 2, green), rect(2, 1, red), rect(4, 1, green)]
        );
    }

    // Summary: A cell that explicitly specifies the same color as the default background draws no
    // background.
    #[test]
    fn background_equal_to_default_is_skipped() {
        // Arrange: Write nothing and learn the default background.
        let (_, frame) = plan_after_writing(10, 2, "");
        let default_bg = frame.default_bg;

        // Act: Write with the same RGB as the default background specified as the background.
        let (plan, _) = plan_after_writing(
            10,
            2,
            &format!(
                "\x1b[48;2;{};{};{}mx",
                default_bg.r, default_bg.g, default_bg.b
            ),
        );

        // Assert: There is no rectangle.
        assert_eq!(plan.backgrounds, []);
    }

    // Summary: A block cursor fills the cell and redraws the character in the background color.
    #[test]
    fn block_cursor_redraws_glyph_in_background_color() {
        // Act: Write two characters and move the cursor back by one.
        let (plan, frame) = plan_after_writing(10, 2, "ab\x1b[1D");

        // Assert: The cursor is on the b cell, and b is redrawn in the default background color.
        let cursor = plan.cursor.unwrap();
        assert_eq!(
            (cursor.row, cursor.col, cursor.cols, cursor.style),
            (0, 1, 1, CursorStyle::Block)
        );
        assert_eq!(cursor.color, frame.default_fg);
        let glyph = cursor.glyph.unwrap();
        assert_eq!(glyph.text, "b");
        assert_eq!(glyph.style.fg, frame.default_bg);
    }

    // Summary: A block cursor on an empty cell does not redraw a character.
    #[test]
    fn block_cursor_on_empty_cell_has_no_glyph() {
        // Act: Call layout without writing anything.
        let (plan, _) = plan_after_writing(10, 2, "");

        // Assert: The cursor is at the top left, and there is no character.
        let cursor = plan.cursor.unwrap();
        assert_eq!((cursor.row, cursor.col), (0, 0));
        assert_eq!(cursor.glyph, None);
    }

    // Summary: A cursor on a double-width character is two cells wide, and a hidden cursor is not
    // drawn.
    #[test]
    fn cursor_covers_wide_character_and_can_be_hidden() {
        // Act: Write a double-width character and move the cursor back onto it.
        let (plan, _) = plan_after_writing(10, 2, "あ\x1b[2D");

        // Assert: The cursor is two cells wide, and the character is also redrawn as a run covering
        // two cells.
        let cursor = plan.cursor.unwrap();
        assert_eq!((cursor.col, cursor.cols), (0, 2));
        assert_eq!(cursor.glyph.unwrap().cols, 2);

        // Act: Hide the cursor.
        let (hidden, _) = plan_after_writing(10, 2, "\x1b[?25l");

        // Assert: The cursor is not drawn, but its position remains.
        assert_eq!(hidden.cursor, None);
        assert_eq!(hidden.cursor_cell, Some((0, 0)));
    }

    // Summary: Composing characters are placed on the same grid as confirmed ones, starting from
    // the cursor's cell, and the cursor is not drawn.
    #[test]
    fn composition_starts_at_cursor_with_wide_chars_in_two_cells() {
        // Act: After writing two characters, lay out a three-character composition (double-width,
        // single-width, double-width) at the cursor.
        let plan = plan_with_composition(10, 2, "ab", "にaほ");

        // Assert: They are placed from `y` = 0, `x` = 2 with widths 2, 1, and 2 in that order, the
        // cursor is not drawn, and `cursor_cell` stays (0, 2).
        let composition = plan.composition.unwrap();
        assert_eq!((composition.row, composition.col), (0, 2));
        assert_eq!(
            composition.chars,
            [
                ComposedChar { ch: 'に', cols: 2 },
                ComposedChar { ch: 'a', cols: 1 },
                ComposedChar { ch: 'ほ', cols: 2 },
            ]
        );
        assert_eq!(plan.cursor, None);
        assert_eq!(plan.cursor_cell, Some((0, 2)));
    }

    // Summary: The underline for composition is one line of the total width that entered the plan,
    // even across characters of different widths.
    #[test]
    fn composition_underline_spans_all_planned_cells() {
        // Act: After writing two characters (`x` = 2), compose the same three-character string and
        // read the underline range.
        let span = plan_with_composition(10, 2, "ab", "にaほ")
            .composition
            .unwrap()
            .underline_span();

        // Assert: From `y` = 0, `x` = 2, the width is 2 + 1 + 2 = 5 cells.
        assert_eq!(
            span,
            Some(UnderlineSpan {
                row: 0,
                col: 2,
                cols: 5
            })
        );
    }

    // Summary: The underline for composition cut at the end of a row covers only the widths that
    // fit, and is not drawn if not even one character fits.
    #[test]
    fn composition_underline_stops_at_cut_and_is_none_when_empty() {
        // Act: On a five-column screen, compose a three-character string of double-width characters
        // at `x` = 3 and one double-width character at `x` = 4, and read the underline ranges.
        let cut = plan_with_composition(5, 2, "abc", "あいう")
            .composition
            .unwrap();
        let empty = plan_with_composition(5, 2, "abcd", "あ")
            .composition
            .unwrap();

        // Assert: The former is two cells (at `x` = 3) covering only the first double-width
        // character, and the latter does not fit in the one remaining cell and is `None`.
        assert_eq!(
            cut.underline_span(),
            Some(UnderlineSpan {
                row: 0,
                col: 3,
                cols: 2
            })
        );
        assert_eq!(empty.underline_span(), None);
    }

    // Summary: Characters from the first one that does not fit in the cells remaining at the end of
    // the row are not included.
    #[test]
    fn composition_is_cut_at_end_of_row() {
        // Act: On a five-column screen, lay out a composition of three double-width characters from
        // `x` = 3.
        let plan = plan_with_composition(5, 2, "abc", "あいう");

        // Assert: Two cells remain, so only the first one fits.
        assert_eq!(
            plan.composition.unwrap().chars,
            [ComposedChar { ch: 'あ', cols: 2 }]
        );

        // Act: Place a double-width character from `x` = 4.
        let plan = plan_with_composition(5, 2, "abcd", "あa");

        // Assert: One cell remains, and the double-width character does not fit, so nothing is
        // placed.
        assert_eq!(plan.composition.unwrap().chars, []);
    }

    // Summary: Even when the cursor is hidden, composing characters are placed at the same
    // position.
    #[test]
    fn composition_is_placed_even_when_cursor_is_hidden() {
        // Act: Hide the cursor and lay out one composing double-width character.
        let plan = plan_with_composition(10, 2, "ab\x1b[?25l", "に");

        // Assert: It is placed at `y` = 0, `x` = 2.
        let composition = plan.composition.unwrap();
        assert_eq!((composition.row, composition.col), (0, 2));
    }

    // Summary: A cursor that is not a block does not redraw a character.
    #[test]
    fn non_block_cursor_has_no_glyph() {
        // Act: Switch to the bar shape and move the cursor back onto a character.
        let (plan, _) = plan_after_writing(10, 2, "\x1b[6 qa\x1b[1D");

        // Assert: The shape is bar, and there is no character.
        let cursor = plan.cursor.unwrap();
        assert_eq!(cursor.style, CursorStyle::Bar);
        assert_eq!(cursor.glyph, None);
    }
}
