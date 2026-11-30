pub mod away_title;
pub mod clean_up_upsell;
pub mod clear_divider;
pub mod completed_footer;
pub mod dock_drag;
pub mod drag;
pub mod drag_motion;
pub mod drag_profiles;
pub mod edge_peek;
pub mod folders;
pub mod footer;
pub mod group_list;
pub mod header;
pub mod hover_card;
pub mod hover_wake;
pub mod icon_picker;
pub mod list_motion;
pub mod live_folders;
pub mod model;
pub mod motion_clock;
pub mod mouse_buttons;
pub mod overflow_menu;
pub mod pager;
pub mod paint_log;
pub mod peek_backdrop;
pub mod pinned_grid;
pub mod resize;
pub mod row_look;
pub mod scroll_edge;
pub mod scroll_hold;
pub mod search_tabs;
pub mod selected_pill;
pub mod sort_tabs;
pub mod split_rules;
pub mod strip_counts;
pub mod strip_drag;
pub mod strip_hover;
pub mod strip_layout;
pub mod strip_modes;
pub mod strip_motion;
pub mod tab_row;
pub mod tab_strip;
pub mod tab_switcher;
pub mod tidy_tabs;
pub mod tile_letters;
pub mod update_button;

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use crate::scale::px;
use ardia_state::ProfileId;
use ardia_state::windows::WindowKind;
use ardia_theme::layout::sidebar;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, MouseButton, ParentElement, Pixels, ScrollDelta, SharedString, Styled, TouchPhase,
    Window, div, prelude::*,
};

use crate::msg::{MenuTarget, Msg};
use crate::primitives::icons::Icon;
use crate::sidebar::footer::{footer, footer_height, footer_moving};
use crate::sidebar::header::header;
use crate::sidebar::pager::{Phase, with_pager};
use crate::sidebar::scroll_edge::{
    EDGE_INSET, edge_line, hidden_below, scrolled_past_top, span_of, toolbar_edge_lift,
};
use crate::window::chrome::Chrome;
use crate::window::layout::{ARC_FIELD_GAP, ARC_FIELD_ROW, Rect};

pub use crate::sidebar::footer::{
    FOOTER_BOTTOM_GAP, SWITCHER_ICON, SWITCHER_ICON_CELL, SwitcherLevels, switcher_band_top,
    switcher_cell, switcher_levels,
};

pub const LIGHTS_RESERVE: f32 = header::INDICATOR_X;
pub const PROFILE_NAME_MIN: f32 = sidebar::PROFILE_NAME_MIN_TRUNCATED;
pub const DOCK_SHARE: f32 = 0.4;
pub const DOCK_SLACK: f32 = 12.0;
pub const DOCKED_ROW_PAD: f32 = 6.0;
pub const DOCKED_LIST_PAD: f32 = 24.0;
pub const TILES_TO_LIST: f32 = 6.0;
pub const DOCKED_TILES_GAP: f32 = 6.0;
pub const FIELD_RADIUS: f32 = 10.0;
pub const FIELD_BORDER: f32 = 0.5;
pub const FIELD_PLACEHOLDER: &str = "Search or enter address";
pub const FIELD_CONTROL_BOX: f32 = 24.0;
pub const FIELD_CONTROL_INSET: f32 = (ARC_FIELD_ROW - FIELD_CONTROL_BOX) / 2.0;
pub const FIELD_TEXT_GAP: f32 = 6.0;
pub const FIELD_TEXT_ALONE: f32 = 10.0;
pub const FIELD_TRAIL_FADE: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldButtons {
    pub leading: bool,
    pub site_controls: bool,
    pub page: bool,
}

pub fn field_buttons(always: bool, hovered: bool, insecure: bool) -> FieldButtons {
    let shown = always || hovered;
    FieldButtons {
        leading: always || insecure,
        site_controls: shown && !always && !insecure,
        page: shown,
    }
}

pub fn grid_height(count: usize, inner_width: f32, balanced: bool) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let (columns, _) = pinned_grid::pin_grid(count, inner_width, balanced);
    let rows = count.div_ceil(columns.max(1)) as f32;
    rows * sidebar::pinned_tile_height() + (rows - 1.0) * sidebar::PINNED_TILE_GAP
}

pub fn tiles_fit_dock(
    count: usize,
    inner_width: f32,
    page_height: f32,
    top_gap: f32,
    balanced: bool,
) -> bool {
    if count == 0 || page_height <= 0.0 {
        return true;
    }
    let room = page_height * DOCK_SHARE - top_gap - EDGE_INSET - sidebar::SCROLL_EDGE_LINE;
    grid_height(count, inner_width, balanced) <= room
}

pub fn docked_after(docked: bool, slack: f32) -> bool {
    if docked {
        slack < 1.0
    } else {
        slack < DOCK_SLACK
    }
}

fn note_dock_change(docked: bool, folding: bool) {
    let consent = ardia_telemetry::consent::consent_now();
    let field = if docked {
        "sidebar_new_tab_docks"
    } else {
        "sidebar_new_tab_undocks"
    };
    ardia_telemetry::counts::add_for(consent.as_ref(), field, 1);
    if folding {
        ardia_telemetry::counts::add_for(consent.as_ref(), "sidebar_new_tab_fold_handoffs", 1);
    }
}

pub fn docked_footer() -> f32 {
    2.0 * DOCKED_ROW_PAD + sidebar::row_height()
}

pub fn dock_at_rest(docked: bool, viewport: f32, rows: f32) -> bool {
    let slack = if docked {
        viewport - DOCKED_LIST_PAD - rows - (sidebar::row_height() + sidebar::row_gap())
    } else {
        viewport - rows
    };
    docked_after(docked, slack.max(0.0))
}

pub fn dock_during(docked: bool, viewport: f32, rows: f32, folding: Option<f32>) -> bool {
    let rest = dock_at_rest(docked, viewport, rows + folding.unwrap_or(0.0));
    if folding.is_none() || rest == docked || docked {
        return rest;
    }
    viewport - rows <= DOCKED_ROW_PAD
}

pub fn visible_slots(position: f32, pages: usize) -> Vec<usize> {
    (0..pages)
        .filter(|slot| (*slot as f32 - position).abs() < 1.0)
        .collect()
}

