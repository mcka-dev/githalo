use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use githalo::{
    history::FileLogEntry,
    stash::StashPart,
    workspace::{Commit, CommitRefKind},
};
use gpui::{
    App, Asset, Bounds, DevicePixels, Global, IntoElement, Path, PathBuilder, Pixels, Point,
    RenderImage, Size, Styled, SvgRenderer, SvgSize, Window, canvas, fill, point, px, rgb, size,
};

use super::components::{ThemePalette, dot, theme};

const COLOR_COUNT: usize = 8;
const SPACING: f32 = 12.;
pub(super) const INSET: f32 = 8.;

#[derive(Clone)]
pub(super) struct Graph {
    rows: Rc<Vec<GraphRow>>,
    pub(super) compact_rows: Option<Rc<Vec<usize>>>,
    working_tree_edge: Option<LaneColor>,
    pub width: f32,
}

#[derive(Default)]
pub(super) struct CommitGraphs {
    history: Option<Graph>,
    working_tree: Option<Graph>,
}

impl CommitGraphs {
    // Owned by one log page. Only a HEAD below other tips needs a separate lane.
    pub(super) fn get(&mut self, commits: &[Commit], with_worktree: bool) -> Option<Graph> {
        if commits.is_empty() {
            return None;
        }
        let history = || Graph::from_commits(commits);
        if !with_worktree {
            return Some(self.history.get_or_insert_with(history).clone());
        }
        let graph = self.working_tree.get_or_insert_with(|| {
            let head = commits.iter().position(is_head);
            if let Some(index @ 1..) = head {
                return Graph::commit_graph(commits, Some(&commits[index]));
            }
            let mut graph = self.history.get_or_insert_with(history).clone();
            graph.working_tree_edge = head.map(|index| graph.rows[index].color);
            graph
        });
        Some(graph.clone())
    }
}

fn is_head(commit: &Commit) -> bool {
    commit.refs.iter().any(|r| r.kind == CommitRefKind::Head)
}

struct GraphRow {
    node: usize,
    incoming_lane: usize,
    color: LaneColor,
    is_head: bool,
    incoming: Option<LaneColor>,
    through: Vec<(usize, LaneColor)>,
    parents: Vec<(usize, LaneColor)>,
}

#[derive(Clone, Copy)]
struct LaneColor {
    index: usize,
    is_unpushed: bool,
    stash: bool,
}

impl LaneColor {
    const STASH: Self = Self {
        index: 0,
        is_unpushed: false,
        stash: true,
    };

    fn resolve(self, palette: &ThemePalette) -> u32 {
        if self.stash {
            palette.subtle
        } else if self.is_unpushed {
            palette.graph_unpushed
        } else {
            palette.graph_colors[self.index % palette.graph_colors.len()]
        }
    }
}

impl Graph {
    pub(super) fn from_commits(commits: &[Commit]) -> Self {
        Self::commit_graph(commits, None)
    }

    pub(super) fn node_x(&self, index: usize, width: f32) -> f32 {
        INSET + self.spacing(width) * self.rows[index].node as f32
    }

    fn spacing(&self, width: f32) -> f32 {
        SPACING * (width - INSET * 2.) / (self.width - INSET * 2.).max(1.)
    }

    fn incoming(&self, index: usize) -> Option<LaneColor> {
        if index == 0 && self.rows[index].is_head {
            self.working_tree_edge
        } else {
            self.rows[index].incoming
        }
    }

    fn commit_graph(commits: &[Commit], head: Option<&Commit>) -> Self {
        Self::from_rows(
            commits
                .iter()
                .map(|commit| (commit, commit.parents.as_slice())),
            head,
        )
    }

    pub(super) fn from_file_log(entries: &[FileLogEntry]) -> Self {
        Self::from_rows(
            entries
                .iter()
                .map(|entry| (&entry.commit, entry.graph_parents.as_slice())),
            None,
        )
    }

