//! Positions of the components and the routes of the dependencies, in diagram coordinates.

use dugong::graphlib::{Graph, GraphOptions};
use dugong::{EdgeLabel, GraphLabel, NodeLabel, RankDir};

const COLUMN_GAP: f64 = 160.0;
const ROW_GAP: f64 = 12.0;
const EDGE_GAP: f64 = 10.0;
const MARGIN: f32 = 8.0;
const END_CLEARANCE: f32 = 40.0;
const GRID_MIN_WIDTH: f32 = 1200.0;
const GRID_GAP: f32 = 12.0;
const HEADING_GAP: f32 = 32.0;
pub(crate) const HEADING_HEIGHT: f32 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Point {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Size {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Rect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Rect {
    pub(crate) fn contains(&self, point: Point) -> bool {
        point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }

    pub(crate) fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Isolated {
    pub(crate) heading: Point,
    pub(crate) count: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Arrangement {
    /// One for each size, in the same order. Those without an edge are as wide as the widest of
    /// them.
    pub(crate) rects: Vec<Rect>,
    /// One for each edge, from the caller to the callee.
    pub(crate) routes: Vec<Vec<Point>>,
    pub(crate) isolated: Option<Isolated>,
    pub(crate) size: Size,
}

/// Places callers left of callees. `edges` are pairs of indexes into `sizes`, caller first.
pub(crate) fn arrange(sizes: &[Size], edges: &[(usize, usize)]) -> Result<Arrangement, String> {
    let mut connected = vec![false; sizes.len()];
    for &(from, to) in edges {
        connected[from] = true;
        connected[to] = true;
    }

    let mut graph: Graph<NodeLabel, EdgeLabel, GraphLabel> = Graph::new(GraphOptions {
        directed: true,
        multigraph: true,
        compound: true,
    });
    graph.set_graph(GraphLabel {
        rankdir: RankDir::LR,
        nodesep: ROW_GAP,
        ranksep: COLUMN_GAP,
        edgesep: EDGE_GAP,
        marginx: f64::from(MARGIN),
        marginy: f64::from(MARGIN),
        ..Default::default()
    });
    for (index, size) in sizes.iter().enumerate() {
        if connected[index] {
            let label = NodeLabel {
                width: f64::from(size.width),
                height: f64::from(size.height),
                ..Default::default()
            };
            graph.set_node(index.to_string(), label);
        }
    }
    for (index, &(from, to)) in edges.iter().enumerate() {
        let label = EdgeLabel {
            weight: 1.0,
            ..Default::default()
        };
        graph.set_edge_named(
            from.to_string(),
            to.to_string(),
            Some(index.to_string()),
            Some(label),
        );
    }
    if !edges.is_empty() {
        dugong::layout(&mut graph).map_err(|error| error.to_string())?;
    }

    let mut arrangement = Arrangement {
        rects: vec![Rect::default(); sizes.len()],
        ..Default::default()
    };
    let mut extent = Size::default();
    for (index, size) in sizes.iter().enumerate() {
        if !connected[index] {
            continue;
        }
        let (x, y) = graph
            .node(&index.to_string())
            .and_then(|node| Some((node.x?, node.y?)))
            .ok_or("the layout has no position for a node")?;
        let rect = Rect {
            x: x as f32 - size.width / 2.0,
            y: y as f32 - size.height / 2.0,
            width: size.width,
            height: size.height,
        };
        extent.width = extent.width.max(rect.x + rect.width);
        extent.height = extent.height.max(rect.y + rect.height);
        arrangement.rects[index] = rect;
    }
    for (index, &(from, to)) in edges.iter().enumerate() {
        let label = graph
            .edge(&from.to_string(), &to.to_string(), Some(&index.to_string()))
            .ok_or("the layout has no route for an edge")?;
        let points: Vec<Point> = label
            .points
            .iter()
            .map(|point| Point {
                x: point.x as f32,
                y: point.y as f32,
            })
            .collect();
        let route = route(arrangement.rects[from], arrangement.rects[to], &points);
        for point in &route {
            extent.width = extent.width.max(point.x);
            extent.height = extent.height.max(point.y);
        }
        arrangement.routes.push(route);
    }

    place_isolated(sizes, &connected, &mut arrangement, &mut extent);
    arrangement.size = Size {
        width: extent.width + MARGIN,
        height: extent.height + MARGIN,
    };
    Ok(arrangement)
}

fn route(from: Rect, to: Rect, points: &[Point]) -> Vec<Point> {
    let forward = to.x + to.width / 2.0 >= from.x + from.width / 2.0;
    let (start_x, end_x) = if forward {
        (from.x + from.width, to.x)
    } else {
        (from.x, to.x + to.width)
    };
    let start = Point {
        x: start_x,
        y: from.y + from.height / 2.0,
    };
    let end = Point {
        x: end_x,
        y: to.y + to.height / 2.0,
    };
    let low = start.x.min(end.x) + END_CLEARANCE;
    let high = start.x.max(end.x) - END_CLEARANCE;
    let between = points
        .iter()
        .skip(1)
        .take(points.len().saturating_sub(2))
        .filter(|point| point.x > low && point.x < high);
    std::iter::once(start)
        .chain(between.copied())
        .chain(std::iter::once(end))
        .collect()
}

fn place_isolated(
    sizes: &[Size],
    connected: &[bool],
    arrangement: &mut Arrangement,
    extent: &mut Size,
) {
    let isolated: Vec<usize> = (0..sizes.len()).filter(|&i| !connected[i]).collect();
    if isolated.is_empty() {
        return;
    }
    let cell = isolated
        .iter()
        .map(|&index| sizes[index].width)
        .fold(0.0, f32::max);
    let row = isolated
        .iter()
        .map(|&index| sizes[index].height)
        .fold(0.0, f32::max);
    let width = extent.width.max(GRID_MIN_WIDTH);
    let columns = (((width - 2.0 * MARGIN + GRID_GAP) / (cell + GRID_GAP)) as usize).max(1);
    let heading = Point {
        x: MARGIN,
        y: if extent.height > 0.0 {
            extent.height + HEADING_GAP
        } else {
            MARGIN
        },
    };
    let top = heading.y + HEADING_HEIGHT;
    for (position, &index) in isolated.iter().enumerate() {
        let rect = Rect {
            x: MARGIN + (position % columns) as f32 * (cell + GRID_GAP),
            y: top + (position / columns) as f32 * (row + GRID_GAP),
            width: cell,
            height: sizes[index].height,
        };
        extent.width = extent.width.max(rect.x + rect.width);
        extent.height = extent.height.max(rect.y + rect.height);
        arrangement.rects[index] = rect;
    }
    arrangement.isolated = Some(Isolated {
        heading,
        count: isolated.len(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(count: usize) -> Vec<Size> {
        (0..count)
            .map(|index| Size {
                width: 120.0 + (index % 3) as f32 * 60.0,
                height: 40.0,
            })
            .collect()
    }

    const EDGES: [(usize, usize); 6] = [(0, 2), (1, 2), (0, 3), (2, 4), (3, 4), (4, 0)];

    // Summary: The components do not overlap, and two runs give the same arrangement.
    #[test]
    fn components_do_not_overlap_and_the_result_is_stable() {
        // Act: Arrange the same input twice.
        let first = arrange(&sizes(8), &EDGES).unwrap();
        let second = arrange(&sizes(8), &EDGES).unwrap();

        // Assert: The results are equal.
        assert_eq!(first, second);

        // Assert: No two rectangles intersect, and each connected one has its size.
        for (index, rect) in first.rects.iter().enumerate() {
            if index < 5 {
                assert_eq!(rect.width, sizes(8)[index].width);
            }
            assert_eq!(rect.height, 40.0);
            for other in &first.rects[index + 1..] {
                assert!(!rect.intersects(other), "{rect:?} {other:?}");
            }
        }
    }

    // Summary: A callee is right of its caller except for the edge that closes a cycle.
    #[test]
    fn callers_are_left_of_callees() {
        // Act: Arrange a chain.
        let arrangement = arrange(&sizes(3), &[(0, 1), (1, 2)]).unwrap();

        // Assert: The columns follow the chain.
        let rects = &arrangement.rects;
        assert!(rects[0].x + rects[0].width < rects[1].x);
        assert!(rects[1].x + rects[1].width < rects[2].x);
    }

    // Summary: Each route starts and ends at the middle of the facing sides, cycles included.
    #[test]
    fn routes_join_the_facing_sides() {
        // Act: Arrange a graph with a cycle.
        let arrangement = arrange(&sizes(8), &EDGES).unwrap();

        // Assert: The ends are on the right and left sides that face each other.
        let mut backward = 0;
        for (&(from, to), route) in EDGES.iter().zip(&arrangement.routes) {
            let (a, b) = (arrangement.rects[from], arrangement.rects[to]);
            let (start_x, end_x) = if a.x < b.x {
                (a.x + a.width, b.x)
            } else {
                backward += 1;
                (a.x, b.x + b.width)
            };
            let start = Point {
                x: start_x,
                y: a.y + 20.0,
            };
            let end = Point {
                x: end_x,
                y: b.y + 20.0,
            };
            assert_eq!(route.first(), Some(&start), "{from} -> {to}");
            assert_eq!(route.last(), Some(&end), "{from} -> {to}");
        }
        assert!(backward > 0);
    }

    // Summary: Components without a dependency form a grid below the others, under a heading.
    #[test]
    fn isolated_components_are_below_the_graph() {
        // Act: Arrange a graph with three components that have no edge.
        let arrangement = arrange(&sizes(8), &EDGES).unwrap();

        // Assert: They are below every other component and the heading.
        let isolated = arrangement.isolated.unwrap();
        assert_eq!(isolated.count, 3);
        for rect in &arrangement.rects[..5] {
            assert!(rect.y + rect.height < isolated.heading.y);
        }
        for rect in &arrangement.rects[5..] {
            assert!(rect.y >= isolated.heading.y + HEADING_HEIGHT);
        }
    }

    // Summary: Every component of the grid is as wide as the widest one in it.
    #[test]
    fn the_grid_has_one_column_width() {
        // Act: Arrange components of widths 120, 180 and 240 without a dependency among them.
        let arrangement = arrange(&sizes(8), &EDGES).unwrap();

        // Assert: All three are 240 wide.
        let widths: Vec<f32> = arrangement.rects[5..]
            .iter()
            .map(|rect| rect.width)
            .collect();
        assert_eq!(widths, [240.0, 240.0, 240.0]);
    }

    // Summary: The grid is 1200 wide when the graph is narrower.
    #[test]
    fn the_grid_wraps_at_its_minimum_width() {
        // Arrange: Twenty components of width 180 without edges.
        let sizes = vec![
            Size {
                width: 180.0,
                height: 40.0,
            };
            20
        ];

        // Act: Arrange them.
        let arrangement = arrange(&sizes, &[]).unwrap();

        // Assert: A row holds six, and the seventh starts the next row.
        let rects = &arrangement.rects;
        assert_eq!(rects[5].y, rects[0].y);
        assert_eq!(rects[6].x, rects[0].x);
        assert_eq!(rects[6].y, rects[0].y + 52.0);
    }
}
