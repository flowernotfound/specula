//! What is read from Go files and `go.mod` files without parsing them.

/// Build tags without which a file is not part of the programs.
const LEFT_OUT_TAGS: [&str; 4] = ["ignore", "tools", "integration", "e2e"];

/// The package name of a Go file, unless its build constraint needs one of `LEFT_OUT_TAGS`.
pub(super) fn package_name(text: &str) -> Option<&str> {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    loop {
        rest = rest.trim_start();
        if let Some(comment) = rest.strip_prefix("//") {
            let (line, after) = comment.split_once('\n').unwrap_or((comment, ""));
            let constraint = line.strip_prefix("go:build ");
            if constraint.is_some_and(|expression| !holds_without_left_out_tags(expression)) {
                return None;
            }
            rest = after;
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
    (end > 0).then(|| &name[..end])
}

/// Whether some choice of the other tags satisfies the expression. An expression that cannot be
/// read is taken as satisfied.
fn holds_without_left_out_tags(expression: &str) -> bool {
    let expression = expression.split("//").next().unwrap_or_default();
    let spaced = ["(", ")", "!", "&&", "||"]
        .iter()
        .fold(expression.to_string(), |text, token| {
            text.replace(token, &format!(" {token} "))
        });
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut position = 0;
    any_of(&tokens, &mut position, 0).is_none_or(|value| value.can_be_true)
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
            *position += 1;
            Some(value)
        }
        tag => Some(Value {
            can_be_true: !LEFT_OUT_TAGS.contains(&tag),
            can_be_false: true,
        }),
    }
}

/// The module path that a `go.mod` file declares.
pub(super) fn module_path(text: &str) -> Option<&str> {
    text.lines().find_map(|line| {
        let line = line.split("//").next()?.trim();
        let path = line.strip_prefix("module")?;
        if !path.starts_with(char::is_whitespace) {
            return None;
        }
        let path = path.trim().trim_matches(['"', '`']);
        (!path.is_empty()).then_some(path)
    })
}
