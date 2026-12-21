use std::iter::Peekable;
use std::ops::{Deref, DerefMut};

use pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

use crate::footnote::{self, Footnotes};
use crate::inline::InlineBuilder;
use crate::mermaid::{DiagramColors, Diagrams};
use crate::{Alert, Alignment, Block, BlockKind, FrontMatter, Inlines, ListItem, images};

const MERMAID: &str = "mermaid";

#[derive(Clone, Copy)]
struct ParseContext<'a> {
    diagrams: &'a Diagrams,
    colors: DiagramColors,
    image_label: &'static str,
}

struct Events<'a> {
    iter: Peekable<pulldown_cmark::OffsetIter<'a>>,
    footnotes: &'a Footnotes,
    context: ParseContext<'a>,
}

impl<'a> Deref for Events<'a> {
    type Target = Peekable<pulldown_cmark::OffsetIter<'a>>;

    fn deref(&self) -> &Self::Target {
        &self.iter
    }
}

impl DerefMut for Events<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.iter
    }
}

const BLOCK_OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_GFM);

const OPTIONS_WITH_FRONT_MATTER: Options =
    BLOCK_OPTIONS.union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);

/// `image_label` is the word that stands for an image in the text: `[Image: alt]` for an image
/// with alt text, and `[Image]` for one without.
pub fn parse(text: &str, colors: DiagramColors, image_label: &'static str) -> Vec<Block> {
    parse_reusing(text, &Diagrams::default(), colors, image_label)
}

/// A code block that has a diagram drawn in `diagrams` with the `colors` palette uses that result
/// without calling Mermaid.
pub fn parse_reusing(
    text: &str,
    diagrams: &Diagrams,
    colors: DiagramColors,
    image_label: &'static str,
) -> Vec<Block> {
    let footnotes = Footnotes::scan(text, OPTIONS_WITH_FRONT_MATTER);
    let context = ParseContext {
        diagrams,
        colors,
        image_label,
    };
    let mut blocks = parse_with(text, OPTIONS_WITH_FRONT_MATTER, 0, &footnotes, context);
    crate::anchor::assign(&mut blocks);
    blocks
}

/// Returns the ranges shifted by `offset`.
fn parse_with(
    text: &str,
    options: Options,
    offset: usize,
    footnotes: &Footnotes,
    context: ParseContext,
) -> Vec<Block> {
    let mut events = Events {
        iter: Parser::new_ext(text, options).into_offset_iter().peekable(),
        footnotes,
        context,
    };
    let mut blocks = Vec::new();
    while let Some((event, source)) = events.next() {
        // pulldown-cmark treats any YAML enclosed by `---` anywhere in the document as front
        // matter.
        if let Event::Start(Tag::MetadataBlock(kind)) = &event
            && source.start != 0
        {
            skip(&mut events, TagEnd::MetadataBlock(*kind));
            blocks.extend(reparse_without_front_matter(
                &text[source.clone()],
                offset + source.start,
                footnotes,
                context,
            ));
            continue;
        }
        if let Some(kind) = block(event, &mut events) {
            blocks.push(Block {
                source: offset + source.start..offset + source.end,
                kind,
            });
        }
    }
    blocks
}

/// `None` if it is not a block.
fn block(event: Event, events: &mut Events) -> Option<BlockKind> {
    match event {
        Event::Start(tag) => start_block(tag, events),
        Event::Rule => Some(BlockKind::Rule),
        _ => None,
    }
}

