//! Full-text search of the project folder (searching with the ripgrep crates).

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use grep_matcher::Matcher as _;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::WalkBuilder;

use crate::{HIDDEN_NAMES, MAX_FILE_BYTES, is_file_like};

const NUL: u8 = 0;
const CLIP_BEFORE_CHARS: usize = 40;
const CLIP_MAX_CHARS: usize = 240;
const ELLIPSIS: &str = "…";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// `line` is 1-based. `column` is the character position (1-based) of the first match in the
/// original line. `text` is the line after clipping a long line, and `ranges` are byte ranges
/// within `text` (only those that fit in the clip). `count` is the number of matches in the line
/// before clipping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineMatch {
    pub line: u32,
    pub column: u32,
    pub text: String,
    pub ranges: Vec<Range<usize>>,
    pub count: usize,
}

/// `path` is relative to the search root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatches {
    pub path: PathBuf,
    pub lines: Vec<LineMatch>,
}

impl FileMatches {
    pub fn match_count(&self) -> usize {
        self.lines.iter().map(|line| line.count).sum()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SearchError {
    Empty,
    InvalidRegex(String),
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SearchError::Empty => write!(f, "search text is empty"),
            SearchError::InvalidRegex(message) => {
                write!(f, "invalid regular expression: {message}")
            }
        }
    }
}

pub struct Matcher(RegexMatcher);

/// Returns `Empty` when `query.text` is empty, and `InvalidRegex` when `query.regex` is set and the
/// text is not a valid regular expression.
pub fn compile(query: &SearchQuery) -> Result<Matcher, SearchError> {
    if query.text.is_empty() {
        return Err(SearchError::Empty);
    }
    let pattern = if query.regex {
        Cow::Borrowed(query.text.as_str())
    } else {
        Cow::Owned(regex::escape(&query.text))
    };
    RegexMatcherBuilder::new()
        .case_insensitive(!query.case_sensitive)
        .word(query.whole_word)
        .line_terminator(Some(b'\n'))
        .build(&pattern)
        .map(Matcher)
        .map_err(|error| SearchError::InvalidRegex(error.to_string()))
}

/// Returns the matches in `text` as byte ranges in ascending order. It searches line by line, so it
/// never returns a range that spans lines. When there are more matches than `limit`, it stops at
/// `limit` matches and returns true. When `cancel` is set, it returns the matches found up to that
/// point, and the truncation flag is false.
pub fn find_all(
    text: &str,
    matcher: &Matcher,
    limit: usize,
    cancel: &AtomicBool,
) -> (Vec<Range<usize>>, bool) {
    let mut found = Vec::new();
    let mut line_start = 0;
    for line in text.split('\n') {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let content = line.strip_suffix('\r').unwrap_or(line);
        let mut truncated = false;
        matcher
            .0
            .find_iter(content.as_bytes(), |range| {
                if range.start() == range.end() {
                    return true;
                }
                if found.len() == limit {
                    truncated = true;
                    return false;
                }
                found.push(line_start + range.start()..line_start + range.end());
                true
            })
            // `find_iter` of `RegexMatcher` has the error type `NoError`, so discarding it with
            // `ok` loses no error.
            .ok();
        if truncated {
            return (found, true);
        }
        line_start += line.len() + 1;
    }
    (found, false)
}

