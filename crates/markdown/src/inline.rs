use std::ops::Range;

use linkify::{LinkFinder, LinkKind};
use pulldown_cmark::{Event, Tag, TagEnd};

use crate::footnote::{self, Footnotes};
use crate::html::parse_tag;
use crate::{Inlines, Run, Style};

#[derive(Default)]
pub(crate) struct InlineBuilder {
    text: String,
    runs: Vec<Run>,
    strong: u32,
    emphasis: u32,
    strike: u32,
    links: Vec<String>,
    image_alt: Option<String>,
    /// The word that stands for an image in the text, supplied by the caller.
    image_label: &'static str,
}

impl InlineBuilder {
    pub(crate) fn new(image_label: &'static str) -> InlineBuilder {
        InlineBuilder {
            image_label,
            ..InlineBuilder::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Takes in an inline event and returns true; otherwise does nothing and returns false.
    pub(crate) fn feed(&mut self, event: &Event, footnotes: &Footnotes) -> bool {
        match event {
            Event::Text(text) => self.text(text, false),
            Event::Code(code) => self.text(code, true),
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.text("\n", false),
            Event::InlineHtml(html) => self.html(html),
            Event::FootnoteReference(label) => self.footnote_reference(label, footnotes),
            Event::Start(Tag::Emphasis) => self.emphasis += 1,
            Event::Start(Tag::Strong) => self.strong += 1,
            Event::Start(Tag::Strikethrough) => self.strike += 1,
            Event::Start(Tag::Link { dest_url, .. }) => self.links.push(dest_url.to_string()),
            Event::Start(Tag::Image { .. }) => self.image_alt = Some(String::new()),
            Event::End(TagEnd::Emphasis) => self.emphasis = self.emphasis.saturating_sub(1),
            Event::End(TagEnd::Strong) => self.strong = self.strong.saturating_sub(1),
            Event::End(TagEnd::Strikethrough) => self.strike = self.strike.saturating_sub(1),
            Event::End(TagEnd::Link) => {
                self.links.pop();
            }
            Event::End(TagEnd::Image) => self.finish_image(),
            _ => return false,
        }
        true
    }

    fn style(&self, code: bool, html: bool) -> Style {
        Style {
            strong: self.strong > 0,
            emphasis: self.emphasis > 0,
            strike: self.strike > 0,
            code,
            html,
            link: self.links.last().cloned(),
        }
    }

    fn text(&mut self, text: &str, code: bool) {
        match &mut self.image_alt {
            Some(alt) => alt.push_str(text),
            None => {
                let style = self.style(code, false);
                self.push(text, style);
            }
        }
    }

    fn html(&mut self, html: &str) {
        if let Some(alt) = &mut self.image_alt {
            alt.push_str(html);
            return;
        }
        if parse_tag(html).is_some_and(|(tag, len)| tag.is_br() && len == html.len()) {
            self.text("\n", false);
            return;
        }
        let style = self.style(false, true);
        self.push(html, style);
    }

    fn footnote_reference(&mut self, label: &str, footnotes: &Footnotes) {
        let Some(number) = footnotes.number(label) else {
            self.text(&format!("[^{label}]"), false);
            return;
        };
        let style = Style {
            link: Some(format!("#{}", footnote::anchor(label))),
            ..self.style(false, false)
        };
        self.push(&format!("[{number}]"), style);
    }

    fn finish_image(&mut self) {
        let Some(alt) = self.image_alt.take() else {
            return;
        };
        let word = self.image_label;
        let label = if alt.is_empty() {
            format!("[{word}]")
        } else {
            format!("[{word}: {alt}]")
        };
        let style = self.style(false, false);
        self.push(&label, style);
    }

    fn push(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        push_run(&mut self.runs, start..self.text.len(), style);
    }

    pub(crate) fn finish(self) -> Inlines {
        let runs = link_bare_urls(&self.text, self.runs);
        Inlines {
            text: self.text,
            runs,
        }
    }
}

fn push_run(runs: &mut Vec<Run>, range: Range<usize>, style: Style) {
    match runs.last_mut() {
        Some(last) if last.style == style && last.range.end == range.start => {
            last.range.end = range.end;
        }
        _ => runs.push(Run { range, style }),
    }
}

fn link_bare_urls(text: &str, runs: Vec<Run>) -> Vec<Run> {
    let mut finder = LinkFinder::new();
    finder
        .kinds(&[LinkKind::Url])
        .url_must_have_scheme(true)
        .url_can_be_iri(false);
    let links: Vec<(Range<usize>, &str)> = finder
        .links(text)
        .map(|link| (link.start()..link.end(), link.as_str()))
        .collect();
    if links.is_empty() {
        return runs;
    }
    let mut linked = Vec::new();
    for run in runs {
        if run.style.code || run.style.link.is_some() {
            push_run(&mut linked, run.range, run.style);
            continue;
        }
        let mut at = run.range.start;
        for (range, url) in &links {
            let start = range.start.max(at);
            let end = range.end.min(run.range.end);
            if start >= end {
                continue;
            }
            if at < start {
                push_run(&mut linked, at..start, run.style.clone());
            }
            let style = Style {
                link: Some((*url).to_owned()),
                ..run.style.clone()
            };
            push_run(&mut linked, start..end, style);
            at = end;
        }
        if at < run.range.end {
            push_run(&mut linked, at..run.range.end, run.style);
        }
    }
    linked
}