fn start_block(tag: Tag, events: &mut Events) -> Option<BlockKind> {
    Some(match tag {
        Tag::Paragraph => paragraph(events),
        Tag::Heading { level, .. } => BlockKind::Heading {
            level: heading_level(level),
            content: inlines(events, TagEnd::Heading(level)),
            anchor: String::new(),
        },
        Tag::CodeBlock(kind) => code_block(kind, events),
        Tag::List(start) => {
            let (tight, items) = list_items(events);
            BlockKind::List {
                start,
                tight,
                items,
            }
        }
        Tag::BlockQuote(kind) => BlockKind::Quote {
            alert: kind.map(alert),
            blocks: children(events, TagEnd::BlockQuote(kind)),
        },
        Tag::FootnoteDefinition(label) => BlockKind::Footnote {
            number: events.footnotes.number(&label).unwrap_or_default(),
            anchor: footnote::anchor(&label),
            blocks: children(events, TagEnd::FootnoteDefinition),
            label: label.to_string(),
        },
        Tag::Table(alignments) => table(alignments, events),
        Tag::HtmlBlock => html_block(text_until(events, TagEnd::HtmlBlock)),
        Tag::MetadataBlock(kind) => BlockKind::FrontMatter(front_matter(text_until(
            events,
            TagEnd::MetadataBlock(kind),
        ))),
        other => {
            skip(events, other.to_end());
            return None;
        }
    })
}

fn reparse_without_front_matter(
    text: &str,
    offset: usize,
    footnotes: &Footnotes,
    context: ParseContext,
) -> Vec<Block> {
    parse_with(text, BLOCK_OPTIONS, offset, footnotes, context)
}

fn alert(kind: BlockQuoteKind) -> Alert {
    match kind {
        BlockQuoteKind::Note => Alert::Note,
        BlockQuoteKind::Tip => Alert::Tip,
        BlockQuoteKind::Important => Alert::Important,
        BlockQuoteKind::Warning => Alert::Warning,
        BlockQuoteKind::Caution => Alert::Caution,
    }
}

fn paragraph(events: &mut Events) -> BlockKind {
    let mut collected = Vec::new();
    for (event, _) in events.by_ref() {
        if event == Event::End(TagEnd::Paragraph) {
            break;
        }
        collected.push(event);
    }
    if let Some(images) = images::from_paragraph(&collected) {
        return BlockKind::Images {
            images,
            centered: false,
        };
    }
    let mut builder = InlineBuilder::new(events.context.image_label);
    for event in &collected {
        builder.feed(event, events.footnotes);
    }
    BlockKind::Paragraph(builder.finish())
}