/// Searches the files under `root` and passes each file that has a matching line to `on_file`
/// (called in parallel, so the order is not fixed). Stops and returns true when the number of
/// matches (the count of `ranges`) exceeds `limit`. Stops midway and returns false when `cancel` is
/// set. Files excluded by `.gitignore`, `.git`, and `.DS_Store` are not searched, but files
/// starting with a dot are. Files larger than `MAX_FILE_BYTES` and files containing NUL are not
/// searched either.
pub fn search(
    root: &Path,
    matcher: &Matcher,
    limit: usize,
    cancel: &AtomicBool,
    on_file: impl Fn(FileMatches) + Sync,
) -> bool {
    let found = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .filter_entry(|entry| {
            !HIDDEN_NAMES
                .iter()
                .any(|hidden| entry.file_name() == *hidden)
        })
        .build_parallel()
        .run(|| {
            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(NUL))
                .bom_sniffing(false)
                .line_number(true)
                .build();
            let (found, truncated, on_file) = (&found, &truncated, &on_file);
            Box::new(move |entry| {
                if cancel.load(Ordering::Relaxed) || truncated.load(Ordering::Relaxed) {
                    return ignore::WalkState::Quit;
                }
                let Ok(entry) = entry else {
                    return ignore::WalkState::Continue;
                };
                if entry.depth() == 0 || !is_file_like(&entry) {
                    return ignore::WalkState::Continue;
                }
                let Ok(relative) = entry.path().strip_prefix(root) else {
                    return ignore::WalkState::Continue;
                };
                if !std::fs::metadata(entry.path()).is_ok_and(|meta| meta.len() <= MAX_FILE_BYTES) {
                    return ignore::WalkState::Continue;
                }
                let allowed = limit.saturating_sub(found.load(Ordering::Relaxed));
                let Some(mut lines) =
                    search_file(&mut searcher, matcher, entry.path(), allowed, cancel)
                else {
                    return ignore::WalkState::Continue;
                };
                let count: usize = lines.iter().map(|line| line.count).sum();
                let before = found.fetch_add(count, Ordering::Relaxed);
                if before + count > limit {
                    truncated.store(true, Ordering::Relaxed);
                    trim_to(&mut lines, limit.saturating_sub(before));
                }
                if !lines.is_empty() && !cancel.load(Ordering::Relaxed) {
                    on_file(FileMatches {
                        path: relative.to_path_buf(),
                        lines,
                    });
                }
                ignore::WalkState::Continue
            })
        });
    truncated.load(Ordering::Relaxed)
}

fn trim_to(lines: &mut Vec<LineMatch>, mut keep: usize) {
    let mut kept = 0;
    for line in lines.iter_mut() {
        if keep == 0 {
            break;
        }
        line.count = line.count.min(keep);
        line.ranges.truncate(line.count);
        keep -= line.count;
        kept += 1;
    }
    lines.truncate(kept);
}

fn search_file(
    searcher: &mut Searcher,
    matcher: &Matcher,
    path: &Path,
    allowed: usize,
    cancel: &AtomicBool,
) -> Option<Vec<LineMatch>> {
    let mut collector = Collector {
        matcher: &matcher.0,
        allowed,
        count: 0,
        lines: Vec::new(),
        binary: false,
        cancel,
    };
    searcher
        .search_path(&matcher.0, path, &mut collector)
        .ok()?;
    (!collector.binary).then_some(collector.lines)
}

struct Collector<'a> {
    matcher: &'a RegexMatcher,
    allowed: usize,
    count: usize,
    lines: Vec<LineMatch>,
    binary: bool,
    cancel: &'a AtomicBool,
}

impl Sink for Collector<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let bytes = mat.bytes();
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        let line = String::from_utf8_lossy(bytes);
        let mut ranges = Vec::new();
        self.matcher
            .find_iter(line.as_bytes(), |found| {
                if found.start() < found.end() {
                    ranges.push(found.start()..found.end());
                }
                true
            })
            .ok();
        let Some(first) = ranges.first() else {
            return Ok(true);
        };
        let column = line[..first.start].chars().count() as u32 + 1;
        let count = ranges.len();
        let (text, ranges) = clip_line(&line, &ranges);
        self.count += count;
        self.lines.push(LineMatch {
            line: mat.line_number().unwrap_or(0) as u32,
            column,
            text,
            ranges,
            count,
        });
        Ok(self.count <= self.allowed)
    }

    fn binary_data(&mut self, _: &Searcher, _: u64) -> Result<bool, Self::Error> {
        self.binary = true;
        Ok(false)
    }
}