    fn from_rows<'a>(
        rows: impl Iterator<Item = (&'a Commit, &'a [String])>,
        head: Option<&'a Commit>,
    ) -> Self {
        let mut lanes: Vec<Option<(&str, LaneColor)>> = Vec::new();
        let mut sequence = (0..COLOR_COUNT).cycle();
        let working_tree_edge = head.map(|head| {
            let color = LaneColor {
                index: sequence.next().unwrap(),
                is_unpushed: head.is_unpushed,
                stash: false,
            };
            lanes.push(Some((head.oid.as_str(), color)));
            color
        });
        let mut width = 1;
        let mut stash_lane: Option<usize> = None;
        let rows = rows
            .map(|(commit, parents)| {
                let is_head = is_head(commit);
                let stash = commit.stash.is_some();
                // Reserve the original branch first, even when its tip is the stash base.
                let new_base = if commit.stash == Some(StashPart::Unstaged)
                    && let Some(base) = parents.first()
                    && !lanes.iter().flatten().any(|(id, _)| *id == base)
                {
                    let lane = free_lane(&mut lanes);
                    lanes[lane] = Some((base.as_str(), LaneColor::STASH));
                    Some(lane)
                } else {
                    None
                };
                let existing = lanes
                    .iter()
                    .position(|lane| lane.is_some_and(|(oid, _)| oid == commit.oid));
                let incoming_lane = existing.unwrap_or_else(|| free_lane(&mut lanes));
                let incoming = lanes[incoming_lane].take().map(|(_, color)| color);
                // Bring the third parent's curve back to the same column as the index.
                let node = if commit.stash == Some(StashPart::Untracked) {
                    stash_lane
                        .filter(|&lane| lanes.get(lane).is_none_or(Option::is_none))
                        .unwrap_or(incoming_lane)
                } else {
                    incoming_lane
                };
                if commit.stash == Some(StashPart::Unstaged) {
                    stash_lane = Some(node);
                }
                let color = if stash {
                    LaneColor::STASH
                } else {
                    LaneColor {
                        index: incoming
                            .filter(|c| !c.stash)
                            .map_or_else(|| sequence.next().unwrap(), |color| color.index),
                        is_unpushed: commit.is_unpushed,
                        stash: false,
                    }
                };
                let through = lanes
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| Some(*index) != new_base)
                    .filter_map(|(index, lane)| lane.map(|(_, idx)| (index, idx)))
                    .collect();
                let parents = parents
                    .iter()
                    .enumerate()
                    .map(|(index, parent)| {
                        if let Some((lane, (_, parent_color))) =
                            lanes.iter().enumerate().find_map(|(index, lane)| {
                                lane.filter(|(oid, _)| *oid == parent)
                                    .map(|lane| (index, lane))
                            })
                        {
                            return (
                                lane,
                                LaneColor {
                                    index: parent_color.index,
                                    ..color
                                },
                            );
                        }
                        let (lane, parent_color) = if stash {
                            (free_lane(&mut lanes), LaneColor::STASH)
                        } else if index == 0 {
                            (node, color)
                        } else {
                            (
                                free_lane(&mut lanes),
                                LaneColor {
                                    index: sequence.next().unwrap(),
                                    ..color
                                },
                            )
                        };
                        lanes[lane] = Some((parent.as_str(), parent_color));
                        (lane, parent_color)
                    })
                    .collect();
                width = width.max(lanes.len());
                while lanes.last().is_some_and(Option::is_none) {
                    lanes.pop();
                }
                GraphRow {
                    node,
                    incoming_lane,
                    color,
                    is_head,
                    incoming,
                    through,
                    parents,
                }
            })
            .collect();
        Self {
            rows: Rc::new(rows),
            compact_rows: None,
            working_tree_edge,
            width: INSET * 2. + (width - 1) as f32 * SPACING,
        }
    }
}

