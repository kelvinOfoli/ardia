use super::is_macos_version_at_least;
use gpui::{
    BackdropAppearance, Bounds, DrawOrder, LiquidGlassRegion, LiquidGlassStyle, Rgba, ScaledPixels,
};
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel},
    sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSColor, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowOrderingMode,
};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{
    NSComparisonResult, NSOperatingSystemVersion, NSPoint, NSRect, NSSize, NSString,
};
use std::{
    cmp::Ordering,
    ffi::{CStr, c_void},
    ptr::{self, NonNull},
    sync::OnceLock,
};

const SPARE_VIEWS: usize = 8;
pub(super) const BACKING_MARGIN: f64 = 6.;
const SPARE_IDLE_SYNCS: u32 = 600;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GroupKey {
    id: u64,
    alpha: u32,
    clip: [f64; 4],
    run: u32,
}

pub(super) fn liquid_glass_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        is_macos_version_at_least(NSOperatingSystemVersion {
            majorVersion: 26,
            minorVersion: 0,
            patchVersion: 0,
        }) && AnyClass::get(c"NSGlassEffectView").is_some()
    })
}

fn glass_groups_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        liquid_glass_available()
            && AnyClass::get(c"NSGlassEffectContainerView")
                .is_some_and(|class| class.instance_method(sel!(setContentView:)).is_some())
    })
}

pub(super) fn transparent_class(
    name: &'static CStr,
    superclass: &'static AnyClass,
) -> &'static AnyClass {
    let Some(mut builder) = ClassBuilder::new(name, superclass) else {
        return AnyClass::get(name).unwrap_or(superclass);
    };
    unsafe {
        builder.add_method(
            sel!(hitTest:),
            ignore_hit_test as extern "C" fn(_, Sel, NSPoint) -> *mut AnyObject,
        );
    }
    builder.register()
}

extern "C" fn ignore_hit_test(_: &AnyObject, _: Sel, _: NSPoint) -> *mut AnyObject {
    ptr::null_mut()
}

fn glass_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| match AnyClass::get(c"NSGlassEffectView") {
        Some(glass) if liquid_glass_available() => transparent_class(c"GPUILiquidGlassView", glass),
        _ => transparent_class(c"GPUILiquidGlassVibrancyView", class!(NSVisualEffectView)),
    })
}

fn group_class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLASS.get_or_init(|| {
        glass_groups_available()
            .then(|| AnyClass::get(c"NSGlassEffectContainerView"))
            .flatten()
            .map(|container| transparent_class(c"GPUILiquidGlassGroupView", container))
    })
}

fn slot_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| transparent_class(c"GPUILiquidGlassSlotView", class!(NSView)))
}

pub(super) trait PoolKey: Copy + PartialEq {
    fn same_view(&self, other: &Self) -> bool {
        self == other
    }
}

impl PoolKey for u64 {}

impl PoolKey for GroupKey {
    fn same_view(&self, other: &Self) -> bool {
        self.id == other.id && self.clip == other.clip && self.run == other.run
    }
}

type Binds<V, K, P> = dyn Fn(&PoolEntry<V, K, P>, &K, &P) -> bool;

pub(super) trait PoolOps<V, P> {
    fn create(&mut self) -> V;
    fn apply(&mut self, view: &V, placement: &P, previous: Option<&P>);
    fn is_placed(&mut self, _view: &V, _placement: &P) -> bool {
        true
    }
    fn show(&mut self, view: &V);
    fn hide(&mut self, view: &V);
    fn discard(&mut self, view: V);
}

struct PoolEntry<V, K, P> {
    view: V,
    key: Option<K>,
    applied: Option<P>,
    shown: bool,
    idle_syncs: u32,
}

pub(super) struct Pool<V, K, P> {
    entries: Vec<PoolEntry<V, K, P>>,
}

impl<V, K, P> Default for Pool<V, K, P> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<V: Clone, K: PoolKey, P: Clone + PartialEq> Pool<V, K, P> {
    fn bind(&self, wanted: &[(K, P)]) -> (Vec<Option<usize>>, Vec<bool>) {
        let mut used = vec![false; self.entries.len()];
        let mut slots = vec![None; wanted.len()];
        let passes: [&Binds<V, K, P>; 6] = [
            &|entry, key, _| entry.shown && entry.key.as_ref() == Some(key),
            &|entry, key, _| entry.shown && entry.key.is_some_and(|own| own.same_view(key)),
            &|entry, key, _| entry.key.as_ref() == Some(key),
            &|entry, _, placement| entry.applied.as_ref() == Some(placement),
            &|entry, _, _| entry.shown,
            &|_, _, _| true,
        ];
        for binds in passes {
            for (slot, (key, placement)) in slots.iter_mut().zip(wanted) {
                if slot.is_some() {
                    continue;
                }
                let found = (0..self.entries.len())
                    .find(|&index| !used[index] && binds(&self.entries[index], key, placement));
                if let Some(index) = found {
                    used[index] = true;
                    *slot = Some(index);
                }
            }
        }
        (slots, used)
    }

    pub(super) fn changes_shown(&self, wanted: &[(K, P)]) -> bool {
        let (slots, used) = self.bind(wanted);
        slots
            .iter()
            .any(|slot| slot.is_none_or(|index| !self.entries[index].shown))
            || self
                .entries
                .iter()
                .zip(&used)
                .any(|(entry, used)| entry.shown && !used)
    }

    pub(super) fn sync(&mut self, wanted: &[(K, P)], ops: &mut impl PoolOps<V, P>) -> Vec<V> {
        let (mut slots, mut used) = self.bind(wanted);
        for slot in &mut slots {
            if slot.is_none() {
                self.entries.push(PoolEntry {
                    view: ops.create(),
                    key: None,
                    applied: None,
                    shown: false,
                    idle_syncs: 0,
                });
                used.push(true);
                *slot = Some(self.entries.len() - 1);
            }
        }
        for (entry, used) in self.entries.iter_mut().zip(&used) {
            if *used {
                continue;
            }
            if entry.shown {
                entry.shown = false;
                entry.idle_syncs = 0;
                ops.hide(&entry.view);
            } else {
                entry.idle_syncs = entry.idle_syncs.saturating_add(1);
            }
        }
        let mut views = Vec::with_capacity(wanted.len());
        for ((key, placement), index) in wanted.iter().zip(slots.into_iter().flatten()) {
            let entry = &mut self.entries[index];
            if entry.applied.as_ref() == Some(placement) && !ops.is_placed(&entry.view, placement) {
                entry.applied = None;
            }
            if entry.applied.as_ref() != Some(placement) {
                ops.apply(&entry.view, placement, entry.applied.as_ref());
                entry.applied = Some(placement.clone());
            }
            if !entry.shown {
                ops.show(&entry.view);
                entry.shown = true;
            }
            entry.key = Some(*key);
            entry.idle_syncs = 0;
            views.push(entry.view.clone());
        }
        let mut spares = 0;
        let mut index = 0;
        while index < self.entries.len() {
            let entry = &self.entries[index];
            if !entry.shown {
                if spares >= SPARE_VIEWS || entry.idle_syncs >= SPARE_IDLE_SYNCS {
                    ops.discard(self.entries.remove(index).view);
                    continue;
                }
                spares += 1;
            }
            index += 1;
        }
        views
    }

    pub(super) fn views(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|entry| &entry.view)
    }

    pub(super) fn is_idle(&self) -> bool {
        self.entries.iter().all(|entry| !entry.shown)
    }
}

fn is_finite(region: &LiquidGlassRegion) -> bool {
    let bounds = region.bounds;
    let mask = region.content_mask;
    let values_finite = [
        bounds.origin.x,
        bounds.origin.y,
        bounds.size.width,
        bounds.size.height,
        mask.origin.x,
        mask.origin.y,
        mask.size.width,
        mask.size.height,
        region.corner_radius,
    ]
    .iter()
    .all(|value| value.0.is_finite());
    if !values_finite
        || bounds.size.width.0 <= 0.
        || bounds.size.height.0 <= 0.
        || region.corner_radius.0 < 0.
    {
        return false;
    }
    let visible = region.visible_bounds();
    visible.origin.x.0.is_finite()
        && visible.origin.y.0.is_finite()
        && visible.size.width.0.is_finite()
        && visible.size.height.0.is_finite()
        && visible.size.width.0 > 0.
        && visible.size.height.0 > 0.
}

