use std::ops::Range;

use crate::{BlockKind, FrontMatter, Inlines};

pub const TAB_SPACES: &str = "    ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Separator {
    Line,
    Cell,
}

impl Separator {
    pub fn as_str(self) -> &'static str {
        match self {
            Separator::Line => "\n",
            Separator::Cell => "\t",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// Byte range inside `Piece::text`.
    pub range: Range<usize>,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    /// The separator inserted between this piece and the next.
    pub separator: Separator,
    pub links: Vec<Link>,
}

impl Piece {
    fn plain(text: String, separator: Separator) -> Piece {
        Piece {
            text,
            separator,
            links: Vec::new(),
        }
    }

    fn inlines(inlines: &Inlines, separator: Separator) -> Piece {
        Piece {
            text: inlines.text.clone(),
            separator,
            links: inlines
                .runs
                .iter()
                .filter_map(|run| {
                    run.style.link.as_ref().map(|url| Link {
                        range: run.range.clone(),
                        url: url.clone(),
                    })
                })
                .collect(),
        }
    }
}

impl BlockKind {
    /// The list marker and the checkbox are not included.
    pub fn pieces(&self) -> Vec<Piece> {
        let mut pieces = Vec::new();
        self.collect_pieces(&mut pieces);
        pieces
    }

    fn collect_pieces(&self, pieces: &mut Vec<Piece>) {
        match self {
            BlockKind::Heading { content, .. } | BlockKind::Paragraph(content) => {
                pieces.push(Piece::inlines(content, Separator::Line));
            }
            BlockKind::Code { code, .. } => pieces.push(Piece::plain(
                code.replace('\t', TAB_SPACES),
                Separator::Line,
            )),
            BlockKind::Mermaid { code, diagram } => {
                if diagram.is_err() {
                    pieces.push(Piece::plain(
                        code.replace('\t', TAB_SPACES),
                        Separator::Line,
                    ));
                }
            }
            BlockKind::List { items, .. } => items
                .iter()
                .flat_map(|item| &item.blocks)
                .for_each(|kind| kind.collect_pieces(pieces)),
            BlockKind::Quote { blocks, .. } | BlockKind::Footnote { blocks, .. } => {
                blocks.iter().for_each(|kind| kind.collect_pieces(pieces));
            }
            BlockKind::Table { header, rows, .. } => {
                for row in std::iter::once(header).chain(rows) {
                    push_row(row, pieces);
                }
            }
            BlockKind::Rule | BlockKind::Images { .. } => {}
            BlockKind::FrontMatter(FrontMatter::Table(pairs)) => {
                for (key, value) in pairs {
                    pieces.push(Piece::plain(key.clone(), Separator::Cell));
                    pieces.push(Piece::plain(value.clone(), Separator::Line));
                }
            }
            BlockKind::FrontMatter(FrontMatter::Raw(yaml)) => pieces.push(Piece::plain(
                yaml.replace('\t', TAB_SPACES),
                Separator::Line,
            )),
            BlockKind::Html(html) => {
                pieces.push(Piece::plain(html.trim_end().to_owned(), Separator::Line));
            }
        }
    }
}

fn push_row(row: &[Inlines], pieces: &mut Vec<Piece>) {
    let last = row.len().saturating_sub(1);
    for (index, cell) in row.iter().enumerate() {
        let separator = if index == last {
            Separator::Line
        } else {
            Separator::Cell
        };
        pieces.push(Piece::inlines(cell, separator));
    }
}
