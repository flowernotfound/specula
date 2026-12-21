//! Builds the `Span`s of a given range from an already parsed tree.
//!
//! Runs the queries limited to a range, under the same rules as
//! `tree_sitter_highlight::Highlighter` (overlap resolution, injections, locals). `Highlighter`
//! cannot take a tree from outside and cannot limit the range, so the same structure is built here.

use std::collections::HashSet;
use std::ops::Range as ByteRange;

use tree_sitter::{
    Node, Parser, Point, Query, QueryCursor, QueryMatch, Range, StreamingIterator, Tree,
};

use crate::config::{self, Grammar, LayerConfig};
use crate::index::{Indexes, LocalEntry};
use crate::{Span, Style};

/// Returns the `Span`s overlapping `range` of `text` in ascending order without overlaps. `tree` is
/// the tree of `text` parsed with the language of `config`, `indexes` is the index of that tree,
/// and `combined` is the `injection.combined` layers of that tree.
pub(crate) fn spans(
    config: &'static LayerConfig,
    tree: &Tree,
    indexes: &Indexes,
    combined: &[CombinedLayer],
    text: &str,
    range: ByteRange<usize>,
) -> Vec<Span> {
    let range = range.start.min(text.len())..range.end.min(text.len());
    if range.is_empty() {
        return Vec::new();
    }
    let mut run = Run {
        text,
        range,
        root_name: config.name,
        parser: Parser::new(),
        layers: Vec::new(),
        byte_offset: 0,
        next_event: None,
        last_highlight_range: None,
        stack: Vec::new(),
        spans: Vec::new(),
    };
    run.layers = run.build_layers(config, 0, whole_ranges(), Some((tree, indexes, combined)));
    run.sort_layers();
    while let Some(event) = run.next_event() {
        run.consume(event);
        if run.byte_offset >= run.range.end {
            break;
        }
    }
    run.spans
}

#[derive(Clone, Copy)]
enum Event {
    Source { start: usize, end: usize },
    Start(Style),
    End,
}

struct Capture {
    start: usize,
    end: usize,
    node_id: usize,
    index: u32,
    pattern: usize,
    match_id: u32,
    /// For a `local.definition` capture, the range of `local.definition-value` in the same match.
    definition_value: ByteRange<usize>,
    /// Held only by the first capture of a match for an injection pattern.
    injection: Option<Injection>,
}

pub(crate) struct Injection {
    pub(crate) language: Option<String>,
    pub(crate) content: Option<Content>,
    pub(crate) include_children: bool,
}

pub(crate) struct Content {
    pub(crate) range: Range,
    pub(crate) children: Vec<Range>,
}

struct LocalDef {
    name: ByteRange<usize>,
    value_range: ByteRange<usize>,
    style: DefStyle,
}

#[derive(Clone)]
enum DefStyle {
    Pending { kind_id: u16 },
    Known(Option<Style>),
}

struct LocalScope {
    inherits: bool,
    range: ByteRange<usize>,
    local_defs: Vec<LocalDef>,
}

struct Layer {
    config: &'static LayerConfig,
    tree: Tree,
    captures: Vec<Option<Capture>>,
    next: usize,
    removed: HashSet<u32>,
    highlight_end_stack: Vec<usize>,
    scope_stack: Vec<LocalScope>,
    ranges: Vec<Range>,
    depth: usize,
}

impl Layer {
    fn peek(&mut self) -> Option<&Capture> {
        while let Some(Some(capture)) = self.captures.get(self.next) {
            if !self.removed.contains(&capture.match_id) {
                break;
            }
            self.next += 1;
        }
        self.captures.get(self.next).and_then(Option::as_ref)
    }

    fn take(&mut self) -> Option<Capture> {
        self.peek()?;
        let capture = self.captures[self.next].take();
        self.next += 1;
        capture
    }

    /// A key that orders boundaries by byte position: smaller positions first, at the same position
    /// an end before a start, and then deeper layers first.
    fn sort_key(&mut self) -> Option<(usize, bool, isize)> {
        let depth = -(self.depth as isize);
        let next_start = self.peek().map(|capture| capture.start);
        let next_end = self.highlight_end_stack.last().copied();
        match (next_start, next_end) {
            (Some(start), Some(end)) => {
                if start < end {
                    Some((start, true, depth))
                } else {
                    Some((end, false, depth))
                }
            }
            (Some(start), None) => Some((start, true, depth)),
            (None, Some(end)) => Some((end, false, depth)),
            _ => None,
        }
    }
}

