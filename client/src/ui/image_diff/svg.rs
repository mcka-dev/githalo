use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use githalo::image_diff::{MAX_TEXTURE, Problem};
use gpui::{App, Bounds, ImageFrame, Pixels, RenderImage, Size, Window, point, px, size};
use resvg::{
    tiny_skia::{IntRect, Pixmap, Transform},
    usvg,
};

use super::{DecodeGate, DecodePermit};

mod labels;

const SINGLE_TEXTURE_PIXELS: i64 = 8 * 1024 * 1024;
const TILE_EDGE: i32 = 512;
const SETTLE: Duration = Duration::from_millis(60);

pub(super) struct Document {
    tree: Arc<usvg::Tree>,
    light_canvas: bool,
    pub(super) bytes: usize,
}

impl Document {
    #[cfg(test)]
    fn parse(bytes: &[u8]) -> Result<Self, Problem> {
        Self::parse_with_fonts(bytes, None)
    }

    pub(super) fn parse_with_fonts(
        bytes: &[u8],
        fonts: Option<&crate::ui::SvgFonts>,
    ) -> Result<Self, Problem> {
        if bytes.starts_with(&[0x1f, 0x8b]) {
            return Err(Problem::Unsupported);
        }
        let mut resolvers = usvg::Resolvers {
            image_href: usvg::ImageHrefResolver {
                // A repository SVG may embed images but must not read other files.
                resolve_string: Box::new(|_, _, _| None),
                ..Default::default()
            },
            ..Default::default()
        };
        if let Some(fonts) = fonts {
            resolvers.font = fonts;
        }
        let source = std::str::from_utf8(bytes).map_err(|_| Problem::Invalid)?;
        let labeled = fonts.and_then(|fonts| labels::convert(source, &fonts.text));
        let tree = usvg::Tree::from_str(
            labeled.as_deref().unwrap_or(source),
            &usvg::Options::default(),
            &resolvers,
        )
        .map_err(|_| Problem::Invalid)?;
        if tree.size().width().max(tree.size().height()) > 1_000_000. {
            return Err(Problem::TooLarge);
        }
        Ok(Self {
            tree: Arc::new(tree),
            light_canvas: labels::light_canvas(source),
            bytes: bytes.len(),
        })
    }

    pub(super) fn dimensions(&self) -> Size<f32> {
        size(self.tree.size().width(), self.tree.size().height())
    }
}

// Coordinates are device pixels relative to the scaled document, not the window.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Plan {
    scale: f32,
    canvas: IntRect,
    region: IntRect,
    step: i32,
}

impl Plan {
    fn new(
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        scale: f32,
        dpi: f32,
        filtered: bool,
        cached: [Option<Self>; 2],
    ) -> Option<Self> {
        let device = |p: Pixels| (f32::from(p) * dpi).round() as i32;
        let width = device(bounds.size.width).max(1);
        let height = device(bounds.size.height).max(1);
        let canvas = IntRect::from_ltrb(0, 0, width, height)?;
        let x = device(bounds.left());
        let y = device(bounds.top());
        let visible = IntRect::from_ltrb(
            (device(clip.left()) - x).max(0),
            (device(clip.top()) - y).max(0),
            (device(clip.right()) - x).min(width),
            (device(clip.bottom()) - y).min(height),
        )?;
        if let Some(plan) = cached.into_iter().flatten().find(|plan| {
            plan.scale == scale && plan.canvas == canvas && plan.region.contains(&visible)
        }) {
            return Some(plan);
        }

        // Avoid drawing the same filtered layer once per tile. At high zoom
        // bound the filter scratch space (up to 5x5 times the render target).
        let region = visible.make_outset(96, 96)?.intersect(&canvas)?;
        if (!filtered || canvas.width().max(canvas.height()) <= MAX_TEXTURE)
            && region.width().max(region.height()) <= MAX_TEXTURE
            && i64::from(region.width()) * i64::from(region.height()) <= SINGLE_TEXTURE_PIXELS
        {
            return Some(Self {
                scale,
                canvas,
                region,
                step: MAX_TEXTURE as i32,
            });
        }
        // Keep interior tiles aligned for reuse, trim excess work at the edges.
        let alignment = TILE_EDGE / 2;
        let floor = |n: i32| n / alignment * alignment;
        let ceil = |n: i32| floor(n - 1) + alignment;
        let region = IntRect::from_ltrb(
            floor(visible.left()),
            floor(visible.top()),
            ceil(visible.right()).min(width),
            ceil(visible.bottom()).min(height),
        )?;
        Some(Self {
            scale,
            canvas,
            region,
            step: TILE_EDGE,
        })
    }