thread_local! {
    static DOCKED: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    static LIST_OFFSETS: RefCell<HashMap<String, (f32, Instant)>> = RefCell::new(HashMap::new());
    static LIST_CADENCE: RefCell<ScrollCadence> = RefCell::new(ScrollCadence::default());
}

const NEW_SCROLL_GAP_MS: f32 = 250.0;
const STALL_GAP_MS: f32 = 34.0;
const FRAME_PACED_GAP_MS: f32 = 24.0;
const STEADY_PT_PER_MS: f32 = 0.2;

#[derive(Debug, Default)]
pub struct ScrollCadence {
    last: Option<(Instant, f32, String)>,
    steady: bool,
}

impl ScrollCadence {
    pub fn scrolled(&mut self, at: Instant, y: f32, list: &str) -> Option<&'static str> {
        let (gap, moved, same_list) = match &self.last {
            Some((when, seen, seen_list)) => (
                at.saturating_duration_since(*when).as_secs_f32() * 1000.0,
                (y - seen).abs(),
                seen_list == list,
            ),
            None => (f32::INFINITY, 0.0, false),
        };
        let was_steady = same_list && self.steady;
        self.steady =
            same_list && gap > 0.0 && gap <= FRAME_PACED_GAP_MS && moved / gap >= STEADY_PT_PER_MS;
        self.last = Some((at, y, list.to_owned()));
        if gap > NEW_SCROLL_GAP_MS {
            Some("sidebar_scrolls")
        } else if gap > STALL_GAP_MS && was_steady {
            Some("sidebar_scroll_stalls")
        } else {
            None
        }
    }
}

pub(crate) fn forget_window(window: &str) {
    scroll_hold::forget_window(window);
    DOCKED.with(|m| crate::window::forget::drop_window_keys(&mut m.borrow_mut(), window));
    LIST_OFFSETS.with(|m| crate::window::forget::drop_window_keys(&mut m.borrow_mut(), window));
}

#[cfg(test)]
pub(crate) fn kept_for(window: &str) -> Vec<(&'static str, usize)> {
    let mut kept = scroll_hold::kept_for(window);
    kept.extend([
        (
            "sidebar::DOCKED",
            DOCKED.with(|m| crate::window::forget::count_window_keys(&m.borrow(), window)),
        ),
        (
            "sidebar::LIST_OFFSETS",
            LIST_OFFSETS.with(|m| crate::window::forget::count_window_keys(&m.borrow(), window)),
        ),
    ]);
    kept
}

pub const SCROLL_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

fn list_scrolling(window: &str, key: &str, offset: f32, now: Instant) -> bool {
    LIST_OFFSETS.with(|offsets| {
        let mut offsets = offsets.borrow_mut();
        match offsets.get_mut(key) {
            Some((seen, moved)) => {
                if (*seen - offset).abs() > f32::EPSILON {
                    *seen = offset;
                    *moved = now;
                    scroll_hold::note_scrolled(window, now);
                    if let Some(field) =
                        LIST_CADENCE.with(|c| c.borrow_mut().scrolled(now, offset, key))
                    {
                        ardia_telemetry::counts::count(field);
                    }
                }
                now.duration_since(*moved) < SCROLL_SETTLE
            }
            None => {
                offsets.insert(
                    key.to_owned(),
                    (offset, now.checked_sub(SCROLL_SETTLE).unwrap_or(now)),
                );
                false
            }
        }
    })
}

pub(crate) struct Frames(pub bool);

