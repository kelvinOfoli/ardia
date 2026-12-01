use ardia_ui::host::OfficialPluginState;
use ardia_ui::plugins::model::ConsentOwner;
use serde_json::{Value, json};

use super::super::manifest::{PluginManifest, page_panel_of};
use super::{PluginService, ProcessState};

pub const ALREADY_ASKING: &str =
    "Ardia is already asking about a plugin. Answer that first, then try again.";
pub const PLUGIN_CALL_WAIT: std::time::Duration = std::time::Duration::from_secs(320);

pub type SocketAnswer = Result<Value, (&'static str, String)>;
pub type SocketDone = Box<dyn FnOnce(SocketAnswer) + Send>;
pub type Serving = Box<dyn Fn() -> bool + Send + Sync>;

fn params_problem(method: &str, params: &Value) -> Option<String> {
    let (takes, required): (&[&str], &[&str]) = match method {
        "plugins.enable" | "plugins.disable" | "plugins.remove" => (&["name"], &["name"]),
        "plugins.call" => (&["plugin", "tool", "input"], &["plugin", "tool"]),
        _ => (&[], &[]),
    };
    let fields = params.as_object()?;
    if let Some(key) = required.iter().find(|k| fields.get(**k).is_none()) {
        let mut shown = key.to_string();
        if let Some(first) = shown.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        return Some(format!("{method}: {shown} is required."));
    }
    if let Some(problem) = crate::control_methods::params_problem(method, params, takes) {
        return Some(problem.message);
    }
    required
        .iter()
        .find(|k| !fields[**k].is_string())
        .map(|key| format!("{method}: {key} must be a string."))
}

pub fn is_socket_method(method: &str) -> bool {
    matches!(
        method,
        "plugins"
            | "plugins.official"
            | "plugins.enable"
            | "plugins.disable"
            | "plugins.remove"
            | "plugins.call"
    )
}

pub fn contributions_of(m: &PluginManifest) -> Vec<&'static str> {
    let k = &m.contributes;
    let page_panel = page_panel_of(&k.panels);
    [
        (
            "settings",
            !k.settings.defaults.is_empty() || !k.settings.rows.is_empty(),
        ),
        ("commands", !k.commands.is_empty()),
        ("page", m.page.is_some()),
        ("process", m.sidecar.is_some()),
        ("programs", !k.programs.is_empty()),
        ("hooks", !k.hooks.is_empty()),
        ("tools", !k.tools.is_empty()),
        ("passwordManager", k.password_manager.is_some()),
        ("main", m.main.is_some()),
        (
            "menus",
            !k.menus_tab.is_empty() || !k.menus_group.is_empty(),
        ),
        ("toolbar", !k.toolbar.is_empty()),
        ("sidebarViews", !k.sidebar_views.is_empty()),
        (
            "panels",
            k.panels
                .iter()
                .any(|p| page_panel.is_none_or(|page| !std::ptr::eq(p, page))),
        ),
        ("omnibox", !k.omnibox.is_empty()),
        ("themes", !k.themes.is_empty()),
        ("siteSwitches", !k.site_switches.is_empty()),
        ("pageBar", k.page_bar.is_some()),
    ]
    .into_iter()
    .filter(|(_, has)| *has)
    .map(|(name, _)| name)
    .collect()
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

fn process_word(state: &ProcessState) -> &'static str {
    match state {
        ProcessState::Starting => "starting",
        ProcessState::Running { .. } => "running",
        ProcessState::Waiting { .. } => "waiting",
        ProcessState::Crashed(_) => "crashed",
        ProcessState::Failed(_) => "failed",
        ProcessState::Exited => "exited",
    }
}

fn official_word(state: OfficialPluginState) -> &'static str {
    match state {
        OfficialPluginState::Available => "available",
        OfficialPluginState::Installed => "installed",
        OfficialPluginState::ComingSoon => "comingSoon",
        OfficialPluginState::Unsupported => "unsupported",
    }
}