    fn is_overview(self) -> bool {
        self.region == self.canvas && self.step == MAX_TEXTURE as i32
    }

    fn covers(self, target: Self) -> bool {
        let ratio = target.scale / self.scale;
        let r = self.region;
        let t = target.region;
        r.left() as f32 * ratio <= t.left() as f32
            && r.top() as f32 * ratio <= t.top() as f32
            && r.right() as f32 * ratio >= t.right() as f32
            && r.bottom() as f32 * ratio >= t.bottom() as f32
    }

    fn tiles(self) -> impl Iterator<Item = IntRect> {
        let r = self.region;
        let step = self.step as usize;
        let start = move |p| {
            if self.step == TILE_EDGE {
                p / TILE_EDGE * TILE_EDGE
            } else {
                p
            }
        };
        (start(r.top())..r.bottom())
            .step_by(step)
            .flat_map(move |y| {
                (start(r.left())..r.right()).step_by(step).map(move |x| {
                    IntRect::from_ltrb(
                        x.max(r.left()),
                        y.max(r.top()),
                        (x + self.step).min(r.right()),
                        (y + self.step).min(r.bottom()),
                    )
                    .unwrap()
                })
            })
    }
}

#[derive(Clone)]
struct Tile {
    rect: IntRect,
    image: Arc<RenderImage>,
}

impl Tile {
    fn render(tree: &usvg::Tree, scale: f32, rect: IntRect) -> Result<Self, Problem> {
        let mut pixels = Pixmap::new(rect.width(), rect.height()).ok_or(Problem::TooLarge)?;
        let transform =
            Transform::from_row(scale, 0., 0., scale, -rect.x() as f32, -rect.y() as f32);
        resvg::render(tree, transform, &mut pixels.as_mut());
        let mut bytes = pixels.take();
        for pixel in bytes.as_chunks_mut::<4>().0 {
            match pixel[3] {
                0 => (),
                255 => pixel.swap(0, 2),
                _ => gpui::swap_rgba_pa_to_bgra(pixel),
            }
        }
        let frame = ImageFrame::from_bgra(rect.width(), rect.height(), bytes, Duration::ZERO)
            .map_err(|_| Problem::Invalid)?;
        Ok(Self {
            rect,
            image: Arc::new(RenderImage::from_frames([frame])),
        })
    }
}

struct Frame {
    plan: Plan,
    tiles: Vec<Tile>,
}

impl Frame {
    fn find(&self, plan: Plan, rect: IntRect) -> Option<&Tile> {
        if self.plan.scale != plan.scale {
            return None;
        }
        self.tiles.iter().find(|tile| tile.rect == rect)
    }
}

pub(super) struct Preview {
    document: Document,
    gate: DecodeGate,
    wanted: Cell<Option<Plan>>,
    overview: OnceCell<Frame>,
    frame: RefCell<Option<Frame>>,
    task: RefCell<Option<gpui::Task<()>>>,
    settle_until: Cell<Option<Instant>>,
    failure: Cell<Option<Problem>>,
}

