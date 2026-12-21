use std::cell::{Cell, RefCell};
use std::fs;
use std::rc::Rc;

use gpui::{
    Modifiers, MouseButton, MouseDownEvent, Pixels, Point, TestAppContext, VisualTestContext,
    point, px,
};

use super::selection::DocPoint;
use super::tests::{Opened, open, rewrite, sources};
use super::*;
use ui::test_support::{assert_eventually, clipboard_text, draw, set_clipboard};

fn spot(
    opened: &Opened,
    cx: &mut VisualTestContext,
    block: usize,
    piece: usize,
    offset: usize,
) -> Point<Pixels> {
    let layout = opened
        .markdown
        .read_with(cx, |view, _| view.layouts.get(block, piece))
        .expect("it is drawn");
    let at = layout
        .position_for_index(offset)
        .expect("there is a position");
    point(at.x + px(1.0), at.y + layout.line_height() / 2.0)
}

fn down(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    click_count: usize,
    modifiers: Modifiers,
) {
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count,
        first_mouse: false,
    });
}

fn drag_to(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::default());
}

fn release(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
}

fn drag_select(
    opened: &Opened,
    cx: &mut VisualTestContext,
    from: (usize, usize, usize),
    to: (usize, usize, usize),
) {
    let start = spot(opened, cx, from.0, from.1, from.2);
    let end = spot(opened, cx, to.0, to.1, to.2);
    down(cx, start, 1, Modifiers::default());
    drag_to(cx, end);
    release(cx, end);
    draw(cx);
}

fn selection(opened: &Opened, cx: &VisualTestContext) -> Option<(DocPoint, DocPoint)> {
    opened
        .markdown
        .read_with(cx, |view, _| view.selection_range())
}

fn selected_text(opened: &Opened, cx: &VisualTestContext) -> Option<String> {
    opened
        .markdown
        .read_with(cx, |view, _| view.selected_text())
}

fn at(block: usize, piece: usize, offset: usize) -> DocPoint {
    DocPoint {
        block,
        piece,
        offset,
    }
}

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect()
}

fn find_input(opened: &Opened, cx: &VisualTestContext) -> gpui::Entity<ui::text_input::TextInput> {
    opened.markdown.read_with(cx, |view, _| {
        view.find
            .as_ref()
            .expect("there is a find field")
            .input
            .clone()
    })
}

fn search_for(opened: &Opened, cx: &mut VisualTestContext, text: &str) {
    cx.simulate_keystrokes("cmd-f");
    find_input(opened, cx).update(cx, |input, cx| input.set_text(text, cx));
}

fn label(opened: &Opened, cx: &VisualTestContext) -> Option<String> {
    opened
        .markdown
        .read_with(cx, |view, cx| view.find_count_label(cx))
}

fn assert_label_eventually(opened: &Opened, cx: &mut VisualTestContext, expected: &str) {
    assert_eventually(cx, expected, |cx| {
        label(opened, cx).as_deref() == Some(expected)
    });
}

fn item_is_visible(opened: &Opened, cx: &VisualTestContext, block: usize) -> bool {
    opened.markdown.read_with(cx, |view, _| {
        let viewport = view.list.viewport_bounds();
        view.list.bounds_for_item(block).is_some_and(|bounds| {
            bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()
        })
    })
}

// Summary: Dragging across blocks and pressing Cmd+C puts the displayed text joined by the piece
// separators, without list markers.
#[gpui::test]
fn dragging_across_blocks_copies_the_shown_text(cx: &mut TestAppContext) {
    // Arrange: Open a document with two paragraphs, a bulleted list, a numbered list, and a
    // paragraph.
    let (opened, cx) = open(
        cx,
        "first para\n\nsecond para\n\n- item a\n- item b\n\n1. one\n2. two\n\nlast\n",
    );
    set_clipboard(cx, "before");

    // Act: Drag from the middle of the first paragraph to the middle of the second bulleted item,
    // and press Cmd+C.
    drag_select(&opened, cx, (0, 0, 2), (2, 1, 4));
    cx.simulate_keystrokes("cmd-c");

    // Assert: The paragraph and the items are joined by newlines, and "•" is not included.
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("rst para\nsecond para\nitem a\nitem")
    );

    // Act: Drag from the bulleted list to the end of the numbered list, and press Cmd+C.
    drag_select(&opened, cx, (2, 1, 0), (3, 1, 3));
    cx.simulate_keystrokes("cmd-c");

    // Assert: The numbers ("1." and "2.") are not included.
    assert_eq!(clipboard_text(cx).as_deref(), Some("item b\none\ntwo"));
}

// Summary: Cmd+C with no selection does not change the clipboard.
#[gpui::test]
fn copy_without_a_selection_keeps_the_clipboard(cx: &mut TestAppContext) {
    // Arrange: Put text on the clipboard and open a preview with no selection.
    let (_, cx) = open(cx, "text\n");
    set_clipboard(cx, "before");

    // Act & Assert: Pressing Cmd+C does not change the clipboard.
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(clipboard_text(cx).as_deref(), Some("before"));
}