/// A queue layer. If `tree` is `Some` it is already parsed, and if `None` the part in `ranges` is
/// parsed.
struct QueuedLayer {
    config: &'static LayerConfig,
    depth: usize,
    ranges: Vec<Range>,
    tree: Option<Tree>,
}

#[cfg(test)]
thread_local! {
    pub(crate) static LAYER_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Run<'a> {
    text: &'a str,
    range: ByteRange<usize>,
    root_name: &'static str,
    parser: Parser,
    layers: Vec<Layer>,
    byte_offset: usize,
    next_event: Option<Event>,
    last_highlight_range: Option<(usize, usize, usize)>,
    stack: Vec<Style>,
    spans: Vec<Span>,
}

impl Run<'_> {
    /// Returns the layers, and the layers that `injection.combined` creates, in creation order.
    /// When `root` is `Some`, it uses that tree, index, and `injection.combined` layers. A layer
    /// uses its tree if it has one, and otherwise parses the part in `ranges` to build a tree.
    fn build_layers(
        &mut self,
        mut config: &'static LayerConfig,
        mut depth: usize,
        mut ranges: Vec<Range>,
        mut root: Option<(&Tree, &Indexes, &[CombinedLayer])>,
    ) -> Vec<Layer> {
        let mut result = Vec::with_capacity(1);
        let mut queue: Vec<QueuedLayer> = Vec::new();
        let mut prebuilt: Option<Tree> = None;
        loop {
            let (tree, shared) = match root.take() {
                Some((tree, indexes, combined)) => {
                    queue.extend(combined.iter().map(|layer| QueuedLayer {
                        config: layer.config,
                        depth: depth + 1,
                        ranges: layer.ranges.clone(),
                        tree: Some(layer.tree.clone()),
                    }));
                    (Some(tree.clone()), Some(indexes))
                }
                None => (
                    prebuilt.take().or_else(|| self.parse(config, &ranges)),
                    None,
                ),
            };
            if let Some(tree) = tree {
                let root_node = tree.root_node();
                let own;
                let indexes = match shared {
                    Some(indexes) => indexes,
                    None => {
                        own = Indexes::build(config, &tree, self.text, self.root_name);
                        &own
                    }
                };
                if shared.is_none() {
                    self.queue_combined(
                        &indexes.injections(config, &tree),
                        &ranges,
                        depth,
                        &mut queue,
                    );
                }
                let mut cursor = QueryCursor::new();
                cursor.set_byte_range(self.range.clone());
                let scope_stack =
                    self.scopes_from_entries(config, indexes.locals_before(self.range.start));
                let captures = self.collect_captures(config, &mut cursor, root_node);
                result.push(Layer {
                    config,
                    tree,
                    captures: captures.into_iter().map(Some).collect(),
                    next: 0,
                    removed: HashSet::new(),
                    highlight_end_stack: Vec::new(),
                    scope_stack,
                    ranges,
                    depth,
                });
            }
            if queue.is_empty() {
                break;
            }
            let next = queue.remove(0);
            (config, depth, ranges, prebuilt) = (next.config, next.depth, next.ranges, next.tree);
        }
        result
    }

    fn parse(&mut self, config: &LayerConfig, ranges: &[Range]) -> Option<tree_sitter::Tree> {
        #[cfg(test)]
        LAYER_PARSES.with(|count| count.set(count.get() + 1));
        self.parser.set_included_ranges(ranges).ok()?;
        self.parser.set_language(&config.language).ok()?;
        self.parser.parse(self.text.as_bytes(), None)
    }

    fn queue_combined(
        &self,
        combined: &[CombinedInjection],
        ranges: &[Range],
        depth: usize,
        queue: &mut Vec<QueuedLayer>,
    ) {
        for entry in combined {
            if let (Some(language), false) = (&entry.language, entry.contents.is_empty())
                && let Some(next) = injection_config(language)
            {
                let ranges = intersect_ranges(ranges, &entry.contents, entry.include_children);
                if !ranges.is_empty() {
                    queue.push(QueuedLayer {
                        config: next,
                        depth: depth + 1,
                        ranges,
                        tree: None,
                    });
                }
            }
        }
    }

    /// From the scopes and definitions before the range, builds the scope stack as it stands when
    /// the first node of the range is processed. For locals that do not use references, and when
    /// the range starts at the beginning of the document, only the root scope.
    fn scopes_from_entries(
        &self,
        config: &LayerConfig,
        before_range: &[LocalEntry],
    ) -> Vec<LocalScope> {
        let mut scopes = vec![LocalScope {
            inherits: false,
            range: 0..usize::MAX,
            local_defs: Vec::new(),
        }];
        let Some(locals) = &config.locals_index else {
            return scopes;
        };
        for entry in before_range {
            while entry.range.start > scopes.last().expect("the root scope").range.end {
                scopes.pop();
            }
            if Some(entry.capture_index) == locals.scope {
                let mut inherits = true;
                for property in locals.query.property_settings(entry.pattern_index) {
                    if property.key.as_ref() == "local.scope-inherits" {
                        inherits = property.value.as_ref().is_none_or(|v| v.as_ref() == "true");
                    }
                }
                scopes.push(LocalScope {
                    inherits,
                    range: entry.range.clone(),
                    local_defs: Vec::new(),
                });
            } else if Some(entry.capture_index) == locals.definition
                && self.text.get(entry.range.clone()).is_some()
            {
                let scope = scopes.last_mut().expect("the root scope");
                scope.local_defs.push(LocalDef {
                    name: entry.range.clone(),
                    value_range: entry.definition_value.clone(),
                    style: DefStyle::Pending {
                        kind_id: entry.kind_id,
                    },
                });
            }
        }
        scopes
    }

    fn collect_captures(
        &self,
        config: &'static LayerConfig,
        cursor: &mut QueryCursor,
        root: Node<'_>,
    ) -> Vec<Capture> {
        let mut captures = Vec::new();
        let mut seen_injections = HashSet::new();
        let mut stream = cursor.captures(&config.query, root, self.text.as_bytes());
        while let Some((found, capture_index)) = stream.next() {
            let capture = found.captures()[*capture_index];
            let node = capture.node;
            let mut item = Capture {
                start: node.start_byte(),
                end: node.end_byte(),
                node_id: node.id(),
                index: capture.index,
                pattern: found.pattern_index,
                match_id: found.id(),
                definition_value: 0..0,
                injection: None,
            };
            let is_locals = (config.locals_pattern_index..config.highlights_pattern_index)
                .contains(&found.pattern_index);
            let in_locals_index = Some(capture.index) == config.local_scope
                || Some(capture.index) == config.local_def;
            if is_locals
                && in_locals_index
                && config.locals_index.is_some()
                && item.start < self.range.start
            {
                continue;
            }
            if found.pattern_index < config.locals_pattern_index {
                if seen_injections.insert(found.id()) {
                    item.injection = Some(injection_for_match(
                        config,
                        self.root_name,
                        &config.query,
                        found,
                        self.text,
                    ));
                }
            } else if is_locals && Some(capture.index) == config.local_def {
                for other in found.captures() {
                    if Some(other.index) == config.local_def_value {
                        item.definition_value = other.node.byte_range();
                    }
                }
            }
            captures.push(item);
        }
        captures
    }

    fn consume(&mut self, event: Event) {
        match event {
            Event::Start(style) => self.stack.push(style),
            Event::End => {
                self.stack.pop();
            }
            Event::Source { start, end } => {
                let Some(&style) = self.stack.last() else {
                    return;
                };
                let (start, end) = (start.max(self.range.start), end.min(self.range.end));
                if start >= end {
                    return;
                }
                self.spans.push(Span {
                    range: start..end,
                    style,
                });
            }
        }
    }

    fn emit_event(&mut self, offset: usize, event: Option<Event>) -> Option<Event> {
        let result;
        if self.byte_offset < offset {
            result = Some(Event::Source {
                start: self.byte_offset,
                end: offset,
            });
            self.byte_offset = offset;
            self.next_event = event;
        } else {
            result = event;
        }
        self.sort_layers();
        result
    }

    fn sort_layers(&mut self) {
        while !self.layers.is_empty() {
            if let Some(sort_key) = self.layers[0].sort_key() {
                let mut i = 0;
                while i + 1 < self.layers.len() {
                    if let Some(next_key) = self.layers[i + 1].sort_key()
                        && next_key < sort_key
                    {
                        i += 1;
                        continue;
                    }
                    break;
                }
                if i > 0 {
                    self.layers[0..=i].rotate_left(1);
                }
                break;
            }
            self.layers.remove(0);
        }
    }

    fn insert_layer(&mut self, mut layer: Layer) {
        if let Some(sort_key) = layer.sort_key() {
            let mut i = 1;
            while i < self.layers.len() {
                if let Some(sort_key_i) = self.layers[i].sort_key() {
                    if sort_key_i > sort_key {
                        self.layers.insert(i, layer);
                        return;
                    }
                    i += 1;
                } else {
                    self.layers.remove(i);
                }
            }
            self.layers.push(layer);
        }
    }

    fn next_event(&mut self) -> Option<Event> {
        'main: loop {
            if let Some(event) = self.next_event.take() {
                return Some(event);
            }
            if self.layers.is_empty() {
                return None;
            }

            let layer = &mut self.layers[0];
            let Some(next) = layer.peek() else {
                if let Some(end_byte) = layer.highlight_end_stack.pop() {
                    return self.emit_event(end_byte, Some(Event::End));
                }
                return self.emit_event(self.text.len(), None);
            };
            let range = next.start..next.end;
            if let Some(end_byte) = layer.highlight_end_stack.last().copied()
                && end_byte <= range.start
            {
                layer.highlight_end_stack.pop();
                return self.emit_event(end_byte, Some(Event::End));
            }

            let mut capture = layer.take().expect("peek was Some");

            if capture.pattern < layer.config.locals_pattern_index {
                layer.removed.insert(capture.match_id);
                let depth = layer.depth;
                let parent_ranges = layer.ranges.clone();
                if let Some(injection) = capture.injection.take()
                    && let (Some(language), Some(content)) = (injection.language, injection.content)
                    && content.range.end_byte > self.range.start
                    && let Some(config) = injection_config(&language)
                {
                    let ranges =
                        intersect_ranges(&parent_ranges, &[content], injection.include_children);
                    if !ranges.is_empty() {
                        for layer in self.build_layers(config, depth + 1, ranges, None) {
                            self.insert_layer(layer);
                        }
                    }
                }
                self.sort_layers();
                continue 'main;
            }

            while range.start > layer.scope_stack.last().expect("the root scope").range.end {
                layer.scope_stack.pop();
            }

            let mut reference_style: Option<Style> = None;
            let mut definition_slot: Option<(usize, usize)> = None;
            while capture.pattern < layer.config.highlights_pattern_index {
                if Some(capture.index) == layer.config.local_scope {
                    definition_slot = None;
                    let mut inherits = true;
                    for property in layer.config.query.property_settings(capture.pattern) {
                        if property.key.as_ref() == "local.scope-inherits" {
                            inherits = property.value.as_ref().is_none_or(|v| v.as_ref() == "true");
                        }
                    }
                    layer.scope_stack.push(LocalScope {
                        inherits,
                        range: range.clone(),
                        local_defs: Vec::new(),
                    });
                } else if Some(capture.index) == layer.config.local_def {
                    reference_style = None;
                    definition_slot = None;
                    let scope_index = layer.scope_stack.len() - 1;
                    let scope = &mut layer.scope_stack[scope_index];
                    if self.text.get(range.clone()).is_some() {
                        scope.local_defs.push(LocalDef {
                            name: range.clone(),
                            value_range: capture.definition_value.clone(),
                            style: DefStyle::Known(None),
                        });
                        definition_slot = Some((scope_index, scope.local_defs.len() - 1));
                    }
                } else if Some(capture.index) == layer.config.local_ref
                    && definition_slot.is_none()
                    && let Some(name) = self.text.get(range.clone())
                {
                    for scope_index in (0..layer.scope_stack.len()).rev() {
                        let scope = &mut layer.scope_stack[scope_index];
                        let found = scope.local_defs.iter().rposition(|def| {
                            self.text.get(def.name.clone()) == Some(name)
                                && range.start >= def.value_range.end
                        });
                        if let Some(def_index) = found {
                            let def = &mut scope.local_defs[def_index];
                            let style = match def.style.clone() {
                                DefStyle::Known(style) => style,
                                DefStyle::Pending { kind_id } => {
                                    let style = resolve_definition_style(
                                        layer.config,
                                        &layer.tree,
                                        self.text,
                                        kind_id,
                                        &def.name,
                                    );
                                    def.style = DefStyle::Known(style);
                                    style
                                }
                            };
                            reference_style = style;
                            break;
                        }
                        if !scope.inherits {
                            break;
                        }
                    }
                }

                if let Some(next) = layer.peek()
                    && next.node_id == capture.node_id
                {
                    capture = layer.take().expect("peek was Some");
                    continue;
                }

                self.sort_layers();
                continue 'main;
            }

            if let Some((last_start, last_end, last_depth)) = self.last_highlight_range
                && range.start == last_start
                && range.end == last_end
                && layer.depth < last_depth
            {
                self.sort_layers();
                continue 'main;
            }

            while let Some(next) = layer.peek()
                && next.node_id == capture.node_id
            {
                let following = layer.take().expect("peek was Some");
                if (definition_slot.is_some() || reference_style.is_some())
                    && layer.config.non_local_variable_patterns[following.pattern]
                {
                    continue;
                }
                layer.removed.insert(capture.match_id);
                capture = following;
            }

            let current_style = layer.config.styles[capture.index as usize];
            if let Some((scope_index, def_index)) = definition_slot {
                layer.scope_stack[scope_index].local_defs[def_index].style =
                    DefStyle::Known(current_style);
            }
            if let Some(style) = reference_style.or(current_style) {
                self.last_highlight_range = Some((range.start, range.end, layer.depth));
                layer.highlight_end_stack.push(range.end);
                return self.emit_event(range.start, Some(Event::Start(style)));
            }

            self.sort_layers();
        }
    }
}