impl Preview {
    pub(super) fn new(document: Document, gate: DecodeGate) -> Self {
        Self {
            document,
            gate,
            wanted: Cell::new(None),
            overview: OnceCell::new(),
            frame: RefCell::new(None),
            task: RefCell::new(None),
            settle_until: Cell::new(None),
            failure: Cell::new(None),
        }
    }

    pub(super) fn for_each_texture(&self, mut visit: impl FnMut(&Arc<RenderImage>)) {
        for frame in self.frame.borrow().iter().chain(self.overview.get()) {
            for tile in &frame.tiles {
                visit(&tile.image);
            }
        }
    }

    pub(super) fn problem(&self) -> Option<Problem> {
        self.failure.get()
    }

    pub(super) fn light_canvas(&self) -> bool {
        self.document.light_canvas
    }

    pub(super) fn display_metrics(&self) -> Option<(u32, u32, f32)> {
        let plan = self.wanted.get()?;
        Some((plan.canvas.width(), plan.canvas.height(), plan.scale))
    }

    pub(super) fn loading(&self) -> bool {
        self.overview.get().is_none()
            && self.frame.borrow().is_none()
            && self.task.borrow().is_some()
    }

    pub(super) fn cancel_pending(&self) {
        self.settle_until.set(None);
        if self.task.borrow_mut().take().is_some() {
            self.wanted.set(None);
        }
    }

    pub(super) fn prepare(
        self: &Rc<Self>,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        scale: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Bounds<Pixels> {
        let dpi = window.scale_factor();
        let filtered = !self.document.tree.filters().is_empty();
        let current = self
            .overview
            .get()
            .filter(|frame| frame.plan.scale == scale)
            .map(|frame| frame.plan)
            .or_else(|| self.frame.borrow().as_ref().map(|frame| frame.plan));
        let wanted = Plan::new(
            bounds,
            clip,
            scale,
            dpi,
            filtered,
            [current, self.wanted.get()],
        );
        if self.wanted.get().map(|p| p.scale) != wanted.map(|p| p.scale) {
            window.request_animation_frame();
        }
        if self.request(wanted, current) {
            self.schedule(window, cx);
        }
        let snap = |p: Pixels| px((f32::from(p) * dpi).round() / dpi);
        Bounds::new(
            bounds.origin.map(snap),
            bounds.size.map(|p| snap(p).max(px(1. / dpi))),
        )
    }

    pub(super) fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let dpi = window.scale_factor();
        let Some(plan) = self.wanted.get() else {
            return;
        };
        let frame = self.frame.borrow();
        // Draw just one layer, even for translucent documents.
        let best = match (frame.as_ref(), self.overview.get()) {
            (Some(f), Some(o)) if o.plan == plan || !f.plan.covers(plan) => Some(o),
            (f, o) => f.or(o),
        };
        if let Some(frame) = best {
            let ratio = plan.scale / frame.plan.scale;
            for tile in &frame.tiles {
                let r = tile.rect;
                let at = |x: i32, y: i32| {
                    bounds.origin + point(px(x as f32 * ratio / dpi), px(y as f32 * ratio / dpi))
                };
                let dest = Bounds::from_corners(at(r.left(), r.top()), at(r.right(), r.bottom()));
                let _ = window.paint_image(
                    dest,
                    dest,
                    Default::default(),
                    tile.image.clone(),
                    0,
                    false,
                );
            }
        }
    }

    // Keep one task through a gesture. A running tile finishes before we start another.
    fn request(&self, wanted: Option<Plan>, current: Option<Plan>) -> bool {
        if self.wanted.replace(wanted) != wanted {
            self.failure.set(None);
            if wanted.is_none() || current == wanted {
                self.task.borrow_mut().take();
                self.settle_until.set(None);
            } else if self.overview.get().is_some() || current.is_some() {
                self.settle_until.set(Some(Instant::now() + SETTLE));
            }
        }
        wanted.is_some()
            && current != wanted
            && self.failure.get().is_none()
            && self.task.borrow().is_none()
    }