impl Element for Frames {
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
        let style = gpui::Style {
            position: gpui::Position::Absolute,
            ..gpui::Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        if self.0 {
            window.request_animation_frame();
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

pub fn sidebar_address_field(c: &Chrome) -> AnyElement {
    address_field(c)
}

fn address_field(c: &Chrome) -> AnyElement {
    let p = *c.p;
    let empty = c.active.is_none_or(|tab| tab.url.is_empty());
    div()
        .id("arc-address")
        .debug_selector(|| "arc-address".into())
        .on_scroll(crate::window::page_overlays::tab_swipe_handler(
            c.emit,
            c.state.settings.swipe_between_tabs,
            crate::window::page_overlays::SwipeSurface::SidebarField,
        ))
        .flex_none()
        .h(px(ARC_FIELD_ROW))
        .mb(px(ARC_FIELD_GAP))
        .relative()
        .rounded(px(FIELD_RADIUS))
        .map(|this| {
            if c.look.glass {
                this.group(crate::primitives::glass_states::GLASS_CONTROL_GROUP)
                    .child(crate::primitives::glass_states::stateful_glass(
                        c.look,
                        FIELD_RADIUS,
                        crate::primitives::glass_states::GlassStates::HOVER_ONLY,
                        crate::primitives::glass_states::GlassBacking::Native,
                    ))
            } else {
                this.bg(p.pinned_resting)
                    .border(px(FIELD_BORDER))
                    .border_color(p.pinned_resting_stroke)
                    .hover(move |style| style.bg(p.tab_hover))
            }
        })
        .when_some(c.active.filter(|_| !empty), |this, tab| {
            this.child(field_load(c, tab))
        })
        .flex()
        .items_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(c.emit.click(Msg::OpenCommandPanel {
            new_tab: false,
            text: None,
        }))
        .map(|this| {
            if empty {
                this.pl(px(12.0))
                    .on_hover({
                        let emit = c.emit.clone();
                        move |hovered, window, cx| emit.send(Msg::UrlHover(*hovered), window, cx)
                    })
                    .child(
                        div()
                            .ml(px(-2.0))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(crate::primitives::tokens::type_size::body()))
                            .text_color(p.placeholder)
                            .child(SharedString::new_static(FIELD_PLACEHOLDER)),
                    )
                    .children(empty_field_extensions(c))
            } else {
                this.pr(px(FIELD_CONTROL_INSET))
                    .on_hover({
                        let emit = c.emit.clone();
                        move |hovered, window, cx| emit.send(Msg::UrlHover(*hovered), window, cx)
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let emit = c.emit.clone();
                        let tab = c.active.map(|t| t.id.clone());
                        move |event, window, cx| {
                            cx.stop_propagation();
                            if let Some(tab) = tab.clone() {
                                emit.send(
                                    Msg::Menu(Some((
                                        MenuTarget::UrlBar(tab, None),
                                        event.position,
                                    ))),
                                    window,
                                    cx,
                                );
                            }
                        }
                    })
                    .children(field_page(c))
            }
        })
        .children(drag::pin_field_zone(c))
        .into_any_element()
}

pub fn field_load_width(sidebar_width: f32) -> f32 {
    (sidebar_width - 2.0 * sidebar::INSET).max(0.0)
}

fn empty_field_extensions(c: &Chrome) -> Option<AnyElement> {
    let tab = c.active?;
    if !crate::content::toolbar::sidebar_field_extensions_shown(c, c.ui.url_hover) {
        return None;
    }
    let row = crate::content::toolbar::sidebar_field_extensions(
        c,
        tab,
        field_load_width(c.layout.sidebar_width),
        Some("empty_tab_sidebar_extension_presses"),
    )?;
    Some(
        div()
            .flex_none()
            .pr(px(ardia_theme::tokens::space::XS))
            .child(row)
            .into_any_element(),
    )
}

fn field_load(c: &Chrome, tab: &ardia_state::tabs::Tab) -> AnyElement {
    let border = if c.look.glass { 0.0 } else { FIELD_BORDER };
    let width = field_load_width(c.layout.sidebar_width);
    div()
        .debug_selector(|| "sidebar-field-load".into())
        .absolute()
        .top(px(-border))
        .left(px(-border))
        .w(px(width))
        .h(px(ARC_FIELD_ROW))
        .child(crate::content::load_fill::FieldLoadFill {
            id: ElementId::Name(SharedString::from(format!("sidebar-field-load:{}", tab.id))),
            loading: tab.live.loading,
            progress: tab.live.progress,
            width,
            height: ARC_FIELD_ROW,
            color: crate::content::toolbar::field_load_color(c),
            radius: FIELD_RADIUS,
        })
        .into_any_element()
}

fn field_control(
    c: &Chrome,
    id: &'static str,
    glyph: Icon,
    active: bool,
    tip: SharedString,
    msg: Msg,
) -> AnyElement {
    let p = c.p;
    crate::primitives::controls::IconButton::new(id, glyph, p)
        .square(FIELD_CONTROL_BOX, FIELD_RADIUS - FIELD_CONTROL_INSET)
        .glyph(13.0)
        .toggled(active.then_some(p.toolbar_pressed))
        .tooltip(tip, p)
        .on_click({
            let emit = c.emit.clone();
            let opens_site = !active
                && matches!(
                    msg,
                    Msg::TogglePopover(ardia_state::windows::Popover::SiteControls)
                );
            move |_, window, cx| {
                if opens_site {
                    ardia_telemetry::counts::count("site_controls_opens_from_sidebar_field");
                }
                emit.send(msg.clone(), window, cx);
            }
        })
        .into_any_element()
}

fn field_page(c: &Chrome) -> Vec<AnyElement> {
    let Some(tab) = c.active else {
        return Vec::new();
    };
    let p = *c.p;
    let site_open = matches!(
        c.window.chrome.popover,
        Some(ardia_state::windows::Popover::SiteControls)
    );
    let hovered = c.ui.url_hover || site_open;
    let insecure = matches!(
        tab.live.security,
        ardia_state::tabs::SecurityState::Insecure | ardia_state::tabs::SecurityState::Dangerous
    );
    let always =
        c.state.settings.address_bar_buttons == ardia_state::settings::AddressBarButtons::Always;
    let shown = field_buttons(always, hovered, insecure);
    let host = crate::content::toolbar::page_host_label(&tab.url);
    let trail = crate::content::toolbar::url_trail(
        &tab.url,
        &tab.display_title(),
        hovered,
        c.state.settings.show_full_url,
    );
    let site = Msg::TogglePopover(ardia_state::windows::Popover::SiteControls);
    let mut out = Vec::new();
    if shown.leading {
        out.push(
            div()
                .ml(px(FIELD_CONTROL_INSET))
                .child(field_control(
                    c,
                    "field-site",
                    if insecure {
                        Icon::LockWarning
                    } else {
                        Icon::Sliders
                    },
                    site_open,
                    SharedString::new_static(if insecure {
                        "Connection is not secure"
                    } else {
                        "Site Controls"
                    }),
                    site.clone(),
                ))
                .into_any_element(),
        );
    }
    out.push(
        div()
            .flex_1()
            .min_w_0()
            .pl(px(if shown.leading {
                FIELD_TEXT_GAP
            } else {
                FIELD_TEXT_ALONE
            }))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_shrink(1.0)
                    .min_w_0()
                    .truncate()
                    .text_size(px(crate::primitives::tokens::type_size::body()))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.text)
                    .child(SharedString::from(host)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml(px(-2.0))
                    .h(px(18.0))
                    .flex()
                    .child(
                        crate::primitives::fade_label::fade_label(trail, p.text_secondary, 13.0)
                            .fade_width(FIELD_TRAIL_FADE),
                    ),
            )
            .into_any_element(),
    );
    if shown.page {
        let bookmarks = c.state.settings.show_bookmarks;
        let bookmarked = bookmarks
            && c.state
                .bookmarks_of(&tab.profile_id)
                .is_some_and(|tree| tree.find_url(&tab.url).is_some());
        out.push(if bookmarks {
            field_control(
                c,
                "field-bookmark",
                if bookmarked {
                    Icon::BookmarkFill
                } else {
                    Icon::Bookmark
                },
                false,
                if bookmarked {
                    SharedString::new_static("Remove Bookmark")
                } else {
                    crate::content::find_bar::with_shortcut(
                        "Bookmark This Page",
                        crate::keybindings::hint(c.state, "bookmarkPage"),
                    )
                },
                Msg::command("bookmarkPage"),
            )
        } else {
            field_control(
                c,
                "field-copy",
                Icon::Link,
                false,
                crate::content::find_bar::with_shortcut(
                    "Copy URL",
                    crate::keybindings::hint(c.state, "copyUrl"),
                ),
                Msg::command("copyUrl"),
            )
        });
    }
    if shown.site_controls {
        out.push(field_control(
            c,
            "field-site-trailing",
            Icon::Sliders,
            site_open,
            SharedString::new_static("Site Controls"),
            site,
        ));
    }
    if crate::content::toolbar::sidebar_field_extensions_shown(c, hovered)
        && let Some(row) = crate::content::toolbar::sidebar_field_extensions(
            c,
            tab,
            field_load_width(c.layout.sidebar_width),
            None,
        )
    {
        out.push(row);
    }
    out
}

fn rows(
    c: &Chrome,
    sections: &model::Sections,
    profile: &ProfileId,
    inline_new_tab: bool,
    tiles_above: Option<bool>,
    list: (&str, &gpui::ScrollHandle),
) -> AnyElement {
    let clearable = sections.unpinned.len();
    let pinned = live_folders::pinned_list(c, profile, &sections.pinned, list);
    let pinned_rows = pinned.is_some();
    let show_divider = pinned_rows
        || !sections.pinned.is_empty()
        || live_folders::has_folders(profile)
        || (c.state.settings.show_clear_button && clearable > 0)
        || clear_divider::offers_tidy(c);
    div()
        .flex()
        .flex_col()
        .relative()
        .child(list_motion::origin_probe(
            c.window.id.as_str(),
            c.window.profile_id.as_str(),
        ))
        .when(pinned_rows, |this| {
            this.child(
                div()
                    .when(tiles_above == Some(false), |this| {
                        this.mt(px(TILES_TO_LIST))
                    })
                    .flex()
                    .flex_col()
                    .children(pinned),
            )
        })
        .child(drag::pinned_tail(c))
        .when(show_divider, |this| {
            let lift = tiles_above == Some(true) && !pinned_rows;
            this.child(
                div()
                    .when(lift, |this| this.mt(px(-DOCKED_TILES_GAP)))
                    .child(clear_divider::clear_divider(c, profile, clearable)),
            )
        })
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(sidebar::row_gap()))
                .child(list_motion::section_edge_probe(
                    c.window.id.as_str(),
                    c.window.profile_id.as_str(),
                    list_motion::SectionEdge::ListTop,
                ))
                .when(
                    inline_new_tab && new_tab_shown() && new_tab_at_top(c),
                    |this| this.child(tab_row::new_tab_row(c)),
                )
                .when(!sections.unpinned.is_empty(), |this| {
                    this.child(unpinned_rows(c, &sections.unpinned, list))
                })
                .when(
                    inline_new_tab && new_tab_shown() && !new_tab_at_top(c),
                    |this| this.child(tab_row::sliding_new_tab_row(c)),
                ),
        )
        .children(
            crate::plugins::overlays::mounted_sidebar(&c.window.id)
                .filter(|_| !c.window.profile_id.is_incognito()),
        )
        .into_any_element()
}

