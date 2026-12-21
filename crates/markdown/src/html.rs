#[derive(Debug, PartialEq)]
pub(crate) struct HtmlTag {
    /// The name, lowercased.
    pub name: String,
    pub closing: bool,
    /// The attribute name, lowercased; an attribute without a value has an empty string.
    pub attributes: Vec<(String, String)>,
}

impl HtmlTag {
    pub(crate) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn is_opening(&self, name: &str) -> bool {
        !self.closing && self.name == name
    }

    pub(crate) fn is_closing(&self, name: &str) -> bool {
        self.closing && self.name == name
    }

    pub(crate) fn is_br(&self) -> bool {
        self.is_opening("br")
    }
}

/// The leading tag of `src` and the number of bytes it occupies; `None` if it is not shaped like a
/// tag.
pub(crate) fn parse_tag(src: &str) -> Option<(HtmlTag, usize)> {
    let mut chars = Cursor { src, at: 0 };
    chars.expect('<')?;
    let closing = chars.eat('/');
    let name = chars.take_while(|c| c.is_ascii_alphanumeric());
    let delimited = chars
        .rest()
        .starts_with(|c: char| c.is_whitespace() || matches!(c, '>' | '/'));
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || !delimited {
        return None;
    }
    let mut tag = HtmlTag {
        name: name.to_ascii_lowercase(),
        closing,
        attributes: Vec::new(),
    };
    loop {
        chars.skip_whitespace();
        if chars.eat('>') {
            return Some((tag, chars.at));
        }
        if chars.rest().starts_with("/>") {
            chars.at += 2;
            return Some((tag, chars.at));
        }
        if closing {
            return None;
        }
        let key = chars.take_while(|c| !c.is_whitespace() && !matches!(c, '=' | '>' | '/' | '"'));
        if key.is_empty() {
            return None;
        }
        chars.skip_whitespace();
        let value = if chars.eat('=') {
            chars.skip_whitespace();
            chars.attribute_value()?
        } else {
            String::new()
        };
        tag.attributes.push((key.to_ascii_lowercase(), value));
    }
}

struct Cursor<'a> {
    src: &'a str,
    at: usize,
}

impl<'a> Cursor<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.at..]
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.rest().starts_with(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }

    fn expect(&mut self, c: char) -> Option<()> {
        self.eat(c).then_some(())
    }

    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let len = rest.find(|c| !accept(c)).unwrap_or(rest.len());
        self.at += len;
        &rest[..len]
    }

    fn skip_whitespace(&mut self) {
        self.take_while(char::is_whitespace);
    }

    fn attribute_value(&mut self) -> Option<String> {
        let quote = self.rest().chars().next()?;
        if matches!(quote, '"' | '\'') {
            self.at += 1;
            let value = self.take_while(|c| c != quote);
            self.expect(quote)?;
            return Some(decode_entities(value));
        }
        let value = self.take_while(|c| !c.is_whitespace() && c != '>');
        (!value.is_empty()).then(|| decode_entities(value))
    }
}

/// Decodes `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#39;`, and numeric `&#NN;` and `&#xNN;`; unknown
/// names are left as they are.
fn decode_entities(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let decoded = rest
            .find(';')
            .and_then(|end| Some((entity_char(&rest[1..end])?, end + 1)));
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity_char(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?).filter(|c| *c != '\0')
        }
    }
}

const MAX_PIXELS: f32 = 100_000.0;

/// The px value of `120` or `120px` (case-insensitive); `None` for other forms such as `%` and for
/// values above `MAX_PIXELS`.
pub(crate) fn pixels(value: &str) -> Option<f32> {
    let value = value.trim();
    let number = match value.len().checked_sub(2) {
        Some(split)
            if value.is_char_boundary(split) && value[split..].eq_ignore_ascii_case("px") =>
        {
            &value[..split]
        }
        _ => value,
    };
    if !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    number
        .parse()
        .ok()
        .filter(|px| *px > 0.0 && *px <= MAX_PIXELS)
}