    fn schedule(self: &Rc<Self>, window: &mut Window, cx: &mut App) {
        let weak = Rc::downgrade(self);
        let (acquire, release) = self.gate.clone();
        let executor = cx.background_executor().clone();
        let tree = self.document.tree.clone();
        let task = window.spawn(cx, async move |cx| {
            while let Some(until) = weak.upgrade().and_then(|p| p.settle_until.take()) {
                executor
                    .timer(until.saturating_duration_since(Instant::now()))
                    .await;
            }
            let Some(plan) = weak.upgrade().and_then(|p| p.wanted.get()) else {
                return;
            };
            let mut tiles = Vec::new();
            let mut error = None;
            for rect in plan.tiles() {
                let Some(preview) = weak.upgrade() else {
                    return;
                };
                if preview.wanted.get() != Some(plan) {
                    break;
                }
                if let Some(tile) = preview
                    .frame
                    .borrow()
                    .as_ref()
                    .and_then(|f| f.find(plan, rect))
                {
                    tiles.push(tile.clone());
                    continue;
                }
                drop(preview);
                if acquire.send(()).await.is_err() {
                    return;
                }
                let permit = DecodePermit(release.clone());
                if !weak.upgrade().is_some_and(|p| p.wanted.get() == Some(plan)) {
                    break;
                }
                let tree = tree.clone();
                let result = executor
                    .spawn(async move {
                        let _permit = permit;
                        Tile::render(&tree, plan.scale, rect)
                    })
                    .await;
                match result {
                    Ok(tile) => tiles.push(tile),
                    Err(problem) => {
                        error = Some(problem);
                        break;
                    }
                }
            }
            let _ = cx.update(|window, cx| {
                let Some(preview) = weak.upgrade() else {
                    return;
                };
                let current = preview.wanted.get() == Some(plan);
                if current {
                    preview.failure.set(error);
                }
                // Preserve the initial fit as a fallback if zoom began during its render.
                if error.is_none()
                    && (current || (plan.is_overview() && preview.loading() && !tiles.is_empty()))
                {
                    let frame = Frame { plan, tiles };
                    if preview.overview.get().is_none() && plan.is_overview() {
                        let _ = preview.overview.set(frame);
                    } else {
                        if let Some(old) = preview.frame.take() {
                            for tile in old.tiles {
                                if frame.find(old.plan, tile.rect).is_none() {
                                    cx.drop_image(tile.image, Some(window));
                                }
                            }
                        }
                        preview.frame.replace(Some(frame));
                    }
                }
                preview.task.borrow_mut().take();
                window.refresh();
            });
        });
        *self.task.borrow_mut() = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "uses the Windows platform font system"]
    fn windows_svg_labels() {
        let platform = gpui_platform::current_platform(false);
        let fonts = crate::ui::SvgFonts {
            platform: platform.text_system(),
            text: Arc::new(gpui::TextSystem::new(platform.text_system())),
        };
        let example = r#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="100">
        <g transform="translate(20 10)"><foreignObject width="120" height="48">
        <div xmlns="http://www.w3.org/1999/xhtml"><span><p>Запрос × 2<br/>да &amp; нет</p></span></div>
        </foreignObject></g><text x="20" y="90">Пример</text></svg>"#;
        let doc = Document::parse_with_fonts(example.as_bytes(), Some(&fonts)).unwrap();
        let tile =
            Tile::render(&doc.tree, 1., IntRect::from_xywh(0, 0, 160, 100).unwrap()).unwrap();
        for y in [10, 34, 72] {
            let ink = (y..y + 24)
                .flat_map(|y| (20..140).map(move |x| (x, y)))
                .filter(|&(x, y)| pixel(&tile, x, y)[3] > 64)
                .count();
            assert!(ink > 50, "missing text at {y}");
        }
    }