pub(crate) fn entry_key(entry: &model::Entry) -> SharedString {
    match entry {
        model::Entry::Tab { tab, .. } => SharedString::from(tab.id.as_str().to_owned()),
        model::Entry::Split { split, .. } => SharedString::from(format!("split:{}", split.id)),
        model::Entry::Group { group, .. } => SharedString::from(format!("group:{}", group.id)),
    }
}

pub(crate) fn active_entry_key(c: &Chrome) -> Option<SharedString> {
    c.active.map(|tab| entry_key_of(c, tab.id.as_str()))
}

fn outer_group_key(c: &Chrome, inner: &str) -> SharedString {
    let outer = ardia_state::groups::ancestors(&c.state.groups, inner)
        .pop()
        .map_or_else(|| inner.to_owned(), |g| g.as_str().to_owned());
    SharedString::from(format!("group:{outer}"))
}

pub(crate) fn entry_key_of(c: &Chrome, tab: &str) -> SharedString {
    let inner = ardia_state::groups::innermost_group_of(&c.state.groups, tab);
    let split = c.state.split_of(tab).filter(|_| {
        ardia_state::tidy::split_row_panes(c.state, &ardia_state::TabId::from(tab))
            .iter()
            .any(|pane| pane.as_str() == tab)
    });
    match (inner, split) {
        (Some(inner), _) => outer_group_key(c, inner.as_str()),
        (None, Some(split)) => SharedString::from(format!("split:{}", split.id)),
        (None, None) => SharedString::from(tab.to_owned()),
    }
}

#[derive(Default)]
pub(crate) struct MotionRows {
    pub(crate) tabs: Vec<ardia_state::TabId>,
    pub(crate) groups: Vec<ardia_state::GroupId>,
    pub(crate) keys: Vec<SharedString>,
}

impl MotionRows {
    pub(crate) fn holds(&self, entry: &model::Entry) -> bool {
        self.tabs.iter().any(|tab| model::entry_holds(entry, tab))
            || matches!(entry, model::Entry::Group { group, .. } if self.groups.contains(&group.id))
    }
}

pub(crate) fn motion_rows(c: &Chrome) -> MotionRows {
    let mut out = MotionRows::default();
    for row in drag_motion::rows_in_motion(c.window.id.as_str()) {
        if let Some(split) = drag::split_row_id(&row) {
            let panes = c
                .state
                .split(split)
                .map(|s| s.tab_ids())
                .unwrap_or_default();
            out.keys
                .extend(panes.first().map(|lead| entry_key_of(c, lead.as_str())));
            out.tabs.extend(panes);
        } else if let Some(group) = row.as_str().strip_prefix("~group:") {
            out.keys.push(outer_group_key(c, group));
            out.groups.push(ardia_state::GroupId::from(group));
        } else {
            out.keys.push(entry_key_of(c, row.as_str()));
            out.tabs.push(row);
        }
    }
    out
}

