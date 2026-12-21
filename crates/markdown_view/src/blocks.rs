use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Div, ElementId, Font, FontStyle, FontWeight, Hsla, ImageSource,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    StrikethroughStyle, Styled, StyledText, TextRun, UnderlineStyle, div, img, px, relative,
};
use highlight::{Document, Language, Span};
use markdown::{
    Alert, Alignment, BlockKind, DiagramError, FrontMatter, Image, Inlines, ListItem, Svg,
};
use unicode_width::UnicodeWidthStr;

use super::images::{ImageState, ImageView, specified_size};
use super::piece::{Layouts, PieceText};
use super::texts::Texts;
use ui::mono_font::font;
use ui::theme::{Color, Look, Theme};

pub(super) const BODY_PX: f32 = 16.0;
pub(super) const BODY_LINE_HEIGHT: f32 = 1.5;
const CODE_PX: f32 = BODY_PX * 0.85;
const CODE_LINE_HEIGHT: f32 = 1.45;
const HEADING_LINE_HEIGHT: f32 = 1.25;
const HEADING_EXTRA_TOP_PX: f32 = 8.0;
const BLOCK_GAP_PX: f32 = 16.0;
const LIST_INDENT_PX: f32 = 32.0;
const LIST_MARKER_GAP_PX: f32 = 8.0;
const LIST_ITEM_GAP_PX: f32 = 4.0;
pub(super) const FOOTNOTE_PX: f32 = 14.0;
const IMAGE_GAP_PX: f32 = 4.0;
pub(super) const ALERT_TITLE_GAP_PX: f32 = 8.0;
const CHECKBOX_PX: f32 = 14.0;
const QUOTE_BAR_PX: f32 = 4.0;
const QUOTE_PADDING_PX: f32 = 16.0;
const CODE_PADDING_PX: f32 = 16.0;
const CELL_PADDING_X_PX: f32 = 13.0;
const CELL_PADDING_Y_PX: f32 = 6.0;
const RULE_PX: f32 = 4.0;
const RULE_EXTRA_TOP_PX: f32 = 8.0;
const MIN_COLUMN_WEIGHT: usize = 6;
const MAX_COLUMN_WEIGHT: usize = 60;
const YAML: &str = "yaml";

#[derive(Default)]
pub(super) struct CodeSpans(HashMap<String, HashMap<String, Vec<Span>>>);

impl CodeSpans {
    pub(super) fn of(blocks: &[markdown::Block]) -> CodeSpans {
        let mut spans = CodeSpans::default();
        for block in blocks {
            spans.collect(&block.kind);
        }
        spans
    }

    fn collect(&mut self, kind: &BlockKind) {
        match kind {
            BlockKind::Code {
                language: Some(language),
                code,
            } => self.add(language, code),
            BlockKind::FrontMatter(FrontMatter::Raw(yaml)) => self.add(YAML, yaml),
            BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
                blocks.iter().for_each(|kind| self.collect(kind))
            }
            BlockKind::List { items, .. } => items
                .iter()
                .flat_map(|item| &item.blocks)
                .for_each(|kind| self.collect(kind)),
            _ => {}
        }
    }

    fn add(&mut self, language: &str, code: &str) {
        let Some(found) = Language::from_name(language) else {
            return;
        };
        let by_code = self.0.entry(language.to_ascii_lowercase()).or_default();
        if by_code.contains_key(code) {
            return;
        }
        let mut document = Document::new(found);
        document.update(code.to_owned());
        by_code.insert(code.to_owned(), document.spans(0..code.len()));
    }

    fn get(&self, language: &str, code: &str) -> Option<&[Span]> {
        self.0
            .get(language.to_ascii_lowercase().as_str())?
            .get(code)
            .map(Vec::as_slice)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.values().map(HashMap::len).sum()
    }

    #[cfg(test)]
    pub(super) fn heap_bytes(&self) -> usize {
        self.0
            .iter()
            .map(|(language, by_code)| {
                language.capacity()
                    + by_code
                        .iter()
                        .map(|(code, spans)| {
                            code.capacity() + spans.capacity() * std::mem::size_of::<Span>()
                        })
                        .sum::<usize>()
            })
            .sum()
    }
}

pub(super) struct Mark {
    pub range: Range<usize>,
    pub background: Hsla,
}

/// From the piece index (0-based), the text length, and the `TextRun`s to draw, returns the range
/// to give a background; later ones overlap on top.
pub(super) type Marks<'a> = &'a dyn Fn(usize, usize, &[TextRun]) -> Vec<Mark>;

pub(super) struct Decor<'a> {
    block: usize,
    next_piece: Cell<usize>,
    marks: Marks<'a>,
    layouts: &'a Layouts,
    images: &'a ImageView,
    next_image: Cell<usize>,
    texts: &'static Texts,
}