// Summary: After pressing the start, scrolling to the end with End, and selecting with Shift+click,
// the text of blocks off the screen is also all included in the copy.
#[gpui::test]
fn selection_reaches_blocks_that_are_not_drawn(cx: &mut TestAppContext) {
    // Arrange: Open a document with 100 paragraphs and press the start of the first paragraph.
    let (opened, cx) = open(cx, &paragraphs(100));
    let start = spot(&opened, cx, 0, 0, 0);
    down(cx, start, 1, Modifiers::default());
    release(cx, start);

    // Act: Scroll with End, Shift+click the end of the last drawn paragraph, and press Cmd+C.
    cx.simulate_keystrokes("end");
    draw(cx);
    let (last, len) = opened.markdown.read_with(cx, |view, _| {
        let rendered = view.rendered.as_ref().unwrap();
        (
            rendered.blocks.len() - 1,
            rendered.pieces[rendered.blocks.len() - 1][0].text.len(),
        )
    });
    let end = spot(&opened, cx, last, 0, len);
    down(cx, end, 1, Modifiers::shift());
    release(cx, end);
    draw(cx);
    cx.simulate_keystrokes("cmd-c");

    // Assert: All text is included, from number 0, which is off the screen, to the last paragraph.
    let expected: Vec<String> = (0..100).map(|index| format!("paragraph {index}")).collect();
    assert_eq!(clipboard_text(cx), Some(expected.join("\n")));
}

// Summary: A double click selects a word, a triple click selects the whole piece, Shift+click
// extends, Cmd+A selects all, and Esc clears.
#[gpui::test]
fn click_counts_shift_select_all_and_escape_change_the_selection(cx: &mut TestAppContext) {
    // Arrange: Open a document with two paragraphs.
    let (opened, cx) = open(cx, "alpha beta gamma\n\nsecond one\n");
    let inside_beta = spot(&opened, cx, 0, 0, 7);

    // Act: Double click inside "beta".
    down(cx, inside_beta, 2, Modifiers::default());
    release(cx, inside_beta);

    // Assert: Only "beta" is selected.
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 6), at(0, 0, 10))));
    assert_eq!(selected_text(&opened, cx).as_deref(), Some("beta"));

    // Act: Triple click the same place.
    down(cx, inside_beta, 3, Modifiers::default());
    release(cx, inside_beta);

    // Assert: The whole piece is selected.
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 0), at(0, 0, 16))));

    // Act: Shift+click in the middle of the next paragraph.
    draw(cx);
    let second = spot(&opened, cx, 1, 0, 6);
    down(cx, second, 1, Modifiers::shift());
    release(cx, second);

    // Assert: The selection extends from the start of the first paragraph to the middle of the next
    // paragraph.
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 0), at(1, 0, 6))));

    // Act: Press Cmd+A.
    cx.simulate_keystrokes("cmd-a");

    // Assert: Everything is selected, from the start of the first piece to the end of the last
    // piece.
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 0), at(1, 0, 10))));

    // Act: Press Esc.
    cx.simulate_keystrokes("escape");

    // Assert: The selection is cleared.
    assert_eq!(selection(&opened, cx), None);
}

// Summary: Dragging past the bottom edge of the pane scrolls the list while the selection extends
// downward, and releasing stops the scrolling.
#[gpui::test]
fn dragging_below_the_pane_scrolls_and_extends_the_selection(cx: &mut TestAppContext) {
    // Arrange: Open a document with 100 paragraphs and press the start of the first paragraph.
    let (opened, cx) = open(cx, &paragraphs(100));
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());
    let start = spot(&opened, cx, 0, 0, 0);
    down(cx, start, 1, Modifiers::default());

    // Act: Drag to below a 600px pane (at 700px) and draw a few frames.
    drag_to(cx, point(px(100.0), px(700.0)));
    draw(cx);

    // Assert: The number of the first block advances, and the selection extends below the range
    // that was first visible (up to about number 15).
    assert!(
        list.logical_scroll_top().item_ix >= 2,
        "{:?}",
        list.logical_scroll_top()
    );
    let (_, end) = selection(&opened, cx).expect("there is a selection");
    assert!(end.block >= 15, "{end:?}");

    // Act: Release the mouse button and draw more.
    release(cx, point(px(100.0), px(700.0)));
    let stopped = list.logical_scroll_top();
    draw(cx);

    // Assert: The scroll position does not change.
    assert_eq!(list.logical_scroll_top(), stopped);
}

// Summary: Pressing a place with nothing (the margin outside the text) clears the selection.
#[gpui::test]
fn clicking_empty_space_clears_the_selection(cx: &mut TestAppContext) {
    // Arrange: Select one paragraph.
    let (opened, cx) = open(cx, "only paragraph\n");
    cx.simulate_keystrokes("cmd-a");
    assert!(selection(&opened, cx).is_some());

    // Act: Press an empty place below the paragraph.
    let empty = point(px(500.0), px(500.0));
    down(cx, empty, 1, Modifiers::default());
    release(cx, empty);

    // Assert: The selection is cleared.
    assert_eq!(selection(&opened, cx), None);
}

