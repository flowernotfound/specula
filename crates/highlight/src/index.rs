//! Holds the results of the locals and `injection.combined` queries as an index of the whole
//! document; after an edit, reruns the queries only on the changed range.

use std::ops::Range;

use tree_sitter::{InputEdit, Node, Query, QueryCursor, QueryMatch, StreamingIterator, Tree};

use crate::config::LayerConfig;
use crate::engine::{CombinedInjection, Content, Injection, injection_for_match};

const MIN_ANCHORED_HULL_BYTES: usize = 1024;

#[derive(Clone, Copy)]
struct Edit {
    start: usize,
    old_end: usize,
    new_end: usize,
}

impl Edit {
    fn of(edit: &InputEdit) -> Edit {
        Edit {
            start: edit.start_byte,
            old_end: edit.old_end_byte,
            new_end: edit.new_end_byte,
        }
    }

    fn map_start(&self, position: usize) -> usize {
        if position <= self.start {
            position
        } else if position >= self.old_end {
            position - self.old_end + self.new_end
        } else {
            self.start
        }
    }

    fn map_end(&self, position: usize) -> usize {
        if position <= self.start {
            position
        } else if position >= self.old_end {
            position - self.old_end + self.new_end
        } else {
            self.new_end
        }
    }

    fn map(&self, range: &mut Range<usize>) {
        *range = self.map_start(range.start)..self.map_end(range.end);
    }
}

trait Entry: PartialEq {
    fn hull(&self) -> &Range<usize>;
    fn query_order_key(&self) -> (usize, usize);
    fn map(&mut self, edit: &Edit);
    fn sole_kind(&self) -> Option<u16>;
}

type FromMatch<'a, E> = dyn FnMut(&QueryMatch<'_, '_>, Range<usize>) -> Vec<E> + 'a;

struct Index<E> {
    entries: Vec<E>,
}

impl<E: Entry> Index<E> {
    fn entries(&self) -> &[E] {
        &self.entries
    }

    fn build(
        query: &Query,
        root: Node<'_>,
        text: &str,
        from_match: &mut FromMatch<'_, E>,
    ) -> Index<E> {
        let mut entries = Vec::new();
        for_matches(query, root, None, text, |found, hull| {
            entries.extend(from_match(found, hull));
        });
        entries.sort_by_key(Entry::query_order_key);
        Index { entries }
    }

    /// Makes the index after an edit the same as an index rebuilt from the whole new tree.
    /// The returned value is the total bytes of the ranges where the queries were rerun.
    fn update(
        &mut self,
        query: &Query,
        tree: &Tree,
        text: &str,
        edit: Edit,
        dirty: &[Range<usize>],
        from_match: &mut FromMatch<'_, E>,
    ) -> usize {
        for entry in &mut self.entries {
            entry.map(&edit);
        }
        let root = tree.root_node();
        let mut grown: Vec<Range<usize>> = Vec::new();
        for range in dirty {
            absorb(&mut grown, range.clone());
        }
        let accepted = loop {
            let mut grew = Vec::new();
            for entry in &self.entries {
                let hull = entry.hull();
                if touches(&grown, hull)
                    && !contained(&grown, hull)
                    && !keeps_anchor(entry, &grown, root)
                {
                    grew.push(hull.clone());
                }
            }
            if !grew.is_empty() {
                for range in grew {
                    absorb(&mut grown, range);
                }
                continue;
            }
            let mut accepted = Vec::new();
            for region in &grown {
                let widened = region.start.saturating_sub(1)..(region.end + 1).min(text.len());
                for_matches(query, root, Some(widened), text, |found, hull| {
                    if !touches(&grown, &hull) {
                        return;
                    }
                    if let Some(owner) = grown.iter().find(|range| contains(range, &hull)) {
                        if owner == region {
                            accepted.extend(from_match(found, hull));
                        }
                        return;
                    }
                    let kept = found.captures().len() == 1
                        && hull.len() >= MIN_ANCHORED_HULL_BYTES
                        && strictly_contains_touched(&grown, &hull)
                        && from_match(found, hull.clone())
                            .iter()
                            .all(|entry| self.has(entry));
                    if !kept {
                        grew.push(hull);
                    }
                });
            }
            if grew.is_empty() {
                break accepted;
            }
            for range in grew {
                absorb(&mut grown, range);
            }
        };
        self.entries
            .retain(|entry| !touches(&grown, entry.hull()) || keeps_anchor(entry, &grown, root));
        self.entries.extend(accepted);
        self.entries.sort_by_key(Entry::query_order_key);
        grown.iter().map(Range::len).sum()
    }