impl<'a> Decor<'a> {
    pub(super) fn new(
        block: usize,
        marks: Marks<'a>,
        layouts: &'a Layouts,
        images: &'a ImageView,
        texts: &'static Texts,
    ) -> Decor<'a> {
        Decor {
            block,
            next_piece: Cell::new(0),
            marks,
            layouts,
            images,
            next_image: Cell::new(0),
            texts,
        }
    }

    fn piece(&self, text: String, runs: Vec<TextRun>) -> PieceText {
        let piece = self.next_piece.replace(self.next_piece.get() + 1);
        let marks = (self.marks)(piece, text.len(), &runs);
        let runs = marks.iter().fold(runs, |runs, mark| {
            recolor(runs, &mark.range, mark.background)
        });
        PieceText::new(
            StyledText::new(text).with_runs(runs),
            (self.block, piece),
            self.layouts.clone(),
        )
    }
}

fn recolor(runs: Vec<TextRun>, range: &Range<usize>, background: Hsla) -> Vec<TextRun> {
    let mut recolored = Vec::with_capacity(runs.len() + 2);
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        let (from, to) = (range.start.clamp(start, end), range.end.clamp(start, end));
        if from >= to {
            recolored.push(run);
        } else {
            let part = |len: usize, background_color: Option<Hsla>| TextRun {
                len,
                background_color,
                ..run.clone()
            };
            if start < from {
                recolored.push(part(from - start, run.background_color));
            }
            recolored.push(part(to - from, Some(background)));
            if to < end {
                recolored.push(part(end - to, run.background_color));
            }
        }
        start = end;
    }
    recolored
}

#[derive(Clone, Copy)]
struct Context<'a> {
    theme: &'a Theme,
    color: Color,
    size_px: f32,
    code: &'a CodeSpans,
    decor: &'a Decor<'a>,
}

pub(super) fn block(
    theme: &Theme,
    kind: &BlockKind,
    code: &CodeSpans,
    decor: &Decor,
) -> AnyElement {
    let context = Context {
        theme,
        color: theme.markdown.body,
        size_px: BODY_PX,
        code,
        decor,
    };
    render(kind, context)
}

fn render(kind: &BlockKind, context: Context) -> AnyElement {
    match kind {
        BlockKind::Heading { level, content, .. } => heading(*level, content, context),
        BlockKind::Paragraph(content) => paragraph(content, context),
        BlockKind::Code { language, code } => code_block(language.as_deref(), code, context),
        BlockKind::Mermaid { code, diagram } => mermaid_block(code, diagram, context),
        BlockKind::List {
            start,
            tight,
            items,
        } => list(*start, *tight, items, context),
        BlockKind::Quote { alert, blocks } => quote(*alert, blocks, context),
        BlockKind::Table {
            alignments,
            header,
            rows,
        } => table(alignments, Some(header), rows, context),
        BlockKind::Rule => rule(context),
        BlockKind::FrontMatter(front_matter) => front_matter_block(front_matter, context),
        BlockKind::Html(html) => html_block(html, context),
        BlockKind::Images { images, centered } => images_block(images, *centered, context),
        BlockKind::Footnote { number, blocks, .. } => footnote(*number, blocks, context),
    }
}

fn children(kinds: &[BlockKind], context: Context) -> AnyElement {
    children_with_gaps(kinds, false, context)
}

/// With `tight_lists`, the gap before a nested list is the same as the gap between items, not the
/// paragraph margin.
fn children_with_gaps(kinds: &[BlockKind], tight_lists: bool, context: Context) -> AnyElement {
    let last = kinds.len().saturating_sub(1);
    div()
        .w_full()
        .children(kinds.iter().enumerate().map(|(index, kind)| {
            let gap = match kinds.get(index + 1) {
                Some(BlockKind::List { .. }) if tight_lists => LIST_ITEM_GAP_PX,
                _ => BLOCK_GAP_PX,
            };
            div()
                .w_full()
                .when(index != last, |element| element.pb(px(gap)))
                .child(render(kind, context))
        }))
        .into_any_element()
}

fn body_font(theme: &Theme, weight: FontWeight, italic: bool) -> Font {
    Font {
        family: SharedString::from(theme.font.ui),
        weight,
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..Font::default()
    }
}

fn run(len: usize, font: Font, color: Color) -> TextRun {
    TextRun {
        len,
        font,
        color: Hsla::from(color),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn inline_runs(
    theme: &Theme,
    inlines: &Inlines,
    color: Color,
    base_weight: FontWeight,
) -> Vec<TextRun> {
    inlines
        .runs
        .iter()
        .map(|source| {
            let style = &source.style;
            let weight = if style.strong {
                FontWeight::BOLD
            } else {
                base_weight
            };
            let font = if style.code {
                font(theme, style.strong, style.emphasis)
            } else {
                body_font(theme, weight, style.emphasis)
            };
            let color = if style.link.is_some() {
                theme.markdown.link
            } else if style.html {
                theme.markdown.html
            } else {
                color
            };
            let hsla = Hsla::from(color);
            TextRun {
                len: source.range.len(),
                font,
                color: hsla,
                background_color: style
                    .code
                    .then(|| Hsla::from(theme.markdown.inline_code_background)),
                underline: style.link.is_some().then_some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(hsla),
                    wavy: false,
                }),
                strikethrough: style.strike.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(hsla),
                }),
            }
        })
        .collect()
}

