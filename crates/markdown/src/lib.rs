//! A crate that parses Markdown into a sequence of blocks.

mod anchor;
mod footnote;
mod html;
mod images;
mod inline;
mod mermaid;
mod parse;
#[cfg(test)]
mod parse_tests;
mod piece;
#[cfg(test)]
mod piece_tests;

pub use anchor::top_level_block_of;
pub use piece::{Link, Piece, Separator, TAB_SPACES};

use std::ops::Range;

pub use mermaid::{DiagramColors, DiagramError, Diagrams, Svg};
pub use parse::{parse, parse_reusing};

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Byte range in the source.
    pub source: Range<usize>,
    pub kind: BlockKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockKind {
    Heading {
        level: u8,
        content: Inlines,
        /// The link name for a `#heading` link (same rules as GitHub).
        anchor: String,
    },
    Paragraph(Inlines),
    Code {
        language: Option<String>,
        code: String,
    },
    /// A code block whose language is `mermaid`.
    Mermaid {
        code: String,
        /// The generated SVG, or the reason it could not be drawn.
        diagram: Result<Svg, DiagramError>,
    },
    List {
        /// If `Some`, the list is numbered and holds the first number.
        start: Option<u64>,
        /// When no item starts with a paragraph (there are no blank lines between items).
        tight: bool,
        items: Vec<ListItem>,
    },
    Quote {
        /// The kind, when this is a GitHub alert (such as `> [!NOTE]`).
        alert: Option<Alert>,
        blocks: Vec<BlockKind>,
    },
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Inlines>,
        rows: Vec<Vec<Inlines>>,
    },
    Rule,
    FrontMatter(FrontMatter),
    Html(String),
    /// A paragraph of images only, or an HTML block of images only.
    Images {
        images: Vec<Image>,
        /// When the HTML wrapper is `align="center"` (or `<center>`).
        centered: bool,
    },
    Footnote {
        label: String,
        /// 1-based; in the order referenced, with unreferenced definitions after them.
        number: usize,
        /// The name to link to after `#` (same `user-content-fn-{label}` as GitHub).
        anchor: String,
        blocks: Vec<BlockKind>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// The string as written.
    pub src: String,
    pub alt: String,
    /// The px of `<img width>`; `None` for a Markdown image and for values that are not a number or
    /// a number with `px`.
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// The destination of the link wrapping the image.
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    /// For a task item, whether it is checked.
    pub task: Option<bool>,
    pub blocks: Vec<BlockKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FrontMatter {
    /// When every line has the shape "key: value".
    Table(Vec<(String, String)>),
    /// The full YAML text when it cannot be a table (nested values, lists, and so on).
    Raw(String),
}

/// `runs` are ranges that tile `text` without gaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inlines {
    pub text: String,
    pub runs: Vec<Run>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// Byte range inside `Inlines::text`.
    pub range: Range<usize>,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub strong: bool,
    pub emphasis: bool,
    pub strike: bool,
    pub code: bool,
    /// The text emitted as in the source HTML.
    pub html: bool,
    pub link: Option<String>,
}