// Summary: The "Copy as Markdown" item puts the source of the top-level blocks containing the
// selected range, in its original text.
#[gpui::test]
fn copy_as_markdown_copies_the_source_of_the_selected_blocks(cx: &mut TestAppContext) {
    // Arrange: Open a document with four paragraphs (the middle two contain decoration).
    let (opened, cx) = open(
        cx,
        "first\n\nsecond **bold** text\n\nthird *x* here\n\nfourth\n",
    );
    set_clipboard(cx, "before");

    // Act: Select from the middle of the second paragraph to the middle of the third paragraph, and
    // invoke "Copy as Markdown".
    drag_select(&opened, cx, (1, 0, 3), (2, 0, 3));
    opened
        .markdown
        .update(cx, |view, cx| view.copy_as_markdown(cx));

    // Assert: The sources of the second and third blocks go in, including `**` and `*`.
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("second **bold** text\n\nthird *x* here\n")
    );
}

struct Links {
    opened: Opened,
    events: Rc<RefCell<Vec<FileLink>>>,
    _subscription: gpui::Subscription,
}

impl Links {
    fn spot(&self, cx: &mut VisualTestContext, index: usize) -> Point<Pixels> {
        let start = self.opened.markdown.read_with(cx, |view, _| {
            view.rendered.as_ref().unwrap().pieces[0][0].links[index]
                .range
                .start
                + 1
        });
        spot(&self.opened, cx, 0, 0, start)
    }
}

fn open_links(cx: &mut TestAppContext) -> (Links, &mut VisualTestContext) {
    let text = format!(
        "go [here](#target), [web](https://example.com/x), [file](other.md#sec).\n\n{}# Target\n\ntail\n",
        paragraphs(60)
    );
    let (opened, cx) = open(cx, &text);
    fs::write(opened.dir.path().join("other.md"), "# Sec\n").unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    let subscription = cx.update({
        let (events, markdown) = (events.clone(), opened.markdown.clone());
        move |_, cx| {
            cx.subscribe(&markdown, move |_, event: &MarkdownViewEvent, _| {
                let MarkdownViewEvent::OpenLink(link) = event else {
                    return;
                };
                events.borrow_mut().push(link.clone());
            })
        }
    });
    let links = Links {
        opened,
        events,
        _subscription: subscription,
    };
    (links, cx)
}

// Summary: Clicking a link opens an outside URL in the default app and other files with `OpenLink`,
// and a heading in the same document comes into view in place.
#[gpui::test]
fn clicking_a_link_opens_it_by_its_kind(cx: &mut TestAppContext) {
    // Arrange: Build and open a long document with headings, after a paragraph that has three kinds
    // of links.
    let (links, cx) = open_links(cx);
    let opened = &links.opened;

    // Act: Click the link to an outside URL.
    let web = links.spot(cx, 1);
    down(cx, web, 1, Modifiers::default());
    release(cx, web);

    // Assert: That URL opens in the default app, and `OpenLink` is not emitted.
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/x"));
    assert!(links.events.borrow().is_empty());

    // Act: Click the link to another file.
    let file = links.spot(cx, 2);
    down(cx, file, 1, Modifiers::default());
    release(cx, file);

    // Assert: An `OpenLink` with that file and the heading name is emitted.
    assert_eq!(
        *links.events.borrow(),
        [FileLink {
            path: opened.dir.path().join("other.md"),
            line: None,
            anchor: Some("sec".to_owned()),
        }]
    );

    // Act: Click the link to a heading in the same document.
    let heading = sources(opened, cx)
        .iter()
        .position(|source| source.starts_with("# Target"))
        .unwrap();
    assert!(!item_is_visible(opened, cx, heading));
    let here = links.spot(cx, 0);
    down(cx, here, 1, Modifiers::default());
    release(cx, here);
    draw(cx);

    // Assert: The heading's block comes into view, and `OpenLink` does not increase.
    assert!(item_is_visible(opened, cx, heading));
    assert_eq!(links.events.borrow().len(), 1);
}

// Summary: The link does not open after pressing it and then releasing after a drag, releasing
// elsewhere without moving, or moving and then returning and releasing at the original place.
#[gpui::test]
fn a_press_on_a_link_that_moved_or_ended_elsewhere_does_not_open_it(cx: &mut TestAppContext) {
    // Arrange: Open a document with a link to an outside URL, and find a point over the link and a
    // point over another paragraph.
    let (links, cx) = open_links(cx);
    let web = links.spot(cx, 1);
    let elsewhere = spot(&links.opened, cx, 1, 0, 3);

    // Act: Press the link, drag to another paragraph, and release.
    down(cx, web, 1, Modifiers::default());
    drag_to(cx, elsewhere);
    release(cx, elsewhere);

    // Assert: It does not open.
    assert_eq!(cx.opened_url(), None);

    // Act: Press the link and release elsewhere without moving.
    down(cx, web, 1, Modifiers::default());
    release(cx, elsewhere);

    // Assert: It does not open.
    assert_eq!(cx.opened_url(), None);

    // Act: Press the link, move elsewhere, and then return to the original place and release.
    down(cx, web, 1, Modifiers::default());
    drag_to(cx, elsewhere);
    drag_to(cx, web);
    release(cx, web);

    // Assert: It does not open.
    assert_eq!(cx.opened_url(), None);
    assert!(links.events.borrow().is_empty());
}