fn inline_text(
    theme: &Theme,
    inlines: &Inlines,
    color: Color,
    base_weight: FontWeight,
    decor: &Decor,
) -> PieceText {
    decor.piece(
        inlines.text.clone(),
        inline_runs(theme, inlines, color, base_weight),
    )
}

fn paragraph(content: &Inlines, context: Context) -> AnyElement {
    div()
        .w_full()
        .text_size(px(context.size_px))
        .line_height(relative(BODY_LINE_HEIGHT))
        .child(inline_text(
            context.theme,
            content,
            context.color,
            FontWeight::NORMAL,
            context.decor,
        ))
        .into_any_element()
}

fn heading(level: u8, content: &Inlines, context: Context) -> AnyElement {
    let theme = context.theme;
    let (em, ruled) = match level {
        1 => (2.0, true),
        2 => (1.5, true),
        3 => (1.25, false),
        4 => (1.0, false),
        5 => (0.875, false),
        _ => (0.85, false),
    };
    let color = if level == 6 {
        theme.text.muted
    } else {
        theme.markdown.heading
    };
    div()
        .w_full()
        .pt(px(HEADING_EXTRA_TOP_PX))
        .text_size(px(BODY_PX * em))
        .line_height(relative(HEADING_LINE_HEIGHT))
        .when(ruled, |element| {
            element
                .pb(px(BODY_PX * em * 0.3))
                .border_b_1()
                .border_color(theme.border.subtle)
        })
        .child(inline_text(
            theme,
            content,
            color,
            FontWeight::BOLD,
            context.decor,
        ))
        .into_any_element()
}

fn code_text(theme: &Theme, code: &str, spans: Option<&[Span]>) -> (String, Vec<TextRun>) {
    let plain = theme.syntax.plain();
    let mut text = String::new();
    let mut runs = Vec::new();
    let mut push = |segment: &str, look: Look| {
        let expanded = segment.replace('\t', markdown::TAB_SPACES);
        if expanded.is_empty() {
            return;
        }
        let mut piece = run(
            expanded.len(),
            font(theme, look.bold, look.italic),
            look.color,
        );
        if look.underline {
            piece.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(piece.color),
                wavy: false,
            });
        }
        runs.push(piece);
        text.push_str(&expanded);
    };
    let mut at = 0;
    for span in spans.unwrap_or_default() {
        let start = span.range.start.max(at);
        let end = span.range.end.min(code.len());
        if start >= end {
            continue;
        }
        push(&code[at..start], plain);
        push(&code[start..end], theme.syntax.look(span.style));
        at = end;
    }
    push(&code[at..], plain);
    (text, runs)
}

fn code_block(language: Option<&str>, code: &str, context: Context) -> AnyElement {
    let spans = language.and_then(|language| context.code.get(language, code));
    code_element(code, spans, context)
}

fn code_element(code: &str, spans: Option<&[Span]>, context: Context) -> AnyElement {
    let (text, runs) = code_text(context.theme, code, spans);
    code_frame(context.theme)
        .child(context.decor.piece(text, runs))
        .into_any_element()
}

fn code_frame(theme: &Theme) -> Div {
    div()
        .w_full()
        .p(px(CODE_PADDING_PX))
        .rounded(px(theme.radius.medium))
        .bg(theme.markdown.code_background)
        .text_size(px(CODE_PX))
        .line_height(relative(CODE_LINE_HEIGHT))
}

fn mermaid_block(code: &str, diagram: &Result<Svg, DiagramError>, context: Context) -> AnyElement {
    match diagram {
        Ok(svg) => match context.decor.images.svg_state(svg) {
            ImageState::Loading | ImageState::Loaded { size: None, .. } => div().into_any_element(),
            ImageState::Failed => {
                failed_diagram(code, context.decor.texts.diagram_failed, false, context)
            }
            ImageState::Loaded {
                image,
                size: Some(natural),
            } => div()
                .w_full()
                .flex()
                .flex_row()
                .justify_center()
                .child(picture(
                    &format!("mermaid:{}", context.decor.block),
                    natural,
                    ImageSource::Render(image),
                ))
                .into_any_element(),
        },
        Err(error) => {
            let message = context.decor.texts.diagram_error(error);
            let first_line = message.lines().next().unwrap_or_default();
            failed_diagram(code, first_line, true, context)
        }
    }
}

fn failed_diagram(code: &str, message: &str, selectable: bool, context: Context) -> AnyElement {
    let theme = context.theme;
    let (text, runs) = code_text(theme, code, None);
    let code_element = if selectable {
        code_frame(theme).child(context.decor.piece(text, runs))
    } else {
        code_frame(theme).child(StyledText::new(text).with_runs(runs))
    };
    let runs = vec![run(
        message.len(),
        body_font(theme, FontWeight::NORMAL, false),
        theme.status.error,
    )];
    div()
        .w_full()
        .child(code_element)
        .child(
            div()
                .debug_selector(|| format!("mermaid-error:{message}"))
                .w_full()
                .pt(px(ALERT_TITLE_GAP_PX))
                .text_size(px(BODY_PX))
                .line_height(relative(BODY_LINE_HEIGHT))
                .child(StyledText::new(message.to_owned()).with_runs(runs)),
        )
        .into_any_element()
}

