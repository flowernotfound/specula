use markdown::{Block, Diagrams};

use super::Parsed;
use ui::theme::Theme;

pub(crate) fn parse_for_test(text: &str) -> Vec<Block> {
    markdown::parse(text, Theme::DUSK.diagram(), crate::texts::EN.image)
}

impl Parsed {
    pub(super) fn parse(text: &str) -> Parsed {
        Parsed::parse_reusing(
            text,
            &Diagrams::default(),
            Theme::DUSK.diagram(),
            crate::texts::EN.image,
        )
    }
}
