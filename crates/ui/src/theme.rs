//! The theme type and values, holding the colors, monospace text, and corner radii of the screens
//! and terminal in one place.

use ::settings::ThemeName;
use ghostty_vt::{DefaultColors, Rgb};
use gpui::{App, Background, Fill, Global, Hsla, Rgba, rgba};
use highlight::Style;
use markdown::DiagramColors;

use crate::assets;
use crate::settings::{self, SettingsGlobal};

/// A color whose upper 24 bits are RGB and lower 8 bits are opacity (0xff is opaque).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(u32);

impl Color {
    const fn rgb(hex: u32) -> Color {
        Color((hex << 8) | 0xff)
    }

    const fn rgb_with_alpha_percent(hex: u32, percent: u32) -> Color {
        Color((hex << 8) | ((percent * 255 + 50) / 100))
    }

    #[cfg(test)]
    pub fn alpha(self) -> f32 {
        (self.0 & 0xff) as f32 / 255.0
    }

    pub fn to_terminal(self) -> Rgb {
        let [r, g, b, _] = self.0.to_be_bytes();
        Rgb { r, g, b }
    }

    /// `0xRRGGBB` with the opacity dropped.
    pub fn hex(self) -> u32 {
        self.0 >> 8
    }
}

impl From<Color> for Rgba {
    fn from(color: Color) -> Rgba {
        rgba(color.0)
    }
}

impl From<Color> for Hsla {
    fn from(color: Color) -> Hsla {
        Rgba::from(color).into()
    }
}

impl From<Color> for Fill {
    fn from(color: Color) -> Fill {
        Hsla::from(color).into()
    }
}

impl From<Color> for Background {
    fn from(color: Color) -> Background {
        Hsla::from(color).into()
    }
}

/// Registers the bundled fonts and puts the theme chosen in the settings into a global. When the
/// fonts cannot be registered, the monospace font becomes the system one.
pub fn install(cx: &mut App) {
    install_with(cx, assets::install_fonts);
}

fn install_with(cx: &mut App, install_fonts: impl FnOnce(&App) -> gpui::Result<()>) {
    let base = Theme::named(settings::current(cx).theme);
    let theme = match install_fonts(cx) {
        Ok(()) => base,
        Err(error) => {
            log::error!(
                "failed to register the bundled font; showing monospace text in {}: {error}",
                Theme::FALLBACK_MONO
            );
            base.with_system_mono()
        }
    };
    cx.set_global(theme);
    follow_settings(cx);
}

/// Replaces `Theme` every time the settings theme changes. Call it after `Theme` is already in
/// place.
pub(crate) fn follow_settings(cx: &mut App) {
    cx.observe_global::<SettingsGlobal>(apply_settings).detach();
}