fn html_block(html: &str, context: Context) -> AnyElement {
    let text = html.trim_end().to_owned();
    let runs = vec![run(
        text.len(),
        font(context.theme, false, false),
        context.theme.markdown.html,
    )];
    div()
        .w_full()
        .text_size(px(CODE_PX))
        .line_height(relative(CODE_LINE_HEIGHT))
        .child(context.decor.piece(text, runs))
        .into_any_element()
}

fn rule(context: Context) -> AnyElement {
    div()
        .w_full()
        .pt(px(RULE_EXTRA_TOP_PX))
        .child(
            div()
                .w_full()
                .h(px(RULE_PX))
                .bg(context.theme.border.subtle),
        )
        .into_any_element()
}

pub(super) fn alert_style(theme: &Theme, alert: Alert) -> (&'static str, Color) {
    let colors = &theme.markdown.alerts;
    match alert {
        Alert::Note => ("Note", colors.note),
        Alert::Tip => ("Tip", colors.tip),
        Alert::Important => ("Important", colors.important),
        Alert::Warning => ("Warning", colors.warning),
        Alert::Caution => ("Caution", colors.caution),
    }
}

fn quote(alert: Option<Alert>, blocks: &[BlockKind], context: Context) -> AnyElement {
    let theme = context.theme;
    let inner = Context {
        color: theme.markdown.quote,
        ..context
    };
    let (title, bar) = match alert.map(|alert| alert_style(theme, alert)) {
        Some((name, color)) => (Some((name, color)), color),
        None => (None, theme.border.subtle),
    };
    div()
        .w_full()
        .pl(px(QUOTE_PADDING_PX))
        .border_l(px(QUOTE_BAR_PX))
        .border_color(bar)
        .children(title.map(|(name, color)| {
            let runs = vec![run(
                name.len(),
                body_font(theme, FontWeight::BOLD, false),
                color,
            )];
            div()
                .w_full()
                .pb(px(ALERT_TITLE_GAP_PX))
                .text_size(px(context.size_px))
                .line_height(relative(BODY_LINE_HEIGHT))
                .child(StyledText::new(name).with_runs(runs))
        }))
        .child(children(blocks, inner))
        .into_any_element()
}

fn footnote(number: usize, blocks: &[BlockKind], context: Context) -> AnyElement {
    let inner = Context {
        color: context.theme.markdown.quote,
        size_px: FOOTNOTE_PX,
        ..context
    };
    div()
        .w_full()
        .flex()
        .flex_row()
        .child(
            div()
                .flex_none()
                .w(px(LIST_INDENT_PX))
                .pr(px(LIST_MARKER_GAP_PX))
                .flex()
                .flex_row()
                .justify_end()
                .child(marker_text(
                    context.theme,
                    format!("{number}."),
                    context.theme.text.muted,
                    FOOTNOTE_PX,
                )),
        )
        .child(div().flex_1().min_w(px(0.0)).child(children(blocks, inner)))
        .into_any_element()
}

fn alt_text(alt: &str, theme: &Theme, image_word: &str) -> AnyElement {
    let text = format!("[{image_word}: {alt}]");
    let runs = vec![run(
        text.len(),
        body_font(theme, FontWeight::NORMAL, false),
        theme.text.muted,
    )];
    div()
        .debug_selector(|| format!("image-alt:{alt}"))
        .max_w_full()
        .text_size(px(BODY_PX))
        .line_height(relative(BODY_LINE_HEIGHT))
        .child(
            div()
                .debug_selector({
                    let text = text.clone();
                    move || format!("image-alt-text:{text}")
                })
                .child(StyledText::new(text).with_runs(runs)),
        )
        .into_any_element()
}

fn picture(selector: &str, shown: gpui::Size<gpui::Pixels>, source: ImageSource) -> Div {
    div()
        .debug_selector(|| selector.to_owned())
        .flex_none()
        .w(shown.width)
        .max_w(relative(1.0))
        .aspect_ratio(shown.width / shown.height)
        .child(img(source).size_full())
}

fn loaded_image(
    image: &Image,
    source: ImageSource,
    natural: gpui::Size<gpui::Pixels>,
    context: Context,
) -> AnyElement {
    let shown = specified_size(natural, image);
    let picture = picture(&format!("image:{}", image.src), shown, source);
    match (&image.link, context.decor.images.open_handler()) {
        (Some(link), Some(open)) => {
            let link = link.clone();
            let index = context
                .decor
                .next_image
                .replace(context.decor.next_image.get() + 1);
            let id = ElementId::from((
                ElementId::from(("markdown-image", context.decor.block)),
                index.to_string(),
            ));
            picture
                .id(id)
                .cursor_pointer()
                .on_click(move |_: &ClickEvent, _, cx| open(&link, cx))
                .into_any_element()
        }
        _ => picture.into_any_element(),
    }
}