// Summary: Cmd+F opens the search field in the preview as it is, and the match count is counted
// over displayed text (a word spanning decoration marks is found, and the inside of a link URL is
// not).
#[gpui::test]
fn find_searches_the_shown_text(cx: &mut TestAppContext) {
    // Arrange: Open a document with a paragraph that has a word in the middle of bold text and a
    // paragraph with a link.
    let (opened, cx) = open(
        cx,
        "plain **bold word** and [link text](https://hidden.example/path) end\n",
    );
    assert_eq!(label(&opened, cx), None);

    // Act: Press Cmd+F and enter a word that spans the bold marks.
    search_for(&opened, cx, "plain bold word");

    // Assert: The field is open, and one match is found.
    assert!(opened.markdown.read_with(cx, |view, _| view.find_is_open()));
    assert_label_eventually(&opened, cx, "1/1");

    // Act: Enter the displayed text of the link.
    find_input(&opened, cx).update(cx, |input, cx| input.set_text("link text", cx));

    // Assert: It is found.
    assert_label_eventually(&opened, cx, "1/1");

    // Act: Enter text from inside the link URL.
    find_input(&opened, cx).update(cx, |input, cx| input.set_text("hidden", cx));

    // Assert: It is not found.
    assert_label_eventually(&opened, cx, "No results");

    // Act: Enter the marks themselves.
    find_input(&opened, cx).update(cx, |input, cx| input.set_text("**", cx));

    // Assert: It is not found.
    assert_label_eventually(&opened, cx, "No results");
}

// Summary: A match becomes a range with a background, and the case-sensitivity toggle works.
#[gpui::test]
fn find_marks_matches_and_honors_options(cx: &mut TestAppContext) {
    // Arrange: Open a document with words that differ in case, and search.
    let (opened, cx) = open(cx, "Needle needle NEEDLE\n");
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/3");

    // Act: Take the background ranges attached to the drawn pieces.
    let marks = opened.markdown.read_with(cx, |view, _| {
        let marks = view.marks_for(&ui::theme::Theme::DUSK);
        marks(0, 0, "Needle needle NEEDLE".len())
            .into_iter()
            .map(|mark| mark.range)
            .collect::<Vec<_>>()
    });

    // Assert: Three words get a background.
    assert_eq!(marks, [0..6, 7..13, 14..20]);

    // Act: Press the toggle that makes the search case-sensitive.
    let case = cx.debug_bounds("find-case").unwrap().center();
    cx.simulate_click(case, Modifiers::default());

    // Assert: Only the one lowercase match remains.
    assert_label_eventually(&opened, cx, "1/1");
}

// Summary: The key notation of the preview's search toggles is the same as the preview's key
// bindings.
#[gpui::test]
fn find_toggle_tooltips_match_the_preview_keymap(cx: &mut TestAppContext) {
    // Arrange: Open a document, show the search field, and line up the toggle notations and the
    // corresponding actions.
    let (_opened, cx) = open(cx, "alpha\n");
    cx.simulate_keystrokes("cmd-f");
    let actions: [(&dyn gpui::Action, ui::search_options::OptionToggle, &str); 3] = [
        (
            &ui::shared_actions::ToggleCaseSensitive,
            ui::search_options::OptionToggle::CaseSensitive,
            "⌥⌘C",
        ),
        (
            &ui::shared_actions::ToggleWholeWord,
            ui::search_options::OptionToggle::WholeWord,
            "⌥⌘W",
        ),
        (
            &ui::shared_actions::ToggleRegex,
            ui::search_options::OptionToggle::Regex,
            "⌥⌘R",
        ),
    ];

    for (action, toggle, key) in actions {
        // Act & Assert: The key of the preview binding is the same as the notation at the end of
        // the tooltip.
        assert!(
            toggle
                .tooltip(ui::settings::Language::En)
                .ends_with(&format!("({key})"))
        );
        assert_eq!(
            ui::input_frame::probe::shortcut_label(cx, action, KEY_CONTEXT),
            key
        );
    }
}