fn html_block(html: String) -> BlockKind {
    match images::from_html_block(&html) {
        Some((images, centered)) => BlockKind::Images { images, centered },
        None => BlockKind::Html(html),
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn skip(events: &mut Events, end: TagEnd) {
    let mut depth = 0usize;
    for (event, _) in events.by_ref() {
        match event {
            Event::Start(tag) if tag.to_end() == end => depth += 1,
            Event::End(found) if found == end => {
                if depth == 0 {
                    return;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
}

fn inlines(events: &mut Events, end: TagEnd) -> Inlines {
    let mut builder = InlineBuilder::new(events.context.image_label);
    while let Some((event, _)) = events.next() {
        if event == Event::End(end) {
            break;
        }
        builder.feed(&event, events.footnotes);
    }
    builder.finish()
}

fn text_until(events: &mut Events, end: TagEnd) -> String {
    let mut text = String::new();
    for (event, _) in events.by_ref() {
        match event {
            Event::End(found) if found == end => break,
            Event::Text(part) | Event::Html(part) => text.push_str(&part),
            _ => {}
        }
    }
    text
}

fn code_block(kind: CodeBlockKind, events: &mut Events) -> BlockKind {
    let language = match kind {
        CodeBlockKind::Fenced(info) => info
            .split_whitespace()
            .next()
            .map(|name| name.trim_matches(['{', '}', '.']).to_owned())
            .filter(|name| !name.is_empty()),
        CodeBlockKind::Indented => None,
    };
    let mut code = text_until(events, TagEnd::CodeBlock);
    if code.ends_with('\n') {
        code.pop();
    }
    if language
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(MERMAID))
    {
        let diagram = events
            .context
            .diagrams
            .diagram(&code, events.context.colors);
        return BlockKind::Mermaid { code, diagram };
    }
    BlockKind::Code { language, code }
}

/// pulldown-cmark does not emit paragraph start and end events for items of a tight list.
fn children(events: &mut Events, end: TagEnd) -> Vec<BlockKind> {
    let mut blocks = Vec::new();
    let image_label = events.context.image_label;
    let mut pending = InlineBuilder::new(image_label);
    while let Some((event, _)) = events.next() {
        if event == Event::End(end) {
            break;
        }
        if pending.feed(&event, events.footnotes) {
            continue;
        }
        flush(&mut pending, &mut blocks, image_label);
        if let Some(kind) = block(event, events) {
            blocks.push(kind);
        }
    }
    flush(&mut pending, &mut blocks, image_label);
    blocks
}

fn flush(pending: &mut InlineBuilder, blocks: &mut Vec<BlockKind>, image_label: &'static str) {
    let builder = std::mem::replace(pending, InlineBuilder::new(image_label));
    if !builder.is_empty() {
        blocks.push(BlockKind::Paragraph(builder.finish()));
    }
}

fn list_items(events: &mut Events) -> (bool, Vec<ListItem>) {
    let mut items = Vec::new();
    let mut tight = true;
    while let Some((event, _)) = events.next() {
        match event {
            Event::End(TagEnd::List(_)) => break,
            Event::Start(Tag::Item) => {
                let task = match events.peek() {
                    Some((Event::TaskListMarker(checked), _)) => Some(*checked),
                    _ => None,
                };
                if task.is_some() {
                    events.next();
                }
                tight &= !matches!(events.peek(), Some((Event::Start(Tag::Paragraph), _)));
                items.push(ListItem {
                    task,
                    blocks: children(events, TagEnd::Item),
                });
            }
            _ => {}
        }
    }
    (tight, items)
}

fn table(alignments: Vec<pulldown_cmark::Alignment>, events: &mut Events) -> BlockKind {
    let mut header = Vec::new();
    let mut rows: Vec<Vec<Inlines>> = Vec::new();
    while let Some((event, _)) = events.next() {
        match event {
            Event::End(TagEnd::Table) => break,
            Event::Start(Tag::TableHead) => header = cells(events, TagEnd::TableHead),
            Event::Start(Tag::TableRow) => rows.push(cells(events, TagEnd::TableRow)),
            _ => {}
        }
    }
    BlockKind::Table {
        alignments: alignments.into_iter().map(alignment).collect(),
        header,
        rows,
    }
}

fn alignment(alignment: pulldown_cmark::Alignment) -> Alignment {
    match alignment {
        pulldown_cmark::Alignment::None | pulldown_cmark::Alignment::Left => Alignment::Left,
        pulldown_cmark::Alignment::Center => Alignment::Center,
        pulldown_cmark::Alignment::Right => Alignment::Right,
    }
}

fn cells(events: &mut Events, end: TagEnd) -> Vec<Inlines> {
    let mut cells = Vec::new();
    while let Some((event, _)) = events.next() {
        match event {
            Event::End(found) if found == end => break,
            Event::Start(Tag::TableCell) => cells.push(inlines(events, TagEnd::TableCell)),
            _ => {}
        }
    }
    cells
}

fn front_matter(text: String) -> FrontMatter {
    let mut pairs = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match key_value(line) {
            Some(pair) => pairs.push(pair),
            None => return FrontMatter::Raw(text.trim_end().to_owned()),
        }
    }
    if pairs.is_empty() {
        return FrontMatter::Raw(String::new());
    }
    FrontMatter::Table(pairs)
}

fn key_value(line: &str) -> Option<(String, String)> {
    let (key, value) = line.split_once(':')?;
    let is_key = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let value = value.trim();
    let separated = value.is_empty() || line[key.len() + 1..].starts_with([' ', '\t']);
    if !is_key || !separated || is_collection(value) {
        return None;
    }
    Some((key.to_owned(), unquote(value).to_owned()))
}

fn is_collection(value: &str) -> bool {
    value.starts_with(['[', '{', '|', '>', '&', '*', '!'])
        || value == "-"
        || value.starts_with("- ")
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}