    fn has(&self, wanted: &E) -> bool {
        let key = wanted.query_order_key();
        let first = self
            .entries
            .partition_point(|entry| entry.query_order_key() < key);
        self.entries[first..]
            .iter()
            .take_while(|entry| entry.query_order_key() == key)
            .any(|entry| entry == wanted)
    }
}

fn for_matches(
    query: &Query,
    root: Node<'_>,
    range: Option<Range<usize>>,
    text: &str,
    mut visit: impl FnMut(&QueryMatch<'_, '_>, Range<usize>),
) {
    let mut cursor = QueryCursor::new();
    if let Some(range) = range {
        cursor.set_byte_range(range);
    }
    let mut matches = cursor.matches(query, root, text.as_bytes());
    while let Some(found) = matches.next() {
        let captures = found.captures();
        let Some(first) = captures.first() else {
            continue;
        };
        let mut hull = first.node.byte_range();
        for capture in captures {
            hull.start = hull.start.min(capture.node.start_byte());
            hull.end = hull.end.max(capture.node.end_byte());
        }
        visit(found, hull);
    }
}

fn touches_range(range: &Range<usize>, hull: &Range<usize>) -> bool {
    hull.start <= range.end && hull.end >= range.start
}

fn touches(grown: &[Range<usize>], hull: &Range<usize>) -> bool {
    grown.iter().any(|range| touches_range(range, hull))
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn contained(grown: &[Range<usize>], hull: &Range<usize>) -> bool {
    grown.iter().any(|range| contains(range, hull))
}

fn strictly_contains_touched(grown: &[Range<usize>], hull: &Range<usize>) -> bool {
    grown
        .iter()
        .filter(|range| touches_range(range, hull))
        .all(|range| hull.start < range.start && hull.end > range.end)
}

fn absorb(grown: &mut Vec<Range<usize>>, range: Range<usize>) {
    let mut merged = range;
    grown.retain(|existing| {
        let separate = existing.end < merged.start || existing.start > merged.end;
        if !separate {
            merged.start = merged.start.min(existing.start);
            merged.end = merged.end.max(existing.end);
        }
        separate
    });
    let at = grown.partition_point(|existing| existing.end < merged.start);
    grown.insert(at, merged);
}

fn keeps_anchor<E: Entry>(entry: &E, grown: &[Range<usize>], root: Node<'_>) -> bool {
    let hull = entry.hull();
    match entry.sole_kind() {
        Some(kind) => {
            hull.len() >= MIN_ANCHORED_HULL_BYTES
                && strictly_contains_touched(grown, hull)
                && node_of_kind(root, hull, kind).is_some()
        }
        None => false,
    }
}

pub(crate) struct LocalEntry {
    pub(crate) range: Range<usize>,
    hull: Range<usize>,
    pub(crate) capture_index: u32,
    pub(crate) pattern_index: usize,
    pub(crate) definition_value: Range<usize>,
    pub(crate) kind_id: u16,
    sole: bool,
}

impl PartialEq for LocalEntry {
    fn eq(&self, other: &LocalEntry) -> bool {
        self.range == other.range
            && self.hull == other.hull
            && self.capture_index == other.capture_index
            && self.pattern_index == other.pattern_index
            && self.definition_value == other.definition_value
            && self.kind_id == other.kind_id
            && self.sole == other.sole
    }
}

impl Entry for LocalEntry {
    fn hull(&self) -> &Range<usize> {
        &self.hull
    }

    fn query_order_key(&self) -> (usize, usize) {
        (self.range.start, self.pattern_index)
    }

    fn map(&mut self, edit: &Edit) {
        edit.map(&mut self.range);
        edit.map(&mut self.hull);
        if !self.definition_value.is_empty() {
            edit.map(&mut self.definition_value);
        }
    }

    fn sole_kind(&self) -> Option<u16> {
        self.sole.then_some(self.kind_id)
    }
}

struct CombinedEntry {
    hull: Range<usize>,
    pattern_index: usize,
    language: Option<String>,
    content: Option<(Range<usize>, u16)>,
    include_children: bool,
}

impl PartialEq for CombinedEntry {
    fn eq(&self, other: &CombinedEntry) -> bool {
        self.hull == other.hull
            && self.pattern_index == other.pattern_index
            && self.language == other.language
            && self.content == other.content
            && self.include_children == other.include_children
    }
}

impl Entry for CombinedEntry {
    fn hull(&self) -> &Range<usize> {
        &self.hull
    }

    fn query_order_key(&self) -> (usize, usize) {
        let start = self
            .content
            .as_ref()
            .map_or(self.hull.start, |(range, _)| range.start);
        (start, self.pattern_index)
    }

    fn map(&mut self, edit: &Edit) {
        edit.map(&mut self.hull);
        if let Some((range, _)) = &mut self.content {
            edit.map(range);
        }
    }

    fn sole_kind(&self) -> Option<u16> {
        None
    }
}

pub(crate) struct Indexes {
    locals: Option<Index<LocalEntry>>,
    combined: Option<Index<CombinedEntry>>,
    root_name: &'static str,
}

fn locals_from_match<'a>(
    config: &'a LayerConfig,
) -> impl FnMut(&QueryMatch<'_, '_>, Range<usize>) -> Vec<LocalEntry> + 'a {
    move |found, hull| {
        let locals = config
            .locals_index
            .as_ref()
            .expect("a language with a locals index");
        let captures = found.captures();
        captures
            .iter()
            .map(|capture| LocalEntry {
                range: capture.node.byte_range(),
                hull: hull.clone(),
                capture_index: capture.index,
                pattern_index: found.pattern_index,
                definition_value: if Some(capture.index) == locals.definition {
                    captures
                        .iter()
                        .find(|other| Some(other.index) == locals.definition_value)
                        .map_or(0..0, |other| other.node.byte_range())
                } else {
                    0..0
                },
                kind_id: capture.node.kind_id(),
                sole: captures.len() == 1,
            })
            .collect()
    }
}