impl PluginService {
    pub fn socket_method(
        &self,
        method: &str,
        params: &Value,
        serving: Serving,
        _write: crate::request_ticket::WriteToken,
        done: SocketDone,
    ) {
        if let Some(problem) = params_problem(method, params) {
            return done(Err(("bad_request", problem)));
        }
        match method {
            "plugins" => done(Ok(self.socket_listing())),
            "plugins.official" => done(Ok(self.socket_official())),
            "plugins.call" => self.socket_call(params, done),
            "plugins.enable" => done(self.socket_enable(params)),
            "plugins.disable" => done(self.socket_disable(params)),
            "plugins.remove" => done(self.socket_remove(params, &*serving)),
            _ => done(Err((
                "unknown_method",
                format!("There's no method {method}."),
            ))),
        }
    }

    fn remove_left_record(&self, name: &str, serving: &dyn Fn() -> bool) -> SocketAnswer {
        let enabled = self
            .state
            .lock()
            .records
            .get(name)
            .is_some_and(|r| r.enabled);
        if enabled && !self.turn_plugin_off(name) {
            return Err((
                "failed",
                "It couldn't be turned off, because plugins.json couldn't be saved.".to_owned(),
            ));
        }
        if !serving() {
            return Err((
                "failed",
                "Control was turned off after Ardia turned it off, so its files are still there."
                    .to_owned(),
            ));
        }
        self.stop_process(name);
        self.remove_plugin_programs(name);
        if !serving() {
            return Err((
                "failed",
                "Control was turned off after Ardia unlinked its programs, so its files are still there."
                    .to_owned(),
            ));
        }
        let data = {
            let _closed = self.close_storage(name);
            self.delete_plugin_data(name)
        };
        let official = self.is_official_name(name);
        let secrets = if official {
            Ok(())
        } else {
            self.secrets.clear(name)
        };
        if !data {
            self.state.lock().data_to_delete.insert(name.to_owned());
        }
        let forgotten = self.forget_record(name);
        self.rescan();
        match (forgotten, secrets, data) {
            (false, _, _) => Err((
                "failed",
                "Its files are removed, but plugins.json couldn't be updated; Ardia drops its record the next time it can save.".to_owned(),
            )),
            (true, Err(reason), _) => Err(("failed", format!("Its files are removed, but {}", lower_first(&reason)))),
            (true, Ok(()), false) => Err((
                "failed",
                "Its folder is gone, but its data couldn't be deleted yet; Ardia tries again the next time it looks for plugins.".to_owned(),
            )),
            (true, Ok(()), true) => Ok(json!({ "ok": true })),
        }
    }

    fn socket_listing(&self) -> Value {
        let state = self.state.lock();
        let rows: Vec<Value> = state
            .listings
            .values()
            .map(|listing| {
                let name = &listing.name;
                let m = listing.read.manifest.as_ref();
                let record = state.records.get(name);
                let enabled = record.is_some_and(|r| r.enabled);
                let hash = listing.hash.as_ref();
                let approves = |h: &Option<String>| h.as_ref().is_some_and(|h| Some(h) == hash);
                let needs_review = enabled
                    && hash.is_some()
                    && record.is_some_and(|r| !approves(&r.approved) && !approves(&r.previous));
                json!({
                    "name": name,
                    "title": m.map_or_else(|| name.clone(), |m| m.title.clone()),
                    "version": m.and_then(|m| m.version.clone()),
                    "enabled": enabled,
                    "active": state.active(name).is_some(),
                    "needsReview": needs_review,
                    "process": state.supervised.get(name).map(|s| process_word(&s.state)),
                    "contributes": m.map(contributions_of).unwrap_or_default(),
                    "tools": m.map(|m| m.contributes.tools.iter().map(|t| json!({
                        "name": t.name,
                        "title": t.title,
                        "description": t.description,
                    })).collect::<Vec<Value>>()).unwrap_or_default(),
                    "problems": listing.read.problems,
                })
            })
            .collect();
        Value::Array(rows)
    }

