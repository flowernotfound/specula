use std::collections::HashMap;

use crate::{Block, BlockKind};

fn base_anchor(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '_'))
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect()
}

/// Names every heading in the document in order of appearance; the second and later uses of a name
/// get `-1`, `-2`, and so on.
pub(crate) fn assign(blocks: &mut [Block]) {
    let mut seen = HashMap::new();
    for block in blocks {
        assign_in(&mut block.kind, &mut seen);
    }
}

fn assign_in(kind: &mut BlockKind, seen: &mut HashMap<String, usize>) {
    match kind {
        BlockKind::Heading {
            content, anchor, ..
        } => {
            let base = base_anchor(&content.text);
            let count = seen.entry(base.clone()).or_insert(0);
            *anchor = if *count == 0 {
                base
            } else {
                format!("{base}-{count}")
            };
            *count += 1;
        }
        BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
            blocks.iter_mut().for_each(|kind| assign_in(kind, seen));
        }
        BlockKind::List { items, .. } => items
            .iter_mut()
            .flat_map(|item| &mut item.blocks)
            .for_each(|kind| assign_in(kind, seen)),
        _ => {}
    }
}

fn contains_anchor(kind: &BlockKind, name: &str) -> bool {
    match kind {
        BlockKind::Heading { anchor, .. } => anchor == name,
        BlockKind::Footnote { anchor, blocks, .. } => {
            anchor.to_lowercase() == name || blocks.iter().any(|kind| contains_anchor(kind, name))
        }
        BlockKind::Quote { blocks, .. } => blocks.iter().any(|kind| contains_anchor(kind, name)),
        BlockKind::List { items, .. } => items
            .iter()
            .flat_map(|item| &item.blocks)
            .any(|kind| contains_anchor(kind, name)),
        _ => false,
    }
}

/// Index of the top-level block that contains a heading or footnote named `anchor`; `anchor` is
/// matched case-insensitively.
pub fn top_level_block_of(blocks: &[Block], anchor: &str) -> Option<usize> {
    let anchor = anchor.to_lowercase();
    blocks
        .iter()
        .position(|block| contains_anchor(&block.kind, &anchor))
}