/// Clips from `CLIP_BEFORE_CHARS` characters before the first match (leading whitespace of the line
/// excluded) up to `CLIP_MAX_CHARS` characters. Adds `…` when the front was cut. Ranges that do not
/// fit are not returned, and ranges that overflow are cut at the edge.
pub fn clip_line(line: &str, ranges: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let first = ranges.first().map_or(0, |range| range.start);
    let first_char = line[..first].chars().count();
    let cut = line
        .char_indices()
        .nth(first_char.saturating_sub(CLIP_BEFORE_CHARS))
        .map_or(0, |(index, _)| index);
    let start = cut
        + line[cut..first]
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map_or(first - cut, |(index, _)| index);
    let end = line[start..]
        .char_indices()
        .nth(CLIP_MAX_CHARS)
        .map_or(line.len(), |(index, _)| start + index);
    let prefix = if cut > 0 { ELLIPSIS } else { "" };
    let text = format!("{prefix}{}", &line[start..end]);
    let clipped = ranges
        .iter()
        .filter(|range| range.start < end)
        .map(|range| {
            let from = range.start - start + prefix.len();
            from..range.end.min(end) - start + prefix.len()
        })
        .collect();
    (text, clipped)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;

    fn query(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.to_owned(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
        }
    }

    fn run(root: &Path, query: &SearchQuery, limit: usize) -> (Vec<FileMatches>, bool) {
        let matcher = compile(query).unwrap();
        let results = Mutex::new(Vec::new());
        let truncated = search(root, &matcher, limit, &AtomicBool::new(false), |file| {
            results.lock().unwrap().push(file)
        });
        let mut results = results.into_inner().unwrap();
        results.sort_by(|a, b| a.path.cmp(&b.path));
        (results, truncated)
    }

    fn find(text: &str, query: &SearchQuery, limit: usize) -> (Vec<Range<usize>>, bool) {
        find_all(
            text,
            &compile(query).unwrap(),
            limit,
            &AtomicBool::new(false),
        )
    }

    // Summary: Matches in a string are returned as byte ranges over the whole document, in
    // ascending order.
    #[test]
    fn find_all_returns_document_byte_ranges_in_order() {
        // Arrange: A string of three lines containing Japanese text, CRLF, and an empty line.
        let text = "あfoo foo\r\n\nxFoo\n";

        // Act & Assert: Case-insensitively, three ranges are returned as byte offsets.
        assert_eq!(
            find(text, &query("foo"), 10),
            (vec![3..6, 7..10, 14..17], false)
        );

        // Assert: Case-sensitively, only the two lowercase matches are returned.
        let sensitive = SearchQuery {
            case_sensitive: true,
            ..query("foo")
        };
        assert_eq!(find(text, &sensitive, 10), (vec![3..6, 7..10], false));
    }

    // Summary: Whole-word and regular-expression modes change what matches.
    #[test]
    fn find_all_honors_whole_word_and_regex() {
        // Act & Assert: Whole-word mode excludes a match that is part of a word, and
        // regular-expression mode matches `o+` as a run.
        let text = "foo foobar\nfoo";
        let word = SearchQuery {
            whole_word: true,
            ..query("foo")
        };
        assert_eq!(find(text, &word, 10), (vec![0..3, 11..14], false));
        let regex = SearchQuery {
            regex: true,
            ..query("o+")
        };
        assert_eq!(find(text, &regex, 10), (vec![1..3, 5..7, 12..14], false));
    }

    // Summary: Searching stops at the limit, and reports truncation when there are more matches
    // than the limit.
    #[test]
    fn find_all_stops_at_the_limit() {
        // Arrange: A string with five matches.
        let text = "a a a\na a\n";

        // Act & Assert: With a limit of 5 it returns all without truncation, and with 4 it returns
        // 4 with truncation.
        assert!(!find(text, &query("a"), 5).1);
        assert_eq!(find(text, &query("a"), 5).0.len(), 5);
        assert_eq!(
            find(text, &query("a"), 4),
            (vec![0..1, 2..3, 4..5, 6..7], true)
        );
    }

    // Summary: Empty matches are not counted, and searching stops when the cancel flag is set.
    #[test]
    fn find_all_skips_empty_matches_and_obeys_cancel() {
        // Act & Assert: `x*` does not count a line that matches only as empty.
        let regex = SearchQuery {
            regex: true,
            ..query("x*")
        };
        let (found, truncated) = find("ab\nxx\n", &regex, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], 3..5);
        assert!(!truncated);

        // Assert: When the cancel flag is set, nothing is returned.
        let cancel = AtomicBool::new(true);
        let matcher = compile(&query("a")).unwrap();
        assert_eq!(find_all("a\na\n", &matcher, 10, &cancel), (vec![], false));
    }

    fn project(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        for (name, content) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        dir
    }

    fn hits(results: &[FileMatches]) -> Vec<(String, u32, String)> {
        results
            .iter()
            .flat_map(|file| {
                file.lines.iter().map(|line| {
                    (
                        file.path.to_string_lossy().into_owned(),
                        line.line,
                        line.text.clone(),
                    )
                })
            })
            .collect()
    }

    // Summary: A matching line returns a 1-based line number and byte ranges within the line.
    #[test]
    fn matches_carry_one_based_line_and_byte_ranges() {
        // Arrange: A file with the Japanese word for "design" on line 2 (1-based) and
        // line 4 (1-based), twice on the former.
        let dir = project(&[("a.txt", "x\n設計と設計\ny\r\nzz 設計\n".as_bytes())]);

        // Act: Search for that word.
        let (results, truncated) = run(dir.path(), &query("設計"), 100);

        // Assert: `column` is 1 and 4 (1-based). The byte ranges are 0..6 and 9..15 on
        // line 2 (1-based), and 3..9 on line 4 (1-based). The trailing newline is not included.
        assert!(!truncated);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, PathBuf::from("a.txt"));
        let lines: Vec<_> = results[0]
            .lines
            .iter()
            .map(|l| (l.line, l.column, l.text.as_str(), l.ranges.clone()))
            .collect();
        assert_eq!(
            lines,
            [
                (2, 1, "設計と設計", vec![0..6, 9..15]),
                (4, 4, "zz 設計", std::iter::once(3..9).collect::<Vec<_>>()),
            ]
        );
    }

    // Summary: Toggling case sensitivity, whole word, and regular expression changes which lines
    // match.
    #[test]
    fn options_change_which_lines_match() {
        // Arrange: A file of four lines containing case differences, word boundaries, and
        // regular-expression symbols.
        let dir = project(&[("a.txt", b"Foo\nfoobar\nfoo.bar\nfoo bar\n")]);
        let cases: [(&str, bool, bool, bool, &[u32]); 7] = [
            ("foo", false, false, false, &[1, 2, 3, 4]),
            ("foo", true, false, false, &[2, 3, 4]),
            ("foo", false, true, false, &[1, 3, 4]),
            ("foo.bar", false, false, false, &[3]),
            ("foo.bar", false, false, true, &[3, 4]),
            ("^foo", true, false, true, &[2, 3, 4]),
            ("o+b", false, false, true, &[2]),
        ];

        for (text, case_sensitive, whole_word, regex, expected) in cases {
            // Act: Search with combinations of the toggles.
            let query = SearchQuery {
                text: text.to_owned(),
                case_sensitive,
                whole_word,
                regex,
            };
            let (results, _) = run(dir.path(), &query, 100);

            // Assert: Only the expected line numbers match.
            let found: Vec<u32> = results
                .iter()
                .flat_map(|file| file.lines.iter().map(|line| line.line))
                .collect();
            assert_eq!(
                found, expected,
                "{text} {case_sensitive} {whole_word} {regex}"
            );
        }
    }

    // Summary: A non-regex search looks for symbols as literal characters.
    #[test]
    fn plain_text_is_not_treated_as_regex() {
        // Arrange: A line with a parenthesis and a line without.
        let dir = project(&[("a.txt", b"f(x)\nfx\n")]);

        // Act: Search for `(x` as a string.
        let (results, _) = run(dir.path(), &query("(x"), 100);

        // Assert: Only line 1 (1-based), which contains the parenthesis, matches.
        assert_eq!(hits(&results), [("a.txt".to_owned(), 1, "f(x)".to_owned())]);
    }

    // Summary: An empty input and an invalid regular expression become `Err` before searching.
    #[test]
    fn empty_and_invalid_regex_are_rejected() {
        // Act: Build an empty string, a regular expression with an unclosed parenthesis, and a
        // regular expression containing a newline.
        let empty = compile(&query(""));
        let unclosed = compile(&SearchQuery {
            regex: true,
            ..query("(a")
        });
        let newline = compile(&SearchQuery {
            regex: true,
            ..query("a\\nb")
        });

        // Assert: The empty one is Empty, and the other two are InvalidRegex.
        assert_eq!(empty.err(), Some(SearchError::Empty));
        assert!(matches!(unclosed, Err(SearchError::InvalidRegex(_))));
        assert!(matches!(newline, Err(SearchError::InvalidRegex(_))));
    }

    // Summary: Excluded files and the inside of `.git` are not searched, while files starting with
    // a dot are.
    #[test]
    fn ignored_files_and_git_directory_are_skipped() {
        // Arrange: Place `out/` excluded by `.gitignore`, a file inside `.git`, and `.env`.
        let dir = project(&[
            (".gitignore", b"out/\n*.log\n"),
            ("src/a.txt", b"needle\n"),
            ("out/b.txt", b"needle\n"),
            ("c.log", b"needle\n"),
            (".git/config", b"needle\n"),
            (".env", b"needle\n"),
        ]);

        // Act: Search.
        let (results, _) = run(dir.path(), &query("needle"), 100);

        // Assert: Only `.env` and `src/a.txt` match.
        let paths: Vec<_> = results.iter().map(|f| f.path.clone()).collect();
        assert_eq!(paths, [PathBuf::from(".env"), PathBuf::from("src/a.txt")]);
    }

    // Summary: A file containing NUL is not searched even when a line before the NUL matches.
    #[test]
    fn files_containing_nul_are_skipped() {
        // Arrange: A file with a matching line at the start and NUL after it, and a file with NUL
        // after a large preamble.
        let mut late = "needle\n".repeat(50_000).into_bytes();
        late.push(NUL);
        let dir = project(&[
            ("early.bin", b"needle\n\0tail\n"),
            ("late.bin", &late),
            ("ok.txt", b"needle\n"),
        ]);

        // Act: Search.
        let (results, _) = run(dir.path(), &query("needle"), 1_000_000);

        // Assert: Only the file without NUL matches.
        let paths: Vec<_> = results.iter().map(|f| f.path.clone()).collect();
        assert_eq!(paths, [PathBuf::from("ok.txt")]);
    }

    // Summary: A file larger than MAX_FILE_BYTES is not searched, and a file of exactly that size
    // is.
    #[test]
    fn files_over_the_size_limit_are_skipped() {
        // Arrange: Make files with a matching line at the start, of exactly MAX_FILE_BYTES and one
        // byte larger.
        let dir = project(&[]);
        for (name, len) in [
            ("small.txt", MAX_FILE_BYTES),
            ("big.txt", MAX_FILE_BYTES + 1),
        ] {
            let mut content = b"needle\n".to_vec();
            content.resize(len as usize, b'x');
            fs::write(dir.path().join(name), content).unwrap();
        }

        // Act: Search.
        let (results, _) = run(dir.path(), &query("needle"), 100);

        // Assert: Only the file of exactly that size matches.
        let paths: Vec<_> = results.iter().map(|f| f.path.clone()).collect();
        assert_eq!(paths, [PathBuf::from("small.txt")]);
    }

    // Summary: When the matches exceed the limit, only the limit's worth is returned and truncation
    // is reported.
    #[test]
    fn search_stops_at_the_limit_and_reports_truncation() {
        // Arrange: Three files of ten lines each, with two matches per line.
        let content = "ab ab\n".repeat(10);
        let dir = project(&[
            ("a.txt", content.as_bytes()),
            ("b.txt", content.as_bytes()),
            ("c.txt", content.as_bytes()),
        ]);

        // Act: Search with a limit of 25, with exactly 60 (all of them), and with a limit above the
        // total.
        let (limited, truncated) = run(dir.path(), &query("ab"), 25);
        let (exact, exact_truncated) = run(dir.path(), &query("ab"), 60);
        let (roomy, roomy_truncated) = run(dir.path(), &query("ab"), 61);

        // Assert: With 25 it returns only 25 matches and truncates; when the limit suffices it
        // returns all and does not truncate.
        let count = |results: &[FileMatches]| -> usize {
            results.iter().flat_map(|f| &f.lines).map(|l| l.count).sum()
        };
        assert_eq!((count(&limited), truncated), (25, true));
        assert_eq!((count(&exact), exact_truncated), (60, false));
        assert_eq!((count(&roomy), roomy_truncated), (60, false));
    }

    // Summary: Nothing is searched when cancel is set, and the search stops even when it is set
    // midway.
    #[test]
    fn cancel_stops_the_search() {
        // Arrange: Place 200 matching files.
        let files: Vec<(String, &[u8])> = (0..200)
            .map(|index| (format!("d/{index}.txt"), b"needle\n" as &[u8]))
            .collect();
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, c)| (n.as_str(), *c)).collect();
        let dir = project(&refs);
        let matcher = compile(&query("needle")).unwrap();

        // Act: Search with it left set. Then search setting it when the first file is received.
        let before = AtomicBool::new(true);
        let seen_before = AtomicUsize::new(0);
        search(dir.path(), &matcher, 1000, &before, |_| {
            seen_before.fetch_add(1, Ordering::Relaxed);
        });
        let during = AtomicBool::new(false);
        let seen_during = AtomicUsize::new(0);
        search(dir.path(), &matcher, 1000, &during, |_| {
            seen_during.fetch_add(1, Ordering::Relaxed);
            during.store(true, Ordering::Relaxed);
        });

        // Assert: When left set, there are 0 results; when set midway, the search stops with fewer
        // than 200.
        assert_eq!(seen_before.load(Ordering::Relaxed), 0);
        assert!(seen_during.load(Ordering::Relaxed) < 200);
    }

    // Summary: A long line is clipped starting 40 characters before the match, and an ellipsis is
    // added when the front was cut.
    #[test]
    fn clip_line_keeps_context_before_the_match() {
        // Arrange: A line with 100 hiragana characters followed by the Japanese word for "design".
        let line = format!("{}設計です", "あ".repeat(100));
        let start = "あ".len() * 100;

        // Act: Clip it.
        let found = start..start + "設計".len();
        let (text, ranges) = clip_line(&line, std::slice::from_ref(&found));

        // Assert: The clip starts 40 characters before, has the ellipsis "…" at its start, and the
        // range points to that word.
        assert_eq!(text, format!("…{}設計です", "あ".repeat(40)));
        assert_eq!(&text[ranges[0].clone()], "設計");
    }

    // Summary: A short line is not cut, and only its leading whitespace is removed.
    #[test]
    fn clip_line_trims_indent_of_short_lines() {
        // Act: Clip a short line with indentation.
        let found = 8..14;
        let (text, ranges) = clip_line("    let needle = 1;", std::slice::from_ref(&found));

        // Assert: The line has the whitespace removed, and the ranges move accordingly.
        assert_eq!(text, "let needle = 1;");
        assert_eq!(&text[ranges[0].clone()], "needle");
    }

    // Summary: The part beyond the clip length limit is dropped, and ranges that overflow are cut
    // at the edge.
    #[test]
    fn clip_line_caps_the_length() {
        // Arrange: A 400-character line, and the byte ranges 10..310 (a 300-character match) and
        // 390..395.
        let line = "x".repeat(400);

        // Act: Clip it.
        let (text, ranges) = clip_line(&line, &[10..310, 390..395]);

        // Assert: The clip is CLIP_MAX_CHARS characters, 10..310 is cut to 10..CLIP_MAX_CHARS, and
        // 390..395 does not remain.
        assert_eq!(text.chars().count(), CLIP_MAX_CHARS);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 10..CLIP_MAX_CHARS);
    }

    // Summary: `search` returns the result of clipping a long line, and keeps the character
    // position in the original line in `column`.
    #[test]
    fn search_returns_clipped_lines_with_original_column() {
        // Arrange: A one-line file with 200 "x" characters followed by the Japanese word for
        // "design".
        let content = format!("{}設計\n", "x".repeat(200));
        let dir = project(&[("a.txt", content.as_bytes())]);

        // Act: Search for that word.
        let (results, _) = run(dir.path(), &query("設計"), 100);

        // Assert: The line is clipped, `column` is 201 (1-based), and the range points to that
        // word.
        let line = &results[0].lines[0];
        assert_eq!(line.column, 201);
        assert_eq!(line.text, format!("…{}設計", "x".repeat(40)));
        assert_eq!(&line.text[line.ranges[0].clone()], "設計");
    }

    // Summary: A line that is not UTF-8 is returned with the replacement character (U+FFFD), and
    // the range points to "needle" in the line after replacement.
    #[test]
    fn invalid_utf8_is_replaced_before_ranges_are_taken() {
        // Arrange: A line with a matching word after invalid bytes.
        let dir = project(&[("a.txt", b"\xff\xfe needle\n")]);

        // Act: Search.
        let (results, _) = run(dir.path(), &query("needle"), 100);

        // Assert: The two invalid bytes become the replacement character, and the range points to
        // "needle".
        let line = &results[0].lines[0];
        assert_eq!(line.text, "\u{fffd}\u{fffd} needle");
        assert_eq!(&line.text[line.ranges[0].clone()], "needle");
    }

    // Summary: Matches that do not fit in the clip still count toward the line's `count` and the
    // limit, while `ranges` holds only those that fit.
    #[test]
    fn matches_beyond_the_clip_still_count_toward_the_line_and_the_limit() {
        // Arrange: A one-line file of "ab " repeated 200 times (200 matches, of which 80 fit in a
        // clip of CLIP_MAX_CHARS characters).
        let line = "ab ".repeat(200);
        let dir = project(&[("a.txt", format!("{line}\n").as_bytes())]);

        // Act: Search with limits of 200 and 199.
        let (exact, exact_truncated) = run(dir.path(), &query("ab"), 200);
        let (short, short_truncated) = run(dir.path(), &query("ab"), 199);

        // Assert: With a limit of 200, `count` is 200 without truncation, and `ranges` has 80
        // matches.
        let found = &exact[0].lines[0];
        assert_eq!((found.count, exact_truncated), (200, false));
        assert_eq!(found.ranges.len(), 80);
        assert_eq!(exact[0].match_count(), 200);

        // Assert: With a limit of 199, it truncates and `count` is 199.
        assert_eq!((short[0].lines[0].count, short_truncated), (199, true));
    }
}