fn combined_from_match<'a>(
    config: &'a LayerConfig,
    query: &'a Query,
    root_name: &'a str,
    text: &'a str,
) -> impl FnMut(&QueryMatch<'_, '_>, Range<usize>) -> Vec<CombinedEntry> + 'a {
    move |found, hull| {
        let Injection {
            language,
            content,
            include_children,
        } = injection_for_match(config, root_name, query, found, text);
        let content = content.map(|content| {
            let kind = found
                .captures()
                .iter()
                .find(|capture| Some(capture.index) == config.injection_content)
                .map_or(0, |capture| capture.node.kind_id());
            (content.range.start_byte..content.range.end_byte, kind)
        });
        vec![CombinedEntry {
            hull,
            pattern_index: found.pattern_index,
            language,
            content,
            include_children,
        }]
    }
}

impl Indexes {
    pub(crate) fn build(
        config: &'static LayerConfig,
        tree: &Tree,
        text: &str,
        root_name: &'static str,
    ) -> Indexes {
        let root = tree.root_node();
        Indexes {
            locals: config.locals_index.as_ref().map(|locals| {
                Index::build(&locals.query, root, text, &mut locals_from_match(config))
            }),
            combined: config.combined_injections_query.as_ref().map(|query| {
                Index::build(
                    query,
                    root,
                    text,
                    &mut combined_from_match(config, query, root_name, text),
                )
            }),
            root_name,
        }
    }

