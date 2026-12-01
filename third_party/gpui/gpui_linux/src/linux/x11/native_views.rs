use std::{
    any::Any,
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
};

use gpui::{Bounds, NativeViewId, PaintNativeView, Pixels, Point, ScaledPixels, Scene};
use gpui_util::ResultExt as _;
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{self, ConnectionExt as _},
    xcb_ffi::XCBConnection,
};

type HitTestCallback = Box<dyn FnMut(Point<Pixels>) -> Option<NativeViewId>>;
type FocusedCallback = Box<dyn FnMut(NativeViewId)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeViewPlacement {
    pub(crate) container: [i32; 4],
    pub(crate) view: [i32; 4],
}

impl NativeViewPlacement {
    pub(crate) fn new(native_view: &PaintNativeView) -> Option<Self> {
        let bounds = native_view.bounds;
        let visible = bounds.intersect(&native_view.content_mask.bounds);
        if visible.is_empty() {
            return None;
        }
        let container = device_rect(visible);
        if container[2] <= 0 || container[3] <= 0 {
            return None;
        }
        let [x, y, width, height] = device_rect(bounds);
        Some(Self {
            container,
            view: [
                x - container[0],
                y - container[1],
                width.max(1),
                height.max(1),
            ],
        })
    }
}

fn device_rect(bounds: Bounds<ScaledPixels>) -> [i32; 4] {
    let left = bounds.origin.x.0.round() as i32;
    let top = bounds.origin.y.0.round() as i32;
    let right = (bounds.origin.x + bounds.size.width).0.round() as i32;
    let bottom = (bounds.origin.y + bounds.size.height).0.round() as i32;
    [left, top, right - left, bottom - top]
}

fn clamp_size(value: i32) -> u32 {
    value.clamp(1, i32::from(i16::MAX)) as u32
}

fn clamp_position(value: i32) -> i32 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

struct AttachedView {
    id: NativeViewId,
    view: xproto::Window,
    container: xproto::Window,
    original_parent: xproto::Window,
    view_alive: bool,
    placement: Option<NativeViewPlacement>,
}

pub(crate) struct X11NativeViews {
    xcb: Rc<XCBConnection>,
    window: xproto::Window,
    views: RefCell<Vec<AttachedView>>,
    stacked: RefCell<Vec<NativeViewId>>,
    focused: Cell<Option<NativeViewId>>,
    hit_test: Cell<Option<HitTestCallback>>,
    focused_callback: Cell<Option<FocusedCallback>>,
}

struct X11NativeViewAttachment {
    views: Weak<X11NativeViews>,
    id: NativeViewId,
}

impl Drop for X11NativeViewAttachment {
    fn drop(&mut self) {
        if let Some(views) = self.views.upgrade() {
            views.detach(self.id);
        }
    }
}

impl X11NativeViews {
    pub(crate) fn new(xcb: Rc<XCBConnection>, window: xproto::Window) -> Rc<Self> {
        Rc::new(Self {
            xcb,
            window,
            views: RefCell::default(),
            stacked: RefCell::default(),
            focused: Cell::new(None),
            hit_test: Cell::new(None),
            focused_callback: Cell::new(None),
        })
    }

    pub(crate) fn set_hit_test_callback(&self, callback: HitTestCallback) {
        self.hit_test.set(Some(callback));
    }

    pub(crate) fn set_focused_callback(&self, callback: Box<dyn FnMut(NativeViewId)>) {
        self.focused_callback.set(Some(callback));
    }

