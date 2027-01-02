//! What is read from Go files and `go.mod` files without parsing them.

const LEFT_OUT_TAGS: [&str; 4] = ["ignore", "tools", "integration", "e2e"];

pub(super) struct Header<'a> {
    pub(super) package_name: &'a str,
    pub(super) is_constrained: bool,
}

/// `None` for a file without a package name, or whose build constraint needs one of
/// `LEFT_OUT_TAGS`.
pub(super) fn header_unless_left_out(text: &str) -> Option<Header<'_>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let constraint = build_constraint(text);
    if constraint
        .as_ref()
        .is_some_and(|expression| !holds_without_left_out_tags(expression))
    {
        return None;
    }
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if let Some(comment) = rest.strip_prefix("//") {
            rest = comment.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/")?.1;
        } else {
            break;
        }
    }
    let name = rest.strip_prefix("package")?;
    if !name.starts_with(char::is_whitespace) {
        return None;
    }
    let name = name.trim_start();
    let end = name
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(name.len());
    (end > 0).then(|| Header {
        package_name: &name[..end],
        is_constrained: constraint.is_some(),
    })
}

/// The expression of the `//go:build` line above the package clause. In a file without one, it is
/// that of the `// +build` lines there that a blank line follows, as Go reads them.
fn build_constraint(text: &str) -> Option<String> {
    let mut old_lines = Vec::new();
    let mut old_lines_before_blank = 0;
    let mut is_in_block = false;
    let mut has_left_line_comments = false;
    'lines: for line in text.lines() {
        let mut line = line.trim();
        if line.is_empty() && !has_left_line_comments {
            old_lines_before_blank = old_lines.len();
            continue;
        }
        has_left_line_comments |= !line.starts_with("//");
        if !is_in_block {
            if let Some(expression) = line.strip_prefix("//go:build ") {
                return Some(expression.to_string());
            }
            old_lines.extend(old_build_line(line));
        }
        while !line.is_empty() {
            if is_in_block {
                let Some((_, after)) = line.split_once("*/") else {
                    continue 'lines;
                };
                is_in_block = false;
                line = after.trim_start();
            } else if line.starts_with("//") {
                continue 'lines;
            } else if let Some(after) = line.strip_prefix("/*") {
                is_in_block = true;
                line = after.trim_start();
            } else {
                break 'lines;
            }
        }
    }
    old_lines.truncate(old_lines_before_blank);
    (!old_lines.is_empty()).then(|| old_lines.join(" && "))
}

/// A `// +build` line as the expression of a `//go:build` line. Spaces are "or", commas are
/// "and", and a term whose tag is not valid has the tag `ignore` in its place.
fn old_build_line(line: &str) -> Option<String> {
    let terms = line
        .strip_prefix("//")?
        .trim_start()
        .strip_prefix("+build")?;
    if !terms.is_empty() && !terms.starts_with(char::is_whitespace) {
        return None;
    }
    let tag_or_ignore = |term: &str| {
        let (negation, tag) = match term.strip_prefix('!') {
            Some(tag) if !tag.is_empty() && !tag.starts_with('!') => ("!", tag),
            _ => ("", term),
        };
        let is_tag = tag
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
        let tag = if is_tag { tag } else { "ignore" };
        format!("{negation}{tag}")
    };
    let clauses: Vec<String> = terms
        .split_whitespace()
        .map(|clause| {
            let literals: Vec<String> = clause.split(',').map(tag_or_ignore).collect();
            format!("({})", literals.join(" && "))
        })
        .collect();
    Some(if clauses.is_empty() {
        "ignore".to_string()
    } else {
        format!("({})", clauses.join(" || "))
    })
}

fn holds_without_left_out_tags(expression: &str) -> bool {
    let expression = expression.split("//").next().unwrap_or_default();
    let spaced = ["(", ")", "!", "&&", "||"]
        .iter()
        .fold(expression.to_string(), |text, token| {
            text.replace(token, &format!(" {token} "))
        });
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut position = 0;
    match any_of(&tokens, &mut position, 0) {
        Some(value) if position == tokens.len() => value.can_be_true,
        _ => true,
    }
}

#[derive(Clone, Copy)]
struct Value {
    can_be_true: bool,
    can_be_false: bool,
}

const MAX_NESTING: usize = 64;

fn any_of(tokens: &[&str], position: &mut usize, depth: usize) -> Option<Value> {
    let mut value = all_of(tokens, position, depth)?;
    while tokens.get(*position) == Some(&"||") {
        *position += 1;
        let next = all_of(tokens, position, depth)?;
        value = Value {
            can_be_true: value.can_be_true || next.can_be_true,
            can_be_false: value.can_be_false && next.can_be_false,
        };
    }
    Some(value)
}

fn all_of(tokens: &[&str], position: &mut usize, depth: usize) -> Option<Value> {
    let mut value = term(tokens, position, depth)?;
    while tokens.get(*position) == Some(&"&&") {
        *position += 1;
        let next = term(tokens, position, depth)?;
        value = Value {
            can_be_true: value.can_be_true && next.can_be_true,
            can_be_false: value.can_be_false || next.can_be_false,
        };
    }
    Some(value)
}

fn term(tokens: &[&str], position: &mut usize, depth: usize) -> Option<Value> {
    let token = *tokens.get(*position)?;
    *position += 1;
    if depth > MAX_NESTING {
        return None;
    }
    match token {
        "!" => term(tokens, position, depth + 1).map(|value| Value {
            can_be_true: value.can_be_false,
            can_be_false: value.can_be_true,
        }),
        "(" => {
            let value = any_of(tokens, position, depth + 1)?;
            if tokens.get(*position) != Some(&")") {
                return None;
            }
            *position += 1;
            Some(value)
        }
        ")" | "&&" | "||" => None,
        tag => Some(Value {
            can_be_true: !LEFT_OUT_TAGS.contains(&tag),
            can_be_false: true,
        }),
    }
}

pub(super) fn module_path(text: &str) -> Option<&str> {
    let mut lines = text
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty());
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("module") else {
            continue;
        };
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '(') {
            continue;
        }
        let written = match rest.trim() {
            "(" => lines.next()?,
            written => written,
        };
        let path = written.trim_matches(['"', '`']);
        return (!path.is_empty()).then_some(path);
    }
    None
}