    #[test]
    #[ignore = "manual SVG raster timing"]
    fn time_svg_viewport() {
        let logo = include_str!("../../../../docs/design/githalo-logo.svg");
        let plain = logo.replace("filter=\"url(#glow)\"", "");
        for (name, xml) in [("plain", plain.as_str()), ("glow", logo)] {
            let started = std::time::Instant::now();
            let doc = Document::parse(xml.as_bytes()).unwrap();
            eprintln!("{name} parse {:?}", started.elapsed());
            for scale in [1., 2., 4., 8.] {
                let edge = 1024. * scale;
                let bounds = area(640. - edge / 2., 400. - edge / 2., edge, edge);
                let plan = Plan::new(
                    bounds,
                    area(0., 0., 1280., 800.),
                    scale,
                    1.,
                    !doc.tree.filters().is_empty(),
                    [None; 2],
                )
                .unwrap();
                let mut times = [Duration::ZERO; 5];
                for elapsed in &mut times {
                    let started = std::time::Instant::now();
                    for rect in plan.tiles() {
                        std::hint::black_box(Tile::render(&doc.tree, scale, rect).unwrap());
                    }
                    *elapsed = started.elapsed();
                }
                times.sort_unstable();
                eprintln!(
                    "{name} {scale}x {} tiles median {:?}, range {:?}–{:?}",
                    plan.tiles().count(),
                    times[2],
                    times[0],
                    times[4]
                );
            }
        }
    }

    fn area(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn pixel(tile: &Tile, x: usize, y: usize) -> &[u8] {
        let i = (y * tile.rect.width() as usize + x) * 4;
        &tile.image.as_bytes(0).unwrap()[i..i + 4]
    }

    #[test]
    fn svg_keeps_color_and_alpha_when_rendered_at_different_scales() {
        let doc = Document::parse(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 8">
                <rect width="8" height="8" fill="#204080" fill-opacity="0.5"/>
                <circle cx="12" cy="4" r="2" fill="#cc8040"/>
            </svg>"##,
        )
        .unwrap();
        assert_eq!(doc.dimensions(), size(16., 8.));
        for n in [1, 4, 8] {
            let rect = IntRect::from_xywh(0, 0, 16 * n, 8 * n).unwrap();
            let tile = Tile::render(&doc.tree, n as f32, rect).unwrap();
            let n = n as usize;
            let translucent = pixel(&tile, 4 * n, 4 * n);
            for (actual, expected) in translucent.iter().zip([128, 64, 32, 128]) {
                assert!(actual.abs_diff(expected) <= 1, "{translucent:?}");
            }
            assert_eq!(pixel(&tile, 12 * n, 4 * n), &[64, 128, 204, 255]);
            assert_eq!(pixel(&tile, 15 * n, n), &[0, 0, 0, 0]);
        }
    }

    #[test]
    fn logo_glow_does_not_blur_the_solid_circle_at_high_zoom() {
        let doc =
            Document::parse(include_bytes!("../../../../docs/design/githalo-logo.svg")).unwrap();
        // Right edge of the first opaque circle (cx=442.1, r=36) on top of its glow.
        for scale in [2., 4., 16., 32.] {
            let x = (478.1_f32 * scale).floor() as i32;
            let y = (251.2_f32 * scale).floor() as i32;
            let rect = IntRect::from_xywh(x - 32, y - 32, 64, 64).unwrap();
            let tile = Tile::render(&doc.tree, scale, rect).unwrap();
            assert_eq!(pixel(&tile, 30, 32), &[229, 255, 224, 255]);
            assert!(pixel(&tile, 34, 32)[2] < 170, "scale {scale}");
        }
    }

    #[test]
    fn displayed_size_tracks_zoom_and_dpi_without_counting_clipped_tiles() {
        let doc =
            Document::parse(include_bytes!("../../../../docs/design/githalo-logo.svg")).unwrap();
        let preview = Preview::new(doc, async_channel::bounded(1));
        assert_eq!(preview.display_metrics(), None);
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            for zoom in [1., 1.125, 8.] {
                let edge = 1024. * zoom / dpi;
                let bounds = area(-10.2, -15.5, edge, edge);
                let clip = area(0., 0., 240., 180.);
                let plan = Plan::new(bounds, clip, zoom, dpi, true, [None; 2]).unwrap();
                preview.wanted.set(Some(plan));
                let px = (1024. * zoom) as u32;
                assert_eq!(preview.display_metrics(), Some((px, px, zoom)));
                assert!(plan.region.height() < px);
            }
        }
    }