/// The color that a definition node before the range (the range is `name`, the kind is `kind_id`)
/// gets from the highlight patterns. The first pattern's color is taken, and later patterns
/// overwrite it except those with `is-not? local`.
fn resolve_definition_style(
    config: &LayerConfig,
    tree: &Tree,
    text: &str,
    kind_id: u16,
    name: &ByteRange<usize>,
) -> Option<Style> {
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(name.clone());
    let mut stream = cursor.captures(&config.query, tree.root_node(), text.as_bytes());
    let mut current: Option<u32> = None;
    while let Some((found, capture_index)) = stream.next() {
        let capture = found.captures()[*capture_index];
        let is_definition = capture.node.byte_range() == *name && capture.node.kind_id() == kind_id;
        if !is_definition || found.pattern_index < config.highlights_pattern_index {
            continue;
        }
        if current.is_none() || !config.non_local_variable_patterns[found.pattern_index] {
            current = Some(capture.index);
        }
    }
    current.and_then(|index| config.styles[index as usize])
}

/// The injection for each `injection.combined` pattern. It collects the whole-document nodes that
/// matched the pattern, and decides the language by the name of the last match (same as
/// `Highlighter`).
#[derive(Default)]
pub(crate) struct CombinedInjection {
    pub(crate) language: Option<String>,
    pub(crate) contents: Vec<Content>,
    pub(crate) include_children: bool,
}