    fn socket_official(&self) -> Value {
        Value::Array(
            self.official_plugins()
                .into_iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "title": p.title,
                        "blurb": p.blurb,
                        "icon": p.icon,
                        "version": p.version,
                        "example": p.example,
                        "update": p.update,
                        "state": official_word(p.state),
                    })
                })
                .collect(),
        )
    }

    fn socket_call(&self, params: &Value, done: SocketDone) {
        let (Some(plugin), Some(tool)) = (
            params.get("plugin").and_then(Value::as_str),
            params.get("tool").and_then(Value::as_str),
        ) else {
            return done(Err((
                "bad_request",
                "plugins.call needs a plugin and a tool.".to_owned(),
            )));
        };
        self.call_tool(
            plugin,
            tool,
            params.get("input").cloned(),
            json!({ "kind": "cli" }),
            None,
            None,
            done,
        );
    }

    fn named(params: &Value) -> Option<&str> {
        params.get("name").and_then(Value::as_str)
    }

    fn is_official_name(&self, name: &str) -> bool {
        self.folders.pin.iter().any(|p| p.name == name)
    }

    fn unknown(name: Option<&str>) -> SocketAnswer {
        Err((
            "bad_request",
            format!("There's no plugin {}.", name.unwrap_or("null")),
        ))
    }

    fn socket_enable(&self, params: &Value) -> SocketAnswer {
        let name = Self::named(params);
        let official = name.is_some_and(|n| self.is_official_name(n));
        let Some(name) = name.filter(|n| official || self.state.lock().listings.contains_key(*n))
        else {
            return Self::unknown(name);
        };
        if self.state.lock().active(name).is_some() {
            return Ok(json!({ "ok": true }));
        }
        if self.state.lock().consent.is_some() {
            return Err(("refused", ALREADY_ASKING.to_owned()));
        }
        if official {
            drop(self.install_official(name));
            self.env.open_plugin_settings(name);
            return Ok(json!({ "waiting": true }));
        }
        if !self.request_consent(name, ConsentOwner::Settings) {
            return Err((
                "refused",
                format!("{name} has problems, so it can't be turned on."),
            ));
        }
        self.env.open_plugin_settings(name);
        Ok(json!({ "waiting": true }))
    }

    fn socket_disable(&self, params: &Value) -> SocketAnswer {
        let name = Self::named(params);
        let (known, recorded) = name.map_or((false, false), |n| {
            let state = self.state.lock();
            (
                state.listings.contains_key(n) || self.is_official_name(n),
                state.records.get(n).is_some_and(|r| r.enabled),
            )
        });
        let Some(name) = name.filter(|_| known || recorded) else {
            return Self::unknown(name);
        };
        let on = self.state.lock().records.get(name).map(|r| r.enabled);
        if on != Some(true) {
            return Ok(json!({ "ok": true }));
        }
        if self.turn_plugin_off(name) {
            Ok(json!({ "ok": true }))
        } else {
            Err(("failed", "Couldn't save plugins.json.".to_owned()))
        }
    }

    fn socket_remove(&self, params: &Value, serving: &dyn Fn() -> bool) -> SocketAnswer {
        let name = Self::named(params);
        let (listed, recorded) = name.map_or((false, false), |n| {
            let state = self.state.lock();
            (
                state.listings.contains_key(n) || self.is_official_name(n),
                state.records.contains_key(n),
            )
        });
        let Some(name) = name.filter(|_| listed || recorded) else {
            return Self::unknown(name);
        };
        if self.state.lock().refuses_removal {
            return Err(("refused", super::watch::BACKGROUND_KEEPS_PLUGINS.to_owned()));
        }
        let Some(identity) = self.removal_identity(name) else {
            return self.remove_left_record(name, serving);
        };
        let removal = self.remove_confirmed_while(name, &identity, serving);
        match (removal.removed, removal.reason) {
            (true, None) => Ok(json!({ "ok": true })),
            (_, reason) => Err((
                "failed",
                reason.unwrap_or_else(|| "Couldn't remove it.".to_owned()),
            )),
        }
    }
}
