use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use ardia_state::windows::WindowKind;
use ardia_state::{ProfileId, WindowId};
use gpui::{App, InteractiveElement, MouseButton, MouseDownEvent, NavigationDirection, Window};

use crate::keybindings::MouseShortcutTable;
use crate::msg::{Emit, Msg};
use crate::sidebar::motion_clock;
use crate::sidebar::pager::with_pager;
use crate::window::chrome::Chrome;

pub const STEP_COUNT: &str = "profile_mouse_button_steps";

struct ProfileSteps {
    order: Arc<Vec<ProfileId>>,
    at: Cell<usize>,
    bound: MouseShortcutTable,
    emit: Emit,
    window_id: WindowId,
}

impl ProfileSteps {
    fn press(
        &self,
        direction: NavigationDirection,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut App,
    ) {
        let button = MouseButton::Navigate(direction);
        if crate::settings::mouse_stored(button, event.modifiers)
            .is_some_and(|stored| self.bound.binds(&stored))
        {
            return;
        }
        cx.stop_propagation();
        let target = match direction {
            NavigationDirection::Back => self.at.get().checked_sub(1),
            NavigationDirection::Forward => Some(self.at.get() + 1),
        };
        let Some((target, profile)) =
            target.and_then(|target| Some((target, self.order.get(target)?.clone())))
        else {
            return;
        };
        self.at.set(target);
        with_pager(self.window_id.as_str(), |pager| {
            pager.page_to(&profile, target, motion_clock::now(), true);
        });
        ardia_telemetry::counts::count(STEP_COUNT);
        self.emit.send(
            Msg::Store(ardia_state::Action::SwitchProfile {
                window: self.window_id.clone(),
                profile,
            }),
            window,
            cx,
        );
        window.refresh();
    }
}

pub fn switch_profiles<E: InteractiveElement>(element: E, c: &Chrome) -> E {
    if !c.state.settings.mouse_buttons_switch_profiles || c.window.kind == WindowKind::Incognito {
        return element;
    }
    let Some(index) = c
        .state
        .profile_order
        .iter()
        .position(|id| *id == c.window.profile_id)
    else {
        return element;
    };
    let steps = Rc::new(ProfileSteps {
        order: Arc::clone(&c.state.profile_order),
        at: Cell::new(index),
        bound: MouseShortcutTable::of(c.state),
        emit: c.emit.clone(),
        window_id: c.window.id.clone(),
    });
    [NavigationDirection::Back, NavigationDirection::Forward]
        .into_iter()
        .fold(element, |element, direction| {
            let steps = Rc::clone(&steps);
            element.on_mouse_down(
                MouseButton::Navigate(direction),
                move |event, window, cx| steps.press(direction, event, window, cx),
            )
        })
}