fn images_block(images: &[Image], centered: bool, context: Context) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(IMAGE_GAP_PX))
        .when(centered, |element| element.justify_center())
        .children(
            images
                .iter()
                .filter_map(|image| match context.decor.images.state(&image.src) {
                    ImageState::Loading | ImageState::Loaded { size: None, .. } => None,
                    ImageState::Failed => Some(alt_text(
                        &image.alt,
                        context.theme,
                        context.decor.texts.image,
                    )),
                    ImageState::Loaded {
                        image: data,
                        size: Some(natural),
                    } => Some(loaded_image(
                        image,
                        ImageSource::Render(data),
                        natural,
                        context,
                    )),
                }),
        )
        .into_any_element()
}

fn list(start: Option<u64>, tight: bool, items: &[ListItem], context: Context) -> AnyElement {
    div()
        .w_full()
        .children(items.iter().enumerate().map(|(index, item)| {
            let marker = match (item.task, start) {
                (Some(checked), _) => checkbox(checked, context.theme),
                (None, Some(start)) => marker_text(
                    context.theme,
                    format!("{}.", start + index as u64),
                    context.color,
                    context.size_px,
                ),
                (None, None) => marker_text(
                    context.theme,
                    "•".to_owned(),
                    context.color,
                    context.size_px,
                ),
            };
            div()
                .w_full()
                .flex()
                .flex_row()
                .when(index != 0, |element| element.pt(px(LIST_ITEM_GAP_PX)))
                .child(
                    div()
                        .flex_none()
                        .w(px(LIST_INDENT_PX))
                        .pr(px(LIST_MARKER_GAP_PX))
                        .flex()
                        .flex_row()
                        .justify_end()
                        .child(marker),
                )
                .child(div().flex_1().min_w(px(0.0)).child(children_with_gaps(
                    &item.blocks,
                    tight,
                    context,
                )))
        }))
        .into_any_element()
}

fn marker_text(theme: &Theme, text: String, color: Color, size: f32) -> AnyElement {
    let runs = vec![run(
        text.len(),
        body_font(theme, FontWeight::NORMAL, false),
        color,
    )];
    div()
        .text_size(px(size))
        .line_height(relative(BODY_LINE_HEIGHT))
        .child(StyledText::new(text).with_runs(runs))
        .into_any_element()
}