    #[test]
    fn zoom_and_pan_reuse_one_pending_task_and_return_to_cached_fit() {
        let doc = Document::parse(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000"/>"#,
        )
        .unwrap();
        let preview = Preview::new(doc, async_channel::bounded(1));
        let clip = area(0., 0., 500., 500.);
        let plan = |x, scale| {
            Plan::new(
                area(x, 0., 1000. * scale, 1000. * scale),
                clip,
                scale,
                1.,
                false,
                [None; 2],
            )
            .unwrap()
        };
        let fit = plan(0., 0.5);
        assert!(preview.request(Some(fit), None));
        assert!(preview.settle_until.get().is_none());
        preview
            .overview
            .set(Frame {
                plan: fit,
                tiles: vec![],
            })
            .ok()
            .unwrap();
        assert!(preview.request(Some(plan(0., 2.)), None));
        assert!(preview.settle_until.get().is_some());
        preview.task.replace(Some(gpui::Task::ready(())));
        for i in 1..=200 {
            let target = plan(-i as f32 * 5., 2.);
            assert!(!preview.request(Some(target), None));
            assert_eq!(preview.wanted.get(), Some(target));
        }
        assert!(!preview.request(Some(fit), Some(fit)));
        assert!(preview.task.borrow().is_none());
        assert!(preview.settle_until.get().is_none());
    }

    #[test]
    fn partial_edge_tiles_cover_the_viewport_and_keep_interior_tiles_aligned() {
        let clip = area(0., 0., 1280., 800.);
        let plan = Plan::new(
            area(-3456., -3696., 8192., 8192.),
            clip,
            8.,
            1.,
            true,
            [None; 2],
        )
        .unwrap();
        let visible = IntRect::from_xywh(3456, 3696, 1280, 800).unwrap();
        assert!(plan.region.contains(&visible));
        assert_eq!(plan.region.width(), 1536);
        let pixels = |r: IntRect| r.width() * r.height();
        assert_eq!(plan.tiles().map(pixels).sum::<u32>(), pixels(plan.region));
        assert_eq!(
            plan.tiles()
                .filter_map(|r| r.intersect(&visible))
                .map(pixels)
                .sum::<u32>(),
            pixels(visible)
        );
        assert!(plan.tiles().any(|r| r.left() == 4096 && r.width() == 512));
    }

    #[test]
    fn large_plain_svg_needs_only_one_viewport_texture() {
        let bounds = area(-3400., -3700., 8192., 8192.);
        let clip = area(0., 0., 1280., 800.);
        let plan = Plan::new(bounds, clip, 8., 1., false, [None; 2]).unwrap();
        assert_eq!(plan.tiles().count(), 1);
        assert_eq!(plan.region.width(), 1280 + 2 * 96);
        assert_eq!(plan.region.height(), 800 + 2 * 96);
        assert!(!plan.is_overview());
    }

    #[test]
    fn fit_covers_zoomed_view_and_can_be_reused_after_zooming_out() {
        let clip = area(0., 0., 1280., 800.);
        let bounds = area(256., 16., 768., 768.);
        let fit = Plan::new(bounds, clip, 0.75, 1., true, [None; 2]).unwrap();
        let zoom = Plan::new(
            area(-1408., -1648., 4096., 4096.),
            clip,
            4.,
            1.,
            true,
            [Some(fit), None],
        )
        .unwrap();
        assert!(fit.is_overview());
        assert!(!zoom.is_overview());
        assert!(fit.covers(zoom));
        assert!(!zoom.covers(fit));
        assert_eq!(
            Plan::new(bounds, clip, 0.75, 1., true, [Some(fit), Some(zoom)]),
            Some(fit)
        );
    }