/// The layers that `injection.combined` of the root layer creates; zero or one per pattern.
pub(crate) struct CombinedLayer {
    pub(crate) pattern: usize,
    pub(crate) config: &'static LayerConfig,
    pub(crate) ranges: Vec<Range>,
    pub(crate) tree: Tree,
}

pub(crate) fn whole_ranges() -> Vec<Range> {
    vec![Range {
        start_byte: 0,
        end_byte: usize::MAX,
        start_point: Point::new(0, 0),
        end_point: Point::new(usize::MAX, usize::MAX),
    }]
}

/// Builds the `injection.combined` layers from the tree and index of the root layer. `previous` is
/// the previous document's layers with the edit passed in by `Tree::edit`; trees of layers with the
/// same pattern and language are used as the previous tree for `parse`.
pub(crate) fn combined_layers(
    config: &'static LayerConfig,
    tree: &Tree,
    indexes: &Indexes,
    text: &str,
    mut previous: Vec<CombinedLayer>,
) -> Vec<CombinedLayer> {
    let mut parser = Parser::new();
    let root_ranges = whole_ranges();
    let mut result = Vec::new();
    for (pattern, entry) in indexes.injections(config, tree).iter().enumerate() {
        if let (Some(language), false) = (&entry.language, entry.contents.is_empty())
            && let Some(next) = injection_config(language)
        {
            let ranges = intersect_ranges(&root_ranges, &entry.contents, entry.include_children);
            if ranges.is_empty() {
                continue;
            }
            let old = previous
                .iter()
                .position(|layer| layer.pattern == pattern && std::ptr::eq(layer.config, next))
                .map(|index| previous.swap_remove(index).tree);
            if parser.set_included_ranges(&ranges).is_err()
                || parser.set_language(&next.language).is_err()
            {
                continue;
            }
            if let Some(tree) = parser.parse(text.as_bytes(), old.as_ref()) {
                result.push(CombinedLayer {
                    pattern,
                    config: next,
                    ranges,
                    tree,
                });
            }
        }
    }
    result
}

