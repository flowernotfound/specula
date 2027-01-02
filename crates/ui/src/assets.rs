//! Bundled fonts and icons, packaged in the form gpui accepts.

use std::borrow::Cow;
use std::path::Path;

use gpui::{App, AssetSource, Result, SharedString, Svg, svg};

const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Folder,
    Search,
    ChevronRight,
    ChevronDown,
    FolderOpen,
    File,
    FileCode,
    FileText,
    FileBraces,
    FileCog,
    Lock,
    Image,
    Terminal,
    Close,
    Plus,
    CaseSensitive,
    WholeWord,
    Regex,
    Network,
    ZoomIn,
    ZoomOut,
    Maximize,
    Check,
}

impl Icon {
    const ALL: [Icon; 23] = [
        Icon::Folder,
        Icon::Search,
        Icon::ChevronRight,
        Icon::ChevronDown,
        Icon::FolderOpen,
        Icon::File,
        Icon::FileCode,
        Icon::FileText,
        Icon::FileBraces,
        Icon::FileCog,
        Icon::Lock,
        Icon::Image,
        Icon::Terminal,
        Icon::Close,
        Icon::Plus,
        Icon::CaseSensitive,
        Icon::WholeWord,
        Icon::Regex,
        Icon::Network,
        Icon::ZoomIn,
        Icon::ZoomOut,
        Icon::Maximize,
        Icon::Check,
    ];

    pub fn path(self) -> &'static str {
        match self {
            Icon::Folder => "icons/folder.svg",
            Icon::Search => "icons/search.svg",
            Icon::ChevronRight => "icons/chevron-right.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::FolderOpen => "icons/folder-open.svg",
            Icon::File => "icons/file.svg",
            Icon::FileCode => "icons/file-code.svg",
            Icon::FileText => "icons/file-text.svg",
            Icon::FileBraces => "icons/file-braces.svg",
            Icon::FileCog => "icons/file-cog.svg",
            Icon::Lock => "icons/lock.svg",
            Icon::Image => "icons/image.svg",
            Icon::Terminal => "icons/square-terminal.svg",
            Icon::Close => "icons/x.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::CaseSensitive => "icons/case-sensitive.svg",
            Icon::WholeWord => "icons/whole-word.svg",
            Icon::Regex => "icons/regex.svg",
            Icon::Network => "icons/network.svg",
            Icon::ZoomIn => "icons/zoom-in.svg",
            Icon::ZoomOut => "icons/zoom-out.svg",
            Icon::Maximize => "icons/maximize.svg",
            Icon::Check => "icons/check.svg",
        }
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Icon::Folder => include_bytes!("../assets/icons/folder.svg"),
            Icon::Search => include_bytes!("../assets/icons/search.svg"),
            Icon::ChevronRight => include_bytes!("../assets/icons/chevron-right.svg"),
            Icon::ChevronDown => include_bytes!("../assets/icons/chevron-down.svg"),
            Icon::FolderOpen => include_bytes!("../assets/icons/folder-open.svg"),
            Icon::File => include_bytes!("../assets/icons/file.svg"),
            Icon::FileCode => include_bytes!("../assets/icons/file-code.svg"),
            Icon::FileText => include_bytes!("../assets/icons/file-text.svg"),
            Icon::FileBraces => include_bytes!("../assets/icons/file-braces.svg"),
            Icon::FileCog => include_bytes!("../assets/icons/file-cog.svg"),
            Icon::Lock => include_bytes!("../assets/icons/lock.svg"),
            Icon::Image => include_bytes!("../assets/icons/image.svg"),
            Icon::Terminal => include_bytes!("../assets/icons/square-terminal.svg"),
            Icon::Close => include_bytes!("../assets/icons/x.svg"),
            Icon::Plus => include_bytes!("../assets/icons/plus.svg"),
            Icon::CaseSensitive => include_bytes!("../assets/icons/case-sensitive.svg"),
            Icon::WholeWord => include_bytes!("../assets/icons/whole-word.svg"),
            Icon::Regex => include_bytes!("../assets/icons/regex.svg"),
            Icon::Network => include_bytes!("../assets/icons/network.svg"),
            Icon::ZoomIn => include_bytes!("../assets/icons/zoom-in.svg"),
            Icon::ZoomOut => include_bytes!("../assets/icons/zoom-out.svg"),
            Icon::Maximize => include_bytes!("../assets/icons/maximize.svg"),
            Icon::Check => include_bytes!("../assets/icons/check.svg"),
        }
    }
}

pub fn file_icon(path: &Path) -> Icon {
    let Some(extension) = path.extension() else {
        return Icon::File;
    };
    match extension.to_string_lossy().to_lowercase().as_str() {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cc"
        | "cpp" | "hpp" | "java" | "kt" | "swift" | "rb" | "php" | "sh" | "bash" | "zsh"
        | "fish" | "lua" | "zig" | "css" | "scss" | "html" | "vue" | "svelte" | "sql" => {
            Icon::FileCode
        }
        "md" | "markdown" | "txt" | "rst" | "adoc" | "pdf" => Icon::FileText,
        "json" | "jsonc" | "json5" => Icon::FileBraces,
        "toml" | "yaml" | "yml" | "ini" | "conf" | "cfg" => Icon::FileCog,
        "lock" => Icon::Lock,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "tif" | "tiff" => {
            Icon::Image
        }
        _ => Icon::File,
    }
}