    #[test]
    fn filtered_viewport_batches_glow_and_reuses_small_pans() {
        let bounds = area(-1408., -1648., 4096., 4096.);
        let make = |x, cached| {
            Plan::new(
                bounds,
                area(x, 0., 1280., 800.),
                4.,
                1.,
                true,
                [cached, None],
            )
            .unwrap()
        };
        let base = make(0., None);
        assert_eq!(base.tiles().count(), 1);
        assert_eq!(make(90., Some(base)), base);
        assert_ne!(make(110., Some(base)), base);
        let edge = make(-1408., None);
        assert_eq!(edge.region.left(), 0);
        assert_ne!(make(-1408., Some(base)), base);
    }

    #[test]
    fn max_zoom_uses_only_visible_tiles_at_native_dpi() {
        let bounds = area(-8192., -8192., 16384., 16384.);
        let clip = area(0., 0., 1024., 768.);
        let plan = Plan::new(bounds, clip, 32., 2., true, [None; 2]).unwrap();
        let visible = IntRect::from_xywh(16384, 16384, 2048, 1536).unwrap();
        assert!(plan.region.contains(&visible));
        let mut covered = 0;
        for rect in plan.tiles() {
            assert!(rect.width() <= TILE_EDGE as u32 && rect.height() <= TILE_EDGE as u32);
            let part = rect.intersect(&visible).unwrap();
            covered += part.width() * part.height();
        }
        assert_eq!(covered, 2048 * 1536);
        assert_ne!(
            plan,
            Plan::new(bounds, clip, 16., 2., true, [None; 2]).unwrap()
        );
        assert_eq!(
            Plan::new(
                bounds,
                area(9000., 9000., 40., 40.),
                32.,
                2.,
                true,
                [None; 2]
            ),
            None
        );
    }

    #[test]
    fn a_tile_at_fractional_zoom_matches_the_same_pixels_in_a_single_render() {
        let doc = Document::parse(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32">
          <rect x="11" y="12" width="25" height="7" fill="#ff0080" opacity=".5"/>
        </svg>"##,
        )
        .unwrap();
        let whole =
            Tile::render(&doc.tree, 1.25, IntRect::from_xywh(0, 0, 80, 40).unwrap()).unwrap();
        let right =
            Tile::render(&doc.tree, 1.25, IntRect::from_xywh(40, 0, 40, 40).unwrap()).unwrap();
        for y in 0..40 {
            for x in 0..40 {
                assert_eq!(pixel(&whole, x + 40, y), pixel(&right, x, y));
            }
        }
        let plan = Plan::new(
            area(0., 0., 64., 32.),
            area(0., 0., 64., 32.),
            1.25,
            1.25,
            false,
            [None; 2],
        )
        .unwrap();
        assert_eq!(plan.region, whole.rect);
        let frame = Frame {
            plan,
            tiles: vec![whole],
        };
        assert!(frame.find(plan, plan.region).is_some());
        assert!(
            frame
                .find(Plan { scale: 2., ..plan }, plan.region)
                .is_none()
        );
    }

    #[test]
    fn svg_preview_rejects_bad_input() {
        assert!(matches!(Document::parse(b"<svg"), Err(Problem::Invalid)));
        assert!(matches!(
            Document::parse(&[0x1f, 0x8b]),
            Err(Problem::Unsupported)
        ));
        assert!(matches!(
            Document::parse(
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="1000001" height="3"/>"#
            ),
            Err(Problem::TooLarge)
        ));
    }
}