// Summary: The border of the preview's search input is `accent.primary` when the input has focus
// and `border.guide` otherwise.
#[gpui::test]
fn find_input_border_follows_focus_in_the_preview(cx: &mut TestAppContext) {
    // Arrange: Open a document and show the search field (the input gets focus).
    let (opened, cx) = open(cx, "alpha\n");
    cx.simulate_keystrokes("cmd-f");
    draw(cx);
    let theme = ui::theme::Theme::DUSK;
    let selector = ui::find_bar::FIND_INPUT_FRAME_SELECTOR;

    // Assert: The border is `accent.primary`.
    assert_eq!(
        ui::input_frame::probe::border_colors_at(cx, selector),
        [Hsla::from(theme.accent.primary)]
    );

    // Act: Return focus to the preview itself.
    let focus = opened
        .markdown
        .read_with(cx, |view, _| view.focus_handle().clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    draw(cx);

    // Assert: The border becomes `border.guide`.
    assert_eq!(
        ui::input_frame::probe::border_colors_at(cx, selector),
        [Hsla::from(theme.border.guide)]
    );
}

// Summary: Where the selection background overlaps the match background, it goes after the match
// background (the side that lies on top).
#[gpui::test]
fn selection_background_is_laid_over_the_match_background(cx: &mut TestAppContext) {
    // Arrange: Select only a word inside a paragraph, and search for that word.
    let (opened, cx) = open(cx, "Needle x\n");
    drag_select(&opened, cx, (0, 0, 0), (0, 0, 6));
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/1");

    // Act: Take the backgrounds attached to the piece.
    let marks = opened.markdown.read_with(cx, |view, _| {
        let marks = view.marks_for(&ui::theme::Theme::DUSK);
        marks(0, 0, "Needle x".len())
            .into_iter()
            .map(|mark| (mark.range, mark.background))
            .collect::<Vec<_>>()
    });

    // Assert: The selection background of the same range follows the match background (later ones
    // lie on top).
    let theme = ui::theme::Theme::DUSK;
    assert_eq!(
        marks,
        [
            (0..6, gpui::Hsla::from(theme.status.find_current)),
            (0..6, gpui::Hsla::from(theme.selection.text)),
        ]
    );
}

// Summary: Enter jumps to the next match and Shift+Enter to the previous, and that block comes into
// view.
#[gpui::test]
fn find_steps_between_matches_and_scrolls_to_them(cx: &mut TestAppContext) {
    // Arrange: Open a document of 200 paragraphs with "needle" in paragraphs number 20 and number
    // 150.
    let text = paragraphs(200)
        .replace("paragraph 20\n", "needle 20\n")
        .replace("paragraph 150\n", "needle 150\n");
    let (opened, cx) = open(cx, &text);
    let list = opened.markdown.read_with(cx, |view, _| view.list_state());

    // Act: Enter it in the search field.
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/2");
    draw(cx);

    // Assert: The block of the first match (number 20) comes into view.
    assert!(
        item_is_visible(&opened, cx, 20),
        "{:?}",
        list.logical_scroll_top()
    );

    // Act: Press Enter.
    cx.simulate_keystrokes("enter");
    draw(cx);

    // Assert: It moves to the second match (number 150), and that block comes into view.
    assert_eq!(label(&opened, cx).as_deref(), Some("2/2"));
    assert!(item_is_visible(&opened, cx, 150));

    // Act: Press Shift+Enter.
    cx.simulate_keystrokes("shift-enter");
    draw(cx);

    // Assert: It goes back to the first (number 20), and that block comes into view.
    assert_eq!(label(&opened, cx).as_deref(), Some("1/2"));
    assert!(item_is_visible(&opened, cx, 20));
}

// Summary: While the search field is open, Esc closes only the field, and an Esc after that clears
// the selection.
#[gpui::test]
fn escape_closes_the_find_bar_before_the_selection(cx: &mut TestAppContext) {
    // Arrange: Open a document, select all, and open the search field.
    let (opened, cx) = open(cx, "alpha\n");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_keystrokes("cmd-f");
    assert!(opened.markdown.read_with(cx, |view, _| view.find_is_open()));

    // Act: Press Esc.
    cx.simulate_keystrokes("escape");

    // Assert: The search field closes, the selection remains, and focus returns to the preview.
    assert!(!opened.markdown.read_with(cx, |view, _| view.find_is_open()));
    assert!(selection(&opened, cx).is_some());
    let focus = opened
        .markdown
        .read_with(cx, |view, _| view.focus_handle().clone());
    assert!(cx.update(|window, _| focus.is_focused(window)));

    // Act: Press Esc once more.
    cx.simulate_keystrokes("escape");

    // Assert: The selection is cleared.
    assert_eq!(selection(&opened, cx), None);
}

// Summary: If the file is rewritten while the search field is open, it is searched again with the
// new content after parsing.
#[gpui::test]
fn find_searches_again_after_the_file_changes(cx: &mut TestAppContext) {
    // Arrange: Open a document with one "needle" and search.
    let (opened, cx) = open(cx, "alpha needle\n\nbeta\n");
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/1");

    // Act: Rewrite from outside to content with three "needle"s, and advance until parsing.
    rewrite(&opened, cx, "needle one\n\nneedle two\n\nneedle three\n");
    cx.executor().advance_clock(PARSE_DELAY);

    // Assert: The count becomes three, for the new content.
    assert_label_eventually(&opened, cx, "1/3");
}

// Summary: After a rewrite, a selection is kept if it is inside blocks that did not change (the
// index of later blocks shifts), and dropped if it touches a changed block.
#[gpui::test]
fn selection_follows_edits_only_outside_the_changed_blocks(cx: &mut TestAppContext) {
    // Arrange: Open a document with three paragraphs and select the last paragraph.
    let (opened, cx) = open(cx, "intro\n\nmiddle\n\ntail para\n");
    drag_select(&opened, cx, (2, 0, 0), (2, 0, 9));
    assert_eq!(selected_text(&opened, cx).as_deref(), Some("tail para"));

    // Act: Add a paragraph before it and rewrite.
    rewrite(&opened, cx, "new first\n\nintro\n\nmiddle\n\ntail para\n");
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx).len() == 4
    });

    // Assert: The same text stays selected, and the block index becomes one higher.
    assert_eq!(selected_text(&opened, cx).as_deref(), Some("tail para"));
    assert_eq!(selection(&opened, cx), Some((at(3, 0, 0), at(3, 0, 9))));

    // Act: Rewrite the selected paragraph.
    rewrite(
        &opened,
        cx,
        "new first\n\nintro\n\nmiddle\n\ntail changed\n",
    );
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx)[3] == "tail changed\n"
    });

    // Assert: The selection is cleared.
    assert_eq!(selection(&opened, cx), None);
}