fn unpinned_rows(
    c: &Chrome,
    entries: &[model::Entry],
    (key, handle): (&str, &gpui::ScrollHandle),
) -> AnyElement {
    let window = c.window.id.as_str();
    let everything = drag::needs_every_row(window);
    let moving = motion_rows(c);
    let revision = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        c.sections.generation.hash(&mut hasher);
        sidebar::row_height().to_bits().hash(&mut hasher);
        sidebar::row_gap().to_bits().hash(&mut hasher);
        hasher.finish()
    };
    crate::primitives::virtual_list::virtual_list(
        SharedString::from(format!("sidebar-rows:{key}")),
        handle,
    )
    .items_with(revision, entries.len(), |ix| {
        crate::primitives::virtual_list::VirtualItem::new(
            entry_key(&entries[ix]),
            model::entry_height(c.state, window, &entries[ix]),
        )
    })
    .gap(sidebar::row_gap())
    .keep(active_entry_key(c))
    .keep(moving.keys)
    .render_all(everything)
    .scope(SharedString::from(window.to_owned()))
    .render(|ix, _| group_list::entry(c, &entries[ix]))
}

fn empty_area(c: &Chrome, key: &str, docked: bool) -> AnyElement {
    let emit = c.emit.clone();
    let menu = c.emit.clone();
    div()
        .id(SharedString::from(format!("sidebar-empty:{key}")))
        .debug_selector(|| "sidebar-empty".into())
        .flex_1()
        .min_h(px(if docked { 0.0 } else { 24.0 }))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if event.click_count == 2 {
                emit.send(Msg::command("newTab"), window, cx);
            } else {
                crate::sidebar::header::move_window_natively(window);
            }
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            menu.send(
                Msg::Menu(Some((MenuTarget::NewTab, event.position))),
                window,
                cx,
            )
        })
        .into_any_element()
}

pub fn pinned_shown() -> bool {
    !ardia_theme::theme_look::hides("pinned")
}

pub fn new_tab_shown() -> bool {
    !ardia_theme::theme_look::hides("newTab")
}

pub fn new_tab_at_top(c: &Chrome) -> bool {
    ardia_theme::theme_look::new_tab_at_top().unwrap_or(
        c.state.settings.new_tab_button_position == ardia_state::settings::Placement::Top,
    )
}

pub const GLOW_ROOM: f32 = 24.0;

pub fn list_glow_room(scrolled: bool, lift: f32, under_fixed_tiles: bool) -> f32 {
    let room = if scrolled { lift.max(0.0) } else { GLOW_ROOM };
    if under_fixed_tiles {
        room.min(TILES_TO_LIST)
    } else {
        room
    }
}

pub fn list_side_room(paging: bool) -> f32 {
    if paging { GLOW_ROOM } else { 0.0 }
}

fn edge_slot(line: Option<AnyElement>, top: f32) -> AnyElement {
    div()
        .flex_none()
        .h_0()
        .relative()
        .children(line.map(|line| {
            div()
                .absolute()
                .left(px(-sidebar::INSET))
                .right(px(-sidebar::INSET))
                .top(px(top))
                .child(line)
        }))
        .into_any_element()
}

fn page(c: &Chrome, profile: &ProfileId, page_height: f32) -> AnyElement {
    let sections = c.sections;
    let key = format!("{}:{profile}", c.window.id);
    let handle = scroll_edge::handle(&key);
    let span = span_of(&handle);
    let arc = c.layout.sidebar_field;
    let inner = (c.layout.sidebar_width - 2.0 * sidebar::INSET).max(0.0);
    let top_gap = if arc {
        0.0
    } else {
        c.layout.first_row_top - c.layout.header
    };
    let player_height = crate::media::sidebar_player::player_height(c, profile);
    let fixed = tiles_fit_dock(
        if pinned_shown() {
            folders::cell_count(&sections.tiles)
        } else {
            0
        },
        inner,
        page_height - player_height,
        top_gap,
        c.state.settings.balanced_top_apps,
    );
    let has_tiles = pinned_shown() && !sections.tiles.is_empty();
    let lift = if (has_tiles && fixed) || arc {
        0.0
    } else {
        toolbar_edge_lift(c.layout.header, c.layout.card.y, c.layout.toolbar)
    };
    let glow_room = list_glow_room(scrolled_past_top(span.offset), lift, has_tiles && fixed);
    let side_room = list_side_room(paging_index(c).is_some());
    let scrolling = list_scrolling(
        c.window.id.as_str(),
        &key,
        span.offset,
        crate::sidebar::motion_clock::now(),
    );
    if scrolling {
        crate::window::parts::note_building_activity();
    }
    let rows_height = handle
        .bounds_for_item(0)
        .map(|b| crate::scale::points(b.size.height));
    let was_docked = DOCKED.with(|d| d.borrow().get(&key).copied().unwrap_or(false));
    let folding = crate::sidebar::group_list::fold_deficit(c.state, c.window.id.as_str(), profile);
    let docked = !new_tab_at_top(c)
        && new_tab_shown()
        && match rows_height {
            Some(height) if span.viewport > 0.0 => {
                dock_during(was_docked, span.viewport - glow_room, height, folding)
            }
            _ => was_docked,
        };
    if docked != was_docked {
        DOCKED.with(|d| d.borrow_mut().insert(key.clone(), docked));
        if *profile == c.window.profile_id {
            note_dock_change(docked, folding.is_some());
        }
    }
    let floor = (folding.is_some() && !docked).then(|| {
        let bottom = handle.bounds().bottom()
            + if was_docked {
                crate::scale::px(docked_footer())
            } else {
                gpui::Pixels::ZERO
            };
        bottom - crate::scale::px(DOCKED_ROW_PAD + sidebar::row_height())
    });
    tab_row::set_new_tab_floor(&key, floor);
    let top_line = edge_line(c, format!("edge-top:{key}"), scrolled_past_top(span.offset));
    let bottom_line = edge_line(
        c,
        format!("edge-bottom:{key}"),
        hidden_below(span.offset, span.viewport, span.content),
    );
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(div().flex_none().h(px(top_gap.max(0.0))))
        .when(has_tiles && fixed, |this| {
            this.child(tile_grid(c, inner, TILES_TO_LIST))
                .child(div().flex_none().h(px(TILES_TO_LIST)))
        })
        .child(edge_slot(
            top_line,
            -(EDGE_INSET + sidebar::SCROLL_EDGE_LINE) - lift,
        ))
        .child(
            div()
                .id(SharedString::from(format!("sidebar-list:{key}")))
                .debug_selector(|| "sidebar-list".into())
                .flex_1()
                .min_h_0()
                .mx(px(-sidebar::INSET - side_room))
                .px(px(sidebar::INSET + side_room))
                .mt(px(-glow_room))
                .pt(px(glow_room))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&handle)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .children(drag::pin_slot_gap(c))
                        .when(has_tiles && !fixed, |this| {
                            this.child(crate::window::parts::inline_while(scrolling, || {
                                tile_grid(c, inner, 0.0)
                            }))
                        })
                        .child(crate::window::parts::inline_while(scrolling, || {
                            rows(
                                c,
                                sections,
                                profile,
                                !docked,
                                has_tiles.then_some(fixed),
                                (&key, &handle),
                            )
                        }))
                        .children(
                            (*profile == c.window.profile_id)
                                .then(|| clean_up_upsell::upsell(c))
                                .flatten(),
                        ),
                )
                .child(empty_area(c, &key, docked))
                .when(docked, |this| {
                    this.child(div().flex_none().h(px(DOCKED_LIST_PAD)))
                }),
        )
        .child(edge_slot(bottom_line, -sidebar::SCROLL_EDGE_LINE))
        .children(crate::media::sidebar_player::sidebar_player(
            c, profile, docked,
        ))
        .when(docked, |this| {
            this.child(
                div()
                    .flex_none()
                    .py(px(DOCKED_ROW_PAD))
                    .child(tab_row::new_tab_row(c)),
            )
        })
        .into_any_element()
}

