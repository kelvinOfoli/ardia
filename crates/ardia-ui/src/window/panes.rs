use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ardia_state::tabs::Tab;
use ardia_state::windows::BrowserWindow;
use ardia_state::{BrowserState, TabId};
use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, Entity, EntityId, FocusHandle,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels, Render,
    StyleRefinement, Styled, Window, div, prelude::*,
};

use crate::host::UiHost;
use crate::look::Look;
use crate::msg::Emit;
use crate::plugins::model::PageBarMatch;
use crate::primitives::text_input::TextInput;
use crate::scale::px;
use crate::sidebar::model::Sections;
use crate::window::chrome::{Chrome, ChromeUi};
use crate::window::layout::{ChromeLayout, Rect};

pub struct ChromeProps {
    state: Arc<BrowserState>,
    window: Arc<BrowserWindow>,
    look: Look,
    layout: ChromeLayout,
    emit: Emit,
    host: Arc<dyn UiHost>,
    ui: ChromeUi,
    active: Option<Arc<Tab>>,
    rename_input: Entity<TextInput>,
    sections: Rc<Sections>,
    toast_focus: Option<[FocusHandle; 2]>,
}

pub struct ChromeSource<'a> {
    pub state: &'a Arc<BrowserState>,
    pub window: &'a Arc<BrowserWindow>,
    pub sections: &'a Rc<Sections>,
    pub chrome: &'a Chrome<'a>,
}

impl ChromeProps {
    fn of(source: &ChromeSource) -> Self {
        let c = source.chrome;
        ChromeProps {
            state: Arc::clone(source.state),
            window: Arc::clone(source.window),
            look: c.look.clone(),
            layout: *c.layout,
            emit: c.emit.clone(),
            host: Arc::clone(c.host),
            ui: c.ui.clone(),
            active: c.active.cloned(),
            rename_input: c.rename_input.clone(),
            sections: Rc::clone(source.sections),
            toast_focus: c.toast_focus.cloned(),
        }
    }

    fn matches(&self, source: &ChromeSource) -> bool {
        let c = source.chrome;
        Arc::ptr_eq(&self.state, source.state)
            && Arc::ptr_eq(&self.window, source.window)
            && Rc::ptr_eq(&self.sections, source.sections)
            && self.layout == *c.layout
            && self.ui == *c.ui
            && match (&self.active, c.active) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.look.same(c.look)
    }

    pub fn chrome(&self) -> Chrome<'_> {
        Chrome {
            state: &self.state,
            window: &self.window,
            look: &self.look,
            p: &self.look.p,
            layout: &self.layout,
            emit: &self.emit,
            host: &self.host,
            ui: &self.ui,
            active: self.active.as_ref(),
            rename_input: &self.rename_input,
            sections: &self.sections,
            toast_focus: self.toast_focus.as_ref(),
        }
    }
}

pub trait PaneSpec: PartialEq + Clone + 'static {}

impl<T: PartialEq + Clone + 'static> PaneSpec for T {}

pub struct Pane<S: PaneSpec> {
    props: Option<(Rc<ChromeProps>, S)>,
    draw: fn(&Chrome, &S, &mut Window, &mut App) -> AnyElement,
    renders: u64,
    id: Option<EntityId>,
}

impl<S: PaneSpec> Pane<S> {
    fn new(draw: fn(&Chrome, &S, &mut Window, &mut App) -> AnyElement) -> Self {
        Pane {
            props: None,
            draw,
            renders: 0,
            id: None,
        }
    }

    fn accept(&mut self, source: &ChromeSource, spec: &S) -> bool {
        let same = self
            .props
            .as_ref()
            .is_some_and(|(props, old)| old == spec && props.matches(source));
        if !same {
            self.props = Some((Rc::new(ChromeProps::of(source)), spec.clone()));
        }
        !same
    }
}

impl<S: PaneSpec> Render for Pane<S> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = cx.entity_id();
        self.id = Some(pane);
        self.renders += 1;
        let stamp = self.renders;
        let body = drawing_in(pane, || {
            self.props.as_ref().map(|(props, spec)| {
                crate::window::parts::building_in(pane, props, stamp, || {
                    (self.draw)(&props.chrome(), spec, window, cx)
                })
            })
        });
        PaneScope {
            pane,
            child: div().size_full().children(body).into_any_element(),
        }
    }
}

fn drawing_in<R>(pane: EntityId, f: impl FnOnce() -> R) -> R {
    let previous = DRAWING_PANE.with(|drawing| drawing.replace(Some(pane)));
    let result = f();
    DRAWING_PANE.with(|drawing| drawing.set(previous));
    result
}

struct PaneScope {
    pane: EntityId,
    child: AnyElement,
}

impl Element for PaneScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child = &mut self.child;
        (
            drawing_in(self.pane, || child.request_layout(window, cx)),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let child = &mut self.child;
        drawing_in(self.pane, || child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        drawing_in(self.pane, || child.paint(window, cx));
    }
}

impl<S: PaneSpec> Drop for Pane<S> {
    fn drop(&mut self) {
        if let Some(pane) = self.id {
            crate::window::parts::forget(pane);
        }
    }
}

pub struct PaneSlot<S: PaneSpec> {
    entity: Entity<Pane<S>>,
    notified: bool,
    live: bool,
    _stir_watch: gpui::Subscription,
}