// Summary: Even when only a later block is rewritten, the selection in an earlier block is kept.
#[gpui::test]
fn selection_in_earlier_blocks_survives_a_later_edit(cx: &mut TestAppContext) {
    // Arrange: Open a document with three paragraphs and select the first paragraph.
    let (opened, cx) = open(cx, "intro\n\nmiddle\n\ntail\n");
    drag_select(&opened, cx, (0, 0, 0), (0, 0, 5));

    // Act: Rewrite the last paragraph.
    rewrite(&opened, cx, "intro\n\nmiddle\n\ntail edited\n");
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx)[2] == "tail edited\n"
    });

    // Assert: The selection in the first paragraph remains.
    assert_eq!(selected_text(&opened, cx).as_deref(), Some("intro"));
}

// Summary: The context menu is labelled in the language of the screens, and follows a switch.
#[gpui::test]
fn the_context_menu_is_in_the_chosen_language(cx: &mut TestAppContext) {
    // Arrange: Open a document and right click it.
    let (_opened, cx) = open(cx, "first\n");
    let position = point(px(500.0), px(300.0));
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    draw(cx);

    // Assert: The three items are in English.
    for selector in [
        "markdown-menu-copy-label:Copy",
        "markdown-menu-copy-markdown-label:Copy as Markdown",
        "markdown-menu-select-all-label:Select All",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }

    // Act: Switch the screens to Japanese (which parses the document again and closes the menu),
    // and right click again.
    cx.update(|_, cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
    assert_eventually(cx, "the menu did not close with the new parse", |cx| {
        draw(cx);
        cx.debug_bounds("markdown-menu").is_none()
    });
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    draw(cx);

    // Assert: The three items are in Japanese.
    for selector in [
        "markdown-menu-copy-label:コピー",
        "markdown-menu-copy-markdown-label:Markdown としてコピー",
        "markdown-menu-select-all-label:すべて選択",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
}

// Summary: A right click opens a menu, its three items each behave in their own way, and with no selection
// the top two cannot be pressed.
#[gpui::test]
fn context_menu_items_copy_and_select(cx: &mut TestAppContext) {
    // Arrange: Open a document with two paragraphs and put text on the clipboard.
    let source = "first **one**\n\nsecond\n";
    let (opened, cx) = open(cx, source);
    set_clipboard(cx, "before");
    let right_click = |cx: &mut VisualTestContext| {
        let position = point(px(500.0), px(300.0));
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        draw(cx);
    };
    let press = |cx: &mut VisualTestContext, item: &'static str| {
        let center = cx.debug_bounds(item).expect("the item exists").center();
        cx.simulate_click(center, Modifiers::default());
        draw(cx);
    };

    // Act: Right click with no selection, and press the Copy and "Copy as Markdown" items.
    right_click(cx);
    assert!(cx.debug_bounds("markdown-menu-copy").is_some());
    press(cx, "markdown-menu-copy");
    press(cx, "markdown-menu-copy-markdown");

    // Assert: The clipboard does not change, and the menu stays open.
    assert_eq!(clipboard_text(cx).as_deref(), Some("before"));
    assert!(cx.debug_bounds("markdown-menu-select-all").is_some());

    // Act: Press the "Select all" item.
    press(cx, "markdown-menu-select-all");

    // Assert: Everything is selected, and the menu closes.
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 0), at(1, 0, 6))));
    assert!(cx.debug_bounds("markdown-menu-copy").is_none());

    // Act: Right click and press the Copy item.
    right_click(cx);
    press(cx, "markdown-menu-copy");

    // Assert: The displayed text is copied, the menu closes, and the selection stays.
    assert_eq!(clipboard_text(cx).as_deref(), Some("first one\nsecond"));
    assert!(cx.debug_bounds("markdown-menu-copy").is_none());
    assert_eq!(selection(&opened, cx), Some((at(0, 0, 0), at(1, 0, 6))));

    // Act: Right click and press the "Copy as Markdown" item.
    right_click(cx);
    press(cx, "markdown-menu-copy-markdown");

    // Assert: The source of the blocks is copied.
    assert_eq!(clipboard_text(cx).as_deref(), Some(source));

    // Act: Right click and press outside the menu.
    right_click(cx);
    down(cx, point(px(100.0), px(500.0)), 1, Modifiers::default());
    release(cx, point(px(100.0), px(500.0)));

    // Assert: The menu closes.
    assert!(cx.debug_bounds("markdown-menu-copy").is_none());

    // Act: Right click and press Esc.
    right_click(cx);
    cx.simulate_keystrokes("escape");

    // Assert: The menu closes.
    assert!(cx.debug_bounds("markdown-menu-copy").is_none());
}

// Summary: Even if the MouseUp for the released button does not arrive, the pressed state ends when
// a MouseMove arrives with no button pressed.
#[gpui::test]
fn moving_without_the_button_ends_the_press(cx: &mut TestAppContext) {
    // Arrange: Open a document with three paragraphs, and drag outside below the pane to leave the
    // pressed state.
    let (opened, cx) = open(cx, &paragraphs(3));
    let start = spot(&opened, cx, 0, 0, 2);
    down(cx, start, 1, Modifiers::default());
    drag_to(cx, point(px(300.0), px(700.0)));
    let pressed = |cx: &VisualTestContext| {
        opened
            .markdown
            .read_with(cx, |view, _| view.press.is_some())
    };
    assert!(pressed(cx));

    // Act: Send a MouseMove with no button pressed.
    cx.simulate_mouse_move(point(px(300.0), px(300.0)), None, Modifiers::default());

    // Assert: The pressed state ends.
    assert!(!pressed(cx));
}