pub fn icon(icon: Icon) -> Svg {
    svg().path(icon.path())
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL
            .into_iter()
            .find(|icon| icon.path() == path)
            .map(|icon| Cow::Borrowed(icon.bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .into_iter()
            .map(Icon::path)
            .filter(|icon_path| icon_path.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
    FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect()
}

fn install_fonts_with(add_fonts: impl FnOnce(Vec<Cow<'static, [u8]>>) -> Result<()>) -> Result<()> {
    add_fonts(bundled_fonts())
}

pub(crate) fn install_fonts(cx: &App) -> Result<()> {
    install_fonts_with(|fonts| cx.text_system().add_fonts(fonts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mono_font::font;
    use crate::theme::Theme;

    // Summary: Each of the four bundled fonts has one of the family, weight, and slant combinations
    // that `font` asks for.
    #[test]
    fn bundled_fonts_cover_every_weight_and_style_of_the_mono_family() {
        // Arrange: List the expected bold and italic flags in the bundled order (regular, bold,
        // italic, bold italic).
        let styles = [(false, false), (true, false), (false, true), (true, true)];

        for (bytes, (bold, italic)) in FONTS.iter().zip(styles) {
            // Act: Read the family, weight, and slant from the font file.
            let face = ttf_parser::Face::parse(bytes, 0).unwrap();
            let family = face
                .names()
                .into_iter()
                .find(|name| name.name_id == ttf_parser::name_id::FAMILY)
                .and_then(|name| name.to_string())
                .unwrap();

            // Assert: The family equals the family of `font`, and the bold and italic flags match
            // the combination of `font`.
            let wanted = font(&Theme::DUSK, bold, italic);
            assert_eq!(family, wanted.family.as_ref());
            assert_eq!(face.is_bold(), bold);
            assert_eq!(face.is_italic(), italic);
        }
    }

    // Summary: Font registration takes all four faces (regular, bold, italic, bold italic) in a
    // single call.
    #[test]
    fn install_registers_all_four_faces_at_once() {
        // Act: Receive the list passed to the registration function.
        let mut given = Vec::new();
        install_fonts_with(|fonts| {
            given.push(fonts);
            Ok(())
        })
        .unwrap();

        // Assert: The function is called once, and the list holds each of the four weight and slant
        // combinations once.
        assert_eq!(given.len(), 1);
        let mut faces: Vec<_> = given[0]
            .iter()
            .map(|bytes| {
                let face = ttf_parser::Face::parse(bytes, 0).unwrap();
                (face.is_bold(), face.is_italic())
            })
            .collect();
        faces.sort();
        assert_eq!(
            faces,
            [(false, false), (false, true), (true, false), (true, true)]
        );
    }

    // Summary: A registered icon path returns the SVG body, and an unregistered path returns
    // `None`.
    #[test]
    fn assets_serve_icons_and_nothing_else() {
        // Act: Read every registered icon and a path that does not exist.
        let loaded: Vec<_> = Icon::ALL
            .into_iter()
            .map(|icon| Assets.load(icon.path()).unwrap())
            .collect();
        let missing = Assets.load("icons/missing.svg").unwrap();

        // Assert: Registered icons return a body starting with `<svg`, and the missing path returns
        // `None`.
        for bytes in loaded {
            assert!(bytes.unwrap().starts_with(b"<svg"));
        }
        assert!(missing.is_none());
    }

    // Summary: The SVGs under `assets/icons` correspond one-to-one with the icon paths of
    // `Icon::ALL`, with none missing or extra.
    #[test]
    fn every_icon_file_is_registered_once() {
        // Arrange: Collect the SVG paths under `assets/icons`.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".svg"))
            .map(|name| format!("icons/{name}"))
            .collect();
        files.sort();

        // Act: Collect the paths of `Icon::ALL`.
        let mut registered: Vec<String> = Icon::ALL
            .into_iter()
            .map(|icon| icon.path().to_owned())
            .collect();
        registered.sort();

        // Assert: The two lists are equal.
        assert_eq!(registered, files);
    }

    // Summary: Listing returns only the registered paths whose prefix matches.
    #[test]
    fn assets_list_registered_paths_by_prefix() {
        // Act: List with `icons/` and with a prefix that does not exist.
        let icons = Assets.list("icons/").unwrap();
        let none = Assets.list("fonts/").unwrap();

        // Assert: Every registered icon is returned, and the missing prefix returns an empty list.
        assert_eq!(icons.len(), Icon::ALL.len());
        assert_eq!(icons[0], "icons/folder.svg");
        assert_eq!(icons[1], "icons/search.svg");
        assert!(none.is_empty());
    }

    // Summary: The extension table decides the icon kind; extensions are matched
    // case-insensitively, and dot-prefixed names, names without an extension, and unlisted
    // extensions become `File`.
    #[test]
    fn file_icon_follows_the_extension_table() {
        // Arrange: List pairs of a name and the expected icon.
        let cases = [
            ("main.rs", Icon::FileCode),
            ("a/b/index.tsx", Icon::FileCode),
            ("style.scss", Icon::FileCode),
            ("README.md", Icon::FileText),
            ("notes.txt", Icon::FileText),
            ("data.json", Icon::FileBraces),
            ("tsconfig.jsonc", Icon::FileBraces),
            ("Cargo.toml", Icon::FileCog),
            ("ci.yml", Icon::FileCog),
            ("Cargo.lock", Icon::Lock),
            ("a.PNG", Icon::Image),
            ("paper.PDF", Icon::FileText),
            ("logo.svg", Icon::Image),
            (".gitignore", Icon::File),
            ("Makefile", Icon::File),
            ("archive.tar.gz", Icon::File),
        ];

        for (name, expected) in cases {
            // Act & Assert: `file_icon` returns the icon from the table.
            assert_eq!(file_icon(Path::new(name)), expected, "{name}");
        }
    }
}
