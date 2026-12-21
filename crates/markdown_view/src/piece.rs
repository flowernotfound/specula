//! Records the positions of drawn text pieces, and finds the position inside a piece from a mouse
//! point.

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::Location;
use std::rc::Rc;

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Point,
    StyledText, TextLayout, Window, point, px,
};

use super::selection::DocPoint;

type Key = (usize, usize);

/// The `TextLayout` of drawn pieces. Only those of visible blocks are put in again on each draw.
#[derive(Clone, Default)]
pub(super) struct Layouts(Rc<RefCell<HashMap<Key, TextLayout>>>);

struct Distance {
    vertical: f32,
    horizontal: f32,
    key: Key,
}

struct Nearest<'a> {
    distance: Distance,
    bounds: Bounds<Pixels>,
    layout: &'a TextLayout,
}

pub(super) struct Hit {
    pub point: DocPoint,
    /// Whether the point was inside the range where the piece's text was drawn.
    pub inside: bool,
}

impl Layouts {
    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn insert(&self, key: Key, layout: TextLayout) {
        self.0.borrow_mut().insert(key, layout);
    }

    pub(super) fn get(&self, block: usize, piece: usize) -> Option<TextLayout> {
        self.0.borrow().get(&(block, piece)).cloned()
    }

    #[cfg(test)]
    pub(super) fn texts(&self) -> Vec<(usize, usize, String)> {
        let mut texts: Vec<_> = self
            .0
            .borrow()
            .iter()
            .map(|(&(block, piece), layout)| (block, piece, layout.text()))
            .collect();
        texts.sort();
        texts
    }

    /// The piece that the point hits and the byte position inside it; outside a piece, it snaps to
    /// a nearby position in the nearest piece.
    pub(super) fn hit(&self, position: Point<Pixels>) -> Option<Hit> {
        let layouts = self.0.borrow();
        let mut nearest: Option<Nearest> = None;
        for (&key, layout) in layouts.iter() {
            let bounds = layout.bounds();
            if bounds.contains(&position) {
                return Some(at(key, layout, position, true));
            }
            let distance = Distance {
                vertical: gap(position.y, bounds.top(), bounds.bottom()),
                horizontal: gap(position.x, bounds.left(), bounds.right()),
                key,
            };
            let closer = nearest.as_ref().is_none_or(|best| {
                distance
                    .vertical
                    .total_cmp(&best.distance.vertical)
                    .then(distance.horizontal.total_cmp(&best.distance.horizontal))
                    .then(distance.key.cmp(&best.distance.key))
                    .is_lt()
            });
            if closer {
                nearest = Some(Nearest {
                    distance,
                    bounds,
                    layout,
                });
            }
        }
        let Nearest {
            distance: Distance { key, .. },
            bounds,
            layout,
        } = nearest?;
        let inner = point(
            position.x.clamp(bounds.left(), bounds.right() - px(0.01)),
            position.y.clamp(bounds.top(), bounds.bottom() - px(0.01)),
        );
        Some(at(key, layout, inner, false))
    }
}

fn gap(value: Pixels, low: Pixels, high: Pixels) -> f32 {
    if value < low {
        f32::from(low - value)
    } else if value > high {
        f32::from(value - high)
    } else {
        0.0
    }
}

fn at(key: Key, layout: &TextLayout, position: Point<Pixels>, inside: bool) -> Hit {
    let (offset, exact) = match layout.index_for_position(position) {
        Ok(offset) => (offset, true),
        Err(offset) => (offset, false),
    };
    Hit {
        point: DocPoint {
            block: key.0,
            piece: key.1,
            offset: offset.min(layout.len()),
        },
        inside: inside && exact,
    }
}

pub(super) struct PieceText {
    text: StyledText,
    key: Key,
    layouts: Layouts,
}

impl PieceText {
    pub(super) fn new(text: StyledText, key: Key, layouts: Layouts) -> PieceText {
        PieceText { text, key, layouts }
    }
}

impl Element for PieceText {
    type RequestLayoutState = <StyledText as Element>::RequestLayoutState;
    type PrepaintState = <StyledText as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.text
            .prepaint(id, inspector_id, bounds, request_layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
        self.layouts.insert(self.key, self.text.layout().clone());
    }
}