fn tile_grid(c: &Chrome, inner: f32, floor: f32) -> AnyElement {
    let deps = (u64::from(inner.to_bits()) << 32) | u64::from(floor.to_bits());
    crate::window::parts::part(
        c,
        "pinned-grid",
        deps,
        tab_row::list_in_motion(c),
        move |c| pinned_grid::pinned_grid(c, &c.sections.tiles, inner, floor),
    )
}

pub(crate) fn page_active<'a>(
    c: &Chrome<'a>,
    profile: &ProfileId,
) -> Option<&'a std::sync::Arc<ardia_state::tabs::Tab>> {
    let window = c.window;
    let state = c.state;
    window
        .active_tab_ids
        .get(profile)
        .and_then(|id| state.tab(id.as_str()))
        .filter(|tab| tab.window_id == window.id)
}

fn paging_index(c: &Chrome) -> Option<usize> {
    if c.window.kind == WindowKind::Incognito {
        return None;
    }
    c.state
        .profile_order
        .iter()
        .position(|id| *id == c.window.profile_id)
}

fn pages(c: &Chrome, position: f32, index: Option<usize>, page_height: f32) -> AnyElement {
    let width = c.layout.sidebar_width;
    let current = c.window.profile_id.clone();
    let order = &c.state.profile_order;
    let slots: Vec<Option<usize>> = match index {
        Some(index) => {
            let visible = visible_slots(position, order.len());
            if visible.is_empty() {
                vec![Some(index)]
            } else {
                visible.into_iter().map(Some).collect()
            }
        }
        None => vec![None],
    };
    let children = slots.into_iter().filter_map(|slot| {
        let profile = match slot {
            Some(slot) => order.get(slot)?.clone(),
            None => current.clone(),
        };
        let offset = slot.map_or(0.0, |slot| (slot as f32 - position) * width);
        let body = if profile == current {
            page(c, &profile, page_height)
        } else {
            let other = model::shared_sections_for(c.state, c.window.id.as_str(), Some(&profile));
            let look = c.look.of_profile(c.state, &profile);
            let chrome = Chrome {
                sections: &other,
                active: page_active(c, &profile),
                look: &look,
                p: &look.p,
                ..*c
            };
            page(&chrome, &profile, page_height)
        };
        Some(
            div()
                .id(SharedString::from(format!("sidebar-page:{profile}")))
                .absolute()
                .top(px(GLOW_ROOM))
                .bottom_0()
                .left(px(offset))
                .w(px(width))
                .px(px(sidebar::INSET))
                .child(body)
                .into_any_element(),
        )
    });
    div()
        .id("sidebar-pages")
        .debug_selector(|| "sidebar-pages".into())
        .flex_1()
        .min_h_0()
        .relative()
        .mx(px(-sidebar::INSET))
        .mt(px(-GLOW_ROOM))
        .when(index.is_some(), |this| this.overflow_hidden())
        .children(children)
        .into_any_element()
}