fn free_lane<T>(lanes: &mut Vec<Option<T>>) -> usize {
    lanes.iter().position(Option::is_none).unwrap_or_else(|| {
        lanes.push(None);
        lanes.len() - 1
    })
}

struct LaneStroke {
    scale: f32,
    width: Pixels,
}

impl LaneStroke {
    fn new(scale: f32) -> Self {
        Self {
            scale,
            width: px((1.6 * scale).round().max(1.) / scale),
        }
    }

    fn snap(&self, position: Pixels) -> Pixels {
        px(self.device_pixels(position) as f32 / self.scale)
    }

    fn device_pixels(&self, length: Pixels) -> i32 {
        (f32::from(length) * self.scale).round() as i32
    }

    fn center(&self, position: Pixels) -> Pixels {
        let half = self.width / 2.;
        self.snap(position - half) + half
    }

    fn paint_vertical(
        &self,
        window: &mut Window,
        x: Pixels,
        top: Pixels,
        bottom: Pixels,
        color: u32,
    ) {
        let half = self.width / 2.;
        window.paint_quad(fill(
            Bounds::from_corners(point(x - half, top), point(x + half, bottom)),
            rgb(color),
        ));
    }

    fn branch_path(&self, start: Point<Pixels>, end: Point<Pixels>) -> Option<Path> {
        // Use a single cubic while an image loads or when the span exceeds the cache budget.
        let curve_end = end.y - (end.y - start.y) * 0.1;
        let handle = (curve_end - start.y) / 2.;
        let mut branch = PathBuilder::stroke(self.width);
        branch.move_to(start);
        branch.cubic_bezier_to(
            point(end.x, curve_end),
            point(start.x, start.y + handle),
            point(end.x, curve_end - handle),
        );
        branch.line_to(end);
        branch.build().ok()
    }

    fn paint_branch(
        &self,
        window: &mut Window,
        cx: &mut App,
        start: Point<Pixels>,
        end: Point<Pixels>,
        color: u32,
    ) {
        let image_top = self.snap(start.y);
        let sprite = BranchSprite {
            span: self.device_pixels(end.x - start.x),
            height: self.device_pixels(end.y - image_top),
            stroke: self.device_pixels(self.width),
            color,
        };
        if let Some(image) = sprite.image(window, cx) {
            let left = start.x.min(end.x) - self.width / 2. - px(1. / self.scale);
            let bounds = Bounds::new(point(left, image_top), sprite.size().to_pixels(self.scale));
            if window
                .paint_image(bounds, bounds, Default::default(), image, 0, false)
                .is_ok()
            {
                return;
            }
        }
        if let Some(path) = self.branch_path(start, end) {
            window.paint_path(path, rgb(color));
        }
    }
}

