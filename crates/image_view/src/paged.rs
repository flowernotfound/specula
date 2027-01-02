//! The pages of a PDF laid out in one column, and the pixels drawn for them.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::{Bounds, Point, RenderImage, Size, Task, point, size};
use image::{Frame, ImageBuffer};

use crate::load::capped_pixel_size;

const PAGE_GAP_PT: f32 = 16.0;

/// Where each page is, in points from the top left of the whole column.
#[derive(PartialEq)]
pub(crate) struct PageLayout {
    pub(crate) pages: Vec<Bounds<f32>>,
    pub(crate) size: Size<f32>,
}

impl PageLayout {
    pub(crate) fn new(sizes: &[(f32, f32)]) -> Self {
        let widest = sizes.iter().map(|(width, _)| *width).fold(0.0, f32::max);
        let mut bottom = -PAGE_GAP_PT;
        let pages = sizes
            .iter()
            .map(|&(width, height)| {
                let top = bottom + PAGE_GAP_PT;
                bottom = top + height;
                Bounds::new(point((widest - width) / 2.0, top), size(width, height))
            })
            .collect();
        PageLayout {
            pages,
            size: size(widest, bottom),
        }
    }

    /// The page at height `y`, or the one above when `y` is in a gap.
    pub(crate) fn page_at(&self, y: f32) -> usize {
        self.pages
            .partition_point(|page| page.origin.y <= y)
            .saturating_sub(1)
    }

    /// The pages that have a part from `top` to `bottom`, or the page at `top` if none has.
    pub(crate) fn pages_between(&self, top: f32, bottom: f32) -> Range<usize> {
        let first = self
            .pages
            .partition_point(|page| page.origin.y + page.size.height <= top);
        let end = self.pages.partition_point(|page| page.origin.y < bottom);
        if first < end {
            first..end
        } else {
            let page = self.page_at(top);
            page..page + 1
        }
    }

    pub(crate) fn page_in_area(
        &self,
        index: usize,
        top_left: Point<f32>,
        zoom: f32,
    ) -> Bounds<f32> {
        let page = self.pages[index];
        Bounds::new(
            point(
                top_left.x + page.origin.x * zoom,
                top_left.y + page.origin.y * zoom,
            ),
            size(page.size.width * zoom, page.size.height * zoom),
        )
    }
}

pub(crate) struct Pages {
    pub(crate) document: Arc<pdf::Document>,
    pub(crate) layout: PageLayout,
    pub(crate) drawn: HashMap<usize, Arc<RenderImage>>,
    pub(crate) pages_in_area: Range<usize>,
    pub(crate) pages_with_pixels: Range<usize>,
    pub(crate) render_task: Option<Task<()>>,
}

impl Pages {
    pub(crate) fn new(document: pdf::Document) -> Self {
        let sizes: Vec<_> = (0..document.page_count())
            .map(|index| document.page_size(index))
            .collect();
        Pages {
            document: Arc::new(document),
            layout: PageLayout::new(&sizes),
            drawn: HashMap::new(),
            pages_in_area: 0..0,
            pages_with_pixels: 0..0,
            render_task: None,
        }
    }

    /// Returns the pixels that are no longer kept, which the caller has to release from the atlas.
    pub(crate) fn show(&mut self, pages_in_area: Range<usize>) -> Vec<Arc<RenderImage>> {
        let end = (pages_in_area.end + 1).min(self.layout.pages.len());
        self.pages_with_pixels = pages_in_area.start.saturating_sub(1)..end;
        self.pages_in_area = pages_in_area;
        self.drawn
            .extract_if(|index, _| !self.pages_with_pixels.contains(index))
            .map(|(_, image)| image)
            .collect()
    }

    /// Returns the index of a page and the width and height of the pixels it lacks at `scale`.
    pub(crate) fn next_page_to_draw(&self, scale: f32) -> Option<(usize, u32, u32)> {
        let neighbors = self
            .pages_with_pixels
            .clone()
            .filter(|index| !self.pages_in_area.contains(index));
        self.pages_in_area
            .clone()
            .chain(neighbors)
            .find_map(|index| {
                let page = self.layout.pages[index].size;
                let (width, height) = capped_pixel_size(page.width, page.height, scale);
                let drawn = self.drawn.get(&index).map(|image| image.size(0));
                let up_to_date = drawn.is_some_and(|drawn| {
                    (drawn.width.0 as u32, drawn.height.0 as u32) == (width, height)
                });
                (!up_to_date).then_some((index, width, height))
            })
    }
}

pub(crate) fn draw_page(
    document: &pdf::Document,
    index: usize,
    width: u32,
    height: u32,
) -> Option<Arc<RenderImage>> {
    let bitmap = document.render(index, width, height);
    let buffer = ImageBuffer::from_raw(bitmap.width, bitmap.height, bitmap.bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}