// Summary: When a reparse finishes during a press, the pressed place moves with the index shift of
// unchanged blocks, and if the block changed the pressed state ends.
#[gpui::test]
fn a_press_follows_edits_like_the_selection(cx: &mut TestAppContext) {
    // Arrange: Open a document with six paragraphs and press the middle of the paragraph at index 3
    // (0-based).
    let (opened, cx) = open(cx, &paragraphs(6));
    let start = spot(&opened, cx, 3, 0, 2);
    down(cx, start, 1, Modifiers::default());

    // Act: Add two paragraphs before it and rewrite, and after parsing finishes, drag to what is
    // now paragraph number 6 (originally number 4).
    rewrite(&opened, cx, &format!("new a\n\nnew b\n\n{}", paragraphs(6)));
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx).len() == 8
    });
    draw(cx);
    let end = spot(&opened, cx, 6, 0, 3);
    drag_to(cx, end);

    // Assert: The pressed place has shifted to the same position in paragraph number 5, and the
    // range from there to paragraph number 6 is selected.
    assert_eq!(selection(&opened, cx), Some((at(5, 0, 2), at(6, 0, 3))));

    // Act: Rewrite the paragraph being pressed.
    rewrite(
        &opened,
        cx,
        &format!("new a\n\nnew b\n\n{}", paragraphs(6)).replace("paragraph 3", "changed 3"),
    );
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx)[5] == "changed 3\n"
    });

    // Assert: The pressed state ends.
    assert!(
        opened
            .markdown
            .read_with(cx, |view, _| view.press.is_none())
    );
}

// Summary: A mouse placed over a link does not stay a pointing hand once a rewrite removes that
// link.
#[gpui::test]
fn hovering_a_link_is_forgotten_when_the_file_is_rewritten(cx: &mut TestAppContext) {
    // Arrange: Open a document of only a link, and place the mouse over the link.
    let (opened, cx) = open(cx, "[a link](https://example.com/x)\n");
    let on_link = spot(&opened, cx, 0, 0, 1);
    cx.simulate_mouse_move(on_link, None, Modifiers::default());
    let hovering =
        |cx: &VisualTestContext| opened.markdown.read_with(cx, |view, _| view.hover_link);
    assert!(hovering(cx));

    // Act: Rewrite to content without links, and finish parsing.
    rewrite(&opened, cx, "plain text\n");
    cx.executor().advance_clock(PARSE_DELAY);
    assert_eventually(cx, "the preview was not refreshed", |cx| {
        sources(&opened, cx) == ["plain text\n"]
    });

    // Assert: The cursor is no longer a pointing hand.
    assert!(!hovering(cx));
}

// Summary: Over a text link the cursor is a pointing hand, and over text outside the link it is an
// I-beam.
#[gpui::test]
fn cursor_over_text_follows_its_link(cx: &mut TestAppContext) {
    // Arrange: Open a paragraph that contains a text link.
    let (opened, cx) = open(cx, "plain [link](https://a.test/) tail\n");
    let cursor_at = |cx: &mut VisualTestContext, offset: usize| {
        let at = spot(&opened, cx, 0, 0, offset);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        cx.read(|cx| cx.debug_state()["windows"][0]["cursor_style"].clone())
    };

    // Act & Assert: Over the link text, the cursor becomes a pointing hand.
    assert_eq!(cursor_at(cx, 7), "PointingHand");

    // Act & Assert: Over text outside the link, the cursor becomes an I-beam.
    assert_eq!(cursor_at(cx, 1), "IBeam");
}

// Summary: Copying a range that includes task items does not include the checkboxes.
#[gpui::test]
fn copying_a_task_list_leaves_out_the_checkboxes(cx: &mut TestAppContext) {
    // Arrange: Open a document with checked and unchecked items and a paragraph, and empty the
    // clipboard.
    let (opened, cx) = open(cx, "- [ ] todo\n- [x] done\n\ntail\n");
    set_clipboard(cx, "before");

    // Act: Select all and copy.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_keystrokes("cmd-c");

    // Assert: Only the item text goes in, joined by newlines.
    assert_eq!(clipboard_text(cx).as_deref(), Some("todo\ndone\ntail"));
    drop(opened);
}

// Summary: When a word matched by search is deep inside a long block, it scrolls until that word is
// in the visible range, not only to the start of the block.
#[gpui::test]
fn find_scrolls_inside_a_long_block_to_the_match(cx: &mut TestAppContext) {
    // Arrange: Open a document where only line 200 (1-based) of a 300-line code block is "needle".
    let code: String = (1..=300)
        .map(|line| format!("{}\n", if line == 200 { "needle" } else { "filler line" }))
        .collect();
    let (opened, cx) = open(cx, &format!("```\n{code}```\n"));

    // Act: Search for "needle".
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/1");

    // Assert: The position of the word is in the list's visible range.
    let offset = "filler line\n".len() * 199;
    assert_eventually(cx, "the word did not enter the visible range", |cx| {
        draw(cx);
        opened.markdown.read_with(cx, |view, _| {
            let viewport = view.list.viewport_bounds();
            let layout = view.layouts.get(0, 0).expect("the code block is drawn");
            layout.position_for_index(offset).is_some_and(|position| {
                position.y >= viewport.top()
                    && position.y + layout.line_height() <= viewport.bottom()
            })
        })
    });
}