    /// `old_tree` is the previous tree to which `edit` was passed by `Tree::edit`.
    /// The returned value is the total bytes of the ranges where the queries were rerun.
    pub(crate) fn update(
        &mut self,
        config: &'static LayerConfig,
        edit: &InputEdit,
        old_tree: &Tree,
        tree: &Tree,
        text: &str,
    ) -> usize {
        let edit = Edit::of(edit);
        if self.locals.is_none() && self.combined.is_none() {
            return 0;
        }
        let mut merged = Vec::new();
        absorb(&mut merged, edit.start..edit.new_end);
        for range in old_tree.changed_ranges(tree) {
            absorb(&mut merged, range.start_byte..range.end_byte);
        }
        let mut rerun = 0;
        if let (Some(index), Some(locals)) = (&mut self.locals, &config.locals_index) {
            rerun += index.update(
                &locals.query,
                tree,
                text,
                edit,
                &merged,
                &mut locals_from_match(config),
            );
        }
        if let (Some(index), Some(query)) = (&mut self.combined, &config.combined_injections_query)
        {
            rerun += index.update(
                query,
                tree,
                text,
                edit,
                &merged,
                &mut combined_from_match(config, query, self.root_name, text),
            );
        }
        rerun
    }

    /// Returns the locals captures that start before `before`, in sequence order.
    pub(crate) fn locals_before(&self, before: usize) -> &[LocalEntry] {
        let Some(index) = &self.locals else {
            return &[];
        };
        let entries = index.entries();
        &entries[..entries.partition_point(|entry| entry.range.start < before)]
    }

    /// The result indexes are the pattern indexes.
    pub(crate) fn injections(&self, config: &LayerConfig, tree: &Tree) -> Vec<CombinedInjection> {
        let (Some(index), Some(query)) = (&self.combined, &config.combined_injections_query) else {
            return Vec::new();
        };
        let mut result: Vec<CombinedInjection> = (0..query.pattern_count())
            .map(|_| CombinedInjection::default())
            .collect();
        for entry in index.entries() {
            let target = &mut result[entry.pattern_index];
            if entry.language.is_some() {
                target.language.clone_from(&entry.language);
            }
            if let Some((range, kind)) = &entry.content
                && let Some(node) = node_of_kind(tree.root_node(), range, *kind)
            {
                target.contents.push(Content {
                    range: node.range(),
                    children: if entry.include_children {
                        Vec::new()
                    } else {
                        let mut cursor = node.walk();
                        node.children(&mut cursor)
                            .map(|child| child.range())
                            .collect()
                    },
                });
            }
            target.include_children = entry.include_children;
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn combined_languages(&self) -> Vec<Option<String>> {
        self.combined.as_ref().map_or_else(Vec::new, |index| {
            index
                .entries()
                .iter()
                .map(|entry| entry.language.clone())
                .collect()
        })
    }

    #[cfg(test)]
    pub(crate) fn same_as(&self, other: &Indexes) -> bool {
        fn same<E: Entry>(a: &Option<Index<E>>, b: &Option<Index<E>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => a.entries == b.entries,
                (None, None) => true,
                _ => false,
            }
        }
        same(&self.locals, &other.locals) && same(&self.combined, &other.combined)
    }
}

pub(crate) fn node_of_kind<'tree>(
    root: Node<'tree>,
    range: &Range<usize>,
    kind: u16,
) -> Option<Node<'tree>> {
    let mut node = root.descendant_for_byte_range(range.start, range.end);
    while let Some(current) = node {
        if current.byte_range() != *range {
            return None;
        }
        if current.kind_id() == kind {
            return Some(current);
        }
        node = current.parent();
    }
    None
}