pub(crate) fn swipe_handler(
    c: &Chrome,
    width: f32,
) -> impl Fn(&gpui::ScrollEvent, &mut Window, &mut App) + 'static {
    let emit = c.emit.clone();
    let window_id = c.window.id.clone();
    let order = c.state.profile_order.clone();
    let current = c.window.profile_id.clone();
    let enabled = c.window.kind != WindowKind::Incognito && order.len() > 1;
    let host = std::sync::Arc::clone(c.host);
    move |event, window, cx| {
        if !enabled {
            return;
        }
        let now = crate::sidebar::motion_clock::now();
        let index = order.iter().position(|id| *id == current).unwrap_or(0);
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(delta) => {
                (crate::scale::points(delta.x), crate::scale::points(delta.y))
            }
            ScrollDelta::Lines(lines) => (lines.x, lines.y),
        };
        if event.momentum_phase != gpui::ScrollPhase::None
            && event.gesture_phase == gpui::ScrollPhase::None
        {
            with_pager(window_id.as_str(), |pager| {
                if matches!(
                    event.momentum_phase,
                    gpui::ScrollPhase::Ended | gpui::ScrollPhase::Cancelled
                ) {
                    pager.momentum_ended();
                }
            });
            return;
        }
        let gesture = match event.gesture_phase {
            gpui::ScrollPhase::MayBegin => Some(Phase::Prepare),
            gpui::ScrollPhase::Began => Some(Phase::Started),
            gpui::ScrollPhase::Changed | gpui::ScrollPhase::Stationary => Some(Phase::Moved),
            gpui::ScrollPhase::Ended => Some(Phase::Ended),
            gpui::ScrollPhase::Cancelled => Some(Phase::Cancelled),
            gpui::ScrollPhase::None => match (event.delta, event.touch_phase) {
                (ScrollDelta::Pixels(_), TouchPhase::Started) => Some(Phase::Started),
                (ScrollDelta::Pixels(_), TouchPhase::Ended) => Some(Phase::Ended),
                (ScrollDelta::Pixels(_), TouchPhase::Moved)
                    if with_pager(window_id.as_str(), |pager| pager.tracking()) =>
                {
                    Some(Phase::Moved)
                }
                _ => None,
            },
        };
        let wheel = gesture.is_none();
        let lines = matches!(event.delta, ScrollDelta::Lines(_));
        let target = match gesture {
            Some(phase) => {
                let (outcome, moving) = with_pager(window_id.as_str(), |pager| {
                    let outcome =
                        pager.swipe_at(phase, dx, dy, width, order.len(), now, event.timestamp);
                    (outcome, pager.moving())
                });
                if outcome.detent {
                    host.haptic_alignment();
                }
                if moving || matches!(phase, Phase::Ended | Phase::Cancelled) {
                    window.refresh();
                }
                outcome.target
            }
            None => {
                if dx.abs() <= dy.abs() {
                    return;
                }
                with_pager(window_id.as_str(), |pager| pager.wheel(dx, lines, now)).and_then(
                    |step| {
                        let next = index as i64 + i64::from(step);
                        usize::try_from(next).ok().filter(|n| *n < order.len())
                    },
                )
            }
        };
        let Some(target) = target.filter(|target| *target != index) else {
            return;
        };
        let Some(profile) = order.get(target) else {
            return;
        };
        if wheel && lines {
            ardia_telemetry::counts::count("profile_wheel_line_pages");
        }
        with_pager(window_id.as_str(), |pager| {
            if wheel {
                pager.page_to(profile, target, now, true);
            } else {
                pager.note_switch(profile);
            }
        });
        emit.send(
            Msg::Store(ardia_state::Action::SwitchProfile {
                window: window_id.clone(),
                profile: profile.clone(),
            }),
            window,
            cx,
        );
        window.refresh();
    }
}

type SwipeHandler = std::rc::Rc<dyn Fn(&gpui::ScrollEvent, &mut Window, &mut App)>;

fn stray_gestures(window_key: String, swipe: SwipeHandler) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let window_key = window_key.clone();
                    let swipe = swipe.clone();
                    window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                        if !phase.bubble() || bounds.contains(&event.position) {
                            return;
                        }
                        let engaged = with_pager(&window_key, |pager| pager.engaged());
                        if engaged {
                            if crate::sidebar::pager::stray_phase(
                                event.gesture_phase,
                                event.touch_phase,
                            )
                            .is_none()
                            {
                                return;
                            }
                            let mut stray = event.clone();
                            if matches!(
                                stray.gesture_phase,
                                gpui::ScrollPhase::MayBegin | gpui::ScrollPhase::Began
                            ) {
                                stray.gesture_phase = gpui::ScrollPhase::Cancelled;
                            }
                            swipe(&stray, window, cx);
                        } else if event.gesture_phase == gpui::ScrollPhase::None
                            && matches!(
                                event.momentum_phase,
                                gpui::ScrollPhase::Ended | gpui::ScrollPhase::Cancelled
                            )
                        {
                            swipe(event, window, cx);
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}

pub fn sidebar_body(c: &Chrome) -> AnyElement {
    let now = crate::sidebar::motion_clock::now();
    let arc = c.layout.sidebar_field;
    let index = paging_index(c);
    let window_key = c.window.id.as_str().to_owned();
    let (position, pager_moving) = with_pager(&window_key, |pager| {
        let position = pager.sync(&c.window.profile_id, index, now);
        (position, pager.animating())
    });
    let field = if arc {
        ARC_FIELD_ROW + ARC_FIELD_GAP
    } else {
        0.0
    };
    let page_height = (c.layout.height - c.layout.header - field - footer_height(c)).max(0.0);
    let moving = pager_moving || footer_moving(&window_key, now);
    let swipe: SwipeHandler = std::rc::Rc::new(swipe_handler(c, c.layout.sidebar_width));
    mouse_buttons::switch_profiles(div().id("sidebar-body"), c)
        .size_full()
        .flex()
        .flex_col()
        .px(px(sidebar::INSET))
        .text_color(c.p.text)
        .on_scroll({
            let swipe = swipe.clone();
            move |event, window, cx| swipe(event, window, cx)
        })
        .can_drop({
            let key = window_key.clone();
            move |_, _, _| drag::live_drag(&key).is_some()
        })
        .on_drop({
            let drops = drag::DropContext::new(c);
            move |dropped: &crate::window::chrome::TabDrag, window, cx| {
                drops.drop(dropped, window, cx)
            }
        })
        .child(list_motion::pass_probe(&window_key))
        .child(stray_gestures(window_key, swipe))
        .child(header(c))
        .when(arc, |this| this.child(address_field(c)))
        .child(pages(c, position, index, page_height))
        .children(footer(c, position))
        .child(Frames(moving))
        .child(folders::folder_panel(
            c,
            &c.sections.tiles,
            c.layout.first_row_top,
        ))
        .children(drag::pin_slot_overlay(c))
        .into_any_element()
}

pub fn docked_sidebar(c: &Chrome, rect: Rect) -> AnyElement {
    drag::note_sidebar(c.window.id.as_str(), Some((rect.x, rect.w)));
    div()
        .id("sidebar")
        .debug_selector(|| "sidebar".into())
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .child(sidebar_body(c))
        .into_any_element()
}

pub const PEEK_SHADOW_Y: f32 = 6.0;
pub const PEEK_SHADOW_RADIUS: f32 = 20.0;

