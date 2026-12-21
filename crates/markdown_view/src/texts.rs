//! The wording of the Markdown preview in each language.

use gpui::App;
use markdown::DiagramError;
use ui::settings::{Language, language};

pub struct Texts {
    pub copy: &'static str,
    pub copy_as_markdown: &'static str,
    pub select_all: &'static str,

    /// The word that stands for an image in the text.
    pub image: &'static str,

    pub diagram_failed: &'static str,
    pub diagram_too_large: &'static str,
    pub diagram_not_a_diagram: &'static str,
    pub diagram_too_slow: &'static str,
    pub diagram_type_unknown: &'static str,
    /// Takes the name of the diagram type.
    pub diagram_unsupported: fn(&str) -> String,
}

impl Texts {
    /// The one-line sentence for a diagram that could not be drawn. The engine's own message is
    /// shown as it is.
    pub fn diagram_error(&self, error: &DiagramError) -> String {
        match error {
            DiagramError::TooLarge => self.diagram_too_large.to_owned(),
            DiagramError::NotADiagram => self.diagram_not_a_diagram.to_owned(),
            DiagramError::TooSlow => self.diagram_too_slow.to_owned(),
            DiagramError::Panicked => self.diagram_failed.to_owned(),
            DiagramError::TypeUnknown => self.diagram_type_unknown.to_owned(),
            DiagramError::UnsupportedType(kind) => (self.diagram_unsupported)(kind),
            DiagramError::Other(message) => message.clone(),
        }
    }
}

pub fn texts_for(language: Language) -> &'static Texts {
    match language {
        Language::En => &EN,
        Language::Ja => &JA,
    }
}

pub(crate) fn texts(cx: &App) -> &'static Texts {
    texts_for(language(cx))
}

pub(crate) const EN: Texts = Texts {
    copy: "Copy",
    copy_as_markdown: "Copy as Markdown",
    select_all: "Select All",

    image: "Image",

    diagram_failed: "Can't draw the diagram",
    diagram_too_large: "The diagram is too large to draw",
    diagram_not_a_diagram: "Can't read this as a Mermaid diagram",
    diagram_too_slow: "Drawing the diagram takes too long",
    diagram_type_unknown: "Can't tell the type of the Mermaid diagram",
    diagram_unsupported: |kind| format!("This type of diagram isn't supported ({kind})"),
};

pub(crate) const JA: Texts = Texts {
    copy: "コピー",
    copy_as_markdown: "Markdown としてコピー",
    select_all: "すべて選択",

    image: "画像",

    diagram_failed: "図を描けない",
    diagram_too_large: "図が大きすぎて描けない",
    diagram_not_a_diagram: "Mermaid の図として読めない",
    diagram_too_slow: "図を描くのに時間がかかりすぎる",
    diagram_type_unknown: "Mermaid の図の種類が分からない",
    diagram_unsupported: |kind| format!("この種類の図には対応していない（{kind}）"),
};