fn branch_segments(
    start: Point<Pixels>,
    end: Point<Pixels>,
) -> [(Point<Pixels>, Point<Pixels>); 2] {
    // Repeating each control point gives zero curvature where the two cubics
    // meet and where they join the vertical lanes. The tail aligns the end cap.
    let curve_end = end.y - (end.y - start.y) * 0.1;
    let handle = (curve_end - start.y) / 4.;
    [
        (
            point(start.x, start.y + handle),
            point((start.x + end.x) / 2., (start.y + curve_end) / 2.),
        ),
        (point(end.x, curve_end - handle), point(end.x, curve_end)),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BranchSprite {
    span: i32,
    height: i32,
    stroke: i32,
    color: u32,
}

impl BranchSprite {
    fn size(self) -> Size<DevicePixels> {
        // One transparent pixel on each side of the stroke keeps sampling inside the tile.
        size(
            DevicePixels(self.span.abs() + self.stroke + 2),
            DevicePixels(self.height),
        )
    }

    fn image(self, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
        // Keep even a history with an octopus merge or a stream of resizes bounded.
        if self.span.unsigned_abs() > 160
            || !(1..=96).contains(&self.height)
            || !(1..=8).contains(&self.stroke)
        {
            return None;
        }
        if cx.try_global::<BranchSpriteBudget>().is_none() {
            cx.set_global(BranchSpriteBudget::default());
        }
        if !cx.global::<BranchSpriteBudget>().admit(self) {
            return None;
        }
        window.use_asset::<Self>(&self, cx).flatten()
    }

    fn rasterize(self, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
        let padding = 1. + self.stroke as f32 / 2.;
        let start_x = padding + (-self.span).max(0) as f32;
        let end_x = padding + self.span.max(0) as f32;
        let height = self.height;
        let [(control_a, mid), (control_b, turn_end)] = branch_segments(
            point(px(start_x), px(0.)),
            point(px(end_x), px(height as f32)),
        );
        let [a, mx, my, b, ty] =
            [control_a.y, mid.x, mid.y, control_b.y, turn_end.y].map(f32::from);
        let dimensions = self.size();
        let width = i32::from(dimensions.width);
        let stroke = self.stroke;
        let color = self.color;
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
                <path d="M {start_x} 0 C {start_x} {a} {start_x} {a} {mx} {my} C {end_x} {b} {end_x} {b} {end_x} {ty} L {end_x} {height}"
                    fill="none" stroke="#{color:06x}" stroke-width="{stroke}"/>
            </svg>"##
        );
        let svg = renderer.parse_svg(svg.as_bytes()).ok()?;
        renderer
            .render_parsed(&svg, SvgSize::ExactSize(dimensions))
            .ok()
    }
}

impl Asset for BranchSprite {
    type Source = Self;
    type Output = Option<Arc<RenderImage>>;

    fn load(source: Self, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        let in_flight = cx.global::<BranchSpriteBudget>().in_flight.clone();
        in_flight.fetch_add(1, Ordering::Relaxed);
        async move {
            let image = source.rasterize(&renderer);
            in_flight.fetch_sub(1, Ordering::Relaxed);
            image
        }
    }
}

#[derive(Default)]
struct BranchSpriteBudget {
    admitted: RefCell<HashSet<BranchSprite>>,
    pixels: Cell<i32>,
    in_flight: Arc<AtomicUsize>,
}

impl Global for BranchSpriteBudget {}

impl BranchSpriteBudget {
    fn admit(&self, sprite: BranchSprite) -> bool {
        let mut admitted = self.admitted.borrow_mut();
        if admitted.contains(&sprite) {
            return true;
        }
        let size = sprite.size();
        let pixels = self.pixels.get() + i32::from(size.width) * i32::from(size.height);
        // Bound both the retained atlas entries and the work queued by a dense viewport.
        if admitted.len() >= 192
            || pixels > 512 * 1024
            || self.in_flight.load(Ordering::Relaxed) >= 8
        {
            return false;
        }
        admitted.insert(sprite);
        self.pixels.set(pixels);
        true
    }
}

pub(super) fn working_tree_cell(
    graph: Option<&Graph>,
    width: f32,
    dirty: bool,
) -> impl IntoElement + use<> {
    let edge = graph.and_then(|g| g.working_tree_edge);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let t = &*theme();
            let stroke = LaneStroke::new(window.scale_factor());
            let x = stroke.center(bounds.left() + px(INSET));
            let mid = bounds.center().y;
            if let Some(color) = edge {
                stroke.paint_vertical(
                    window,
                    x,
                    mid,
                    stroke.snap(bounds.bottom()),
                    color.resolve(t),
                );
            }
            let color = if dirty { t.error } else { t.success };
            dot(window, point(x, mid), px(10.), rgb(color).into());
            dot(window, point(x, mid), px(6.5), rgb(t.panel).into());
        },
    )
    .w(px(width))
    .h_full()
    .flex_shrink_0()
}