impl<S: PaneSpec> PaneSlot<S> {
    pub fn new<V: 'static>(
        draw: fn(&Chrome, &S, &mut Window, &mut App) -> AnyElement,
        cx: &mut Context<V>,
    ) -> Self {
        let entity = cx.new(|_| Pane::new(draw));
        let pane = entity.entity_id();
        let _stir_watch = cx.observe(&entity, move |_, _, _| note_stirred(pane));
        PaneSlot {
            entity,
            notified: false,
            live: false,
            _stir_watch,
        }
    }

    pub fn set_live(&mut self, live: bool) {
        self.live = live;
    }

    pub fn id(&self) -> EntityId {
        self.entity.entity_id()
    }

    pub fn invalidate(&mut self, cx: &mut App) {
        self.notified = true;
        crate::window::parts::invalidate(self.entity.entity_id(), cx);
        cx.notify(self.entity.entity_id());
    }

    pub fn place(&mut self, source: &ChromeSource, spec: &S, cx: &mut App) -> AnyElement {
        let changed = self.entity.update(cx, |pane, _| pane.accept(source, spec));
        let notified = std::mem::take(&mut self.notified);
        let live = self.live && crate::window::parts::active(self.entity.entity_id());
        crate::window::parts::note_live(self.entity.entity_id(), live);
        let stirred = take_stirred(self.entity.entity_id());
        let fresh = live || stirred || (changed && !notified);
        let view = if fresh {
            self.entity.clone().into_any_element()
        } else {
            self.entity
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element()
        };
        div().absolute().inset_0().child(view).into_any_element()
    }
}

thread_local! {
    static STIRRED: RefCell<std::collections::HashSet<EntityId>> = RefCell::new(std::collections::HashSet::new());
}

pub fn note_stirred(pane: EntityId) {
    STIRRED.with(|stirred| stirred.borrow_mut().insert(pane));
}

fn take_stirred(pane: EntityId) -> bool {
    STIRRED.with(|stirred| stirred.borrow_mut().remove(&pane))
}

thread_local! {
    static DRAWING_PANE: Cell<Option<EntityId>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Redraw {
    pane: Option<EntityId>,
    part: Option<EntityId>,
    keeps_parts: bool,
}

pub fn redraw_here() -> Redraw {
    Redraw {
        pane: DRAWING_PANE.with(Cell::get),
        part: None,
        keeps_parts: false,
    }
}

pub fn redraw_part() -> Redraw {
    Redraw {
        pane: DRAWING_PANE.with(Cell::get),
        part: crate::window::parts::drawing_part(),
        keeps_parts: true,
    }
}

impl Redraw {
    pub fn run(self, window: &mut Window, cx: &mut App) {
        if let Some(pane) = self.pane {
            crate::window::parts::note_activity(pane);
        }
        match (self.part, self.pane) {
            (Some(part), _) => cx.notify(part),
            (None, Some(pane)) => {
                if !self.keeps_parts {
                    crate::window::parts::invalidate(pane, cx);
                }
                cx.notify(pane)
            }
            (None, None) => window.refresh(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct SidebarSpec {
    pub rect: Rect,
}

pub fn draw_sidebar(c: &Chrome, spec: &SidebarSpec, _: &mut Window, _: &mut App) -> AnyElement {
    crate::sidebar::docked_sidebar(c, spec.rect)
}

#[derive(Clone, PartialEq)]
pub struct CardSpec {
    pub card: Rect,
    pub toolbar_row: f32,
    pub bookmarks_bar: f32,
    pub share_bar: f32,
    pub developer_bar: bool,
    pub page_bar: Option<PageBarMatch>,
    pub sidebar_toggle: bool,
    pub share_tab: Option<TabId>,
}

pub fn draw_card(c: &Chrome, spec: &CardSpec, window: &mut Window, cx: &mut App) -> AnyElement {
    let card = spec.card;
    let toolbar_row = spec.toolbar_row;
    let bookmarks_bar = spec.bookmarks_bar;
    let share_bar = spec.share_bar;
    div()
        .id("content-card")
        .debug_selector(|| "content-card".into())
        .absolute()
        .left(px(card.x))
        .top(px(card.y))
        .w(px(card.w))
        .h(px(card.h))
        .rounded(px(c.layout.frame.radius))
        .map(|this| crate::content::split_view::card_fill(this, c, card, c.p.card))
        .when(toolbar_row > 0.0, |this| {
            this.child(match (c.active, &spec.page_bar) {
                (Some(tab), _) if spec.developer_bar => {
                    crate::content::developer_bar::developer_bar(c, tab, card.w)
                }
                (Some(tab), Some(bar)) => crate::plugins::page_bar::page_bar(c, tab, bar, card.w),
                _ => {
                    let feed = crate::content::toolbar_extensions::feed_from_host(
                        c.host.as_ref(),
                        &c.window.id,
                        c.active.map(|tab| &tab.id),
                    );
                    crate::content::toolbar::toolbar(c, card, spec.sidebar_toggle, &feed)
                }
            })
        })
        .when(bookmarks_bar > 0.0, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(toolbar_row))
                    .w(px(card.w))
                    .h(px(bookmarks_bar))
                    .child(crate::bookmarks_bar::bookmarks_bar(c, card.w, window, cx)),
            )
        })
        .when(share_bar > 0.0, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(toolbar_row + bookmarks_bar))
                    .w(px(card.w))
                    .h(px(share_bar))
                    .overflow_hidden()
                    .children(
                        spec.share_tab
                            .as_ref()
                            .and_then(|tab| crate::media::share::share_bar(c, tab)),
                    ),
            )
        })
        .into_any_element()
}