    pub(crate) fn attach(
        self: &Rc<Self>,
        id: NativeViewId,
        view: NonNull<c_void>,
    ) -> Option<Box<dyn Any>> {
        let Ok(view) = xproto::Window::try_from(view.as_ptr() as usize) else {
            log::error!("a native view on X11 must be a window ID");
            return None;
        };
        let setup = self.xcb.setup();
        let owned_by_this_connection =
            view & !setup.resource_id_mask == setup.resource_id_base & !setup.resource_id_mask;
        if view == self.window
            || owned_by_this_connection
            || self
                .views
                .borrow()
                .iter()
                .any(|attached| attached.view == view)
        {
            log::error!("this native view can't be attached to this window");
            return None;
        }
        let original_parent = match self.xcb.query_tree(view).map(|cookie| cookie.reply()) {
            Ok(Ok(tree)) => tree.parent,
            _ => {
                log::error!("a native view must be a live X window");
                return None;
            }
        };
        let container = match self.create_container() {
            Ok(container) => container,
            Err(error) => {
                log::error!("creating a native view host window: {error:#}");
                return None;
            }
        };
        let was_mapped = self
            .xcb
            .get_window_attributes(view)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|attributes| attributes.map_state != xproto::MapState::UNMAPPED);
        let saved = std::cell::Cell::new(false);
        let changed = std::cell::Cell::new(false);
        let reparented = (|| -> anyhow::Result<()> {
            self.xcb
                .change_save_set(xproto::SetMode::INSERT, view)?
                .check()?;
            saved.set(true);
            changed.set(true);
            self.xcb.change_window_attributes(
                view,
                &xproto::ChangeWindowAttributesAux::new().event_mask(
                    xproto::EventMask::FOCUS_CHANGE | xproto::EventMask::STRUCTURE_NOTIFY,
                ),
            )?;
            self.xcb.unmap_window(view)?;
            self.xcb.reparent_window(view, container, 0, 0)?.check()?;
            self.xcb.map_window(view)?;
            self.xcb.flush()?;
            Ok(())
        })();
        if let Err(error) = reparented {
            log::error!("moving a native view into its GPUI window: {error:#}");
            if self.parent_of(view) == Some(container) {
                self.xcb
                    .reparent_window(view, original_parent, 0, 0)
                    .log_err();
            }
            if saved.get() {
                self.xcb
                    .change_save_set(xproto::SetMode::DELETE, view)
                    .log_err();
            }
            if changed.get() {
                self.xcb
                    .change_window_attributes(
                        view,
                        &xproto::ChangeWindowAttributesAux::new()
                            .event_mask(xproto::EventMask::NO_EVENT),
                    )
                    .log_err();
                if was_mapped {
                    self.xcb.map_window(view).log_err();
                }
            }
            if self.parent_of(view) != Some(container) {
                self.xcb.destroy_window(container).log_err();
            }
            self.xcb.flush().log_err();
            return None;
        }
        self.views.borrow_mut().push(AttachedView {
            id,
            view,
            container,
            original_parent,
            view_alive: true,
            placement: None,
        });
        Some(Box::new(X11NativeViewAttachment {
            views: Rc::downgrade(self),
            id,
        }))
    }

    fn create_container(&self) -> anyhow::Result<xproto::Window> {
        let container = self.xcb.generate_id()?;
        self.xcb
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                container,
                self.window,
                0,
                0,
                1,
                1,
                0,
                xproto::WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &xproto::CreateWindowAux::new(),
            )?
            .check()?;
        Ok(container)
    }

    pub(crate) fn detach(&self, id: NativeViewId) {
        let removed = {
            let mut views = self.views.borrow_mut();
            let Some(index) = views.iter().position(|attached| attached.id == id) else {
                return;
            };
            views.remove(index)
        };
        self.stacked.borrow_mut().retain(|stacked| *stacked != id);
        if self.focused.get() == Some(id) {
            self.focused.set(None);
        }
        self.release(removed);
        self.xcb.flush().log_err();
    }

    pub(crate) fn detach_all(&self) {
        let views = std::mem::take(&mut *self.views.borrow_mut());
        self.stacked.borrow_mut().clear();
        self.focused.set(None);
        for attached in views {
            self.release(attached);
        }
        self.xcb.flush().log_err();
    }

    fn release(&self, attached: AttachedView) {
        let released = !attached.view_alive || self.return_view(&attached);
        if released {
            self.xcb.destroy_window(attached.container).log_err();
        } else {
            log::error!("a native view could not leave its GPUI window, so its host stays");
        }
    }

    fn return_view(&self, attached: &AttachedView) -> bool {
        if self.parent_of(attached.view) != Some(attached.container) {
            self.xcb
                .change_save_set(xproto::SetMode::DELETE, attached.view)
                .log_err();
            return true;
        }
        self.xcb.unmap_window(attached.view).log_err();
        self.xcb
            .change_window_attributes(
                attached.view,
                &xproto::ChangeWindowAttributesAux::new().event_mask(xproto::EventMask::NO_EVENT),
            )
            .log_err();
        let root = self.root();
        let attempts = [
            (attached.original_parent, false),
            (root, false),
            (root, true),
        ];
        for (parent, clear_background) in attempts {
            if clear_background {
                self.xcb
                    .change_window_attributes(
                        attached.view,
                        &xproto::ChangeWindowAttributesAux::new().background_pixmap(x11rb::NONE),
                    )
                    .log_err();
            }
            let reparented = self
                .xcb
                .reparent_window(attached.view, parent, 0, 0)
                .map_err(anyhow::Error::from)
                .and_then(|cookie| cookie.check().map_err(anyhow::Error::from));
            if reparented.is_ok() {
                self.xcb
                    .change_save_set(xproto::SetMode::DELETE, attached.view)
                    .log_err();
                return true;
            }
        }
        self.parent_of(attached.view) != Some(attached.container)
    }

    fn parent_of(&self, window: xproto::Window) -> Option<xproto::Window> {
        self.xcb
            .query_tree(window)
            .ok()?
            .reply()
            .ok()
            .map(|tree| tree.parent)
    }

    fn root(&self) -> xproto::Window {
        self.xcb
            .query_tree(self.window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or(x11rb::NONE, |tree| tree.root)
    }

    pub(crate) fn view_destroyed(&self, view: xproto::Window) {
        for attached in self.views.borrow_mut().iter_mut() {
            if attached.view == view && attached.view_alive {
                attached.view_alive = false;
                attached.placement = None;
                self.xcb.unmap_window(attached.container).log_err();
            }
        }
        self.xcb.flush().log_err();
    }

    pub(crate) fn id_for_view(&self, view: xproto::Window) -> Option<NativeViewId> {
        self.views
            .borrow()
            .iter()
            .find(|attached| attached.view == view)
            .map(|attached| attached.id)
    }

    pub(crate) fn has_views(&self) -> bool {
        !self.views.borrow().is_empty()
    }

    pub(crate) fn scene_drawn(&self, scene: &Scene) {
        if self.views.borrow().is_empty() {
            return;
        }
        let mut shown_order = Vec::new();
        let mut placements = Vec::new();
        for native_view in scene.attached_native_views() {
            if shown_order.contains(&native_view.id) {
                continue;
            }
            let known = self
                .views
                .borrow()
                .iter()
                .any(|attached| attached.id == native_view.id);
            if !known {
                continue;
            }
            if let Some(placement) = NativeViewPlacement::new(native_view) {
                shown_order.push(native_view.id);
                placements.push((native_view.id, placement));
            }
        }
        let mut changed = false;
        {
            let mut views = self.views.borrow_mut();
            for attached in views.iter_mut() {
                let placement = placements
                    .iter()
                    .find(|(id, _)| *id == attached.id)
                    .map(|(_, placement)| *placement)
                    .filter(|_| attached.view_alive);
                if attached.placement != placement {
                    attached.placement = placement;
                    self.apply_placement(attached);
                    changed = true;
                }
            }
        }
        if *self.stacked.borrow() != shown_order {
            for id in &shown_order {
                if let Some(container) = self.container_of(*id) {
                    self.xcb
                        .configure_window(
                            container,
                            &xproto::ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE),
                        )
                        .log_err();
                }
            }
            *self.stacked.borrow_mut() = shown_order;
            changed = true;
        }
        if changed {
            if let Some(focused) = self.focused.get() {
                let ancestors = self.input_focus_ancestors();
                let focus_in_window = ancestors.contains(&self.window);
                let focus_in_view = self
                    .container_of(focused)
                    .is_some_and(|container| ancestors.contains(&container));
                if focus_in_window && !focus_in_view {
                    self.focus_view(focused);
                }
            }
            self.xcb.flush().log_err();
        }
    }

    fn apply_placement(&self, attached: &AttachedView) {
        match attached.placement {
            Some(placement) => {
                let [x, y, width, height] = placement.view;
                self.xcb
                    .configure_window(
                        attached.view,
                        &xproto::ConfigureWindowAux::new()
                            .x(clamp_position(x))
                            .y(clamp_position(y))
                            .width(clamp_size(width))
                            .height(clamp_size(height)),
                    )
                    .log_err();
                let [x, y, width, height] = placement.container;
                self.xcb
                    .configure_window(
                        attached.container,
                        &xproto::ConfigureWindowAux::new()
                            .x(clamp_position(x))
                            .y(clamp_position(y))
                            .width(clamp_size(width))
                            .height(clamp_size(height)),
                    )
                    .log_err();
                self.xcb.map_window(attached.container).log_err();
            }
            None => {
                self.xcb.unmap_window(attached.container).log_err();
            }
        }
    }

    fn container_of(&self, id: NativeViewId) -> Option<xproto::Window> {
        self.views
            .borrow()
            .iter()
            .find(|attached| attached.id == id)
            .map(|attached| attached.container)
    }

    fn focus_view(&self, id: NativeViewId) {
        let target = self
            .views
            .borrow()
            .iter()
            .find(|attached| {
                attached.id == id && attached.view_alive && attached.placement.is_some()
            })
            .map(|attached| attached.view);
        if let Some(view) = target {
            self.xcb
                .set_input_focus(xproto::InputFocus::PARENT, view, x11rb::CURRENT_TIME)
                .log_err();
        }
    }

    fn input_focus_ancestors(&self) -> Vec<xproto::Window> {
        let Ok(Ok(focus)) = self.xcb.get_input_focus().map(|cookie| cookie.reply()) else {
            return Vec::new();
        };
        let mut ancestors = vec![focus.focus];
        let mut current = focus.focus;
        while ancestors.len() < 64 {
            match self.parent_of(current) {
                Some(parent) if parent != x11rb::NONE => {
                    ancestors.push(parent);
                    current = parent;
                }
                _ => break,
            }
        }
        ancestors
    }

    fn input_focus_is_in_a_view(&self) -> bool {
        let ancestors = self.input_focus_ancestors();
        self.views
            .borrow()
            .iter()
            .any(|attached| ancestors.contains(&attached.container))
    }

    pub(crate) fn set_focused(&self, id: Option<NativeViewId>) {
        self.focused.set(id);
        match id {
            Some(id) => self.focus_view(id),
            None => {
                if self.input_focus_is_in_a_view() {
                    self.xcb
                        .set_input_focus(
                            xproto::InputFocus::PARENT,
                            self.window,
                            x11rb::CURRENT_TIME,
                        )
                        .log_err();
                }
            }
        }
        self.xcb.flush().log_err();
    }

    pub(crate) fn hit_test(&self, position: Point<Pixels>) -> Option<NativeViewId> {
        if !self.has_views() {
            return None;
        }
        let mut callback = self.hit_test.take()?;
        let id = callback(position);
        let replaced = self.hit_test.take();
        self.hit_test.set(replaced.or(Some(callback)));
        id.filter(|id| {
            self.views.borrow().iter().any(|attached| {
                attached.id == *id && attached.view_alive && attached.placement.is_some()
            })
        })
    }

    pub(crate) fn notify_focused(&self, id: NativeViewId) {
        if self.focused.get() == Some(id) {
            return;
        }
        let Some(mut callback) = self.focused_callback.take() else {
            return;
        };
        callback(id);
        let replaced = self.focused_callback.take();
        self.focused_callback.set(replaced.or(Some(callback)));
    }
}