pub(super) fn cell(
    graph: Option<Graph>,
    row_index: usize,
    width: f32,
    stash: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let t = &*theme();
            let colors = t.graph_colors;
            let mid = bounds.center().y;
            let Some(graph) = &graph else {
                if stash {
                    paint_stash(window, point(bounds.left() + px(INSET), mid), t);
                    return;
                }
                dot(
                    window,
                    point(bounds.left() + px(INSET), mid),
                    px(6.5),
                    rgb(colors[0]).into(),
                );
                return;
            };
            let row = &graph.rows[row_index];
            let spacing = px(graph.spacing(width));
            let (above, below) = graph
                .compact_rows
                .as_ref()
                .and_then(|visible| {
                    let i = visible.binary_search(&row_index).ok()?;
                    Some((
                        i > 0 && visible[i - 1] + 1 < row_index,
                        visible.get(i + 1).is_some_and(|&next| row_index + 1 < next),
                    ))
                })
                .unwrap_or_default();
            // GPUI snaps quads to device pixels and preserves path coordinates.
            // Snap the shared stroke edges before drawing either primitive.
            let stroke = LaneStroke::new(window.scale_factor());
            let top = stroke.snap(bounds.top());
            let bottom = stroke.snap(bounds.bottom());
            let at = |lane| stroke.center(bounds.left() + px(INSET) + spacing * lane as f32);
            let row_color = row.color.resolve(t);
            for &(lane, color) in &row.through {
                stroke.paint_vertical(window, at(lane), top, bottom, color.resolve(t));
            }
            let x = at(row.node);
            let vertical =
                |window: &mut Window, mut start: Pixels, end: Pixels, color: u32, dashed: bool| {
                    if !dashed {
                        stroke.paint_vertical(window, x, start, end, color);
                        return;
                    }
                    while start < end {
                        stroke.paint_vertical(window, x, start, (start + px(3.)).min(end), color);
                        start += px(6.);
                    }
                };
            if let Some(color) = graph.incoming(row_index) {
                if row.incoming_lane == row.node {
                    vertical(window, top, mid, color.resolve(t), above);
                } else {
                    stroke.paint_branch(
                        window,
                        cx,
                        point(at(row.incoming_lane), top),
                        point(x, mid),
                        color.resolve(t),
                    );
                }
            }
            for &(lane, color) in &row.parents {
                let color = color.resolve(t);
                let parent_x = at(lane);
                if parent_x == x {
                    vertical(window, mid, bottom, color, below);
                } else {
                    stroke.paint_branch(window, cx, point(x, mid), point(parent_x, bottom), color);
                }
            }
            if stash {
                paint_stash(window, point(x, mid), t);
            } else if row.is_head {
                dot(window, point(x, mid), px(10.5), rgb(row_color).into());
                dot(window, point(x, mid), px(7.0), rgb(t.panel).into());
                dot(window, point(x, mid), px(3.8), rgb(row_color).into());
            } else if row.color.is_unpushed {
                dot(window, point(x, mid), px(9.0), rgb(row_color).into());
                dot(window, point(x, mid), px(5.5), rgb(t.panel).into());
            } else {
                dot(window, point(x, mid), px(9.0), rgb(t.panel).into());
                dot(window, point(x, mid), px(6.5), rgb(row_color).into());
            }
        },
    )
    .w(px(width))
    .h_full()
    .flex_shrink_0()
}