fn native_alpha(region: &LiquidGlassRegion) -> f32 {
    if region.alpha.is_finite() {
        region.alpha.clamp(0., 1.)
    } else {
        1.
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GlassPlacement {
    pub(super) frame: [f64; 4],
    pub(super) clip: Option<[f64; 4]>,
    pub(super) corner_radius: f64,
    pub(super) tint: Option<Rgba>,
    pub(super) style: LiquidGlassStyle,
    pub(super) group: Option<GroupKey>,
    pub(super) appearance: Option<BackdropAppearance>,
    pub(super) alpha: f64,
    pub(super) holes: Vec<[f64; 4]>,
    pub(super) backing: Option<GlassBacking>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GlassBacking {
    pub(super) color: Rgba,
    pub(super) frame: [f64; 4],
}

impl GlassPlacement {
    fn new(
        region: &LiquidGlassRegion,
        scale_factor: f64,
        gpui_frame: [f64; 4],
        group: Option<GroupKey>,
        appearance: Option<BackdropAppearance>,
    ) -> Self {
        let points = |value: ScaledPixels| f64::from(value) / scale_factor;
        let [gpui_x, gpui_y, _, gpui_height] = gpui_frame;
        let bounds = region.bounds;
        let (x, top) = (points(bounds.origin.x), points(bounds.origin.y));
        let (width, height) = (points(bounds.size.width), points(bounds.size.height));
        let y = gpui_y + gpui_height - top - height;
        let frame = match group {
            Some(GroupKey {
                clip: [clip_x, clip_y, _, _],
                ..
            }) => [gpui_x + x - clip_x, y - clip_y, width, height],
            None => [gpui_x + x, y, width, height],
        };
        let clip = (group.is_none() && region.is_clipped()).then(|| {
            let visible = region.visible_bounds();
            let visible_height = points(visible.size.height);
            [
                points(visible.origin.x) - x,
                top + height - points(visible.origin.y) - visible_height,
                points(visible.size.width),
                visible_height,
            ]
        });
        Self {
            frame,
            clip,
            corner_radius: points(region.corner_radius),
            tint: region.tint,
            style: region.style,
            group,
            appearance,
            alpha: match group {
                Some(_) => 1.,
                None => f64::from(native_alpha(region)),
            },
            holes: Vec::new(),
            backing: None,
        }
    }

    fn cut(&mut self, holes: impl IntoIterator<Item = [f64; 4]>) {
        self.holes = holes_within(self.shown(), holes);
    }

    fn shown(&self) -> [f64; 4] {
        let [_, _, width, height] = self.frame;
        match self.clip {
            Some([x, y, w, h]) => [x, y, x + w, y + h],
            None => [0., 0., width, height],
        }
    }

    fn shown_pieces(&self) -> Vec<[f64; 4]> {
        pieces_around(self.shown(), self.holes.iter().copied())
    }
}

pub(super) fn holes_within(
    [left, bottom, right, top]: [f64; 4],
    holes: impl IntoIterator<Item = [f64; 4]>,
) -> Vec<[f64; 4]> {
    holes
        .into_iter()
        .map(|[x, y, w, h]| {
            [
                x.max(left),
                y.max(bottom),
                (x + w).min(right),
                (y + h).min(top),
            ]
        })
        .filter(|[x0, y0, x1, y1]| x0 < x1 && y0 < y1)
        .map(|[x0, y0, x1, y1]| [x0, y0, x1 - x0, y1 - y0])
        .collect()
}

pub(super) fn pieces_around(
    shown: [f64; 4],
    holes: impl IntoIterator<Item = [f64; 4]>,
) -> Vec<[f64; 4]> {
    let mut pieces = vec![shown];
    for [x, y, w, h] in holes {
        let [hx0, hy0, hx1, hy1] = [x, y, x + w, y + h];
        pieces = pieces
            .into_iter()
            .flat_map(|[x0, y0, x1, y1]| {
                if hx1 <= x0 || x1 <= hx0 || hy1 <= y0 || y1 <= hy0 {
                    return vec![[x0, y0, x1, y1]];
                }
                let (mid0, mid1) = (y0.max(hy0), y1.min(hy1));
                [
                    [x0, y0, x1, hy0],
                    [x0, hy1, x1, y1],
                    [x0, mid0, hx0, mid1],
                    [hx1, mid0, x1, mid1],
                ]
                .into_iter()
                .filter(|[a, b, c, d]| a < c && b < d)
                .collect()
            })
            .collect();
    }
    pieces
}

pub(super) fn pieces_path(pieces: &[[f64; 4]]) -> impl std::ops::Deref<Target = CGMutablePath> {
    let path = CGMutablePath::new();
    for &[x0, y0, x1, y1] in pieces {
        unsafe {
            CGMutablePath::add_rect(Some(&path), ptr::null(), rect([x0, y0, x1 - x0, y1 - y0]));
        }
    }
    path
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct GlassLayout {
    regions: Vec<(u64, DrawOrder, GlassPlacement)>,
    groups: Vec<(GroupKey, DrawOrder)>,
}

type AlphaGroup = (u64, u32, [f64; 4]);

fn clip_frame(
    content_mask: Bounds<ScaledPixels>,
    scale_factor: f64,
    [gpui_x, gpui_y, _, gpui_height]: [f64; 4],
) -> [f64; 4] {
    let points = |value: ScaledPixels| f64::from(value) / scale_factor;
    let height = points(content_mask.size.height);
    [
        gpui_x + points(content_mask.origin.x),
        gpui_y + gpui_height - points(content_mask.origin.y) - height,
        points(content_mask.size.width),
        height,
    ]
}

#[derive(Default)]
struct GroupRuns(Vec<(AlphaGroup, u32, Vec<Bounds<ScaledPixels>>)>);

impl GroupRuns {
    fn close_under(&mut self, bounds: &Bounds<ScaledPixels>, group: Option<AlphaGroup>) {
        for (id, run, members) in &mut self.0 {
            if Some(*id) != group && members.iter().any(|member| member.intersects(bounds)) {
                members.clear();
                *run += 1;
            }
        }
    }

    fn join(&mut self, group: AlphaGroup, bounds: Bounds<ScaledPixels>) -> GroupKey {
        let (id, alpha, clip) = group;
        let run = match self.0.iter_mut().find(|(joined, _, _)| *joined == group) {
            Some((_, run, members)) => {
                members.push(bounds);
                *run
            }
            None => {
                self.0.push((group, 0, vec![bounds]));
                0
            }
        };
        GroupKey {
            id,
            alpha,
            clip,
            run,
        }
    }
}

impl GlassLayout {
    pub(super) fn new(
        regions: &[LiquidGlassRegion],
        occluders: impl IntoIterator<Item = (DrawOrder, Bounds<ScaledPixels>)>,
        scale_factor: f64,
        gpui_frame: [f64; 4],
        appearance: Option<BackdropAppearance>,
    ) -> Self {
        Self::with_groups(
            regions,
            occluders,
            scale_factor,
            gpui_frame,
            appearance,
            group_class().is_some(),
        )
    }

    pub(super) fn with_groups(
        regions: &[LiquidGlassRegion],
        occluders: impl IntoIterator<Item = (DrawOrder, Bounds<ScaledPixels>)>,
        scale_factor: f64,
        gpui_frame: [f64; 4],
        appearance: Option<BackdropAppearance>,
        groups_available: bool,
    ) -> Self {
        let mut layout = Self::default();
        if !scale_factor.is_finite()
            || scale_factor <= 0.
            || !gpui_frame.iter().all(|value| value.is_finite())
        {
            return layout;
        }
        let mut runs = GroupRuns::default();
        let mut occluders = occluders.into_iter().peekable();
        for region in regions.iter().filter(|region| is_finite(region)) {
            while let Some((_, bounds)) = occluders.next_if(|(order, _)| *order < region.order) {
                runs.close_under(&bounds, None);
            }
            let visible = region.visible_bounds();
            let group = region.group_id.filter(|_| groups_available).map(|group| {
                (
                    group,
                    native_alpha(region).to_bits(),
                    clip_frame(region.content_mask, scale_factor, gpui_frame),
                )
            });
            runs.close_under(&visible, group);
            let group = group.map(|group| runs.join(group, visible));
            if let Some(group) = group {
                match layout.groups.iter_mut().find(|(key, _)| *key == group) {
                    Some((_, order)) => *order = (*order).max(region.order),
                    None => layout.groups.push((group, region.order)),
                }
            }
            layout.regions.push((
                region.id,
                region.order,
                GlassPlacement::new(region, scale_factor, gpui_frame, group, appearance),
            ));
        }
        layout
    }

    pub(super) fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub(super) fn with_holes(
        mut self,
        holes: &[(DrawOrder, Bounds<ScaledPixels>)],
        scale_factor: f64,
        [gpui_x, gpui_y, _, gpui_height]: [f64; 4],
    ) -> Self {
        if holes.is_empty() {
            return self;
        }
        let points = |value: ScaledPixels| f64::from(value) / scale_factor;
        for (_, order, placement) in &mut self.regions {
            let [frame_x, frame_y, _, _] = placement.frame;
            let [clip_x, clip_y] = placement
                .group
                .map_or([0., 0.], |group| [group.clip[0], group.clip[1]]);
            let local = holes
                .iter()
                .filter(|(at, _)| at == order)
                .map(|(_, hole)| {
                    let height = points(hole.size.height);
                    [
                        gpui_x + points(hole.origin.x) - clip_x - frame_x,
                        gpui_y + gpui_height - points(hole.origin.y) - height - clip_y - frame_y,
                        points(hole.size.width),
                        height,
                    ]
                })
                .collect::<Vec<_>>();
            if !local.is_empty() {
                placement.cut(local);
            }
        }
        self
    }

    pub(super) fn with_backings(
        mut self,
        backings: &[(u64, Rgba, Bounds<ScaledPixels>)],
        scale_factor: f64,
        [gpui_x, gpui_y, _, gpui_height]: [f64; 4],
    ) -> Self {
        let points = |value: ScaledPixels| f64::from(value) / scale_factor;
        for (id, _, placement) in &mut self.regions {
            placement.backing =
                backings
                    .iter()
                    .find(|(backed, ..)| backed == id)
                    .and_then(|(_, color, under)| {
                        let [frame_x, frame_y, width, height] = placement.frame;
                        let [clip_x, clip_y] = placement
                            .group
                            .map_or([0., 0.], |group| [group.clip[0], group.clip[1]]);
                        let under_height = points(under.size.height);
                        let left = gpui_x + points(under.origin.x) - clip_x - frame_x;
                        let bottom = gpui_y + gpui_height
                            - points(under.origin.y)
                            - under_height
                            - clip_y
                            - frame_y;
                        let right = left + points(under.size.width);
                        let top = bottom + under_height;
                        let x = left.max(-BACKING_MARGIN);
                        let y = bottom.max(-BACKING_MARGIN);
                        let frame = [
                            x,
                            y,
                            right.min(width + BACKING_MARGIN) - x,
                            top.min(height + BACKING_MARGIN) - y,
                        ];
                        (frame[2] > 0. && frame[3] > 0.).then_some(GlassBacking {
                            color: *color,
                            frame,
                        })
                    });
        }
        self
    }

    fn group_frames(&self) -> Vec<(GroupKey, ([f64; 4], f64))> {
        self.groups
            .iter()
            .map(|(group, _)| (*group, (group.clip, f64::from(f32::from_bits(group.alpha)))))
            .collect()
    }

    fn wanted_views(&self) -> Vec<(u64, GlassPlacement)> {
        self.regions
            .iter()
            .map(|(id, _, placement)| (*id, placement.clone()))
            .collect()
    }

    pub(super) fn units<V: Clone>(&self, views: &[V], containers: &[V]) -> Vec<(DrawOrder, V)> {
        let mut units = self
            .regions
            .iter()
            .zip(views)
            .filter(|((_, _, placement), _)| placement.group.is_none())
            .map(|((_, order, _), view)| (*order, view.clone()))
            .chain(
                self.groups
                    .iter()
                    .zip(containers)
                    .map(|((_, order), container)| (*order, container.clone())),
            )
            .collect::<Vec<_>>();
        units.sort_by_key(|(order, _)| *order);
        units
    }
}

#[derive(Default)]
pub(super) struct GlassHost {
    views: Pool<Retained<NSView>, u64, GlassPlacement>,
    groups: Pool<Retained<NSView>, GroupKey, ([f64; 4], f64)>,
    slot_members: Vec<Vec<*const NSView>>,
}

impl GlassHost {
    pub(super) fn changes_shown(&self, layout: &GlassLayout) -> bool {
        self.groups.changes_shown(&layout.group_frames())
            || self.views.changes_shown(&layout.wanted_views())
    }

    pub(super) fn sync(
        &mut self,
        layout: &GlassLayout,
        host: &NSView,
        gpui_view: &NSView,
    ) -> Vec<(DrawOrder, Retained<NSView>)> {
        let group_frames = layout.group_frames();
        let containers = self
            .groups
            .sync(&group_frames, &mut GroupOps { host, gpui_view });
        let slots = layout
            .groups
            .iter()
            .zip(&containers)
            .filter_map(|((group, _), container)| {
                let slot: Option<Retained<NSView>> =
                    unsafe { msg_send![&**container, contentView] };
                Some((*group, slot?))
            })
            .collect::<Vec<_>>();
        let wanted = layout.wanted_views();
        let views = self.views.sync(
            &wanted,
            &mut GlassOps {
                host,
                gpui_view,
                slots: &slots,
            },
        );
        let slot_members = slots
            .iter()
            .map(|(group, _)| {
                layout
                    .regions
                    .iter()
                    .zip(&views)
                    .filter(|((_, _, placement), _)| placement.group == Some(*group))
                    .map(|(_, view)| Retained::as_ptr(view))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        if slot_members != self.slot_members {
            for ((_, slot), members) in slots.iter().zip(&slot_members) {
                order_slot(slot, members);
            }
            self.slot_members = slot_members;
        }
        layout.units(&views, &containers)
    }

    pub(super) fn is_idle(&self) -> bool {
        self.views.is_idle() && self.groups.is_idle()
    }

    pub(super) fn owned_views(&self) -> impl Iterator<Item = &Retained<NSView>> {
        self.groups.views().chain(self.views.views())
    }

    pub(super) fn remove(self) {
        for view in self.owned_views() {
            view.removeFromSuperview();
        }
    }
}

fn is_subview(parent: &NSView, view: &NSView) -> bool {
    unsafe { view.superview() }.is_some_and(|superview| ptr::eq(&*superview, parent))
}

fn is_below(host: &NSView, view: &NSView, gpui_view: &NSView) -> bool {
    if !is_subview(host, view) || !is_subview(host, gpui_view) {
        return false;
    }
    for subview in host.subviews().iter() {
        if ptr::eq(&*subview, view) {
            return true;
        }
        if ptr::eq(&*subview, gpui_view) {
            return false;
        }
    }
    false
}

fn order_slot(slot: &NSView, members: &[*const NSView]) {
    let current = slot
        .subviews()
        .iter()
        .map(|view| Retained::as_ptr(&view))
        .collect::<Vec<_>>();
    let in_order = current
        .iter()
        .filter(|view| members.contains(view))
        .eq(members.iter());
    if in_order {
        return;
    }
    let mut ranking = (members, current);
    unsafe {
        slot.sortSubviewsUsingFunction_context(compare_slot_order, (&raw mut ranking).cast());
    }
}

unsafe extern "C-unwind" fn compare_slot_order(
    first: NonNull<NSView>,
    second: NonNull<NSView>,
    ranking: *mut c_void,
) -> NSComparisonResult {
    let (members, current) = unsafe { &*ranking.cast::<(&[*const NSView], Vec<*const NSView>)>() };
    let rank = |view: NonNull<NSView>| {
        let view = view.as_ptr().cast_const();
        match members.iter().position(|member| *member == view) {
            Some(index) => (1, index),
            None => (
                0,
                current
                    .iter()
                    .position(|current| *current == view)
                    .unwrap_or_default(),
            ),
        }
    };
    match rank(first).cmp(&rank(second)) {
        Ordering::Less => NSComparisonResult::Ascending,
        Ordering::Equal => NSComparisonResult::Same,
        Ordering::Greater => NSComparisonResult::Descending,
    }
}

struct GlassOps<'a> {
    host: &'a NSView,
    gpui_view: &'a NSView,
    slots: &'a [(GroupKey, Retained<NSView>)],
}

impl GlassOps<'_> {
    fn slot(&self, placement: &GlassPlacement) -> Option<&NSView> {
        let group = placement.group?;
        self.slots
            .iter()
            .find(|(id, _)| *id == group)
            .map(|(_, slot)| &**slot)
    }
}

impl PoolOps<Retained<NSView>, GlassPlacement> for GlassOps<'_> {
    fn create(&mut self) -> Retained<NSView> {
        let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(0., 0.));
        let view: Retained<NSView> =
            unsafe { msg_send![msg_send![glass_class(), alloc], initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setHidden(true);
        if let Some(vibrancy) = view.downcast_ref::<NSVisualEffectView>() {
            vibrancy.setMaterial(NSVisualEffectMaterial::Sidebar);
            vibrancy.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            vibrancy.setState(NSVisualEffectState::FollowsWindowActiveState);
        }
        view
    }

    fn is_placed(&mut self, view: &Retained<NSView>, placement: &GlassPlacement) -> bool {
        match self.slot(placement) {
            Some(slot) => is_subview(slot, view),
            None => is_subview(self.host, view),
        }
    }

    fn apply(
        &mut self,
        view: &Retained<NSView>,
        placement: &GlassPlacement,
        previous: Option<&GlassPlacement>,
    ) {
        let slot = self.slot(placement);
        let placed = match slot {
            Some(slot) => is_subview(slot, view),
            None => is_below(self.host, view, self.gpui_view),
        };
        if !placed {
            note("add");
            match slot {
                Some(slot) => slot.addSubview(view),
                None => self.host.addSubview_positioned_relativeTo(
                    view,
                    NSWindowOrderingMode::Below,
                    Some(self.gpui_view),
                ),
            }
        }
        if previous.is_none_or(|previous| previous.frame != placement.frame) {
            note("frame");
            let target = rect(placement.frame);
            if view.frame() != target {
                view.setFrame(target);
            }
        }
        if previous.is_none_or(|previous| previous.appearance != placement.appearance) {
            note("appearance");
            view.setAppearance(appearance(placement.appearance).as_deref());
        }
        if previous.is_none_or(|previous| {
            previous.clip != placement.clip
                || previous.frame != placement.frame
                || previous.holes != placement.holes
        }) {
            note("clip");
            set_clip(view, placement);
        }
        if previous.is_none_or(|previous| previous.alpha != placement.alpha) {
            note("alpha");
            view.setAlphaValue(placement.alpha);
        }
        if previous.is_none_or(|previous| {
            previous.corner_radius != placement.corner_radius
                || previous.tint != placement.tint
                || previous.style != placement.style
                || previous.frame != placement.frame
        }) {
            note("style");
            style_glass(view, placement);
        }
        if previous.is_none_or(|previous| {
            previous.backing != placement.backing
                || previous.corner_radius != placement.corner_radius
        }) {
            note("backing");
            back_glass(view, placement);
        }
    }

    fn show(&mut self, view: &Retained<NSView>) {
        note("show");
        view.setHidden(false);
    }

    fn hide(&mut self, view: &Retained<NSView>) {
        note("hide");
        view.setHidden(true);
    }

    fn discard(&mut self, view: Retained<NSView>) {
        view.removeFromSuperview();
    }
}

struct GroupOps<'a> {
    host: &'a NSView,
    gpui_view: &'a NSView,
}

impl PoolOps<Retained<NSView>, ([f64; 4], f64)> for GroupOps<'_> {
    fn create(&mut self) -> Retained<NSView> {
        let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(0., 0.));
        let class = group_class().unwrap_or(slot_class());
        unsafe {
            let container: Retained<NSView> =
                msg_send![msg_send![class, alloc], initWithFrame: frame];
            let slot: Retained<NSView> =
                msg_send![msg_send![slot_class(), alloc], initWithFrame: frame];
            if group_class().is_some() {
                let _: () = msg_send![&*container, setContentView: &*slot];
            }
            container.setWantsLayer(true);
            let _: () = msg_send![&*container, setClipsToBounds: true];
            container.setHidden(true);
            container
        }
    }

    fn apply(
        &mut self,
        container: &Retained<NSView>,
        (frame, alpha): &([f64; 4], f64),
        previous: Option<&([f64; 4], f64)>,
    ) {
        if !is_below(self.host, container, self.gpui_view) {
            note("group add");
            self.host.addSubview_positioned_relativeTo(
                container,
                NSWindowOrderingMode::Below,
                Some(self.gpui_view),
            );
        }
        if previous.is_none_or(|(previous, _)| previous != frame) {
            note("group frame");
            let target = rect(*frame);
            if container.frame() != target {
                container.setFrame(target);
            }
            let slot: Option<Retained<NSView>> = unsafe { msg_send![&**container, contentView] };
            if let Some(slot) = slot {
                let translates: Bool =
                    unsafe { msg_send![&*slot, translatesAutoresizingMaskIntoConstraints] };
                if translates.as_bool() {
                    let bounds = container.bounds();
                    if slot.frame() != bounds {
                        slot.setFrame(bounds);
                    }
                }
            }
        }
        if previous.is_none_or(|(_, previous)| previous != alpha) {
            note("group alpha");
            container.setAlphaValue(*alpha);
        }
    }

    fn show(&mut self, container: &Retained<NSView>) {
        note("group show");
        container.setHidden(false);
    }

    fn hide(&mut self, container: &Retained<NSView>) {
        note("group hide");
        container.setHidden(true);
    }

    fn discard(&mut self, container: Retained<NSView>) {
        container.removeFromSuperview();
    }
}

#[cfg(test)]
thread_local! {
    static NATIVE_CALLS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn note(call: &'static str) {
    NATIVE_CALLS.with_borrow_mut(|calls| calls.push(call));
}

#[cfg(not(test))]
fn note(_: &'static str) {}

fn rect([x, y, width, height]: [f64; 4]) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

pub(super) fn appearance(appearance: Option<BackdropAppearance>) -> Option<Retained<NSAppearance>> {
    let name = unsafe {
        match appearance? {
            BackdropAppearance::Light => NSAppearanceNameAqua,
            BackdropAppearance::Dark => NSAppearanceNameDarkAqua,
            BackdropAppearance::System => return None,
        }
    };
    NSAppearance::appearanceNamed(name)
}

pub(super) fn ns_color(color: Rgba, display_p3: bool) -> Retained<NSColor> {
    let channel = |value: f32| f64::from(value.clamp(0., 1.));
    let (red, green, blue, alpha) = (
        channel(color.r),
        channel(color.g),
        channel(color.b),
        channel(color.a),
    );
    if display_p3 {
        NSColor::colorWithDisplayP3Red_green_blue_alpha(red, green, blue, alpha)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, alpha)
    }
}

pub(super) unsafe fn set_layer_color(layer: &AnyObject, color: Option<&NSColor>) {
    unsafe {
        let cg_color: *const CGColor = match color {
            Some(color) => msg_send![color, CGColor],
            None => ptr::null(),
        };
        let _: () = msg_send![layer, setBackgroundColor: cg_color];
    }
}

pub(super) unsafe fn new_layer() -> Retained<AnyObject> {
    unsafe { msg_send![class!(CALayer), layer] }
}

fn layer_of(view: &NSView) -> Option<Retained<AnyObject>> {
    unsafe { msg_send![view, layer] }
}

fn set_clip(view: &NSView, placement: &GlassPlacement) {
    let Some(layer) = layer_of(view) else {
        return;
    };
    let clip = placement.clip;
    if !placement.holes.is_empty() {
        let [_, _, width, height] = placement.frame;
        let pieces = placement.shown_pieces();
        let path = pieces_path(&pieces);
        unsafe {
            let path: *const CGPath = &**path;
            let mask: Retained<AnyObject> = msg_send![class!(CAShapeLayer), layer];
            let _: () = msg_send![&*mask, setFrame: rect([0., 0., width, height])];
            let _: () = msg_send![&*mask, setPath: path];
            let _: () = msg_send![&*layer, setMask: &*mask];
        }
        return;
    }
    unsafe {
        match clip {
            Some(clip) => {
                let mask = new_layer();
                let _: () = msg_send![&*mask, setFrame: rect(clip)];
                set_layer_color(&mask, Some(&NSColor::blackColor()));
                let _: () = msg_send![&*layer, setMask: &*mask];
            }
            None => {
                let _: () = msg_send![&*layer, setMask: ptr::null::<AnyObject>()];
            }
        }
    }
}

const TINT_LAYER: &str = "gpui.glass.tint";
const BACKING_LAYER: &str = "gpui.glass.backing";

fn named_sublayer(layer: &AnyObject, name: &str) -> Option<Retained<AnyObject>> {
    let name = NSString::from_str(name);
    let sublayers: Option<Retained<objc2_foundation::NSArray<AnyObject>>> =
        unsafe { msg_send![layer, sublayers] };
    sublayers.and_then(|sublayers| {
        sublayers.iter().find(|sublayer| {
            let sublayer_name: Option<Retained<NSString>> = unsafe { msg_send![&**sublayer, name] };
            sublayer_name.is_some_and(|sublayer_name| sublayer_name.isEqualToString(&name))
        })
    })
}

fn back_glass(view: &NSView, placement: &GlassPlacement) {
    if view.downcast_ref::<NSVisualEffectView>().is_some() {
        return;
    }
    let Some(layer) = layer_of(view) else {
        return;
    };
    let existing = named_sublayer(&layer, BACKING_LAYER);
    let Some(backing) = placement.backing else {
        if let Some(existing) = existing {
            let _: () = unsafe { msg_send![&*existing, removeFromSuperlayer] };
        }
        return;
    };
    let under = existing.unwrap_or_else(|| unsafe {
        let under = new_layer();
        let _: () = msg_send![&*under, setName: &*NSString::from_str(BACKING_LAYER)];
        let _: () = msg_send![&*layer, insertSublayer: &*under, atIndex: 0u32];
        under
    });
    let [x, y, width, height] = backing.frame;
    let [_, _, glass_width, glass_height] = placement.frame;
    let radius = (placement.corner_radius + BACKING_MARGIN)
        .min(width / 2.)
        .min(height / 2.)
        .max(0.);
    let whole = x <= -BACKING_MARGIN
        && y <= -BACKING_MARGIN
        && x + width >= glass_width + BACKING_MARGIN
        && y + height >= glass_height + BACKING_MARGIN;
    unsafe {
        let _: () = msg_send![&*under, setFrame: rect(backing.frame)];
        let _: () = msg_send![&*under, setCornerRadius: if whole { radius } else { 0. }];
        set_layer_color(&under, Some(&ns_color(backing.color, false)));
    }
}

fn style_glass(view: &NSView, placement: &GlassPlacement) {
    let responds =
        |selector: Sel| -> bool { unsafe { msg_send![view, respondsToSelector: selector] } };
    let tint = placement.tint.map(|tint| ns_color(tint, false));
    if view.downcast_ref::<NSVisualEffectView>().is_none() {
        unsafe {
            if responds(sel!(setCornerRadius:)) {
                let _: () = msg_send![view, setCornerRadius: placement.corner_radius];
            }
            if responds(sel!(setTintColor:)) {
                let _: () = msg_send![view, setTintColor: tint.as_deref()];
            }
            if responds(sel!(setStyle:)) {
                let style: isize = match placement.style {
                    LiquidGlassStyle::Regular => 0,
                    LiquidGlassStyle::Clear => 1,
                };
                let _: () = msg_send![view, setStyle: style];
            }
        }
        return;
    }
    let Some(layer) = layer_of(view) else {
        return;
    };
    unsafe {
        let _: () = msg_send![&*layer, setCornerRadius: placement.corner_radius];
        let _: () = msg_send![&*layer, setCornerCurve: &*NSString::from_str("continuous")];
        let _: () = msg_send![&*layer, setMasksToBounds: Bool::new(placement.corner_radius > 0.)];
        let name = NSString::from_str(TINT_LAYER);
        let sublayers: Option<Retained<objc2_foundation::NSArray<AnyObject>>> =
            msg_send![&*layer, sublayers];
        let existing = sublayers.and_then(|sublayers| {
            sublayers.iter().find(|sublayer| {
                let sublayer_name: Option<Retained<NSString>> = msg_send![&**sublayer, name];
                sublayer_name.is_some_and(|sublayer_name| sublayer_name.isEqualToString(&name))
            })
        });
        let tint_layer = match existing {
            Some(existing) => existing,
            None => {
                let tint_layer = new_layer();
                let _: () = msg_send![&*tint_layer, setName: &*name];
                let _: () = msg_send![&*layer, addSublayer: &*tint_layer];
                tint_layer
            }
        };
        let [_, _, width, height] = placement.frame;
        let _: () = msg_send![&*tint_layer, setFrame: rect([0., 0., width, height])];
        set_layer_color(&tint_layer, tint.as_deref());
    }
}

pub(super) fn with_disabled_actions<R>(f: impl FnOnce() -> R) -> R {
    unsafe {
        let _: () = msg_send![class!(CATransaction), begin];
        let _: () = msg_send![class!(CATransaction), setDisableActions: Bool::YES];
    }
    let result = f();
    unsafe {
        let _: () = msg_send![class!(CATransaction), commit];
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, point, size};
    use std::cell::RefCell;

    #[derive(Default)]
    struct Recorder {
        next: u32,
        log: RefCell<Vec<String>>,
    }

    impl PoolOps<u32, &'static str> for Recorder {
        fn create(&mut self) -> u32 {
            self.next += 1;
            self.log.borrow_mut().push(format!("create {}", self.next));
            self.next
        }

        fn apply(&mut self, view: &u32, placement: &&'static str, previous: Option<&&'static str>) {
            self.log
                .borrow_mut()
                .push(format!("apply {view} {placement} from {previous:?}"));
        }

        fn show(&mut self, view: &u32) {
            self.log.borrow_mut().push(format!("show {view}"));
        }

        fn hide(&mut self, view: &u32) {
            self.log.borrow_mut().push(format!("hide {view}"));
        }

        fn discard(&mut self, view: u32) {
            self.log.borrow_mut().push(format!("discard {view}"));
        }
    }

    fn take_log(recorder: &Recorder) -> Vec<String> {
        recorder.log.take()
    }

    #[test]
    fn pool_reuses_views_by_key_and_applies_only_changes() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        assert_eq!(pool.sync(&[(1, "a"), (2, "b")], &mut ops), [1, 2]);
        assert_eq!(
            take_log(&ops),
            [
                "create 1",
                "create 2",
                "apply 1 a from None",
                "show 1",
                "apply 2 b from None",
                "show 2"
            ]
        );

        assert_eq!(pool.sync(&[(2, "b"), (1, "a")], &mut ops), [2, 1]);
        assert_eq!(take_log(&ops), [] as [String; 0]);

        assert_eq!(pool.sync(&[(1, "moved")], &mut ops), [1]);
        assert_eq!(take_log(&ops), ["hide 2", "apply 1 moved from Some(\"a\")"]);
    }

    #[test]
    fn an_alpha_only_change_keeps_the_shown_group_container() {
        let clip = [0., 0., 90., 90.];
        let key = |alpha: f32| GroupKey {
            id: 7,
            alpha: alpha.to_bits(),
            clip,
            run: 0,
        };
        let mut pool = Pool::<u32, GroupKey, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(key(0.8), "faded in"), (key(0.5), "faded out")], &mut ops);
        pool.sync(&[(key(0.8), "faded in")], &mut ops);
        take_log(&ops);

        let wanted = [(key(0.5), "faded out")];
        assert!(!pool.changes_shown(&wanted));
        assert_eq!(pool.sync(&wanted, &mut ops), [1]);
        assert_eq!(
            take_log(&ops),
            ["apply 1 faded out from Some(\"faded in\")"]
        );
    }

    #[test]
    fn pool_reports_only_syncs_that_show_or_hide_a_view() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        assert!(pool.changes_shown(&[(1, "a")]));
        pool.sync(&[(1, "a"), (2, "b")], &mut ops);
        take_log(&ops);

        for wanted in [
            &[(1, "a"), (2, "b")][..],
            &[(2, "b"), (1, "a")],
            &[(1, "moved"), (2, "faded")],
        ] {
            assert!(!pool.changes_shown(wanted), "{wanted:?}");
            pool.sync(wanted, &mut ops);
            assert!(
                take_log(&ops)
                    .iter()
                    .all(|op| !op.starts_with("show") && !op.starts_with("hide")),
                "{wanted:?}"
            );
        }

        assert!(pool.changes_shown(&[(1, "moved")]));
        assert!(pool.changes_shown(&[(1, "moved"), (2, "faded"), (3, "c")]));
        pool.sync(&[(1, "moved")], &mut ops);
        assert!(pool.changes_shown(&[(1, "moved"), (2, "faded")]));
        assert!(pool.changes_shown(&[]));
    }

    #[test]
    fn pool_keeps_a_shown_view_for_a_new_key_over_a_hidden_spare() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(1, "a"), (2, "b")], &mut ops);
        pool.sync(&[(2, "b")], &mut ops);
        take_log(&ops);

        assert!(!pool.changes_shown(&[(3, "c")]));
        assert_eq!(pool.sync(&[(3, "c")], &mut ops), [2]);
        assert_eq!(take_log(&ops), ["apply 2 c from Some(\"b\")"]);
    }

    #[test]
    fn pool_rebinds_hidden_views_before_creating_new_ones() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(1, "a"), (2, "b")], &mut ops);
        pool.sync(&[], &mut ops);
        take_log(&ops);

        assert_eq!(pool.sync(&[(3, "c")], &mut ops), [1]);
        assert_eq!(take_log(&ops), ["apply 1 c from Some(\"a\")", "show 1"]);
    }

    #[test]
    fn pool_reshows_a_hidden_view_without_reapplying_its_placement() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(1, "a"), (2, "b"), (3, "c")], &mut ops);
        pool.sync(&[(1, "a")], &mut ops);
        assert_eq!(take_log(&ops)[9..], ["hide 2", "hide 3"]);
        assert!(!pool.is_idle());

        assert_eq!(
            pool.sync(&[(3, "c"), (1, "a"), (2, "b")], &mut ops),
            [3, 1, 2]
        );
        assert_eq!(take_log(&ops), ["show 3", "show 2"]);

        pool.sync(&[], &mut ops);
        assert!(pool.is_idle());
        take_log(&ops);
        assert_eq!(pool.sync(&[(8, "b"), (9, "z")], &mut ops), [2, 1]);
        assert_eq!(
            take_log(&ops),
            ["show 2", "apply 1 z from Some(\"a\")", "show 1"]
        );
    }

    #[test]
    fn pool_discards_spare_views_left_idle_too_long() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(1, "a"), (2, "b")], &mut ops);
        pool.sync(&[(1, "a")], &mut ops);
        take_log(&ops);

        for _ in 1..SPARE_IDLE_SYNCS {
            pool.sync(&[(1, "a")], &mut ops);
        }
        assert_eq!(take_log(&ops), [] as [String; 0]);
        assert_eq!(pool.views().count(), 2);

        pool.sync(&[(1, "a")], &mut ops);
        assert_eq!(take_log(&ops), ["discard 2"]);
        assert_eq!(pool.views().collect::<Vec<_>>(), [&1]);

        for _ in 0..SPARE_IDLE_SYNCS {
            pool.sync(&[], &mut ops);
        }
        pool.sync(&[(1, "a")], &mut ops);
        assert_eq!(take_log(&ops), ["hide 1", "show 1"]);
    }

    #[test]
    fn pool_rebinds_a_stale_view_from_its_previous_placement() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        pool.sync(&[(1, "a")], &mut ops);
        take_log(&ops);

        assert_eq!(pool.sync(&[(9, "a")], &mut ops), [1]);
        assert_eq!(take_log(&ops), [] as [String; 0]);
    }

    #[test]
    fn pool_gives_duplicate_keys_their_own_views() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        assert_eq!(pool.sync(&[(7, "a"), (7, "b")], &mut ops), [1, 2]);
        take_log(&ops);
        assert_eq!(pool.sync(&[(7, "a"), (7, "b")], &mut ops), [1, 2]);
        assert_eq!(take_log(&ops), [] as [String; 0]);
    }

    #[test]
    fn pool_keeps_a_few_spare_views_and_discards_the_rest() {
        let mut pool = Pool::<u32, u64, &'static str>::default();
        let mut ops = Recorder::default();
        let wanted = (0..12).map(|key| (key, "x")).collect::<Vec<_>>();
        pool.sync(&wanted, &mut ops);
        take_log(&ops);

        pool.sync(&[], &mut ops);
        let log = take_log(&ops);
        assert_eq!(
            log.iter().filter(|entry| entry.starts_with("hide")).count(),
            12
        );
        assert_eq!(
            log.iter()
                .filter(|entry| entry.starts_with("discard"))
                .count(),
            12 - SPARE_VIEWS
        );
        assert_eq!(pool.views().count(), SPARE_VIEWS);
    }

    const WINDOW_CLIP: [f64; 4] = [0., 300., 400., 300.];

    fn group_key(id: u64, alpha: f32, run: u32) -> GroupKey {
        GroupKey {
            id,
            alpha: alpha.to_bits(),
            clip: WINDOW_CLIP,
            run,
        }
    }

    fn opaque_group(id: u64, run: u32) -> GroupKey {
        group_key(id, 1., run)
    }

    fn region(id: u64, order: DrawOrder, x: f32, group_id: Option<u64>) -> LiquidGlassRegion {
        let bounds = Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(40.)),
            size: size(ScaledPixels(100.), ScaledPixels(60.)),
        };
        LiquidGlassRegion {
            id,
            order,
            bounds,
            content_mask: Bounds {
                origin: point(ScaledPixels(0.), ScaledPixels(0.)),
                size: size(ScaledPixels(800.), ScaledPixels(600.)),
            },
            corner_radius: ScaledPixels(20.),
            tint: None,
            style: LiquidGlassStyle::Regular,
            group_id,
            alpha: 1.,
        }
    }

    #[test]
    fn placement_converts_device_pixels_to_flipped_points() {
        let gpui_frame = [0., 10., 400., 300.];
        let placement = GlassPlacement::new(&region(1, 1, 60., None), 2., gpui_frame, None, None);
        assert_eq!(placement.frame, [30., 260., 50., 30.]);
        assert_eq!(placement.corner_radius, 10.);
        assert_eq!(placement.clip, None);

        let grouped = GlassPlacement::new(
            &region(1, 1, 60., Some(4)),
            2.,
            gpui_frame,
            Some(GroupKey {
                clip: [0., 10., 400., 300.],
                ..opaque_group(4, 0)
            }),
            None,
        );
        assert_eq!(grouped.frame, [30., 250., 50., 30.]);
        assert_eq!(grouped.clip, None);
    }

    #[test]
    fn placement_masks_the_part_clipped_by_the_content_mask() {
        let mut clipped = region(1, 1, 60., None);
        clipped.content_mask = Bounds {
            origin: point(ScaledPixels(80.), ScaledPixels(60.)),
            size: size(ScaledPixels(800.), ScaledPixels(600.)),
        };
        let placement = GlassPlacement::new(&clipped, 2., [0., 0., 400., 300.], None, None);
        assert_eq!(placement.frame, [30., 250., 50., 30.]);
        assert_eq!(placement.clip, Some([10., 0., 40., 20.]));
    }

    fn sidebar_mask() -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(20.), ScaledPixels(10.)),
            size: size(ScaledPixels(280.), ScaledPixels(500.)),
        }
    }

    fn masked(region: LiquidGlassRegion, content_mask: Bounds<ScaledPixels>) -> LiquidGlassRegion {
        LiquidGlassRegion {
            content_mask,
            ..region
        }
    }

    #[test]
    fn layout_splits_a_group_whose_members_have_different_content_masks() {
        let regions = [
            masked(region(1, 1, 0., Some(9)), sidebar_mask()),
            masked(region(2, 2, 240., Some(9)), sidebar_mask()),
            region(3, 3, 400., Some(9)),
        ];
        let layout = GlassLayout::with_groups(&regions, [], 2., [0., 0., 400., 300.], None, true);
        assert_eq!(layout.groups.len(), 2);
        let groups = layout
            .regions
            .iter()
            .map(|(_, _, placement)| placement.group)
            .collect::<Vec<_>>();
        assert_eq!(groups[0], groups[1]);
        assert_ne!(groups[1], groups[2]);
    }

    #[test]
    fn a_glass_group_is_clipped_to_its_members_content_mask() {
        let mut fixture = GlassFixture::new();
        if group_class().is_none() {
            return;
        }
        let regions = [
            masked(region(1, 1, 0., Some(9)), sidebar_mask()),
            masked(region(2, 2, 240., Some(9)), sidebar_mask()),
        ];
        let layout = GlassLayout::new(&regions, [], 2., [0., 0., 400., 300.], None);
        let units = with_disabled_actions(|| {
            fixture
                .glass
                .sync(&layout, &fixture.host, &fixture.gpui_view)
        });
        assert_eq!(units.len(), 1);
        let (_, container) = &units[0];
        let frame = container.frame();
        assert_eq!(
            [
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height
            ],
            [10., 45., 140., 250.]
        );
        let clips: Bool = unsafe { msg_send![&**container, clipsToBounds] };
        assert!(clips.as_bool());
        unsafe {
            let _: () = msg_send![&**container, layoutSubtreeIfNeeded];
        }
        let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
        assert_eq!(slot.frame().size.width, 140.);
        let members = slot
            .subviews()
            .iter()
            .map(|member| {
                let frame = member.frame();
                [
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                ]
            })
            .collect::<Vec<_>>();
        assert_eq!(members, [[-10., 205., 50., 30.], [110., 205., 50., 30.]]);
        fixture.glass.remove();
    }

    #[test]
    fn layout_groups_regions_and_orders_units_by_draw_order() {
        let regions = [
            region(1, 3, 0., Some(9)),
            region(2, 1, 200., None),
            region(3, 5, 400., Some(9)),
            region(4, 4, 600., None),
        ];
        let layout = GlassLayout::with_groups(&regions, [], 2., [0., 0., 800., 600.], None, true);
        assert_eq!(layout.groups, [(opaque_group(9, 0), 5)]);
        let views = ["one", "two", "three", "four"];
        assert_eq!(
            layout.units(&views, &["group"]),
            [(1, "two"), (4, "four"), (5, "group")]
        );

        let mut broken = region(5, 6, 0., None);
        broken.bounds.size.width = ScaledPixels(f32::NAN);
        let with_broken = [regions[1], broken];
        let layout_without_broken =
            GlassLayout::with_groups(&with_broken, [], 2., [0., 0., 800., 600.], None, true);
        assert_eq!(layout_without_broken.regions.len(), 1);

        let ungrouped =
            GlassLayout::with_groups(&regions, [], 2., [0., 0., 800., 600.], None, false);
        assert!(ungrouped.groups.is_empty());
        assert_eq!(
            ungrouped.units(&views, &[]),
            [(1, "two"), (3, "one"), (4, "four"), (5, "three")]
        );
    }

    #[test]
    fn glass_layout_rejects_non_finite_mask_and_non_positive_size() {
        let mut nan_mask = masked(region(1, 1, 0., Some(9)), sidebar_mask());
        nan_mask.content_mask.size.width = ScaledPixels(f32::NAN);

        let mut zero_width = region(2, 2, 0., None);
        zero_width.bounds.size.width = ScaledPixels(0.);

        let mut negative_height = region(3, 3, 0., None);
        negative_height.bounds.size.height = ScaledPixels(-10.);

        let mut negative_radius = region(4, 4, 0., None);
        negative_radius.corner_radius = ScaledPixels(-2.);

        let empty_clip = masked(
            region(5, 5, 500., None),
            Bounds {
                origin: point(ScaledPixels(0.), ScaledPixels(0.)),
                size: size(ScaledPixels(100.), ScaledPixels(100.)),
            },
        );

        let valid = region(6, 6, 20., None);
        let regions = [
            nan_mask,
            zero_width,
            negative_height,
            negative_radius,
            empty_clip,
            valid,
        ];
        let layout = GlassLayout::with_groups(&regions, [], 2., [0., 0., 800., 600.], None, true);
        assert_eq!(layout.regions.len(), 1);
        assert_eq!(layout.regions[0].0, 6);
    }

    #[test]
    fn group_apply_respects_autolayout_managed_slot() {
        let mut fixture = GlassFixture::new();
        if group_class().is_none() {
            return;
        }
        let regions = [
            masked(region(1, 1, 0., Some(9)), sidebar_mask()),
            masked(region(2, 2, 240., Some(9)), sidebar_mask()),
        ];
        let layout = GlassLayout::new(&regions, [], 2., [0., 0., 400., 300.], None);
        let units = with_disabled_actions(|| {
            fixture
                .glass
                .sync(&layout, &fixture.host, &fixture.gpui_view)
        });
        assert_eq!(units.len(), 1);
        let (_, container) = &units[0];
        let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
        let translates: Bool =
            unsafe { msg_send![&*slot, translatesAutoresizingMaskIntoConstraints] };
        assert!(!translates.as_bool());
        assert_eq!(slot.frame().size.width, 0.);
        unsafe {
            let _: () = msg_send![&**container, layoutSubtreeIfNeeded];
        }
        assert_eq!(slot.frame().size.width, 140.);
        fixture.glass.remove();
    }

    #[test]
    fn layout_splits_a_group_around_what_is_painted_between_overlapping_members() {
        let frame = [0., 0., 800., 600.];
        let page = |x: f32| Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(0.)),
            size: size(ScaledPixels(150.), ScaledPixels(600.)),
        };
        let regions = [region(1, 1, 0., Some(9)), region(2, 3, 120., Some(9))];

        let split = GlassLayout::with_groups(&regions, [(2, page(50.))], 2., frame, None, true);
        assert_eq!(
            split.groups,
            [(opaque_group(9, 0), 1), (opaque_group(9, 1), 3)]
        );
        assert_eq!(
            split.units(&["first", "second"], &["lower", "upper"]),
            [(1, "lower"), (3, "upper")]
        );

        let apart = GlassLayout::with_groups(&regions, [(2, page(400.))], 2., frame, None, true);
        assert_eq!(apart.groups, [(opaque_group(9, 0), 3)]);

        let tied = GlassLayout::with_groups(&regions, [(3, page(50.))], 2., frame, None, true);
        assert_eq!(tied.groups, [(opaque_group(9, 0), 3)]);

        let between = [
            region(1, 1, 0., Some(9)),
            region(3, 2, 40., None),
            region(2, 3, 120., Some(9)),
        ];
        let split_by_glass = GlassLayout::with_groups(&between, [], 2., frame, None, true);
        assert_eq!(
            split_by_glass.groups,
            [(opaque_group(9, 0), 1), (opaque_group(9, 1), 3)]
        );
    }

    #[test]
    fn layout_keeps_differing_alphas_in_separate_groups() {
        let frame = [0., 0., 800., 600.];
        let faint = |id, order, x, group_id| LiquidGlassRegion {
            alpha: 0.5,
            ..region(id, order, x, group_id)
        };
        let regions = [
            region(1, 1, 0., Some(9)),
            faint(2, 2, 120., Some(9)),
            faint(3, 3, 240., Some(9)),
            faint(4, 4, 400., None),
            LiquidGlassRegion {
                alpha: f32::NAN,
                ..region(5, 5, 600., None)
            },
            LiquidGlassRegion {
                alpha: 3.,
                ..region(6, 6, 600., None)
            },
        ];
        let layout = GlassLayout::with_groups(&regions, [], 2., frame, None, true);
        let faint_group = group_key(9, 0.5, 0);
        assert_eq!(layout.groups, [(opaque_group(9, 0), 1), (faint_group, 3)]);
        let placed = layout
            .regions
            .iter()
            .map(|(_, _, placement)| (placement.group, placement.alpha))
            .collect::<Vec<_>>();
        assert_eq!(
            placed,
            [
                (Some(opaque_group(9, 0)), 1.),
                (Some(faint_group), 1.),
                (Some(faint_group), 1.),
                (None, 0.5),
                (None, 1.),
                (None, 1.),
            ]
        );

        let ungrouped = GlassLayout::with_groups(&regions, [], 2., frame, None, false);
        assert!(ungrouped.groups.is_empty());
        assert_eq!(
            ungrouped
                .regions
                .iter()
                .map(|(_, _, placement)| placement.alpha)
                .collect::<Vec<_>>(),
            [1., 0.5, 0.5, 0.5, 1., 1.]
        );
    }

    #[test]
    fn opaque_holes_are_cut_out_of_a_glass_views_mask() {
        let glass = region(1, 3, 40., None);
        let left_half = Bounds {
            origin: point(ScaledPixels(40.), ScaledPixels(40.)),
            size: size(ScaledPixels(50.), ScaledPixels(60.)),
        };
        let layout = GlassLayout::new(&[glass], [], 2., [0., 0., 400., 300.], None).with_holes(
            &[(3, left_half), (9, left_half)],
            2.,
            [0., 0., 400., 300.],
        );
        let placement = layout.regions[0].2.clone();
        assert_eq!(placement.holes, vec![[0., 0., 25., 30.]]);

        let view: Retained<NSView> = unsafe {
            msg_send![
                msg_send![class!(NSView), alloc],
                initWithFrame: rect(placement.frame)
            ]
        };
        view.setWantsLayer(true);
        set_clip(&view, &placement);
        let layer = layer_of(&view).expect("a layer");
        let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
        let mask = mask.expect("a mask");
        let path: *const CGPath = unsafe { msg_send![&*mask, path] };
        let shows = |x: f64, y: f64| unsafe {
            CGPath::contains_point(
                path.as_ref(),
                ptr::null(),
                objc2_core_foundation::CGPoint::new(x, y),
                false,
            )
        };
        assert!(
            !shows(12., 15.),
            "the glass is cut out under the opaque half"
        );
        assert!(shows(37., 15.), "the uncovered half keeps its glass");

        let clear = GlassLayout::new(&[glass], [], 2., [0., 0., 400., 300.], None);
        set_clip(&view, &clear.regions[0].2);
        let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
        assert!(mask.is_none());
    }

    fn mask_shows(placement: &GlassPlacement) -> impl Fn(f64, f64) -> bool {
        let view: Retained<NSView> = unsafe {
            msg_send![
                msg_send![class!(NSView), alloc],
                initWithFrame: rect(placement.frame)
            ]
        };
        view.setWantsLayer(true);
        set_clip(&view, placement);
        let layer = layer_of(&view).expect("a layer");
        let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
        let mask = mask.expect("a mask");
        move |x, y| unsafe {
            let path: *const CGPath = msg_send![&*mask, path];
            CGPath::contains_point(
                path.as_ref(),
                ptr::null(),
                objc2_core_foundation::CGPoint::new(x, y),
                false,
            )
        }
    }

    fn scaled_rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(width), ScaledPixels(height)),
        }
    }

    #[test]
    fn overlapping_holes_cut_their_exact_union_and_many_holes_all_cut() {
        let glass = region(1, 3, 40., None);
        let frame = [0., 0., 400., 300.];
        let l_shape = GlassLayout::new(&[glass], [], 2., frame, None).with_holes(
            &[
                (3, scaled_rect(40., 40., 40., 60.)),
                (3, scaled_rect(40., 40., 100., 20.)),
            ],
            2.,
            frame,
        );
        let shows = mask_shows(&l_shape.regions[0].2);
        assert!(!shows(10., 10.), "under the vertical bar");
        assert!(!shows(35., 25.), "under the top bar");
        assert!(
            shows(35., 10.),
            "the corner the L leaves open keeps its glass"
        );

        let strips = (0..5)
            .map(|index| (3, scaled_rect(40. + 20. * index as f32, 40., 8., 60.)))
            .collect::<Vec<_>>();
        let many = GlassLayout::new(&[glass], [], 2., frame, None).with_holes(&strips, 2., frame);
        let shows = mask_shows(&many.regions[0].2);
        for index in 0..5 {
            let x = 10. * index as f64;
            assert!(!shows(x + 2., 15.), "strip {index} is cut");
            assert!(
                shows(x + 7., 15.),
                "the gap after strip {index} keeps its glass"
            );
        }
    }

    #[test]
    fn a_glass_view_under_many_holes_cuts_each_and_keeps_every_gap() {
        let mut glass = region(1, 3, 40., None);
        glass.bounds.size.width = ScaledPixels(400.);
        glass.content_mask = glass.bounds;
        let frame = [0., 0., 400., 300.];
        let strips = (0..10)
            .map(|index| (3, scaled_rect(40. + 18. * index as f32, 40., 6., 60.)))
            .collect::<Vec<_>>();
        let many = GlassLayout::new(&[glass], [], 2., frame, None).with_holes(&strips, 2., frame);
        let shows = mask_shows(&many.regions[0].2);
        for index in 0..10 {
            let x = 9. * index as f64;
            assert!(!shows(x + 1.5, 15.), "strip {index} is cut");
            assert!(
                shows(x + 5., 15.),
                "the gap after strip {index} keeps its glass"
            );
        }
        assert!(shows(68., 15.) && shows(77., 15.));
    }

    #[test]
    fn native_glass_views_take_the_alpha_and_stay_real_glass() {
        let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 300.));
        let (host, gpui_view): (Retained<NSView>, Retained<NSView>) = unsafe {
            (
                msg_send![msg_send![class!(NSView), alloc], initWithFrame: frame],
                msg_send![msg_send![class!(NSView), alloc], initWithFrame: frame],
            )
        };
        host.addSubview(&gpui_view);
        let mut glass = GlassHost::default();
        let sync = |glass: &mut GlassHost, alpha: f32| {
            let regions = [
                LiquidGlassRegion {
                    alpha,
                    ..region(1, 1, 0., None)
                },
                LiquidGlassRegion {
                    alpha,
                    ..region(2, 2, 200., Some(9))
                },
                LiquidGlassRegion {
                    alpha,
                    ..region(3, 3, 400., Some(9))
                },
            ];
            let layout = GlassLayout::new(&regions, [], 2., [0., 0., 400., 300.], None);
            with_disabled_actions(|| glass.sync(&layout, &host, &gpui_view))
        };
        let real_glass = |view: &NSView| -> bool {
            let class = AnyClass::get(c"NSGlassEffectView").unwrap();
            unsafe { msg_send![view, isKindOfClass: class] }
        };
        let grouped = group_class().is_some();

        let units = sync(&mut glass, 1.);
        assert_eq!(units.len(), if grouped { 2 } else { 3 });
        assert!(units.iter().all(|(_, view)| view.alphaValue() == 1.));

        let units = sync(&mut glass, 0.5);
        let (_, single) = &units[0];
        assert_eq!(single.alphaValue(), 0.5);
        assert!(!single.isHidden());
        assert_eq!(real_glass(single), liquid_glass_available());
        assert_eq!(
            single.downcast_ref::<NSVisualEffectView>().is_some(),
            !liquid_glass_available()
        );
        if grouped {
            let (_, container) = &units[1];
            assert_eq!(container.alphaValue(), 0.5);
            let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
            let members = slot.subviews();
            assert_eq!(members.len(), 2);
            for member in members.iter() {
                assert_eq!(member.alphaValue(), 1.);
                assert!(real_glass(&member));
            }
        } else {
            assert!(units.iter().all(|(_, view)| view.alphaValue() == 0.5));
        }

        let units = sync(&mut glass, 1.);
        assert!(units.iter().all(|(_, view)| view.alphaValue() == 1.));
        assert!(units.iter().all(|(_, view)| !view.isHidden()));
        glass.remove();
    }

    struct GlassFixture {
        host: Retained<NSView>,
        gpui_view: Retained<NSView>,
        glass: GlassHost,
    }

    impl GlassFixture {
        fn new() -> Self {
            let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 300.));
            let (host, gpui_view): (Retained<NSView>, Retained<NSView>) = unsafe {
                (
                    msg_send![msg_send![class!(NSView), alloc], initWithFrame: frame],
                    msg_send![msg_send![class!(NSView), alloc], initWithFrame: frame],
                )
            };
            host.addSubview(&gpui_view);
            NATIVE_CALLS.take();
            Self {
                host,
                gpui_view,
                glass: GlassHost::default(),
            }
        }

        fn sync(&mut self, regions: &[LiquidGlassRegion]) -> Vec<&'static str> {
            let layout = GlassLayout::new(regions, [], 2., [0., 0., 400., 300.], None);
            with_disabled_actions(|| self.glass.sync(&layout, &self.host, &self.gpui_view));
            NATIVE_CALLS.take()
        }

        fn placed(&self) -> Vec<(*const NSView, Option<*const NSView>, usize)> {
            self.glass
                .owned_views()
                .map(|view| {
                    let parent = unsafe { view.superview() };
                    let index = parent
                        .as_ref()
                        .and_then(|parent| {
                            parent.subviews().iter().position(|subview| {
                                Retained::as_ptr(&subview) == Retained::as_ptr(view)
                            })
                        })
                        .unwrap_or(usize::MAX);
                    (
                        Retained::as_ptr(view),
                        parent.as_ref().map(Retained::as_ptr),
                        index,
                    )
                })
                .collect()
        }

        fn below_gpui_view(&self, view: &NSView) -> bool {
            let subviews = self.host.subviews();
            let position = |target: &NSView| {
                subviews
                    .iter()
                    .position(|subview| ptr::eq(&*subview, target))
            };
            position(view) < position(&self.gpui_view)
        }
    }

    fn count(calls: &[&str], call: &str) -> usize {
        calls.iter().filter(|recorded| **recorded == call).count()
    }

    #[test]
    fn glass_on_a_painted_card_is_backed_by_the_card_beyond_its_rim() {
        let card = Bounds {
            origin: point(ScaledPixels(0.), ScaledPixels(0.)),
            size: size(ScaledPixels(600.), ScaledPixels(300.)),
        };
        let card_fill = gpui::hsla(0., 0., 0.17, 1.);
        let frame = [0., 0., 400., 300.];
        let mut scene = gpui::Scene::default();
        scene.insert_primitive(gpui::Quad {
            bounds: card,
            content_mask: gpui::ContentMask { bounds: card },
            background: card_fill.into(),
            ..gpui::Quad::default()
        });
        scene.insert_liquid_glass(region(1, 0, 200., None));
        scene.insert_liquid_glass(region(2, 0, 4., None));
        scene.insert_liquid_glass(region(3, 0, 700., None));
        scene.finish();
        let underlay = super::super::underlay::Underlay::over_window(&scene, 1.);
        let layout = GlassLayout::new(&scene.liquid_glass_regions, [], 2., frame, None)
            .with_backings(
                &underlay.glass_backings(&scene.liquid_glass_regions),
                2.,
                frame,
            );
        let backing = |id: u64| {
            layout
                .regions
                .iter()
                .find(|(region, ..)| *region == id)
                .and_then(|(_, _, placement)| placement.backing)
        };
        let inside = backing(1).expect("glass on the card is backed");
        assert_eq!(inside.frame, [-6., -6., 62., 42.]);
        let expected = Rgba::from(card_fill);
        assert!((inside.color.r - expected.r).abs() < 1e-4);
        assert_eq!(inside.color.a, 1.);
        let edge = backing(2).expect("glass at the card's edge is backed");
        assert_eq!(
            edge.frame,
            [-2., -6., 58., 42.],
            "the backing stops at the card"
        );
        assert_eq!(backing(3), None, "glass off the card samples what is there");

        if !liquid_glass_available() {
            return;
        }
        let mut fixture = GlassFixture::new();
        let backed_layer = |fixture: &GlassFixture| {
            fixture
                .glass
                .owned_views()
                .find(|view| view.frame() == rect([100., 250., 50., 30.]))
                .and_then(|view| {
                    let layer = layer_of(view)?;
                    let sublayers: Option<Retained<objc2_foundation::NSArray<AnyObject>>> =
                        unsafe { msg_send![&*layer, sublayers] };
                    let first = sublayers?.firstObject()?;
                    let name: Option<Retained<NSString>> = unsafe { msg_send![&*first, name] };
                    name.is_some_and(|name| name.to_string() == BACKING_LAYER)
                        .then_some(first)
                })
        };
        with_disabled_actions(|| {
            fixture
                .glass
                .sync(&layout, &fixture.host, &fixture.gpui_view)
        });
        let under = backed_layer(&fixture).expect("the backing is the glass view's bottom layer");
        let under_frame: NSRect = unsafe { msg_send![&*under, frame] };
        assert_eq!(under_frame, rect([-6., -6., 62., 42.]));
        let color: *const CGColor = unsafe { msg_send![&*under, backgroundColor] };
        assert!(!color.is_null());

        let bare = GlassLayout::new(&scene.liquid_glass_regions, [], 2., frame, None);
        with_disabled_actions(|| fixture.glass.sync(&bare, &fixture.host, &fixture.gpui_view));
        assert!(
            backed_layer(&fixture).is_none(),
            "an unbacked view drops it"
        );
        fixture.glass.remove();
    }

    #[test]
    fn reshowing_a_hidden_glass_view_only_unhides_it() {
        let mut fixture = GlassFixture::new();
        let regions = [region(1, 1, 0., None)];
        fixture.sync(&regions);
        let placed = fixture.placed();

        assert_eq!(fixture.sync(&[]), ["hide"]);
        assert_eq!(fixture.sync(&regions), ["show"]);
        assert_eq!(fixture.placed(), placed);
        fixture.glass.remove();
    }

    #[test]
    fn a_profile_switch_and_back_reparents_nothing() {
        let mut fixture = GlassFixture::new();
        let grouped = group_class().is_some();
        let profile = [
            region(1, 1, 0., None),
            region(2, 2, 120., Some(9)),
            region(3, 3, 240., Some(9)),
            region(4, 4, 600., None),
        ];
        let other = [region(1, 1, 0., None)];
        fixture.sync(&profile);
        let placed = fixture.placed();

        let switched = fixture.sync(&other);
        assert_eq!(count(&switched, "hide"), 3);
        assert_eq!(count(&switched, "group hide"), usize::from(grouped));

        let back = fixture.sync(&profile);
        assert_eq!(count(&back, "add"), 0, "{back:?}");
        assert_eq!(count(&back, "group add"), 0, "{back:?}");
        let mut expected = vec!["show"; 3];
        if grouped {
            expected.insert(0, "group show");
        }
        assert_eq!(back, expected);
        assert_eq!(fixture.placed(), placed);

        fixture.sync(&other);
        let moved = [
            region(1, 1, 0., None),
            region(3, 2, 240., Some(9)),
            region(2, 3, 120., Some(9)),
            LiquidGlassRegion {
                alpha: 0.5,
                ..region(4, 4, 650., None)
            },
        ];
        let calls = fixture.sync(&moved);
        assert_eq!(count(&calls, "add"), 0, "{calls:?}");
        assert_eq!(count(&calls, "frame"), 1, "{calls:?}");
        assert_eq!(count(&calls, "alpha"), 1, "{calls:?}");
        let units = with_disabled_actions(|| {
            fixture.glass.sync(
                &GlassLayout::new(&moved, [], 2., [0., 0., 400., 300.], None),
                &fixture.host,
                &fixture.gpui_view,
            )
        });
        assert!(NATIVE_CALLS.take().is_empty());
        assert!(units.iter().all(|(_, unit)| !unit.isHidden()));
        assert!(units.iter().all(|(_, unit)| fixture.below_gpui_view(unit)));
        if grouped {
            let (_, container) = &units[1];
            let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
            let members = slot
                .subviews()
                .iter()
                .map(|member| member.frame().origin.x)
                .collect::<Vec<_>>();
            assert_eq!(members, [120., 60.]);
        }
        fixture.glass.remove();
    }

    #[test]
    fn a_reused_view_moves_to_its_new_group_and_keeps_the_slot_order() {
        let mut fixture = GlassFixture::new();
        if group_class().is_none() {
            return;
        }
        fixture.sync(&[region(1, 1, 0., Some(9)), region(2, 2, 200., None)]);
        fixture.sync(&[]);

        let calls = fixture.sync(&[region(1, 1, 0., Some(9)), region(2, 2, 200., Some(9))]);
        assert_eq!(count(&calls, "add"), 1, "{calls:?}");
        let units = with_disabled_actions(|| {
            fixture.glass.sync(
                &GlassLayout::new(
                    &[region(1, 1, 0., Some(9)), region(2, 2, 200., Some(9))],
                    [],
                    2.,
                    [0., 0., 400., 300.],
                    None,
                ),
                &fixture.host,
                &fixture.gpui_view,
            )
        });
        assert_eq!(units.len(), 1);
        let (_, container) = &units[0];
        assert!(fixture.below_gpui_view(container));
        let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
        let members = slot.subviews();
        assert_eq!(members.len(), 2);
        assert!(members.iter().all(|member| !member.isHidden()));
        assert_eq!(
            members
                .iter()
                .map(|member| member.frame().origin.x)
                .collect::<Vec<_>>(),
            [0., 100.]
        );
        fixture.glass.remove();
    }

    #[test]
    fn a_restored_member_follows_its_group_to_a_reassigned_container() {
        let mut fixture = GlassFixture::new();
        if group_class().is_none() {
            return;
        }
        let first = region(1, 1, 0., Some(9));
        let second = region(2, 2, 200., Some(7));
        fixture.sync(&[first, region(2, 2, 200., None)]);
        fixture.sync(&[second]);

        let calls = fixture.sync(&[first, second]);
        assert_eq!(count(&calls, "add"), 1, "{calls:?}");
        let layout = GlassLayout::new(&[first, second], [], 2., [0., 0., 400., 300.], None);
        let units = with_disabled_actions(|| {
            fixture
                .glass
                .sync(&layout, &fixture.host, &fixture.gpui_view)
        });
        assert!(NATIVE_CALLS.take().is_empty());
        let members = units
            .iter()
            .map(|(_, container)| {
                let slot: Retained<NSView> = unsafe { msg_send![&**container, contentView] };
                slot.subviews()
                    .iter()
                    .filter(|member| !member.isHidden())
                    .map(|member| member.frame().origin.x)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(members, [vec![0.], vec![100.]]);
        fixture.glass.remove();
    }

    #[test]
    fn a_member_restored_into_the_same_container_is_not_reparented() {
        let mut fixture = GlassFixture::new();
        if group_class().is_none() {
            return;
        }
        let regions = [region(1, 1, 0., Some(9)), region(2, 2, 200., Some(9))];
        fixture.sync(&regions);
        let placed = fixture.placed();
        fixture.sync(&regions[..1]);

        let calls = fixture.sync(&regions);
        assert_eq!(calls, ["show"]);
        assert_eq!(fixture.placed(), placed);
        fixture.glass.remove();
    }
}