// Summary: Even with a large selection and search matches, the drawn pieces are only those of the
// visible part and do not spread over the whole document.
#[gpui::test]
fn drawing_with_a_large_selection_and_matches_touches_only_visible_pieces(cx: &mut TestAppContext) {
    // Arrange: Open a document with 3000 paragraphs.
    let (opened, cx) = open(cx, &paragraphs(3000));

    // Act: Select all, search for a word that matches every paragraph, and draw.
    cx.simulate_keystrokes("cmd-a");
    search_for(&opened, cx, "paragraph");
    assert_label_eventually(&opened, cx, "1/3000");
    draw(cx);

    // Assert: The drawn pieces stay within the number that fits on the screen.
    let drawn = opened
        .markdown
        .read_with(cx, |view, _| view.layouts.texts().len());
    assert!(drawn > 0 && drawn < 100, "{drawn}");
}

fn count_scrolled(
    opened: &Opened,
    cx: &mut VisualTestContext,
) -> (Rc<Cell<usize>>, gpui::Subscription) {
    let count = Rc::new(Cell::new(0));
    let counter = count.clone();
    let subscription = cx.update(|_, cx| {
        cx.subscribe(&opened.markdown, move |_, event: &MarkdownViewEvent, _| {
            if matches!(event, MarkdownViewEvent::Scrolled) {
                counter.set(counter.get() + 1);
            }
        })
    });
    (count, subscription)
}

// Summary: When dragging past the bottom edge of the pane scrolls automatically, `Scrolled` is
// emitted.
#[gpui::test]
fn autoscrolling_a_drag_selection_emits_scrolled(cx: &mut TestAppContext) {
    // Arrange: Open a document with 100 paragraphs and press the start of the first paragraph.
    let (opened, cx) = open(cx, &paragraphs(100));
    let (scrolled, _subscription) = count_scrolled(&opened, cx);
    let start = spot(&opened, cx, 0, 0, 0);
    down(cx, start, 1, Modifiers::default());

    // Act: Drag to below the pane (at 700px) and draw.
    drag_to(cx, point(px(100.0), px(700.0)));
    draw(cx);

    // Assert: `Scrolled` has been emitted.
    assert!(scrolled.get() > 0);
}

// Summary: When jumping to `#heading`, `Scrolled` is emitted.
#[gpui::test]
fn jumping_to_an_anchor_emits_scrolled(cx: &mut TestAppContext) {
    // Arrange: Open a document that has the heading "end" at its end.
    let (opened, cx) = open(cx, &format!("# top\n\n{}# end\n", paragraphs(100)));
    let (scrolled, _subscription) = count_scrolled(&opened, cx);

    // Act: Jump to the heading "end".
    opened
        .markdown
        .update(cx, |view, cx| view.show_anchor("end", cx));

    // Assert: `Scrolled` has been emitted once.
    assert_eq!(scrolled.get(), 1);
}

// Summary: When a word matched by search is deep inside a visible block, `Scrolled` is emitted by
// the vertical adjustment after drawing.
#[gpui::test]
fn adjusting_to_a_match_after_painting_emits_scrolled(cx: &mut TestAppContext) {
    // Arrange: Open a document where only line 200 (1-based) of a 300-line code block is "needle".
    let code: String = (1..=300)
        .map(|line| format!("{}\n", if line == 200 { "needle" } else { "filler line" }))
        .collect();
    let (opened, cx) = open(cx, &format!("```\n{code}```\n"));
    let (scrolled, _subscription) = count_scrolled(&opened, cx);

    // Act: Search for "needle".
    search_for(&opened, cx, "needle");
    assert_label_eventually(&opened, cx, "1/1");
    draw(cx);

    // Assert: `Scrolled` has been emitted.
    assert_eventually(cx, "Scrolled was not emitted", |cx| {
        draw(cx);
        scrolled.get() > 0
    });
}

// Summary: The right-click menu is drawn as a raised surface with background `surface.raised`,
// border `border.overlay`, and corner `radius.large`.
#[gpui::test]
fn context_menu_is_an_overlay_surface(cx: &mut TestAppContext) {
    // Arrange: Open a document and right click to show the menu.
    let (_opened, cx) = open(cx, "first\n");
    let position = point(px(500.0), px(300.0));
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    draw(cx);

    // Act: Read the menu's rectangle.
    let quads = ui::input_frame::probe::quads_at(cx, "markdown-menu");

    // Assert: The background and border are the values of a raised surface, and the corner of the
    // bordered rectangle is `radius.large`.
    let theme = ui::theme::Theme::DUSK;
    assert_eq!(
        ui::input_frame::probe::solid_backgrounds_at(cx, "markdown-menu"),
        [Hsla::from(theme.surface.raised)]
    );
    assert_eq!(
        ui::input_frame::probe::border_colors_at(cx, "markdown-menu"),
        [Hsla::from(theme.border.overlay)]
    );
    let bordered: Vec<_> = quads
        .iter()
        .filter(|quad| quad.border_widths.top.0 > 0.0)
        .collect();
    assert!(!bordered.is_empty());
    for quad in bordered {
        assert_eq!(quad.corner_radii.top_left.0, theme.radius.large * 2.0);
    }
}
