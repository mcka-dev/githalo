//! Keep the list's own layout and focus tree. Paint the track at viewport coordinates,
//! outside the scrolling content, after GPUI has computed the current scroll range.
use super::{ListScrollbar, VerticalScroll, compute_vscroll_thumb_geometry};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, Interactivity, LayoutId, List, ListState, Pixels, ScrollHandle, Stateful,
    StyleRefinement, UniformList, UniformListScrollHandle, Window, div, point, prelude::*, px,
    size,
};

pub(in crate::ui) const WIDTH: Pixels = px(12.);

pub(in crate::ui) trait Scrollable: Element + Styled {
    type Handle: VerticalScroll;

    fn track_scrollbar(self, scroll: &Self::Handle) -> ScrollFrame<Self> {
        ScrollFrame::new(self, Some(scroll.clone()))
    }

    fn bind(
        self,
        scroll: &mut Option<Self::Handle>,
        id: &GlobalElementId,
        window: &mut Window,
    ) -> Self;

    fn scrollable_y(mut self) -> ScrollFrame<Self>
    where
        Self::Handle: Default,
    {
        self.style().overflow.y = Some(gpui::Overflow::Scroll);
        ScrollFrame::new(self, None)
    }
}

impl Scrollable for UniformList {
    type Handle = UniformListScrollHandle;

    fn bind(
        self,
        scroll: &mut Option<Self::Handle>,
        id: &GlobalElementId,
        window: &mut Window,
    ) -> Self {
        self.track_scroll(scroll.get_or_insert_with(|| stored(id, window)))
    }
}

impl Scrollable for Stateful<Div> {
    type Handle = ScrollHandle;

    fn bind(
        self,
        scroll: &mut Option<Self::Handle>,
        id: &GlobalElementId,
        window: &mut Window,
    ) -> Self {
        self.track_scroll(scroll.get_or_insert_with(|| stored(id, window)))
    }
}

impl Scrollable for List {
    type Handle = ListState;

    fn bind(self, _: &mut Option<Self::Handle>, _: &GlobalElementId, _: &mut Window) -> Self {
        self
    }
}

pub(in crate::ui) struct ScrollFrame<E: Scrollable> {
    id: ElementId,
    body: Option<E>,
    scroll: Option<E::Handle>,
}

impl<E: Scrollable> ScrollFrame<E> {
    fn new(body: E, scroll: Option<E::Handle>) -> Self {
        let id = body.id().unwrap_or_else(|| "variable-list".into());
        Self {
            id,
            body: Some(body),
            scroll,
        }
    }
}

fn stored<T: Clone + Default + 'static>(id: &GlobalElementId, window: &mut Window) -> T {
    window.with_element_state(id, |state: Option<T>, _| {
        let state = state.unwrap_or_default();
        (state.clone(), state)
    })
}

impl<E: Scrollable> Styled for ScrollFrame<E> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.body.as_mut().unwrap().style()
    }
}

impl<E: Scrollable + InteractiveElement> InteractiveElement for ScrollFrame<E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.body.as_mut().unwrap().interactivity()
    }
}

impl<E: Scrollable + StatefulInteractiveElement> StatefulInteractiveElement for ScrollFrame<E> {}

impl<E: Scrollable + ParentElement> ParentElement for ScrollFrame<E> {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.body.as_mut().unwrap().extend(children);
    }
}

impl<E: Scrollable> Element for ScrollFrame<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut body = self
            .body
            .take()
            .unwrap()
            .bind(&mut self.scroll, id.unwrap(), window);
        let inset = body
            .style()
            .padding
            .right
            .unwrap_or_default()
            .to_pixels(px(0.).into(), window.rem_size());
        let mut body = body.pr(inset.max(WIDTH)).into_any_element();
        (body.request_layout(window, cx), body)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        body.prepaint(window, cx);
        let height = f32::from(bounds.size.height);
        let scroll = self.scroll.as_ref()?;
        let (y, max, viewport, _) = scroll.metrics(height);
        if bounds.size.width < WIDTH
            || compute_vscroll_thumb_geometry(y, max, viewport, height).is_none()
        {
            scroll.set_dragging(false);
            return None;
        }
        let bar: ListScrollbar = stored(id?, window);
        let mut track = bar
            .render(
                div().id("vertical-scrollbar").size_full().occlude(),
                scroll.clone(),
                |_, _| {},
                |_| None,
            )
            .into_any_element();
        track.prepaint_as_root(
            point(bounds.right() - WIDTH, bounds.top()),
            size(
                AvailableSpace::Definite(WIDTH),
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        Some(track)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        body: &mut AnyElement,
        track: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        body.paint(window, cx);
        if let Some(track) = track {
            track.paint(window, cx);
        }
    }
}