fn injection_config(name: &str) -> Option<&'static LayerConfig> {
    Grammar::from_injection_name(name).and_then(config::layer_config)
}

/// Reads the injection language and range from a match under the same rules as
/// `injection_for_match` of `Highlighter`.
pub(crate) fn injection_for_match(
    config: &LayerConfig,
    parent_name: &str,
    query: &Query,
    found: &QueryMatch<'_, '_>,
    text: &str,
) -> Injection {
    let mut language = None;
    let mut content_node = None;
    for capture in found.captures() {
        if Some(capture.index) == config.injection_language {
            language = capture
                .node
                .utf8_text(text.as_bytes())
                .ok()
                .map(str::to_owned);
        } else if Some(capture.index) == config.injection_content {
            content_node = Some(capture.node);
        }
    }

    let mut include_children = false;
    for property in query.property_settings(found.pattern_index) {
        match property.key.as_ref() {
            "injection.language" if language.is_none() => {
                language = property.value.as_ref().map(|value| value.to_string());
            }
            "injection.self" if language.is_none() => {
                language = Some(config.name.to_owned());
            }
            "injection.parent" if language.is_none() => {
                language = Some(parent_name.to_owned());
            }
            "injection.include-children" => include_children = true,
            _ => {}
        }
    }

    let content = content_node.map(|node| Content {
        range: node.range(),
        children: if include_children {
            Vec::new()
        } else {
            let mut cursor = node.walk();
            node.children(&mut cursor)
                .map(|child| child.range())
                .collect()
        },
    });
    Injection {
        language,
        content,
        include_children,
    }
}

