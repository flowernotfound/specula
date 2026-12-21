use pulldown_cmark::{Event, Tag, TagEnd};

use crate::Image;
use crate::html::{HtmlTag, parse_tag, pixels};

#[derive(Default)]
struct Collector {
    images: Vec<Image>,
    current_link: Option<OpenLink>,
    centered: bool,
}

struct OpenLink {
    url: String,
    images_before: usize,
}

impl Collector {
    fn push(&mut self, image: Image) {
        self.images.push(image);
    }

    /// Returns `false` because a nested link cannot be read as a run of images only.
    fn open_link(&mut self, url: String) -> bool {
        if self.current_link.is_some() {
            return false;
        }
        self.current_link = Some(OpenLink {
            url,
            images_before: self.images.len(),
        });
        true
    }

    fn attach_link_to_sole_image(&mut self) -> bool {
        let Some(link) = self.current_link.take() else {
            return false;
        };
        if let [image] = &mut self.images[link.images_before..] {
            image.link = Some(link.url);
        }
        true
    }

    fn finish(self) -> Option<(Vec<Image>, bool)> {
        let complete = self.current_link.is_none() && !self.images.is_empty();
        complete.then_some((self.images, self.centered))
    }

    fn tag(&mut self, tag: HtmlTag) -> bool {
        if tag.is_opening("img") {
            let Some(src) = tag.attribute("src") else {
                return false;
            };
            self.push(Image {
                src: src.to_owned(),
                alt: tag.attribute("alt").unwrap_or_default().to_owned(),
                width: tag.attribute("width").and_then(pixels),
                height: tag.attribute("height").and_then(pixels),
                link: None,
            });
            true
        } else if tag.is_opening("a") {
            match tag.attribute("href") {
                Some(href) => self.open_link(href.to_owned()),
                None => false,
            }
        } else if tag.is_closing("a") {
            self.attach_link_to_sole_image()
        } else {
            false
        }
    }
}

/// `None` when the paragraph cannot be read as a run of images.
pub(crate) fn from_paragraph(events: &[Event]) -> Option<Vec<Image>> {
    let mut collector = Collector::default();
    let mut index = 0;
    while let Some(event) = events.get(index) {
        index += 1;
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                let mut alt = String::new();
                loop {
                    match events.get(index)? {
                        Event::End(TagEnd::Image) => break,
                        Event::Text(text) | Event::Code(text) | Event::InlineHtml(text) => {
                            alt.push_str(text);
                        }
                        Event::SoftBreak => alt.push(' '),
                        Event::HardBreak => alt.push('\n'),
                        _ => {}
                    }
                    index += 1;
                }
                index += 1;
                collector.push(Image {
                    src: dest_url.to_string(),
                    alt,
                    width: None,
                    height: None,
                    link: None,
                });
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                if !collector.open_link(dest_url.to_string()) {
                    return None;
                }
            }
            Event::End(TagEnd::Link) => {
                collector.attach_link_to_sole_image();
            }
            Event::Text(text) if text.trim().is_empty() => {}
            Event::SoftBreak | Event::HardBreak => {}
            Event::InlineHtml(html) => {
                let (tag, len) = parse_tag(html)?;
                if len != html.len() || !(tag.is_br() || collector.tag(tag)) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    collector.finish().map(|(images, _)| images)
}

/// `None` when the HTML block cannot be read as a run of images.
pub(crate) fn from_html_block(html: &str) -> Option<(Vec<Image>, bool)> {
    let mut collector = Collector::default();
    let mut rest = html.trim_start();
    while !rest.is_empty() {
        let (tag, len) = parse_tag(rest)?;
        rest = rest[len..].trim_start();
        let wrapper = ["p", "div", "center"]
            .iter()
            .any(|name| tag.is_opening(name) || tag.is_closing(name));
        if wrapper {
            let aligned = tag
                .attribute("align")
                .is_some_and(|align| align.eq_ignore_ascii_case("center"));
            collector.centered |= tag.is_opening("center") || aligned;
        } else if !collector.tag(tag) {
            return None;
        }
    }
    collector.finish()
}