fn paint_stash(window: &mut Window, center: Point<Pixels>, t: &ThemePalette) {
    let stroke = LaneStroke::new(window.scale_factor());
    let x = stroke.snap(center.x - px(4.5));
    for offset in [-3., 0., 3.] {
        let y = stroke.snap(center.y + px(offset) - stroke.width / 2.);
        window.paint_quad(fill(
            Bounds::new(point(x, y), size(px(9.), stroke.width)),
            rgb(t.warning),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stash_layers_share_a_side_lane_without_changing_the_head_or_branch_color() {
        let rows = [
            (
                "work",
                vec!["head", "index", "files"],
                Some(StashPart::Unstaged),
            ),
            ("index", vec!["head"], Some(StashPart::Staged)),
            ("files", vec![], Some(StashPart::Untracked)),
            ("head", vec!["base"], None),
            ("base", vec![], None),
        ];
        let mut commits = rows.map(|(oid, parents, stash)| Commit {
            oid: oid.into(),
            parents: parents.into_iter().map(String::from).collect(),
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            gravatar: None,
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
            is_unpushed: false,
            stash,
        });
        commits[3].refs.push(githalo::workspace::CommitRef {
            name: "main".into(),
            kind: CommitRefKind::Head,
        });
        for with_worktree in [false, true] {
            let graph = CommitGraphs::default()
                .get(&commits, with_worktree)
                .unwrap();
            let rows = &graph.rows;
            assert!(rows[..3].iter().all(|r| r.node == 1 && r.color.stash));
            assert_eq!(rows[0].parents.len(), 3);
            assert_eq!(rows[1].parents[0].0, 0);
            assert!(rows[2].parents.is_empty());
            assert_ne!(rows[2].incoming_lane, rows[2].node);
            assert_eq!(rows[3].node, 0);
            assert!(rows[3].is_head && !rows[3].color.stash);
            assert_eq!(rows[3].color.index, 0);
            assert_eq!(rows[3].incoming.unwrap().stash, !with_worktree);
            assert_eq!(rows[0].through.len(), usize::from(with_worktree));
        }
    }

    #[test]
    fn working_tree_connects_only_to_visible_head_even_when_another_branch_is_first() {
        let mut commits = ["other", "head"].map(|oid| Commit {
            oid: oid.into(),
            parents: vec!["base".into()],
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            gravatar: None,
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
            is_unpushed: oid == "head",
            stash: None,
        });
        commits[1].refs.push(githalo::workspace::CommitRef {
            name: "develop".into(),
            kind: CommitRefKind::Head,
        });
        let mut cache = CommitGraphs::default();
        let graph = cache.get(&commits, true).unwrap();
        let plain = cache.get(&commits, false).unwrap();
        assert!(!Rc::ptr_eq(&plain.rows, &graph.rows));
        assert_eq!(plain.rows[0].node, 0);
        assert!(graph.working_tree_edge.unwrap().is_unpushed);
        assert_ne!(graph.rows[0].node, 0);
        assert_eq!(graph.rows[0].through[0].0, 0);
        assert_eq!(graph.rows[1].node, 0);
        assert!(graph.rows[1].incoming.unwrap().is_unpushed);

        let mut cache = CommitGraphs::default();
        let filtered = cache.get(&commits[..1], true).unwrap();
        let plain = cache.get(&commits[..1], false).unwrap();
        assert!(Rc::ptr_eq(&plain.rows, &filtered.rows));
        assert!(filtered.working_tree_edge.is_none());
        assert!(filtered.incoming(0).is_none());

        for first_with_worktree in [true, false] {
            let mut cache = CommitGraphs::default();
            let first = cache.get(&commits[1..], first_with_worktree).unwrap();
            let journal = cache.get(&commits[1..], false).unwrap();
            let graph = cache.get(&commits[1..], true).unwrap();
            assert!(Rc::ptr_eq(&first.rows, &journal.rows));
            assert!(Rc::ptr_eq(&journal.rows, &graph.rows));
            assert!(journal.working_tree_edge.is_none());
            assert!(journal.incoming(0).is_none());
            assert!(graph.incoming(0).unwrap().is_unpushed);
        }
    }

    #[test]
    fn unpushed_edge_keeps_its_color_until_the_published_parent() {
        use super::super::components::{DARK_PALETTE, LIGHT_PALETTE};

        let commits = [
            ("local-tip", Some("local-parent"), true),
            ("local-parent", Some("published-tip"), true),
            ("published-tip", Some("published-parent"), false),
            ("published-parent", None, false),
        ]
        .map(|(oid, parent, is_unpushed)| Commit {
            oid: oid.into(),
            parents: parent.into_iter().map(String::from).collect(),
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            gravatar: None,
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
            is_unpushed,
            stash: None,
        });
        let graph = Graph::from_commits(&commits);
        assert!(graph.rows[1].color.is_unpushed);
        let published = &graph.rows[2];
        assert!(published.incoming.unwrap().is_unpushed);
        assert!(!published.color.is_unpushed);
        assert!(!published.parents[0].1.is_unpushed);
        for palette in [&DARK_PALETTE, &LIGHT_PALETTE] {
            let gray = graph.rows[0].color.resolve(palette);
            let [_, r, g, b] = gray.to_be_bytes();
            assert_eq!(r, g);
            assert_eq!(g, b);
            assert_eq!(published.incoming.unwrap().resolve(palette), gray);
            assert_ne!(published.color.resolve(palette), gray);
        }
    }

    #[test]
    fn branch_path_uses_a_pixel_aligned_join() {
        for scale in [1., 1.25, 1.5, 2.] {
            let stroke = LaneStroke::new(scale);
            let seam = stroke.snap(px(71.3));
            let left = stroke.center(px(18.35));
            let right = stroke.center(px(41.6));
            for (start_x, end_x) in [(left, right), (right, left)] {
                assert!(
                    stroke
                        .branch_path(point(start_x, px(54.3)), point(end_x, seam))
                        .is_some()
                );
                let half = stroke.width / 2.;
                for edge in [end_x - half, end_x + half, seam] {
                    let device_x = f32::from(edge) * scale;
                    assert!((device_x - device_x.round()).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn branch_sprite_preserves_antialiasing_and_connects_at_full_width() {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(gpui::NoopTextSystem)));
        let renderer = SvgRenderer::new(Arc::new(()), text_system);
        for (span, height, stroke) in [(12, 17, 2), (-15, 20, 2), (24, 34, 3)] {
            let sprite = BranchSprite {
                span,
                height,
                stroke,
                color: 0x785afa,
            };
            let image = sprite.rasterize(&renderer).unwrap();
            let (pixels, _) = image.as_bytes(0).unwrap().as_chunks::<4>();
            let width = i32::from(sprite.size().width) as usize;
            let coverage: HashSet<u8> = pixels
                .iter()
                .map(|pixel| pixel[3])
                .filter(|&alpha| (1..255).contains(&alpha))
                .collect();
            assert!(coverage.len() > 4, "{coverage:?}");

            let end = 1 + span.max(0) as usize;
            let last_row = &pixels[(height as usize - 1) * width..];
            for (x, pixel) in last_row.iter().enumerate() {
                let expected = if (end..end + stroke as usize).contains(&x) {
                    255
                } else {
                    0
                };
                assert_eq!(pixel[3], expected);
            }
        }
    }

    #[test]
    fn branch_sprite_budget_limits_new_work_and_keeps_existing_entries() {
        let budget = BranchSpriteBudget::default();
        let sprite = BranchSprite {
            span: 12,
            height: 17,
            stroke: 2,
            color: 0x785afa,
        };
        assert!(budget.admit(sprite));
        budget.in_flight.store(8, Ordering::Relaxed);
        assert!(!budget.admit(BranchSprite { span: 24, ..sprite }));
        assert!(budget.admit(sprite));
        budget.in_flight.store(0, Ordering::Relaxed);

        let wide = BranchSprite {
            span: 160,
            height: 96,
            ..sprite
        };
        let mut color = 0;
        while budget.admit(BranchSprite { color, ..wide }) {
            color += 1;
            assert!(color < 192);
        }
        assert!(color > 0);
        assert!(budget.pixels.get() <= 512 * 1024);
        assert!(budget.admit(sprite));
    }
}