/// Replaces `Theme` with the settings theme. The fonts carry over from the current theme.
fn apply_settings(cx: &mut App) {
    let font = Theme::of(cx).font;
    cx.set_global(Theme {
        font,
        ..Theme::named(settings::current(cx).theme)
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surfaces {
    /// Background of the surface that shows content.
    pub base: Color,
    /// Background of frames and lists.
    pub panel: Color,
    /// Background of components raised one step above `panel`.
    pub raised: Color,
    /// Background of a component under the pointer.
    pub hover: Color,
    /// Scrim laid over an unfocused surface.
    pub dim: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borders {
    pub subtle: Color,
    /// Vertical lines that connect levels of the tree.
    pub guide: Color,
    pub overlay: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShadowLayer {
    pub color: Color,
    pub offset_y: f32,
    pub blur: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shadows {
    pub overlay: [ShadowLayer; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextColors {
    pub primary: Color,
    pub muted: Color,
    pub faint: Color,
    pub strong: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accents {
    pub primary: Color,
    pub secondary: Color,
    /// Background of toggled-on buttons and of drop areas.
    pub primary_soft: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selections {
    pub row: Color,
    pub row_unfocused: Color,
    /// Background of the cursor's line in the file view. Opaque, painted under the text.
    pub cursor_line: Color,
    /// Selection of text in the file, the preview, and input fields. It has opacity so the
    /// background shows through.
    pub text: Color,
    /// Selection of terminal text. It is opaque so the cell background does not show through.
    pub terminal_text: Color,
}

impl Selections {
    pub fn row_background(&self, focused: bool) -> Color {
        if focused {
            self.row
        } else {
            self.row_unfocused
        }
    }
}

/// Padding taken on the left and right of a list row.
pub const SELECTION_MARGIN_PX: f32 = 8.0;

/// The paper of a document page, the same in every theme.
pub const PAPER: Color = Color::rgb(0xffffff);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusColors {
    pub error: Color,
    pub warning: Color,
    pub ok: Color,
    pub conflict: Color,
    pub conflict_surface: Color,
    pub find_match: Color,
    pub find_current: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitColors {
    pub created: Color,
    pub modified: Color,
    pub deleted: Color,
    pub conflict: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Syntax {
    pub keyword: Color,
    pub function: Color,
    pub string: Color,
    pub type_name: Color,
    pub constant: Color,
    pub comment: Color,
    pub property: Color,
    pub operator: Color,
    pub variable: Color,
}

impl Syntax {
    pub fn plain(&self) -> Look {
        self.look(Style::Variable)
    }

    pub fn look(&self, style: Style) -> Look {
        let colored = |color| Look {
            color,
            bold: false,
            italic: false,
            underline: false,
        };
        match style {
            Style::Keyword => colored(self.keyword),
            Style::String | Style::Code => colored(self.string),
            Style::Comment => Look {
                italic: true,
                ..colored(self.comment)
            },
            Style::Function => colored(self.function),
            Style::Type => colored(self.type_name),
            Style::Constant | Style::Number => colored(self.constant),
            Style::Property => colored(self.property),
            Style::Heading => Look {
                bold: true,
                ..colored(self.function)
            },
            Style::Emphasis => Look {
                italic: true,
                ..colored(self.variable)
            },
            Style::Strong => Look {
                bold: true,
                ..colored(self.variable)
            },
            Style::Link => Look {
                underline: true,
                ..colored(self.property)
            },
            Style::Operator | Style::Punctuation => colored(self.operator),
            Style::Variable => colored(self.variable),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalColors {
    pub foreground: Color,
    pub background: Color,
    /// The eight normal colors (black, red, green, yellow, blue, purple, cyan, white), followed by
    /// the eight bright colors.
    pub ansi: [Color; 16],
}

impl TerminalColors {
    pub fn default_colors(&self) -> DefaultColors {
        DefaultColors {
            foreground: self.foreground.to_terminal(),
            background: self.background.to_terminal(),
            ansi: self.ansi.map(Color::to_terminal),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alerts {
    pub note: Color,
    pub tip: Color,
    pub important: Color,
    pub warning: Color,
    pub caution: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkdownColors {
    pub heading: Color,
    pub body: Color,
    pub link: Color,
    pub quote: Color,
    pub html: Color,
    pub code_background: Color,
    pub inline_code_background: Color,
    pub stripe: Color,
    pub alerts: Alerts,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radii {
    pub small: f32,
    pub medium: f32,
    pub large: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fonts {
    pub mono: &'static str,
    pub ui: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub surface: Surfaces,
    pub border: Borders,
    pub text: TextColors,
    pub accent: Accents,
    pub selection: Selections,
    pub status: StatusColors,
    pub git: GitColors,
    pub syntax: Syntax,
    pub terminal: TerminalColors,
    pub markdown: MarkdownColors,
    pub(crate) shadow: Shadows,
    pub radius: Radii,
    pub font: Fonts,
}

impl Global for Theme {}

impl Theme {
    /// Returns the global that `install` put in place (forgetting to install panics).
    pub fn of(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }

    pub fn diagram(&self) -> DiagramColors {
        DiagramColors {
            edge_label: self.surface.base.hex(),
            node: self.surface.raised.hex(),
            node_border: self.border.guide.hex(),
            text: self.text.primary.hex(),
            line: self.text.muted.hex(),
            cluster: self.surface.panel.hex(),
            cluster_border: self.border.subtle.hex(),
            note: self.surface.hover.hex(),
            series: [
                self.accent.primary,
                self.accent.secondary,
                self.syntax.property,
                self.syntax.type_name,
                self.markdown.alerts.important,
                self.markdown.alerts.note,
                self.syntax.string,
                self.status.error,
            ]
            .map(Color::hex),
        }
    }

    /// The system monospace family used when the bundled monospace font is unavailable.
    const FALLBACK_MONO: &'static str = "Menlo";

    pub(crate) fn named(name: ThemeName) -> Theme {
        match name {
            ThemeName::Dusk => Theme::DUSK,
            ThemeName::Dawn => Theme::DAWN,
        }
    }

    fn with_system_mono(mut self) -> Theme {
        self.font.mono = Theme::FALLBACK_MONO;
        self
    }

    pub const DUSK: Theme = {
        const BASE: Color = Color::rgb(0x15131c);
        const PANEL: Color = Color::rgb(0x1b1824);
        const RAISED: Color = Color::rgb(0x24202f);
        const HOVER: Color = Color::rgb(0x2c2838);
        const SUBTLE: Color = Color::rgb(0x2a2636);
        const PRIMARY: Color = Color::rgb(0xddd8e8);
        const MUTED: Color = Color::rgb(0x8c86a0);
        const FAINT: Color = Color::rgb(0x5d576e);
        const STRONG: Color = Color::rgb(0xf2eef8);
        const ACCENT: u32 = 0xff8a4c;
        const KEYWORD: Color = Color::rgb(0xff7aa2);
        const FUNCTION: Color = Color::rgb(0xffb070);
        const STRING: Color = Color::rgb(0xa8e6a3);
        const TYPE: Color = Color::rgb(0xffd97a);
        const CONSTANT: Color = Color::rgb(0xff9a6c);
        const PROPERTY: Color = Color::rgb(0x7fd6d0);
        const RED: Color = Color::rgb(0xff6b81);
        const BLUE: Color = Color::rgb(0x8fa8ff);
        const PURPLE: Color = Color::rgb(0xd49cff);
        Theme {
            surface: Surfaces {
                base: BASE,
                panel: PANEL,
                raised: RAISED,
                hover: HOVER,
                dim: Color::rgb_with_alpha_percent(0x000000, 30),
            },
            border: Borders {
                subtle: SUBTLE,
                guide: Color::rgb(0x3a3548),
                overlay: Color::rgb_with_alpha_percent(0xffffff, 8),
            },
            text: TextColors {
                primary: PRIMARY,
                muted: MUTED,
                faint: FAINT,
                strong: STRONG,
            },
            accent: Accents {
                primary: Color::rgb(ACCENT),
                secondary: Color::rgb(0xff5c8a),
                primary_soft: Color::rgb_with_alpha_percent(ACCENT, 30),
            },
            selection: Selections {
                row: Color::rgb_with_alpha_percent(ACCENT, 13),
                row_unfocused: HOVER,
                cursor_line: PANEL,
                text: Color::rgb_with_alpha_percent(0x4a3a6a, 70),
                terminal_text: Color::rgb(0x3a2e53),
            },
            status: StatusColors {
                error: RED,
                warning: TYPE,
                ok: STRING,
                conflict: Color::rgb(0xf0b44c),
                conflict_surface: Color::rgb(0x2e271d),
                find_match: Color::rgb(0x4a3a22),
                find_current: Color::rgb(0x9a5a1f),
            },
            git: GitColors {
                created: STRING,
                modified: TYPE,
                deleted: RED,
                conflict: Color::rgb(0xf0b44c),
            },
            syntax: Syntax {
                keyword: KEYWORD,
                function: FUNCTION,
                string: STRING,
                type_name: TYPE,
                constant: CONSTANT,
                comment: Color::rgb(0x6a6480),
                property: PROPERTY,
                operator: Color::rgb(0xb9b3c8),
                variable: PRIMARY,
            },
            terminal: TerminalColors {
                foreground: PRIMARY,
                background: BASE,
                ansi: [
                    SUBTLE,
                    RED,
                    STRING,
                    TYPE,
                    BLUE,
                    PURPLE,
                    PROPERTY,
                    PRIMARY,
                    FAINT,
                    Color::rgb(0xff8fa0),
                    Color::rgb(0xc2f0bd),
                    Color::rgb(0xffe6a3),
                    Color::rgb(0xb3c4ff),
                    Color::rgb(0xe4bdff),
                    Color::rgb(0xa6e8e3),
                    Color::rgb(0xf6f3fb),
                ],
            },
            markdown: MarkdownColors {
                heading: STRONG,
                body: Color::rgb(0xc4bed2),
                link: PROPERTY,
                quote: MUTED,
                html: FAINT,
                code_background: PANEL,
                inline_code_background: Color::rgb_with_alpha_percent(0x8c86a0, 25),
                stripe: PANEL,
                alerts: Alerts {
                    note: BLUE,
                    tip: STRING,
                    important: PURPLE,
                    warning: TYPE,
                    caution: RED,
                },
            },
            shadow: Shadows {
                overlay: [
                    ShadowLayer {
                        color: Color::rgb_with_alpha_percent(0x000000, 45),
                        offset_y: 12.0,
                        blur: 32.0,
                    },
                    ShadowLayer {
                        color: Color::rgb_with_alpha_percent(0x000000, 30),
                        offset_y: 2.0,
                        blur: 6.0,
                    },
                ],
            },
            radius: Theme::RADIUS,
            font: Theme::FONT,
        }
    };

    pub const DAWN: Theme = {
        const BASE: Color = Color::rgb(0xfbf8f4);
        const PANEL: Color = Color::rgb(0xf3eee6);
        const RAISED: Color = Color::rgb(0xffffff);
        const HOVER: Color = Color::rgb(0xe9e2d8);
        const SUBTLE: Color = Color::rgb(0xe2dacf);
        const PRIMARY: Color = Color::rgb(0x2d2733);
        const MUTED: Color = Color::rgb(0x6f6878);
        const FAINT: Color = Color::rgb(0xa59ead);
        const STRONG: Color = Color::rgb(0x17131c);
        const ACCENT: u32 = 0xd4602a;
        const KEYWORD: Color = Color::rgb(0xc2387a);
        const FUNCTION: Color = Color::rgb(0xb0561c);
        const STRING: Color = Color::rgb(0x2f7a2e);
        const TYPE: Color = Color::rgb(0x8a6508);
        const CONSTANT: Color = Color::rgb(0xb54818);
        const PROPERTY: Color = Color::rgb(0x1d7f7a);
        const RED: Color = Color::rgb(0xc8364d);
        const BLUE: Color = Color::rgb(0x3a5fc4);
        const PURPLE: Color = Color::rgb(0x9446c4);
        const SHADOW: u32 = 0x2a1e3c;
        Theme {
            surface: Surfaces {
                base: BASE,
                panel: PANEL,
                raised: RAISED,
                hover: HOVER,
                dim: Color::rgb_with_alpha_percent(0xfbf8f4, 25),
            },
            border: Borders {
                subtle: SUBTLE,
                guide: Color::rgb(0xcfc5b7),
                overlay: Color::rgb_with_alpha_percent(0x000000, 8),
            },
            text: TextColors {
                primary: PRIMARY,
                muted: MUTED,
                faint: FAINT,
                strong: STRONG,
            },
            accent: Accents {
                primary: Color::rgb(ACCENT),
                secondary: Color::rgb(0xc93d6e),
                primary_soft: Color::rgb_with_alpha_percent(ACCENT, 22),
            },
            selection: Selections {
                row: Color::rgb_with_alpha_percent(ACCENT, 14),
                row_unfocused: HOVER,
                cursor_line: PANEL,
                text: Color::rgb_with_alpha_percent(0x9b7fe0, 28),
                terminal_text: Color::rgb(0xe0d6ee),
            },
            status: StatusColors {
                error: RED,
                warning: TYPE,
                ok: STRING,
                conflict: Color::rgb(0x8f5a00),
                conflict_surface: Color::rgb(0xfbefd9),
                find_match: Color::rgb(0xf6e3b0),
                find_current: Color::rgb(0xf2b866),
            },
            git: GitColors {
                created: STRING,
                modified: Color::rgb(0x6b6b00),
                deleted: RED,
                conflict: Color::rgb(0x8f5a00),
            },
            syntax: Syntax {
                keyword: KEYWORD,
                function: FUNCTION,
                string: STRING,
                type_name: TYPE,
                constant: CONSTANT,
                comment: Color::rgb(0x736b84),
                property: PROPERTY,
                operator: Color::rgb(0x6b6478),
                variable: PRIMARY,
            },
            terminal: TerminalColors {
                foreground: PRIMARY,
                background: BASE,
                ansi: [
                    Color::rgb(0x2b2433),
                    RED,
                    STRING,
                    TYPE,
                    BLUE,
                    PURPLE,
                    PROPERTY,
                    Color::rgb(0xd8d2e0),
                    MUTED,
                    Color::rgb(0xd42a47),
                    Color::rgb(0x1f7f33),
                    Color::rgb(0x8c6400),
                    Color::rgb(0x2f55d4),
                    Color::rgb(0xa23ad8),
                    Color::rgb(0x117e78),
                    Color::rgb(0xffffff),
                ],
            },
            markdown: MarkdownColors {
                heading: STRONG,
                body: Color::rgb(0x3d3743),
                link: PROPERTY,
                quote: MUTED,
                html: FAINT,
                code_background: PANEL,
                inline_code_background: Color::rgb_with_alpha_percent(0x6f6878, 14),
                stripe: PANEL,
                alerts: Alerts {
                    note: BLUE,
                    tip: STRING,
                    important: PURPLE,
                    warning: TYPE,
                    caution: RED,
                },
            },
            shadow: Shadows {
                overlay: [
                    ShadowLayer {
                        color: Color::rgb_with_alpha_percent(SHADOW, 14),
                        offset_y: 12.0,
                        blur: 32.0,
                    },
                    ShadowLayer {
                        color: Color::rgb_with_alpha_percent(SHADOW, 8),
                        offset_y: 2.0,
                        blur: 6.0,
                    },
                ],
            },
            radius: Theme::RADIUS,
            font: Theme::FONT,
        }
    };

    const RADIUS: Radii = Radii {
        small: 4.0,
        medium: 6.0,
        large: 10.0,
    };

    const FONT: Fonts = Fonts {
        mono: "JetBrains Mono",
        ui: ".SystemUIFont",
    };
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use ::settings::Settings;

    use crate::settings;

    const THEME_FILE: &str = "theme.rs";

    fn is_color_digits(count: usize) -> bool {
        count == 6 || count == 8
    }

    fn hex_run_len(text: &str) -> usize {
        text.chars().take_while(char::is_ascii_hexdigit).count()
    }

    fn is_identifier_char(character: char) -> bool {
        character.is_alphanumeric() || character == '_'
    }

    /// Whether the text just before `at` is not part of an identifier and not the name in a type or
    /// function declaration.
    fn starts_a_use(line: &str, at: usize) -> bool {
        let before = &line[..at];
        if before.chars().next_back().is_some_and(is_identifier_char) {
            return false;
        }
        let before = before
            .trim_end_matches(|c: char| is_identifier_char(c) || c == ':')
            .trim_end();
        let declares = ["->", "impl", "for", "struct", "enum", "fn", "type"]
            .iter()
            .any(|keyword| before.ends_with(keyword));
        !declares
    }

    /// The part before the body of a module marked `#[cfg(test)]` (`mod x { .. }`).
    /// It is not cut at a bodiless declaration such as `#[cfg(test)] mod x;`.
    fn implementation_part(source: &str) -> String {
        let mut kept = Vec::new();
        let mut lines = source.lines().peekable();
        while let Some(line) = lines.next() {
            let starts_test_module = line == "#[cfg(test)]"
                && lines.peek().is_some_and(|next| {
                    (next.starts_with("mod ") || next.starts_with("pub mod "))
                        && !next.trim_end().ends_with(';')
                });
            if starts_test_module {
                break;
            }
            kept.push(line);
        }
        kept.join("\n")
    }

    /// Returns the lines that write color values directly.
    fn color_literals(source: &str) -> Vec<String> {
        const STRUCTS: [&str; 4] = ["Rgb {", "Rgba {", "Hsla {", "Hsl {"];
        const CALLS: [&str; 3] = ["rgb(", "rgba(", "hsla("];
        const NAMED: [&str; 9] = [
            "black(",
            "white(",
            "red(",
            "green(",
            "blue(",
            "yellow(",
            "transparent_black(",
            "transparent_white(",
            "opaque_grey(",
        ];
        let mut found = Vec::new();
        for line in source.lines() {
            let mut hit = false;
            for name in STRUCTS {
                hit |= line
                    .match_indices(name)
                    .any(|(at, _)| starts_a_use(line, at));
            }
            for name in CALLS {
                hit |= line.match_indices(name).any(|(at, _)| {
                    let argument = line[at + name.len()..].trim_start();
                    starts_a_use(line, at)
                        && (name == "hsla(" || argument.starts_with(|c: char| c.is_ascii_digit()))
                });
            }
            for name in NAMED {
                hit |= line
                    .match_indices(name)
                    .any(|(at, _)| !line[..at].ends_with('.') && starts_a_use(line, at));
            }
            hit |= line
                .match_indices("= 0x")
                .any(|(at, _)| is_color_digits(hex_run_len(&line[at + 4..])));
            hit |= line.match_indices("\"#").any(|(at, _)| {
                let rest = &line[at + 2..];
                let digits = hex_run_len(rest);
                (3..=8).contains(&digits)
                    && !rest[digits..]
                        .chars()
                        .next()
                        .is_some_and(is_identifier_char)
            });
            if hit {
                found.push(line.trim().to_owned());
            }
        }
        found
    }

    fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }

    // Summary: Color-value detection picks up every form that writes a color directly, and ignores
    // numbers that are not colors, declarations, and test code.
    #[test]
    fn color_literal_detector_matches_every_way_to_write_a_color() {
        // Act & Assert: `rgb(` and `rgba(` regardless of number notation, `hsla(`, structs,
        // color-named functions, hexadecimal constants, and string colors are picked up.
        for source in [
            "let a = rgb(0x123456);",
            "let a = rgb(0x1234);",
            "let a = rgba(0x12345678);",
            "let a = rgb(1193046);",
            "let a = rgb( 0x12_34_56 );",
            "let a = gpui::hsla(0.1, 0.2, 0.3, 1.0);",
            "let a = Hsla { h: 0.0, s: 0.0, l: 0.0, a: 1.0 };",
            "let a = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };",
            "let a = Rgb { r: 0 };",
            "let a = gpui::black();",
            "let a = white();",
            "const A: u32 = 0xaabbcc;",
            "const _F: u64 = 0xff8a4c;",
            "let a = \"#ff8a4c\";",
            "let a = \"#abc\";",
        ] {
            assert_eq!(color_literals(source).len(), 1, "{source}");
        }

        // Act & Assert: Computed arguments, declarations, strings and numbers that are not colors,
        // and methods are not picked up.
        for source in [
            "fn a(frame: &Frame) -> Rgb {",
            "fn a(frame: &Frame) -> ghostty_vt::Rgb {",
            "impl From<Color> for Rgba {",
            "let a = rgb((r << 16) | g);",
            "let a = Color::rgb_with_alpha_percent(0, 1);",
            "fn red(x: u8) -> u8 {",
            "let a = style.red();",
            "const A: u32 = 0x1234;",
            "let a = \"#define\";",
            "let a = \"# 見出し\";",
        ] {
            assert!(color_literals(source).is_empty(), "{source}");
        }
    }

    // Summary: The implementation part extends up to a test module that has a body, and is not cut
    // at a bodiless declaration.
    #[test]
    fn implementation_part_stops_only_at_a_test_module_body() {
        // Arrange: A color written after a bodiless `mod x;`, and a color written inside a test
        // module that has a body.
        let declaration = "#[cfg(test)]\nmod x;\nlet a = rgb(0x123456);\n";
        let body = "fn a() {}\n#[cfg(test)]\nmod tests {\n let a = rgb(0x123456);\n}\n";

        // Act & Assert: The color after the declaration remains, and the color inside the body is
        // dropped.
        assert_eq!(color_literals(&implementation_part(declaration)).len(), 1);
        assert!(color_literals(&implementation_part(body)).is_empty());
    }

    /// Whether this is a Cargo.toml that has `gpui` in its dependencies (`[dependencies]`,
    /// `[target.'cfg(..)'.dependencies]`, and the table form `[dependencies.gpui]`). Dev
    /// dependencies (`[dev-dependencies]`) do not count.
    fn depends_on_gpui(manifest: &str) -> bool {
        let is_dependencies = |name: &str| {
            name == "dependencies"
                || (name.starts_with("target.") && name.ends_with(".dependencies"))
        };
        let mut in_dependencies = false;
        for line in manifest.lines() {
            let line = line.trim();
            if let Some(header) = line.strip_prefix('[') {
                let header = header.trim_end_matches(']');
                let is_gpui_table = header.strip_suffix(".gpui").is_some_and(is_dependencies);
                if is_gpui_table {
                    return true;
                }
                in_dependencies = is_dependencies(header);
            } else if in_dependencies {
                let key = line.split(['=', '.']).next().unwrap_or("").trim();
                if key == "gpui" {
                    return true;
                }
            }
        }
        false
    }

    /// Returns the names (directory names) and `src` of the workspace crates that depend on `gpui`,
    /// ordered by name.
    fn gpui_crates(crates_dir: &Path) -> Vec<(String, std::path::PathBuf)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(crates_dir).unwrap() {
            let dir = entry.unwrap().path();
            let Ok(manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
                continue;
            };
            if depends_on_gpui(&manifest) {
                let name = dir.file_name().unwrap().to_string_lossy().into_owned();
                found.push((name, dir.join("src")));
            }
        }
        found.sort();
        found
    }

    // Summary: Only crates with `gpui` in their dependencies are checked; similarly named
    // dependencies such as `gpui_platform` and dev dependencies do not count.
    #[test]
    fn only_a_gpui_dependency_makes_a_crate_a_target() {
        // Act & Assert: `gpui` in `[dependencies]` is a target regardless of how the version is
        // written.
        for manifest in [
            "[package]\nname = \"a\"\n\n[dependencies]\ngpui = \"0.3\"\n",
            "[dependencies]\nlog = \"0.4\"\ngpui = { version = \"0.3\" }\n",
            "[dependencies]\ngpui.workspace = true\n",
            "[dependencies.gpui]\nversion = \"0.3\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\ngpui = \"0.3\"\n",
            "[target.'cfg(unix)'.dependencies.gpui]\nversion = \"0.3\"\n",
        ] {
            assert!(depends_on_gpui(manifest), "{manifest}");
        }

        // Act & Assert: Crates with only a dev dependency, only a similar name, or no dependency
        // are not targets.
        for manifest in [
            "[dependencies]\nlog = \"0.4\"\n\n[dev-dependencies]\ngpui = \"0.3\"\n",
            "[target.'cfg(unix)'.dev-dependencies]\ngpui = \"0.3\"\n",
            "[dependencies]\ngpui_platform = \"0.3\"\ngpui_http_client = \"0.3\"\n",
            "[package]\nname = \"gpui\"\n",
            "",
        ] {
            assert!(!depends_on_gpui(manifest), "{manifest}");
        }
    }

    // Summary: The crates checked for color values include `ui` and `app`, which draw screens, and
    // exclude leaf crates (those that do not depend on GPUI).
    #[test]
    fn the_color_check_covers_the_gpui_crates_and_not_the_leaves() {
        // Act: Decide the targets from the workspace crates.
        let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let names: Vec<String> = gpui_crates(crates_dir)
            .into_iter()
            .map(|(name, _)| name)
            .collect();

        // Assert: `ui` and `app` are targets, and leaves that do not depend on `gpui` are not.
        for covered in ["ui", "app"] {
            assert!(names.iter().any(|name| name == covered), "{names:?}");
        }
        for leaf in ["ghostty-vt", "markdown", "session", "project"] {
            assert!(!names.iter().any(|name| name == leaf), "{names:?}");
        }
    }

    // Summary: The `src` of crates that depend on `gpui` has no color values in the implementation
    // outside `theme.rs` of `ui`.
    #[test]
    fn no_color_numbers_outside_the_theme() {
        // Arrange: Collect the `.rs` files under `src` of the crates that depend on `gpui`.
        let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        for (_, src) in gpui_crates(crates_dir) {
            rust_files(&src, &mut files);
        }
        let theme_file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(THEME_FILE);

        // Act: Search for color values in the implementation parts of every file except `theme.rs`
        // and files whose names end in `_tests.rs`.
        let mut offenders = Vec::new();
        for path in &files {
            if *path == theme_file || path.to_string_lossy().ends_with("_tests.rs") {
                continue;
            }
            let implementation = implementation_part(&fs::read_to_string(path).unwrap());
            for literal in color_literals(&implementation) {
                offenders.push(format!("{}: {literal}", path.display()));
            }
        }

        // Assert: Nothing is found.
        assert!(offenders.is_empty(), "{offenders:#?}");
    }

    // Summary: The default terminal background is `surface.base`, which differs from
    // `surface.panel`.
    #[test]
    fn terminal_background_is_the_base_surface() {
        // Act & Assert: The default terminal background is `surface.base`, not `surface.panel`.
        let theme = Theme::DUSK;
        assert_eq!(theme.terminal.background, theme.surface.base);
        assert_ne!(theme.terminal.background, theme.surface.panel);
        assert_eq!(theme.surface.base.hex(), 0x15131c);
        assert_eq!(theme.surface.panel.hex(), 0x1b1824);
    }

    // Summary: The terminal selection color is opaque and equals the file, preview, and input-field
    // selection color laid over `surface.base`.
    #[test]
    fn terminal_selection_is_opaque_and_looks_like_the_text_selection() {
        // Arrange: Split the text selection color and the background color into red, green, and
        // blue.
        let theme = Theme::DUSK;
        let channels = |color: Color| {
            let [r, g, b, _] = color.0.to_be_bytes();
            [r, g, b]
        };
        let alpha = theme.selection.text.alpha();

        // Act & Assert: It is opaque, and each component is within 1 of the laid-over color.
        assert_eq!(theme.selection.terminal_text.alpha(), 1.0);
        for ((over, under), opaque) in channels(theme.selection.text)
            .into_iter()
            .zip(channels(theme.surface.base))
            .zip(channels(theme.selection.terminal_text))
        {
            let blended = f32::from(over) * alpha + f32::from(under) * (1.0 - alpha);
            assert!(
                (blended - f32::from(opaque)).abs() <= 1.0,
                "{blended} {opaque}"
            );
        }
    }

    // Summary: Converting a color to gpui `Rgba` and `Hsla` keeps its opacity.
    #[test]
    fn conversion_keeps_the_alpha() {
        // Act: Convert the 13% selection row color to `Rgba` and `Hsla`.
        let row = Theme::DUSK.selection.row;
        let rgba = Rgba::from(row);
        let hsla = Hsla::from(row);

        // Assert: Both have an opacity of about 0.13, and an opaque color stays at 1.0.
        assert!((rgba.a - 0.13).abs() < 0.005, "{}", rgba.a);
        assert!((hsla.a - 0.13).abs() < 0.005, "{}", hsla.a);
        assert_eq!(Rgba::from(Theme::DUSK.surface.base).a, 1.0);
    }

    // Summary: When the fonts register, the monospace font is the bundled JetBrains Mono; when they
    // do not, it is Menlo; either way the theme goes into the global.
    #[gpui::test]
    fn install_places_the_theme_and_falls_back_when_fonts_fail(cx: &mut gpui::TestAppContext) {
        // Act: Put the theme in place when font registration succeeds and then when it fails, in
        // that order.
        let installed = cx.update(|cx| {
            crate::test_support::install_default_settings(cx);
            install_with(cx, |_| Ok(()));
            Theme::of(cx).font.mono
        });
        let fallen_back = cx.update(|cx| {
            install_with(cx, |_| Err(std::io::Error::other("broken font").into()));
            Theme::of(cx).font.mono
        });

        // Assert: On success the bundled font is used and on failure Menlo, and the other fields
        // stay as they are.
        assert_eq!(installed, "JetBrains Mono");
        assert_eq!(fallen_back, "Menlo");
        assert_eq!(
            cx.update(|cx| Theme {
                font: Theme::DUSK.font,
                ..*Theme::of(cx)
            }),
            Theme::DUSK
        );
    }

    // Summary: Changing the settings theme replaces the theme with it, and the font fallback
    // (Menlo) carries over.
    #[gpui::test]
    fn changing_the_settings_theme_switches_the_theme_and_keeps_the_fallback_font(
        cx: &mut gpui::TestAppContext,
    ) {
        // Arrange: Put Dusk in place with Menlo, because the fonts could not be registered.
        cx.update(|cx| {
            crate::test_support::install_default_settings(cx);
            install_with(cx, |_| Err(std::io::Error::other("broken font").into()));
        });

        // Act: Set the settings theme to Dawn.
        cx.update(|cx| {
            settings::set_current(
                Settings {
                    theme: ThemeName::Dawn,
                    ..Settings::default()
                },
                cx,
            )
        });

        // Assert: The monospace font stays Menlo, and the other fields have the Dawn values.
        let theme = cx.update(|cx| *Theme::of(cx));
        let rest = Theme {
            font: Theme::DAWN.font,
            ..theme
        };
        assert_eq!(theme.font.mono, "Menlo");
        assert_eq!(rest, Theme::DAWN);
    }

    // Summary: `install` puts the theme global in place.
    #[gpui::test]
    fn install_sets_the_theme_global(cx: &mut gpui::TestAppContext) {
        // Act: Call `install` as at startup.
        let has_global = cx.update(|cx| {
            crate::test_support::install_default_settings(cx);
            assert!(!cx.has_global::<Theme>());
            install(cx);
            cx.has_global::<Theme>()
        });

        // Assert: The global exists.
        assert!(has_global);
    }

    // Summary: Every kind of `highlight::Style` gets the Dusk color, bold, italic, and underline
    // values.
    #[test]
    fn every_syntax_style_has_its_dusk_look() {
        // Arrange: List the expectation for every kind as color (0xRRGGBB), bold, italic, and
        // underline, in that order.
        let expected = [
            (Style::Keyword, 0xff7aa2, false, false, false),
            (Style::String, 0xa8e6a3, false, false, false),
            (Style::Comment, 0x6a6480, false, true, false),
            (Style::Function, 0xffb070, false, false, false),
            (Style::Type, 0xffd97a, false, false, false),
            (Style::Constant, 0xff9a6c, false, false, false),
            (Style::Number, 0xff9a6c, false, false, false),
            (Style::Property, 0x7fd6d0, false, false, false),
            (Style::Variable, 0xddd8e8, false, false, false),
            (Style::Operator, 0xb9b3c8, false, false, false),
            (Style::Punctuation, 0xb9b3c8, false, false, false),
            (Style::Heading, 0xffb070, true, false, false),
            (Style::Emphasis, 0xddd8e8, false, true, false),
            (Style::Strong, 0xddd8e8, true, false, false),
            (Style::Code, 0xa8e6a3, false, false, false),
            (Style::Link, 0x7fd6d0, false, false, true),
        ];

        for (style, color, bold, italic, underline) in expected {
            // Act: Look up the Dusk syntax color.
            let look = Theme::DUSK.syntax.look(style);

            // Assert: The color, bold, italic, and underline equal the table values.
            assert_eq!(
                (look.color.hex(), look.bold, look.italic, look.underline),
                (color, bold, italic, underline),
                "{style:?}"
            );
        }
    }

    // Summary: The Dusk terminal foreground, background, and 16 colors keep all their components as
    // Dusk values even after conversion to the form passed to ghostty.
    #[test]
    fn terminal_palette_matches_the_dusk_table() {
        // Arrange: List the expectation for the eight normal colors and the eight bright colors.
        let expected: [u32; 16] = [
            0x2a2636, 0xff6b81, 0xa8e6a3, 0xffd97a, 0x8fa8ff, 0xd49cff, 0x7fd6d0, 0xddd8e8,
            0x5d576e, 0xff8fa0, 0xc2f0bd, 0xffe6a3, 0xb3c4ff, 0xe4bdff, 0xa6e8e3, 0xf6f3fb,
        ];

        // Act: Convert to the default colors passed to ghostty.
        let colors = Theme::DUSK.terminal.default_colors();

        // Assert: All components of the foreground, background, and 16 colors are the Dusk values.
        assert_eq!(
            (
                colors.foreground.r,
                colors.foreground.g,
                colors.foreground.b
            ),
            (0xdd, 0xd8, 0xe8)
        );
        assert_eq!(
            (
                colors.background.r,
                colors.background.g,
                colors.background.b
            ),
            (0x15, 0x13, 0x1c)
        );
        for (index, hex) in expected.into_iter().enumerate() {
            let [_, r, g, b] = hex.to_be_bytes();
            assert_eq!(
                (
                    colors.ansi[index].r,
                    colors.ansi[index].g,
                    colors.ansi[index].b
                ),
                (r, g, b),
                "{index}"
            );
        }
    }

    // Summary: The selected row background is a light tint of the accent color when focused, and a
    // neutral color when not.
    #[test]
    fn selection_row_background_follows_focus() {
        // Arrange: The Dusk selection field.
        let selection = Theme::DUSK.selection;

        // Act & Assert: It is `row` with focus and `row_unfocused` without, and the two are
        // different colors.
        assert_eq!(selection.row_background(true), selection.row);
        assert_eq!(selection.row_background(false), selection.row_unfocused);
        assert_ne!(selection.row, selection.row_unfocused);
    }

    // Summary: A color with opacity rounds the percentage to 0 through 255 and keeps it in the
    // lower 8 bits.
    #[test]
    fn alpha_percent_rounds_to_a_byte() {
        // Act & Assert: 13% becomes 33, 70% becomes 179, and 100% becomes 255.
        assert_eq!(Theme::DUSK.selection.row.alpha(), 33.0 / 255.0);
        assert_eq!(Theme::DUSK.selection.text.alpha(), 179.0 / 255.0);
        assert_eq!(Color::rgb_with_alpha_percent(0, 100).alpha(), 1.0);
    }

    fn luminance(color: Color) -> f64 {
        let [r, g, b, _] = color.0.to_be_bytes();
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    // Summary: `Theme::named` returns Dusk and Dawn by name.
    #[test]
    fn named_returns_each_theme() {
        // Act & Assert: The Dusk name gives `DUSK`, the Dawn name gives `DAWN`, and the two differ.
        assert_eq!(Theme::named(ThemeName::Dusk), Theme::DUSK);
        assert_eq!(Theme::named(ThemeName::Dawn), Theme::DAWN);
        assert_ne!(Theme::DUSK, Theme::DAWN);
    }

    // Summary: The Dawn surfaces, borders, text, accents, syntax, the first eight terminal colors,
    // the main Markdown colors, and shadows have the specified values.
    #[test]
    fn dawn_has_the_chosen_values() {
        // Arrange: Dawn, and the expected values (0xRRGGBB).
        let dawn = Theme::DAWN;
        let hexes = |colors: &[Color]| colors.iter().map(|color| color.hex()).collect::<Vec<_>>();

        // Act & Assert: The hexadecimal values of surfaces, borders, text, and accents match the
        // specified values.
        assert_eq!(
            hexes(&[
                dawn.surface.base,
                dawn.surface.panel,
                dawn.surface.raised,
                dawn.surface.hover,
                dawn.border.subtle,
                dawn.border.guide,
                dawn.text.primary,
                dawn.text.muted,
                dawn.text.faint,
                dawn.text.strong,
                dawn.accent.primary,
                dawn.accent.secondary,
            ]),
            [
                0xfbf8f4, 0xf3eee6, 0xffffff, 0xe9e2d8, 0xe2dacf, 0xcfc5b7, 0x2d2733, 0x6f6878,
                0xa59ead, 0x17131c, 0xd4602a, 0xc93d6e,
            ]
        );

        // Act & Assert: The border color is 8% of black, and the selection background is 14% of the
        // accent color.
        assert_eq!(
            dawn.border.overlay,
            Color::rgb_with_alpha_percent(0x000000, 8)
        );
        assert_eq!(
            dawn.selection.row,
            Color::rgb_with_alpha_percent(0xd4602a, 14)
        );

        // Act & Assert: The eight syntax colors match the specified values.
        let syntax = dawn.syntax;
        assert_eq!(
            hexes(&[
                syntax.keyword,
                syntax.function,
                syntax.string,
                syntax.type_name,
                syntax.constant,
                syntax.property,
                syntax.comment,
                syntax.operator,
            ]),
            [
                0xc2387a, 0xb0561c, 0x2f7a2e, 0x8a6508, 0xb54818, 0x1d7f7a, 0x736b84, 0x6b6478
            ]
        );

        // Act & Assert: The first eight terminal colors match the specified values, and the default
        // foreground and background are `text.primary` and `surface.base`.
        assert_eq!(
            hexes(&dawn.terminal.ansi[..8]),
            [
                0x2b2433, 0xc8364d, 0x2f7a2e, 0x8a6508, 0x3a5fc4, 0x9446c4, 0x1d7f7a, 0xd8d2e0
            ]
        );
        assert_eq!(dawn.terminal.foreground, dawn.text.primary);
        assert_eq!(dawn.terminal.background, dawn.surface.base);

        // Act & Assert: The Markdown body, headings, links, and Note match the specified values.
        assert_eq!(dawn.markdown.body.hex(), 0x3d3743);
        assert_eq!(dawn.markdown.heading, dawn.text.strong);
        assert_eq!(dawn.markdown.link.hex(), 0x1d7f7a);
        assert_eq!(dawn.markdown.alerts.note.hex(), 0x3a5fc4);

        // Act & Assert: The shadows are 14% and 8% of `#2a1e3c`, and the vertical offset and blur
        // are the same as Dusk.
        assert_eq!(
            dawn.shadow
                .overlay
                .map(|layer| (layer.color, layer.offset_y, layer.blur)),
            [
                (Color::rgb_with_alpha_percent(0x2a1e3c, 14), 12.0, 32.0),
                (Color::rgb_with_alpha_percent(0x2a1e3c, 8), 2.0, 6.0),
            ]
        );
    }

    // Summary: Colors read as Dawn text have a contrast ratio of at least 4.5 against the
    // background, and accents at least 3.
    #[test]
    fn dawn_text_colors_are_readable_on_the_base_surface() {
        // Arrange: Dawn, and the colors read as text (excluding faint text and the terminal black
        // and white).
        let dawn = Theme::DAWN;
        let syntax = dawn.syntax;
        let status = dawn.status;
        let ansi = dawn.terminal.ansi;
        let mut readable = vec![
            ("primary", dawn.text.primary),
            ("muted", dawn.text.muted),
            ("strong", dawn.text.strong),
            ("body", dawn.markdown.body),
            ("link", dawn.markdown.link),
            ("note", dawn.markdown.alerts.note),
            ("error", status.error),
            ("warning", status.warning),
            ("ok", status.ok),
            ("conflict", status.conflict),
            ("keyword", syntax.keyword),
            ("function", syntax.function),
            ("string", syntax.string),
            ("type", syntax.type_name),
            ("constant", syntax.constant),
            ("property", syntax.property),
            ("comment", syntax.comment),
            ("operator", syntax.operator),
            ("variable", syntax.variable),
        ];
        for index in (1..=6).chain(9..=14) {
            readable.push(("ansi", ansi[index]));
        }

        // Act & Assert: All are at least 4.5.
        for (name, color) in readable {
            let ratio = contrast(color, dawn.surface.base);
            assert!(ratio >= 4.5, "{name} {:06x} {ratio}", color.hex());
        }

        // Act & Assert: Both accents are at least 3.
        for color in [dawn.accent.primary, dawn.accent.secondary] {
            let ratio = contrast(color, dawn.surface.base);
            assert!(ratio >= 3.0, "{:06x} {ratio}", color.hex());
        }
    }

    // Summary: In both themes, the contrast ratio of `text.primary` against `surface.base` after
    // laying `surface.dim` over them is at least 4.5, and stays at 40% or more of the ratio before.
    #[test]
    fn every_theme_keeps_text_readable_under_the_dim_overlay() {
        for name in ThemeName::ALL {
            // Arrange: Compute the colors with `surface.dim` laid over `text.primary` and
            // `surface.base`.
            let theme = Theme::named(name);
            let dim = theme.surface.dim;
            let alpha = dim.alpha();
            let under = |color: Color| {
                let [r, g, b, _] = color.0.to_be_bytes();
                let [dr, dg, db, _] = dim.0.to_be_bytes();
                let mix = |over: u8, base: u8| {
                    (f32::from(over) * alpha + f32::from(base) * (1.0 - alpha)).round() as u32
                };
                Color::rgb((mix(dr, r) << 16) | (mix(dg, g) << 8) | mix(db, b))
            };
            let text = under(theme.text.primary);
            let base = under(theme.surface.base);

            // Act & Assert: The ratio after laying is at least 4.5, and at least 40% of the ratio
            // before.
            let dimmed = contrast(text, base);
            let original = contrast(theme.text.primary, theme.surface.base);
            assert!(dimmed >= 4.5, "{name:?} {dimmed}");
            assert!(dimmed >= original * 0.4, "{name:?} {dimmed} {original}");
        }
    }

    // Summary: In both themes, `selection.row` is 13 to 15% of `accent.primary`, the lightness of
    // `border.guide` is between `border.subtle` and `text.faint`, the lightness of `markdown.body`
    // is between `text.primary` and `text.muted`, and `markdown.link` equals the color of
    // `Style::Link`.
    #[test]
    fn every_theme_keeps_the_roles() {
        for name in ThemeName::ALL {
            // Arrange: Look up the theme by name.
            let theme = Theme::named(name);

            // Act & Assert: The selection background opacity is 13 to 15%, and its color equals the
            // accent color.
            let percent = (theme.selection.row.alpha() * 100.0).round();
            assert!((13.0..=15.0).contains(&percent), "{name:?} {percent}");
            assert_eq!(
                theme.selection.row.hex(),
                theme.accent.primary.hex(),
                "{name:?}"
            );

            // Act & Assert: The lightness of the vertical line is between the border and faint
            // text.
            let guide = luminance(theme.border.guide);
            let (low, high) = {
                let (a, b) = (luminance(theme.border.subtle), luminance(theme.text.faint));
                (a.min(b), a.max(b))
            };
            assert!(low < guide && guide < high, "{name:?}");

            // Act & Assert: The lightness of the body is between the primary and muted text.
            let body = luminance(theme.markdown.body);
            let (low, high) = {
                let (a, b) = (luminance(theme.text.primary), luminance(theme.text.muted));
                (a.min(b), a.max(b))
            };
            assert!(low < body && body < high, "{name:?}");

            // Act & Assert: The Markdown link has the same color as the syntax link.
            assert_eq!(
                theme.markdown.link,
                theme.syntax.look(Style::Link).color,
                "{name:?}"
            );
        }
    }

    // Summary: In both themes, the background of the cursor's line is opaque and differs from
    // `surface.base`.
    #[test]
    fn the_current_line_stands_apart_from_the_base() {
        for name in ThemeName::ALL {
            // Arrange: Look up the theme by name.
            let theme = Theme::named(name);

            // Act & Assert: The line background is opaque and differs from `surface.base`.
            assert_eq!(theme.selection.cursor_line.alpha(), 1.0, "{name:?}");
            assert_ne!(theme.selection.cursor_line, theme.surface.base, "{name:?}");
        }
    }

    // Summary: The Dawn text selection is distinguishable from `surface.base` with a contrast ratio
    // of at least 1.3, matches the terminal selection color within 1 per component, and on the
    // selection `text.primary` reads at 4.5 or more and the seven syntax colors at 3 or more.
    #[test]
    fn dawn_selection_is_readable_and_matches_the_terminal_selection() {
        // Arrange: Compute the color of the text selection laid over the background (opaque).
        let dawn = Theme::DAWN;
        let channels = |color: Color| {
            let [r, g, b, _] = color.0.to_be_bytes();
            [r, g, b]
        };
        let alpha = dawn.selection.text.alpha();
        let blended = channels(dawn.selection.text)
            .into_iter()
            .zip(channels(dawn.surface.base))
            .map(|(over, under)| f32::from(over) * alpha + f32::from(under) * (1.0 - alpha))
            .collect::<Vec<_>>();

        // Act & Assert: The terminal selection color is opaque and matches the laid-over color.
        assert_eq!(dawn.selection.terminal_text.alpha(), 1.0);
        for (blended, opaque) in blended.iter().zip(channels(dawn.selection.terminal_text)) {
            assert!(
                (blended - f32::from(opaque)).abs() <= 1.0,
                "{blended} {opaque}"
            );
        }

        // Act & Assert: The terminal selection color is distinguishable from the background with a
        // contrast ratio of at least 1.3.
        let selected = dawn.selection.terminal_text;
        let distinct = contrast(selected, dawn.surface.base);
        assert!(distinct >= 1.3, "{distinct}");

        // Act & Assert: On the selection, `text.primary` has a contrast ratio of at least 4.5, and
        // the seven syntax colors at least 3.
        assert!(contrast(dawn.text.primary, selected) >= 4.5);
        for color in [
            dawn.syntax.keyword,
            dawn.syntax.function,
            dawn.syntax.string,
            dawn.syntax.type_name,
            dawn.syntax.constant,
            dawn.syntax.property,
            dawn.syntax.comment,
        ] {
            assert!(contrast(color, selected) >= 3.0, "{:06x}", color.hex());
        }
    }

    // Summary: In both themes, a color channel of `git.modified` and `git.conflict` differs by 32
    // or more.
    #[test]
    fn modified_and_conflict_can_be_told_apart() {
        for theme in [Theme::DUSK, Theme::DAWN] {
            // Act: Take the largest difference between the channels of the two colors.
            let difference = theme
                .git
                .modified
                .0
                .to_be_bytes()
                .into_iter()
                .zip(theme.git.conflict.0.to_be_bytes())
                .map(|(modified, conflict)| modified.abs_diff(conflict))
                .max()
                .unwrap();

            // Assert: It is at least 32.
            assert!(difference >= 32, "{difference}");
        }
    }

    // Summary: In Dawn, `git.modified` has a contrast ratio of at least 4.5 on `surface.panel`.
    #[test]
    fn dawn_modified_reads_on_the_sidebar() {
        // Act: Measure the color on the panel.
        let ratio = contrast(Theme::DAWN.git.modified, Theme::DAWN.surface.panel);

        // Assert: It is at least 4.5.
        assert!(ratio >= 4.5, "{ratio}");
    }

    // Summary: In every theme, each git status color is the status color of its meaning,
    // except Dawn's olive modified color, and differs from the plain text color.
    #[test]
    fn git_colors_follow_the_status_colors() {
        for (theme, modified) in [
            (Theme::DUSK, Theme::DUSK.status.warning),
            (Theme::DAWN, Color::rgb(0x6b6b00)),
        ] {
            // Act: Read the four colors.
            let git = theme.git;

            // Assert: They are green, yellow, red, and the conflict color.
            assert_eq!(
                [git.created, git.modified, git.deleted, git.conflict],
                [
                    theme.status.ok,
                    modified,
                    theme.status.error,
                    theme.status.conflict
                ]
            );
            assert!(
                [git.created, git.modified, git.deleted, git.conflict]
                    .iter()
                    .all(|color| *color != theme.text.primary)
            );
        }
    }
}