/// The range in which an injection is parsed; the same rules as `intersect_ranges` of
/// `Highlighter`. Returns, within the parent layer's ranges, the range of the `contents` node
/// (excluding child nodes unless `include_children`).
fn intersect_ranges(
    parent_ranges: &[Range],
    contents: &[Content],
    include_children: bool,
) -> Vec<Range> {
    let mut result = Vec::new();
    let mut parent_range_iter = parent_ranges.iter();
    let mut parent_range = parent_range_iter
        .next()
        .expect("the ranges of a layer are never empty");
    for content in contents {
        let mut preceding_range = Range {
            start_byte: 0,
            start_point: Point::new(0, 0),
            end_byte: content.range.start_byte,
            end_point: content.range.start_point,
        };
        let following_range = Range {
            start_byte: content.range.end_byte,
            start_point: content.range.end_point,
            end_byte: usize::MAX,
            end_point: Point::new(usize::MAX, usize::MAX),
        };

        let excluded = if include_children {
            &[][..]
        } else {
            &content.children[..]
        };
        for excluded_range in excluded
            .iter()
            .copied()
            .chain(std::iter::once(following_range))
        {
            let mut range = Range {
                start_byte: preceding_range.end_byte,
                start_point: preceding_range.end_point,
                end_byte: excluded_range.start_byte,
                end_point: excluded_range.start_point,
            };
            preceding_range = excluded_range;

            if range.end_byte < parent_range.start_byte {
                continue;
            }

            while parent_range.start_byte <= range.end_byte {
                if parent_range.end_byte > range.start_byte {
                    if range.start_byte < parent_range.start_byte {
                        range.start_byte = parent_range.start_byte;
                        range.start_point = parent_range.start_point;
                    }

                    if parent_range.end_byte < range.end_byte {
                        if range.start_byte < parent_range.end_byte {
                            result.push(Range {
                                start_byte: range.start_byte,
                                start_point: range.start_point,
                                end_byte: parent_range.end_byte,
                                end_point: parent_range.end_point,
                            });
                        }
                        range.start_byte = parent_range.end_byte;
                        range.start_point = parent_range.end_point;
                    } else {
                        if range.start_byte < range.end_byte {
                            result.push(range);
                        }
                        break;
                    }
                }

                if let Some(next_range) = parent_range_iter.next() {
                    parent_range = next_range;
                } else {
                    return result;
                }
            }
        }
    }
    result
}