pub fn floating_sidebar(c: &Chrome, rect: Rect, window_active: bool) -> AnyElement {
    drag::note_sidebar(c.window.id.as_str(), Some((rect.x, rect.w)));
    let radius = c.layout.frame.peek.radius;
    let emit = c.emit.clone();
    let window_size = [c.layout.width, c.layout.height];
    let backdrop =
        peek_backdrop::peek_backdrop(&c.look.treatment, window_active, window_size, rect);
    let fallback = crate::primitives::theme_bridge::themed_fill(
        &c.look.treatment,
        window_size,
        crate::primitives::theme_bridge::vibrancy_under(c.look.dark),
    );
    let fades = !c.layout.sidebar_shows_address();
    let shown = c.layout.peek_shown();
    div()
        .id("peek-sidebar")
        .debug_selector(|| "peek-sidebar".into())
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(px(radius))
        .occlude()
        .shadow(vec![crate::primitives::controls::shadow(
            gpui::black().opacity(c.look.theme.roles.panel_shadow_opacity),
            PEEK_SHADOW_Y,
            PEEK_SHADOW_RADIUS,
        )])
        .when(fades, |this| this.opacity(shown).opacity_group())
        .on_hover(move |hovered, window, cx| emit.send(Msg::PeekHover(*hovered), window, cx))
        .child(
            gpui::visual_effect(backdrop.material)
                .id("peek-sidebar-backdrop")
                .debug_selector(|| "peek-sidebar-backdrop".into())
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .emphasized(true)
                .appearance(backdrop.appearance)
                .layers(backdrop.layers)
                .bg(fallback.under),
        )
        .child(sidebar_body(c))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .border(px(0.5))
                .border_color(crate::primitives::theme_bridge::hsla(
                    c.look.theme.roles.panel_border,
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn sidebar_scrolls_and_stalls_in_a_steady_scroll_are_counted_like_the_old_app() {
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut c = super::ScrollCadence::default();
        let steps: Vec<Option<&str>> = vec![
            c.scrolled(at(0), 0.0, "w:a"),
            c.scrolled(at(16), 10.0, "w:a"),
            c.scrolled(at(32), 20.0, "w:a"),
            c.scrolled(at(100), 30.0, "w:a"),
            c.scrolled(at(150), 31.0, "w:a"),
            c.scrolled(at(200), 32.0, "w:a"),
            c.scrolled(at(216), 33.0, "w:a"),
            c.scrolled(at(300), 40.0, "w:a"),
            c.scrolled(at(316), 50.0, "w:b"),
            c.scrolled(at(332), 60.0, "w:b"),
            c.scrolled(at(380), 70.0, "w:b"),
            c.scrolled(at(1000), 80.0, "w:b"),
        ];
        assert_eq!(
            steps,
            vec![
                Some("sidebar_scrolls"),
                None,
                None,
                Some("sidebar_scroll_stalls"),
                None,
                None,
                None,
                None,
                None,
                None,
                Some("sidebar_scroll_stalls"),
                Some("sidebar_scrolls"),
            ]
        );
    }

    #[test]
    fn a_sidebar_list_that_moves_counts_one_scroll() {
        let sharing = crate::tests::sharing::on("sidebar-list-scrolls");
        let t0 = std::time::Instant::now();
        let window = "sidebar-scroll-test";
        let key = "sidebar-scroll-test:p";
        assert!(!super::list_scrolling(window, key, 0.0, t0));
        assert!(!super::list_scrolling(window, key, 0.0, t0));
        assert!(super::scroll_hold::settle_left(window, t0).is_zero());
        let moved = t0 + std::time::Duration::from_millis(5);
        assert!(super::list_scrolling(window, key, 12.0, moved));
        assert_eq!(sharing.taken("sidebar_scrolls"), 1);
        assert_eq!(
            super::scroll_hold::settle_left(window, moved),
            super::scroll_hold::ROWS_SETTLE
        );
        super::forget_window(window);
    }
    use super::*;

    #[test]
    fn tiles_stay_docked_while_they_fit_two_fifths_of_the_page() {
        assert!(tiles_fit_dock(0, 222.0, 100.0, 8.0, false));
        assert!(tiles_fit_dock(5, 222.0, 800.0, 8.0, false));
        assert!(!tiles_fit_dock(40, 222.0, 400.0, 8.0, false));
        assert_eq!(grid_height(5, 222.0, false), 2.0 * 41.0 + 6.0);
    }

    #[test]
    fn a_balanced_grid_docks_by_the_rows_it_renders() {
        assert_eq!(grid_height(5, 300.0, false), 41.0);
        assert_eq!(grid_height(5, 300.0, true), 2.0 * 41.0 + 6.0);
        assert!(tiles_fit_dock(5, 300.0, 160.0, 0.0, false));
        assert!(!tiles_fit_dock(5, 300.0, 160.0, 0.0, true));
    }

    #[test]
    fn the_list_keeps_room_above_for_the_selected_row_glow() {
        assert_eq!(list_glow_room(false, 3.0, false), GLOW_ROOM);
        assert_eq!(list_glow_room(true, 3.0, false), 3.0);
        assert_eq!(list_glow_room(true, -2.0, false), 0.0);
        assert_eq!(list_glow_room(false, 0.0, true), TILES_TO_LIST);
        assert_eq!(list_glow_room(true, 0.0, true), 0.0);
    }

    #[test]
    fn the_paged_list_leaves_glow_room_past_each_page_edge() {
        assert_eq!(list_side_room(true), GLOW_ROOM);
        assert_eq!(list_side_room(false), 0.0);
    }

    #[test]
    fn the_new_tab_row_docks_with_hysteresis() {
        assert!(docked_after(false, 11.0));
        assert!(!docked_after(false, 12.0));
        assert!(docked_after(true, 0.5));
        assert!(!docked_after(true, 1.0));
    }

    #[test]
    fn field_buttons_follow_hover_and_security() {
        let rest = field_buttons(false, false, false);
        assert!(!rest.leading && !rest.page && !rest.site_controls);
        let hovered = field_buttons(false, true, false);
        assert!(!hovered.leading && hovered.page && hovered.site_controls);
        let insecure = field_buttons(false, true, true);
        assert!(insecure.leading && !insecure.site_controls);
        let always = field_buttons(true, false, false);
        assert!(always.leading && always.page && !always.site_controls);
    }

    #[test]
    fn only_pages_in_view_are_built() {
        assert_eq!(visible_slots(1.0, 4), vec![1]);
        assert_eq!(visible_slots(1.5, 4), vec![1, 2]);
        assert_eq!(visible_slots(-0.2, 4), vec![0]);
    }
}
