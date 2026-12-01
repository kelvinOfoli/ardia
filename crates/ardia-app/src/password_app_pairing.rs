use std::collections::HashMap;
use std::time::{Duration, Instant};

use ardia_engine::{EngineProfileId, EngineTabId, ExtensionInstallPrompt, ServiceEvent};
use ardia_state::windows::{Toast, ToastKind};
use ardia_state::{Action, BrowserState, ProfileId, WindowId};
use ardia_ui::popovers::toast::{PASSWORD_APP_DISMISS, PASSWORD_APP_OPEN, next_toast_id};
use ardia_ui::settings::extras::{
    ONE_PASSWORD_APP, ONE_PASSWORD_EXTENSIONS, PAIRING_TITLE, in_applications_folder, pairing_steps,
};
use serde_json::Value;

use crate::coordinator::AppCoordinator;

const PENDING: Duration = Duration::from_secs(10 * 60);
const ICON: &str = "key";

pub struct Asked {
    consent: crate::counted::Token,
    at: Instant,
    window: Option<WindowId>,
}

pub type AskKey = (String, String);

pub type Asks = HashMap<AskKey, Asked>;

#[cfg(test)]
thread_local! {
    static APP_PRESENT_FOR_TESTS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn password_app_present() -> bool {
    #[cfg(test)]
    if let Some(present) = APP_PRESENT_FOR_TESTS.with(std::cell::Cell::get) {
        return present;
    }
    std::path::Path::new(ONE_PASSWORD_APP).exists()
}

pub fn pairs_with_password_app(extension_id: &str) -> bool {
    ONE_PASSWORD_EXTENSIONS.contains(&extension_id)
}

pub fn pairing_toast(now: i64, in_applications: bool) -> Toast {
    Toast {
        id: next_toast_id(),
        kind: ToastKind::Info,
        message: format!("{PAIRING_TITLE}\n{}", pairing_steps(in_applications)),
        action: Some(format!("{PASSWORD_APP_OPEN}{ONE_PASSWORD_APP}")),
        icon: Some(ICON.to_owned()),
        created_at: now,
        expires_at: None,
    }
}

fn extension_folder(state: &BrowserState, profile: &ProfileId) -> String {
    let original = if profile.is_incognito() {
        profile.incognito_original()
    } else {
        profile.clone()
    };
    state.engine_profile(&original)
}

fn window_showing(
    state: &BrowserState,
    folder: &str,
    preferred: Option<&WindowId>,
) -> Option<WindowId> {
    preferred
        .into_iter()
        .chain(state.focus_order.iter())
        .chain(state.window_order.iter())
        .find(|id| {
            state.window(id.as_str()).is_some_and(|window| {
                window.kind.has_tabs() && extension_folder(state, &window.profile_id) == folder
            })
        })
        .cloned()
}

impl AppCoordinator {
    fn with_asked<R>(&self, run: impl FnOnce(&mut Asks) -> R) -> R {
        run(&mut self.bridge.lock().password_app_asks)
    }

    fn profile_of_engine(&self, state: &BrowserState, id: EngineProfileId) -> Option<ProfileId> {
        state
            .profiles
            .keys()
            .find(|profile| self.engine_profile(profile) == Some(id))
            .cloned()
    }

    fn lists_extension(&self, state: &BrowserState, folder: &str, extension_id: &str) -> bool {
        self.bridge
            .lock()
            .extension_lists
            .iter()
            .any(|(profile, items)| {
                extension_folder(state, profile) == folder
                    && items.iter().any(|(item, _)| item.id == extension_id)
            })
    }

    pub(crate) fn note_password_app_prompt(
        &self,
        profile: Option<EngineProfileId>,
        tab: Option<EngineTabId>,
        prompt: &ExtensionInstallPrompt,
    ) {
        if prompt.kind != "install" || !pairs_with_password_app(&prompt.id) {
            return;
        }
        let state = self.store().snapshot();
        let tab = tab.and_then(|tab| self.state_tab(tab));
        let owner = profile
            .and_then(|id| self.profile_of_engine(&state, id))
            .or_else(|| {
                tab.as_ref()
                    .and_then(|tab| state.tab(tab.as_str()))
                    .map(|tab| tab.profile_id.clone())
            });
        let Some(owner) = owner else {
            return;
        };
        let folder = extension_folder(&state, &owner);
        if self.lists_extension(&state, &folder, &prompt.id) {
            return;
        }
        let window = tab.and_then(|tab| self.window_of(&tab));
        self.with_asked(|asked| {
            asked.insert(
                (folder, prompt.id.clone()),
                Asked {
                    consent: crate::counted::token(),
                    at: Instant::now(),
                    window,
                },
            )
        });
    }

    pub(crate) fn password_app_extension_changed(&self, service: &ServiceEvent) {
        let text = |key: &str| service.payload.get(key).and_then(Value::as_str);
        if text("event") != Some("installed") {
            return;
        }
        let (Some(id), Some(folder)) = (text("id"), text("profile").or(service.profile.as_deref()))
        else {
            return;
        };
        self.show_password_app_pairing(&(folder.to_owned(), id.to_owned()));
    }

    pub(crate) fn password_app_lists_changed(&self) {
        let keys: Vec<AskKey> = self.with_asked(|asked| {
            asked.retain(|_, pending| pending.at.elapsed() <= PENDING);
            asked.keys().cloned().collect()
        });
        if keys.is_empty() {
            return;
        }
        let state = self.store().snapshot();
        for key in keys {
            if self.lists_extension(&state, &key.0, &key.1) {
                self.show_password_app_pairing(&key);
            }
        }
    }

    fn show_password_app_pairing(&self, key: &AskKey) {
        let Some(pending) = self.with_asked(|asked| asked.remove(key)) else {
            return;
        };
        if pending.at.elapsed() > PENDING || !password_app_present() {
            return;
        }
        let state = self.store().snapshot();
        let Some(window) = window_showing(&state, &key.0, pending.window.as_ref()) else {
            return;
        };
        ardia_telemetry::counts::add_for(pending.consent.as_ref(), "password_app_pairing_shown", 1);
        let shown: Vec<u64> = state
            .window(window.as_str())
            .map(|w| {
                w.chrome
                    .toasts
                    .iter()
                    .filter(|t| {
                        t.action
                            .as_deref()
                            .is_some_and(|a| a.starts_with(PASSWORD_APP_OPEN))
                    })
                    .map(|t| t.id)
                    .collect()
            })
            .unwrap_or_default();
        for id in shown {
            self.dispatch_quietly(Action::DismissToast {
                window: window.clone(),
                id,
            });
        }
        self.dispatch_quietly(Action::PushToast {
            window,
            toast: pairing_toast(ardia_state::store::now_ms(), in_applications_folder()),
        });
    }

    pub(crate) fn password_app_toast_command(&self, command: &str) -> bool {
        if command == PASSWORD_APP_DISMISS {
            return true;
        }
        let Some(path) = command.strip_prefix(PASSWORD_APP_OPEN) else {
            return false;
        };
        ardia_telemetry::counts::count("password_app_pairing_opened");
        self.open_file_path(path);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ardia_ui::popovers::toast::{title_lines, toast_buttons};
    use serde_json::json;

    const ONE_PASSWORD: &str = "aeblfdkhhhdcdjpifhhbdiojplfjncoa";

    fn prompt(kind: &str, id: &str) -> ExtensionInstallPrompt {
        ExtensionInstallPrompt {
            request_id: "r".into(),
            id: id.into(),
            kind: kind.into(),
            ..ExtensionInstallPrompt::default()
        }
    }

    fn installed(folder: &str, id: &str) -> ServiceEvent {
        ServiceEvent {
            topic: "extensions.changed".into(),
            profile: Some(folder.into()),
            off_the_record: false,
            payload: json!({"profile": folder, "id": id, "event": "installed"}),
        }
    }

    fn shown() -> u64 {
        ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref())
            .get("password_app_pairing_shown")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    #[test]
    fn the_toast_reads_and_acts_like_the_old_one() {
        let toast = pairing_toast(5, true);
        let action = toast.action.clone().expect("an action");
        assert_eq!(
            toast_buttons(&action),
            vec![
                (
                    "Open 1Password",
                    "openPasswordApp:/Applications/1Password.app".to_owned()
                ),
                ("Dismiss", PASSWORD_APP_DISMISS.to_owned()),
            ]
        );
        assert_eq!(title_lines(&toast), Some(1));
        assert_eq!(toast.expires_at, None, "sticky");
        assert_eq!(
            toast.message,
            "Connect to the 1Password app\nThe 1Password app unlocks its extension only in browsers it trusts. Until it trusts Ardia, the extension locks itself on its own timer. In the 1Password app, open Settings › Browser › Add Browser and choose Ardia."
        );
        assert!(
            pairing_toast(5, false)
                .message
                .contains("Move Ardia to your Applications folder")
        );
    }

    #[test]
    fn a_store_install_of_1password_shows_the_pairing_toast_once_in_its_window() {
        let _started = crate::telemetry::test_client::start(true);
        APP_PRESENT_FOR_TESTS.with(|present| present.set(Some(true)));
        let world = crate::tab_lifecycle::tests::World::new(0);
        let app = &world.app;
        let state = app.store().snapshot();
        let window = app.window_of(&world.front).expect("a window");
        let profile = state
            .tab(world.front.as_str())
            .expect("tab")
            .profile_id
            .clone();
        let folder = extension_folder(&state, &profile);
        let pairing = || {
            app.store()
                .snapshot()
                .window(window.as_str())
                .map(|w| {
                    w.chrome
                        .toasts
                        .iter()
                        .filter(|t| {
                            t.action
                                .as_deref()
                                .is_some_and(|a| a.starts_with(PASSWORD_APP_OPEN))
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        shown();
        let tab = Some(world.engine_tab(&world.front));
        app.note_password_app_prompt(None, tab, &prompt("install", "someotherextensionid"));
        app.note_password_app_prompt(None, tab, &prompt("permissions", ONE_PASSWORD));
        app.password_app_extension_changed(&installed(&folder, "someotherextensionid"));
        app.password_app_extension_changed(&installed(&folder, ONE_PASSWORD));
        assert_eq!(pairing(), 0, "only a 1Password install asks");
        app.note_password_app_prompt(None, tab, &prompt("install", ONE_PASSWORD));
        app.password_app_extension_changed(&installed("someone-else", ONE_PASSWORD));
        assert_eq!(pairing(), 0, "another profile's install");
        app.password_app_extension_changed(&installed(&folder, ONE_PASSWORD));
        assert_eq!(pairing(), 1);
        assert_eq!(shown(), 1);
        app.password_app_extension_changed(&installed(&folder, ONE_PASSWORD));
        assert_eq!(pairing(), 1, "shown once per install");
        assert!(app.password_app_toast_command(PASSWORD_APP_DISMISS));
        assert!(!app.password_app_toast_command("somethingElse"));

        app.note_password_app_prompt(None, tab, &prompt("install", ONE_PASSWORD));
        app.bridge.lock().extension_lists.insert(
            profile,
            vec![(
                ardia_ui::host_data::ExtensionItem {
                    id: ONE_PASSWORD.into(),
                    ..Default::default()
                },
                false,
            )],
        );
        app.password_app_lists_changed();
        assert_eq!(pairing(), 1, "the same window keeps one pairing toast");
        assert_eq!(shown(), 1, "a list refresh catches a missed install event");

        app.note_password_app_prompt(None, tab, &prompt("install", ONE_PASSWORD));
        app.password_app_extension_changed(&installed(&folder, ONE_PASSWORD));
        assert_eq!(shown(), 0, "already installed, nothing to ask");

        app.bridge.lock().extension_lists.clear();
        APP_PRESENT_FOR_TESTS.with(|present| present.set(Some(false)));
        app.note_password_app_prompt(None, tab, &prompt("install", ONE_PASSWORD));
        app.password_app_extension_changed(&installed(&folder, ONE_PASSWORD));
        assert_eq!(shown(), 0, "no 1Password app, no toast");
        APP_PRESENT_FOR_TESTS.with(|present| present.set(None));
        app.with_asked(|asked| asked.clear());
    }
}