fn checkbox(checked: bool, theme: &Theme) -> AnyElement {
    div()
        .h(px(BODY_PX * BODY_LINE_HEIGHT))
        .flex()
        .items_center()
        .child(
            div()
                .size(px(CHECKBOX_PX))
                .rounded(px(theme.radius.small))
                .border_1()
                .border_color(if checked {
                    theme.accent.primary
                } else {
                    theme.text.muted
                })
                .when(checked, |element| {
                    element
                        .bg(theme.accent.primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(theme.surface.base)
                        .child("✓")
                }),
        )
        .into_any_element()
}

fn column_weights(header: Option<&[Inlines]>, rows: &[Vec<Inlines>]) -> Vec<f32> {
    let columns = header
        .map_or(0, <[Inlines]>::len)
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    (0..columns)
        .map(|column| {
            let widest = header
                .into_iter()
                .flatten()
                .chain(rows.iter().flat_map(|row| row.get(column)))
                .map(|cell| cell.text.width())
                .max()
                .unwrap_or(0);
            widest.clamp(MIN_COLUMN_WEIGHT, MAX_COLUMN_WEIGHT) as f32
        })
        .collect()
}

fn table(
    alignments: &[Alignment],
    header: Option<&[Inlines]>,
    rows: &[Vec<Inlines>],
    context: Context,
) -> AnyElement {
    let weights = column_weights(header, rows);
    let row_element = |cells: &[Inlines], weight: FontWeight, striped: bool| {
        div()
            .w_full()
            .flex()
            .flex_row()
            .when(striped, |element| element.bg(context.theme.markdown.stripe))
            .children(weights.iter().enumerate().map(|(column, grow)| {
                let content = cells.get(column).map(|cell| {
                    inline_text(context.theme, cell, context.color, weight, context.decor)
                });
                div()
                    .flex_grow(*grow)
                    .flex_basis(px(0.0))
                    .min_w(px(0.0))
                    .px(px(CELL_PADDING_X_PX))
                    .py(px(CELL_PADDING_Y_PX))
                    .border_r_1()
                    .border_b_1()
                    .border_color(context.theme.border.subtle)
                    .map(|cell| match alignments.get(column) {
                        Some(Alignment::Center) => cell.text_center(),
                        Some(Alignment::Right) => cell.text_right(),
                        _ => cell,
                    })
                    .children(content)
            }))
    };
    div()
        .w_full()
        .text_size(px(BODY_PX))
        .line_height(relative(BODY_LINE_HEIGHT))
        .border_l_1()
        .border_t_1()
        .border_color(context.theme.border.subtle)
        .children(header.map(|cells| row_element(cells, FontWeight::SEMIBOLD, false)))
        .children(
            rows.iter()
                .enumerate()
                .map(|(index, cells)| row_element(cells, FontWeight::NORMAL, index % 2 == 1)),
        )
        .into_any_element()
}

fn front_matter_block(front_matter: &FrontMatter, context: Context) -> AnyElement {
    match front_matter {
        FrontMatter::Table(pairs) => {
            let rows: Vec<Vec<Inlines>> = pairs
                .iter()
                .map(|(key, value)| vec![strong_text(key), plain_text(value)])
                .collect();
            table(&[], None, &rows, context)
        }
        FrontMatter::Raw(yaml) => code_element(yaml, context.code.get(YAML, yaml), context),
    }
}

fn plain_text(text: &str) -> Inlines {
    styled_text(text, markdown::Style::default())
}

fn strong_text(text: &str) -> Inlines {
    styled_text(
        text,
        markdown::Style {
            strong: true,
            ..markdown::Style::default()
        },
    )
}

fn styled_text(text: &str, style: markdown::Style) -> Inlines {
    Inlines {
        text: text.to_owned(),
        runs: vec![markdown::Run {
            range: 0..text.len(),
            style,
        }],
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, InteractiveElement, Pixels, TestAppContext, point, size};
    use highlight::Style;

    use super::*;

    fn rendered_bounds(markdown: &str, cx: &mut TestAppContext) -> Bounds<Pixels> {
        let blocks = crate::parse_for_test(markdown);
        let code = CodeSpans::of(&blocks);
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let layouts = Layouts::default();
        let images = ImageView::default();
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(600.0), px(600.0)),
            |_, _| {
                let decor = Decor::new(
                    0,
                    &|_, _, _| Vec::new(),
                    &layouts,
                    &images,
                    &crate::texts::EN,
                );
                div()
                    .w(px(600.0))
                    .child(div().debug_selector(|| "block".into()).child(block(
                        &Theme::DUSK,
                        &blocks[0].kind,
                        &code,
                        &decor,
                    )))
            },
        );
        cx.debug_bounds("block").expect("the block is drawn")
    }

    fn spans_for(text: &str) -> (String, CodeSpans) {
        let blocks = crate::parse_for_test(text);
        let BlockKind::Code { code, .. } = &blocks[0].kind else {
            panic!("expected a code block");
        };
        (code.clone(), CodeSpans::of(&blocks))
    }

    fn drawn_runs(markdown: &str) -> Vec<Vec<TextRun>> {
        let blocks = crate::parse_for_test(markdown);
        let code = CodeSpans::of(&blocks);
        let layouts = Layouts::default();
        let images = ImageView::default();
        let drawn = std::cell::RefCell::new(Vec::new());
        let record = |_: usize, _: usize, runs: &[TextRun]| {
            drawn.borrow_mut().push(runs.to_vec());
            Vec::new()
        };
        for block_data in &blocks {
            let decor = Decor::new(0, &record, &layouts, &images, &crate::texts::EN);
            block(&Theme::DUSK, &block_data.kind, &code, &decor);
        }
        drawn.take()
    }

    // Summary: The text of paragraphs, lists, and table cells (including the table header row) uses
    // the body color `markdown.body`.
    #[test]
    fn paragraphs_lists_and_table_cells_use_the_body_color() {
        // Arrange: A document with a paragraph, lists (numbered and not), and a table (header row
        // and body row).
        let text = "段落\n\n- 項目\n\n1. 番号\n\n| a | b |\n|---|---|\n| c | d |\n";

        // Act: Draw with `block()` and collect the `TextRun`s of each piece.
        let drawn = drawn_runs(text);

        // Assert: All `TextRun`s of seven pieces (one paragraph, two lists, four cells) are
        // `#c4bed2`, not `text.primary`.
        assert_eq!(Theme::DUSK.markdown.body.hex(), 0xc4bed2);
        assert_eq!(drawn.len(), 7);
        for run in drawn.iter().flatten() {
            assert_eq!(run.color, Hsla::from(Theme::DUSK.markdown.body));
            assert_ne!(run.color, Hsla::from(Theme::DUSK.text.primary));
        }
    }

    // Summary: Headings from level 1 to level 6 are BOLD, and use `markdown.heading` except level
    // 6, which uses `text.muted`.
    #[test]
    fn headings_are_bold_in_the_heading_color() {
        // Act: Draw six heading levels with `block()` and collect the `TextRun`s of each piece.
        let drawn = drawn_runs("# a\n\n## b\n\n### c\n\n#### d\n\n##### e\n\n###### f\n");

        // Assert: Each heading has one `TextRun`, all with BOLD weight; the color is
        // `markdown.heading` up to level 5 and `text.muted` at level 6.
        assert_eq!(drawn.len(), 6);
        for (index, runs) in drawn.iter().enumerate() {
            let expected = if index == 5 {
                Theme::DUSK.text.muted
            } else {
                Theme::DUSK.markdown.heading
            };
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].font.weight, FontWeight::BOLD, "{}", index + 1);
            assert_eq!(runs[0].color, Hsla::from(expected), "{}", index + 1);
        }
    }

    // Summary: The color of link text is `#7fd6d0`, equal to the source syntax's `Style::Link`
    // color.
    #[test]
    fn links_use_the_syntax_link_color() {
        // Act: Draw a paragraph that contains a link with `block()` and collect the `TextRun`s of
        // each piece.
        let drawn = drawn_runs("前 [リンク](https://x.test/) 後\n");

        // Assert: The link's `TextRun` is `#7fd6d0` with an underline, equal to the syntax
        // `Style::Link` color, and the text before and after uses the body color.
        assert_eq!(drawn.len(), 1);
        let link = Hsla::from(Theme::DUSK.syntax.look(Style::Link).color);
        assert_eq!(Theme::DUSK.markdown.link.hex(), 0x7fd6d0);
        assert_eq!(
            Theme::DUSK.markdown.link,
            Theme::DUSK.syntax.look(Style::Link).color
        );
        let colors: Vec<(Hsla, bool)> = drawn[0]
            .iter()
            .map(|run| (run.color, run.underline.is_some()))
            .collect();
        assert_eq!(
            colors,
            [
                (Hsla::from(Theme::DUSK.markdown.body), false),
                (link, true),
                (Hsla::from(Theme::DUSK.markdown.body), false),
            ]
        );
    }

    // Summary: For every kind of block, the sequence of drawn `StyledText` strings equals
    // `BlockKind::pieces()`.
    #[gpui::test]
    fn drawn_texts_equal_the_pieces_of_every_kind_of_block(cx: &mut TestAppContext) {
        // Arrange: Two documents containing every kind of block (including a drawable diagram and a
        // failing one); one where the front matter becomes a table and one where it becomes the
        // whole YAML text.
        let documents = [
            "---\ntitle: t\ntags: x\n---\n\n# 見出し1\n\n###### 見出し6\n\n本文 **太字** [link](https://x.test/) 日本語。\n\n- a\n- [ ] b\n- [x] c\n  1. n\n\n3. x\n4. y\n\n> 引用\n>\n> ```rust\n> fn main() {\tlet x = 1; }\n> ```\n\n| 左 | 中 | 右 |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n| 4 |  | 6 |\n\n---\n\n<div>html</div>\n\n![alt](a.png)\n\n<p align=\"center\"><img src=\"b.png\" width=\"20\"></p>\n\n> [!WARNING]\n> 注意 [link](https://x.test/)\n\n脚注[^1]と[^zz]。\n\n[^1]: 定義 **太字**\n\n    続き\n\n#\n\n```\n```\n\n```mermaid\nflowchart TD\n  A --> B\n```\n\n```mermaid\nflowchart TD\n  A -->\n```\n",
            "---\nlist:\n  - a\n  - b\n---\n\n```\n\tx\n```\n",
        ];
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        for text in documents {
            let blocks = crate::parse_for_test(text);
            let code = CodeSpans::of(&blocks);
            let layouts = Layouts::default();
            let images = ImageView::default();

            // Act: Draw all blocks.
            cx.draw(
                point(px(0.0), px(0.0)),
                size(px(600.0), px(20_000.0)),
                |_, _| {
                    div().w(px(600.0)).children(blocks.iter().enumerate().map(
                        |(index, block_data)| {
                            let decor = Decor::new(
                                index,
                                &|_, _, _| Vec::new(),
                                &layouts,
                                &images,
                                &crate::texts::EN,
                            );
                            block(&Theme::DUSK, &block_data.kind, &code, &decor)
                        },
                    ))
                },
            );

            // Assert: The sequence of drawn strings equals `pieces()` tagged with the block index
            // and the piece index.
            let expected: Vec<(usize, usize, String)> = blocks
                .iter()
                .enumerate()
                .flat_map(|(index, block_data)| {
                    block_data
                        .kind
                        .pieces()
                        .into_iter()
                        .enumerate()
                        .map(move |(piece, found)| (index, piece, found.text))
                })
                .collect();
            assert!(expected.len() >= 2);
            assert_eq!(layouts.texts(), expected);
        }
    }

    // Summary: A `TextRun` is split at the range that gets a background color, the total length is
    // unchanged, and only inside the range gets the background.
    #[test]
    fn recolor_splits_runs_at_the_range() {
        // Arrange: Two `TextRun`s of lengths 4 and 6 (the first has an original background).
        let theme = Theme::DUSK;
        let original = Hsla::from(theme.markdown.inline_code_background);
        let mut first = run(
            4,
            body_font(&theme, FontWeight::NORMAL, false),
            theme.text.primary,
        );
        first.background_color = Some(original);
        let second = run(
            6,
            body_font(&theme, FontWeight::NORMAL, false),
            theme.text.primary,
        );
        let mark = Hsla::from(theme.accent.primary);

        // Act: Give a background to 2..7.
        let runs = recolor(vec![first, second], &(2..7), mark);

        // Assert: It splits into lengths 2, 2, 3, and 3; only inside the range gets the new
        // background, and outside keeps the original.
        let shape: Vec<(usize, Option<Hsla>)> = runs
            .iter()
            .map(|run| (run.len, run.background_color))
            .collect();
        assert_eq!(
            shape,
            [
                (2, Some(original)),
                (2, Some(mark)),
                (3, Some(mark)),
                (3, None)
            ]
        );
    }

    // Summary: The text of a code block is split by highlight colors, and keywords get the same
    // color as in `file_view`.
    #[test]
    fn code_text_is_colored_by_highlight_spans() {
        // Arrange: Build the color ranges of a Rust code block.
        let (code, spans) = spans_for("```rust\nfn main() {}\n```\n");

        // Act: Build the text and `TextRun`s from the color ranges.
        let (text, runs) = code_text(&Theme::DUSK, &code, spans.get("rust", &code));

        // Assert: The text is the code as it is, the total `TextRun` length equals the text length,
        // and the leading `fn` has the keyword color.
        assert_eq!(text, "fn main() {}");
        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), text.len());
        assert_eq!(runs[0].len, 2);
        assert_eq!(
            runs[0].color,
            Hsla::from(Theme::DUSK.syntax.look(Style::Keyword).color)
        );
        assert!(
            runs.iter()
                .any(|run| run.color == Hsla::from(Theme::DUSK.text.primary))
        );
    }

    // Summary: Code without color ranges becomes one `TextRun` entirely in the body color.
    #[test]
    fn code_without_spans_is_one_plain_run() {
        // Act: Build `TextRun`s without color ranges.
        let (text, runs) = code_text(&Theme::DUSK, "a b", None);

        // Assert: One `TextRun` covers the whole text in the body color.
        assert_eq!(text, "a b");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len, 3);
        assert_eq!(runs[0].color, Hsla::from(Theme::DUSK.text.primary));
    }

    // Summary: Tabs in code are replaced with spaces, and the `TextRun` lengths still fit.
    #[test]
    fn tabs_in_code_become_spaces_with_matching_run_lengths() {
        // Act: Build `TextRun`s from code that contains a tab.
        let (text, runs) = code_text(&Theme::DUSK, "a\tb", None);

        // Assert: A tab becomes four spaces, and the total `TextRun` length equals the text length.
        assert_eq!(text, "a    b");
        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), text.len());
    }

    // Summary: The same color ranges are found even when the case of the language name differs, and
    // an unknown language finds none.
    #[test]
    fn code_spans_are_found_by_case_insensitive_language() {
        // Arrange: The color ranges of a document containing Rust with a language name that has
        // uppercase letters and a code block in an unknown language.
        let blocks =
            crate::parse_for_test("```Rust\nlet x = 1;\n```\n\n```nope\nlet x = 1;\n```\n");
        let spans = CodeSpans::of(&blocks);

        // Act & Assert: Both lowercase and uppercase language names find them, and an unknown
        // language and other code do not.
        assert!(
            spans
                .get("RUST", "let x = 1;")
                .is_some_and(|spans| !spans.is_empty())
        );
        assert!(
            spans
                .get("rust", "let x = 1;")
                .is_some_and(|spans| !spans.is_empty())
        );
        assert!(spans.get("nope", "let x = 1;").is_none());
        assert!(spans.get("rust", "let y = 2;").is_none());
    }

    // Summary: The height of a code block is just the number of code lines, and no empty line is
    // added after the last newline.
    #[gpui::test]
    fn code_block_height_has_no_extra_line_for_the_final_newline(cx: &mut TestAppContext) {
        // Act: Draw a code block of one line, one of two lines, and one with an intentional empty
        // line at the end.
        let one = rendered_bounds("```\na\n```\n", cx).size.height;
        let two = rendered_bounds("```\na\nb\n```\n", cx).size.height;
        let trailing_blank = rendered_bounds("```\na\n\n```\n", cx).size.height;

        // Assert: One line has the margin plus the height of one line, two lines are exactly one
        // line taller, and a trailing empty line counts as a line (the line height is rounded, so
        // an error is allowed).
        let line = two - one;
        assert!((line - px(CODE_PX * CODE_LINE_HEIGHT)).abs() < px(1.0));
        assert!((one - line - px(CODE_PADDING_PX * 2.0)).abs() < px(1.0));
        assert!((trailing_blank - two).abs() < px(0.01));
    }

    // Summary: A nested list in a tight list follows right under the item text, and in a loose list
    // the paragraph margin is inserted.
    #[gpui::test]
    fn nested_list_follows_the_item_text_closely_only_in_tight_lists(cx: &mut TestAppContext) {
        // Act: Draw a tight list and a loose list that have nested lists.
        let tight = rendered_bounds("- a\n- b\n  - c\n  - d\n- e\n", cx)
            .size
            .height;
        let loose = rendered_bounds("- a\n\n- b\n\n  - c\n  - d\n\n- e\n", cx)
            .size
            .height;

        // Assert: The tight list has five lines and four gaps between items (before the nested list
        // is also the same as between items), and the loose list uses the paragraph margin between
        // items and before the nested list.
        let line = px(BODY_PX * BODY_LINE_HEIGHT);
        assert!((tight - (line * 5.0 + px(LIST_ITEM_GAP_PX * 4.0))).abs() < px(0.01));
        assert!(
            (loose - (line * 5.0 + px(LIST_ITEM_GAP_PX * 3.0 + BLOCK_GAP_PX))).abs() < px(0.01)
        );
    }
}
