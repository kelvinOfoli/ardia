use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Map, Value, json};

use super::super::manifest::{Network, Permissions, PluginManifest};
use super::{CallDone, PluginService, ProcessState, failure, ok};

pub const DECIDE_EVENTS: &[&str] = &[
    "tab.opening",
    "link.opening",
    "download.deciding",
    "permission.requested",
];
pub const PLUGIN_DECIDE_TIMEOUT: Duration = Duration::from_millis(250);
pub const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(10);
pub const PLUGIN_CONNECTIONS: u64 = 1 << 62;
pub const MAX_CALLS_PER_PLUGIN: usize = 16;
pub const MAX_TOOL_JSON: usize = 1 << 20;
const READY_POLL: Duration = Duration::from_millis(10);

pub type Verdict = Option<(String, Value)>;
pub type VerdictDone = Box<dyn FnOnce(Verdict) + Send>;
pub type ToolDone = Box<dyn FnOnce(Result<Value, (&'static str, String)>) + Send>;
type ReadyDone = Box<dyn FnOnce(Result<u64, String>) + Send>;

enum Readiness {
    Settled(Result<u64, String>),
    Start(String),
}

pub fn call_label(body: &Map<String, Value>) -> String {
    let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
    if body.contains_key("tool") {
        return text("tool").to_owned();
    }
    match text("kind") {
        "omnibox" => format!("omnibox {}", text("name")),
        _ => text("name").to_owned(),
    }
}

pub fn shown_wait(timeout: Duration) -> String {
    let ms = timeout.as_millis();
    if ms >= 1000 {
        format!("{} s", (ms + 500) / 1000)
    } else {
        format!("{ms} ms")
    }
}

pub fn is_plugin_connection(connection: u64) -> bool {
    connection >= PLUGIN_CONNECTIONS
}

pub fn is_decide_event(event: &str) -> bool {
    DECIDE_EVENTS.contains(&event)
}

fn network_covers(caller: &Network, callee: &Network) -> bool {
    match (caller, callee) {
        (_, Network::Off) | (Network::Any, _) => true,
        (Network::Off, _) | (_, Network::Any) => false,
        (Network::Hosts(broader), Network::Hosts(narrower)) => narrower.iter().all(|host| {
            broader
                .iter()
                .any(|pattern| host_pattern_covers(pattern, host))
        }),
    }
}

fn host_pattern_covers(broader: &str, narrower: &str) -> bool {
    if broader == "*" || broader == narrower {
        return true;
    }
    if narrower == "*" || !broader.starts_with("*.") {
        return false;
    }
    let host = narrower.strip_prefix("*.").unwrap_or(narrower);
    super::super::fetch::host_allowed(host, &[broader.to_owned()])
}

pub fn missing_permissions(caller: &Permissions, callee: &Permissions) -> Vec<String> {
    let mut missing = Vec::new();
    if let Some(wanted) = callee.tabs.as_deref() {
        let short = match caller.tabs.as_deref() {
            None => true,
            Some(had) => wanted == "write" && had != "write",
        };
        if short {
            missing.push(
                if wanted == "write" {
                    "tabs:write"
                } else {
                    "tabs"
                }
                .to_owned(),
            );
        }
    }
    let flags = [
        ("fullUrls", callee.full_urls, caller.full_urls),
        ("activePage", callee.active_page, caller.active_page),
        ("workspace", callee.workspace, caller.workspace),
        ("commands", callee.commands, caller.commands),
        ("storage", callee.storage, caller.storage),
        ("secrets", callee.secrets, caller.secrets),
        ("control", callee.control, caller.control),
    ];
    for (key, wanted, had) in flags {
        if wanted && !had {
            missing.push(key.to_owned());
        }
    }
    if !network_covers(&caller.network, &callee.network) {
        missing.push("network".to_owned());
    }
    if let Some(wanted) = &callee.state {
        let had = caller.state.as_ref();
        for topic in &wanted.events {
            if !had.is_some_and(|h| h.events.contains(topic)) {
                missing.push(format!("state:{topic}"));
            }
        }
        for intent in &wanted.intents {
            if !had.is_some_and(|h| h.intents.contains(intent)) {
                missing.push(format!("intent:{intent}"));
            }
        }
    }
    missing
}

struct PluginLines {
    service: Weak<PluginService>,
    name: String,
    run: u64,
    unfinished_line: Vec<u8>,
}

impl std::io::Write for PluginLines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.unfinished_line.extend_from_slice(bytes);
        while let Some(end) = self.unfinished_line.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.unfinished_line.drain(..=end).collect();
            let text = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
            let sent = self
                .service
                .upgrade()
                .is_some_and(|s| s.send_to(&self.name, self.run, &text));
            if !sent {
                self.unfinished_line.clear();
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Gathered {
    answers: Vec<Option<Verdict>>,
    done: Option<VerdictDone>,
}

fn settle(gathered: &Mutex<Gathered>, index: usize, verdict: Verdict) {
    let finished = {
        let mut held = gathered.lock();
        held.answers[index] = Some(verdict);
        if held.answers.iter().all(Option::is_some) {
            let first = held.answers.iter_mut().find_map(|a| a.take().flatten());
            held.done.take().map(|done| (done, first))
        } else {
            None
        }
    };
    if let Some((done, first)) = finished {
        done(first);
    }
}

pub(super) fn live_run(state: &super::State, name: &str, run: u64) -> bool {
    !state.stopped
        && state
            .supervised
            .get(name)
            .is_some_and(|e| e.run == Some(run) && e.running.is_some())
}

pub(super) fn active_for_run<'a>(
    state: &'a super::State,
    name: &str,
    run: u64,
) -> Option<&'a PluginManifest> {
    let entry = state.supervised.get(name)?;
    let approved = state.listings.get(name).and_then(|l| l.hash.as_ref()) == Some(&entry.hash);
    (entry.run == Some(run) && approved)
        .then(|| state.active(name))
        .flatten()
}

pub(super) fn note_unsent(state: &mut super::State, calls: &[(String, super::Call)]) {
    for (id, call) in calls {
        if !call.sent {
            state.dropped_unsent.insert(id.clone());
        }
    }
}

pub(super) fn dropped_before_sent(state: &mut super::State, id: &str) -> bool {
    if let Some(call) = state.calls.get_mut(id) {
        call.sent = true;
        return false;
    }
    state.dropped_unsent.remove(id)
}

pub(super) fn registration_problem(state: &super::State, name: &str, hash: &str) -> Option<String> {
    if state.active(name).is_none() {
        return Some(format!("{name} was turned off."));
    }
    (state.listings.get(name).and_then(|l| l.hash.as_deref()) != Some(hash))
        .then(|| format!("{name} changed while it was starting."))
}

pub(super) fn admit_call(
    state: &mut super::State,
    name: &str,
    asking: Option<&(String, u64)>,
    expected: Option<u64>,
) -> Result<u64, String> {
    let run = match (state.ready_run(name), expected) {
        (None, _) => return Err(format!("{name}'s helper isn't running.")),
        (Some(run), Some(wanted)) if run != wanted => {
            return Err(format!("{name} stopped before the call went out."));
        }
        (Some(run), _) => run,
    };
    if let Some((asker, asker_run)) = asking
        && !live_run(state, asker, *asker_run)
    {
        return Err(format!("{asker}, which asked, stopped."));
    }
    if state.calls.values().filter(|c| c.plugin == name).count() >= MAX_CALLS_PER_PLUGIN {
        return Err(format!("{name} has too many calls waiting."));
    }
    Ok(run)
}

type SettledWaiter = (ReadyWaiter, Result<u64, String>);

pub(super) struct ReadyWaiter {
    hash: String,
    asking: Option<(String, u64)>,
    deadline: Instant,
    consent: Option<ardia_telemetry::Consent>,
    done: ReadyDone,
}

impl PluginService {
    pub(super) fn finish_dropped(&self, name: &str, calls: Vec<(String, super::Call)>) {
        for (id, call) in calls {
            if call.plugin == name {
                (call.done)(Err(format!("{name} stopped.")));
                continue;
            }
            self.send_to(
                &call.plugin,
                call.run,
                &json!({ "call": id, "cancel": true }).to_string(),
            );
            (call.done)(Err(format!("{name}, which asked, stopped.")));
        }
    }

    pub(super) fn drop_waiters_asked_by(&self, name: &str, run: Option<u64>) {
        let dropped: Vec<ReadyWaiter> = {
            let mut state = self.state.lock();
            let mut dropped = Vec::new();
            for waiters in state.ready_waiters.values_mut() {
                let (gone, kept): (Vec<ReadyWaiter>, Vec<ReadyWaiter>) =
                    std::mem::take(waiters).into_iter().partition(|w| {
                        w.asking
                            .as_ref()
                            .is_some_and(|(a, r)| a == name && run.is_none_or(|run| run == *r))
                    });
                *waiters = kept;
                dropped.extend(gone);
            }
            dropped
        };
        for waiter in dropped {
            let ReadyWaiter { consent, done, .. } = waiter;
            ardia_telemetry::counts::counting_under(consent, || {
                done(Err(format!("{name}, which asked, stopped.")));
            });
        }
    }

    pub fn plugins_deciding(&self, event: &str) -> Vec<String> {
        if !is_decide_event(event) {
            return Vec::new();
        }
        let state = self.state.lock();
        state
            .active_names()
            .into_iter()
            .filter(|name| {
                state.active(name).is_some_and(|m| {
                    m.contributes.hooks.iter().any(|h| h == event) && m.permissions.tabs.is_some()
                }) && state.ready_run(name).is_some()
            })
            .collect()
    }

    fn ready_manifest(&self, name: &str) -> Option<(u64, PluginManifest)> {
        let state = self.state.lock();
        let run = state.ready_run(name)?;
        state.active(name).map(|m| (run, m.clone()))
    }

    pub fn decide(&self, event: &str, data: &Value, done: VerdictDone) -> Vec<String> {
        let deciders = self.plugins_deciding(event);
        if deciders.is_empty() {
            done(None);
            return Vec::new();
        }
        let consent = ardia_telemetry::counts::consent_in_scope();
        let gathered = Arc::new(Mutex::new(Gathered {
            answers: vec![None; deciders.len()],
            done: Some(done),
        }));
        let mut calls = Vec::new();
        for (index, plugin) in deciders.into_iter().enumerate() {
            let Some((run, m)) = self.ready_manifest(&plugin).filter(|(_, m)| {
                m.permissions.tabs.is_some() && m.contributes.hooks.iter().any(|h| h == event)
            }) else {
                settle(&gathered, index, None);
                continue;
            };
            ardia_telemetry::counts::add_for(consent.as_ref(), "plugin_decide_calls", 1);
            let shown = if m.permissions.full_urls {
                data.clone()
            } else {
                crate::control_events::redacted(data)
            };
            let mut body = Map::new();
            body.insert("kind".into(), Value::String("decide".into()));
            body.insert("name".into(), Value::String(event.to_owned()));
            body.insert("input".into(), shown);
            let settling = Arc::clone(&gathered);
            let consent = consent.clone();
            let answering = plugin.clone();
            let id = self.call_plugin_from(
                &plugin,
                body,
                json!({ "kind": "host" }),
                None,
                Some(run),
                PLUGIN_DECIDE_TIMEOUT,
                Box::new(move |outcome| match outcome {
                    Ok(verdict) if !verdict.is_null() => {
                        settle(&settling, index, Some((answering, verdict)));
                    }
                    Ok(_) => settle(&settling, index, None),
                    Err(message) => {
                        if message.contains("didn't answer") {
                            ardia_telemetry::counts::add_for(
                                consent.as_ref(),
                                "plugin_decide_timeouts",
                                1,
                            );
                        }
                        settle(&settling, index, None);
                    }
                }),
            );
            calls.extend(id);
        }
        calls
    }

    fn hook_connection(&self, name: &str, run: u64) -> Option<u64> {
        let mut state = self.state.lock();
        if !live_run(&state, name, run) || active_for_run(&state, name, run).is_none() {
            return None;
        }
        if let Some(connection) = state.hook_connections.get(&(name.to_owned(), run)) {
            return Some(*connection);
        }
        state.next_hook_connection += 1;
        let connection = PLUGIN_CONNECTIONS + state.next_hook_connection;
        state
            .hook_connections
            .insert((name.to_owned(), run), connection);
        Some(connection)
    }

    pub(super) fn close_hook_connections(&self, name: &str, run: Option<u64>) {
        let closed: Vec<u64> = {
            let mut state = self.state.lock();
            let gone: Vec<(String, u64)> = state
                .hook_connections
                .keys()
                .filter(|(plugin, of)| plugin == name && run.is_none_or(|r| r == *of))
                .cloned()
                .collect();
            gone.iter()
                .filter_map(|key| state.hook_connections.remove(key))
                .collect()
        };
        for connection in closed {
            self.env.events_closed(connection);
        }
    }

    pub(super) fn subscribe_hooks(
        &self,
        name: &str,
        run: u64,
        m: &PluginManifest,
        id: &Value,
        params: &Map<String, Value>,
    ) -> Option<Value> {
        let Some(given) = params.get("events").and_then(Value::as_array) else {
            return Some(failure(
                "bad_request",
                "subscribe needs events: a list of event names, or [\"*\"].",
            ));
        };
        let hooks: Vec<&str> = m
            .contributes
            .hooks
            .iter()
            .map(String::as_str)
            .filter(|h| !is_decide_event(h))
            .collect();
        let events: Vec<Value> = if given.iter().any(|e| e.as_str() == Some("*")) {
            hooks
                .iter()
                .map(|h| Value::String((*h).to_owned()))
                .collect()
        } else {
            given.clone()
        };
        let outside: Vec<String> = events
            .iter()
            .filter(|e| e.as_str().is_none_or(|n| !hooks.contains(&n)))
            .map(|e| e.as_str().map_or_else(|| e.to_string(), str::to_owned))
            .collect();
        if !outside.is_empty() {
            return Some(failure(
                "refused",
                format!("This plugin's hooks don't list {}.", outside.join(", ")),
            ));
        }
        let mut asked = Map::new();
        asked.insert("events".into(), Value::Array(events));
        asked.insert("fullUrls".into(), Value::Bool(m.permissions.full_urls));
        if let Some(idle) = params.get("idle") {
            asked.insert("idle".into(), idle.clone());
        }
        let Some(connection) = self.hook_connection(name, run) else {
            return Some(failure("refused", "This run of the plugin has ended."));
        };
        let writer: crate::control_events::Writer =
            Arc::new(parking_lot::Mutex::new(Box::new(PluginLines {
                service: self.me.clone(),
                name: name.to_owned(),
                run,
                unfinished_line: Vec::new(),
            })));
        let me = self.me.clone();
        let plugin = name.to_owned();
        let permit: crate::control_events::Permit = Arc::new(move || {
            me.upgrade().is_some_and(|s| {
                let state = s.state.lock();
                live_run(&state, &plugin, run) && active_for_run(&state, &plugin, run).is_some()
            })
        });
        let me = self.me.clone();
        let (plugin, id) = (name.to_owned(), id.clone());
        self.env.subscribe_events(
            connection,
            writer,
            permit,
            Value::Object(asked),
            Box::new(move |answer| {
                let Some(service) = me.upgrade() else {
                    return;
                };
                let body = match answer {
                    Ok(_) => ok(json!({ "ok": true })),
                    Err((code, message)) => failure(&code, message),
                };
                service.reply(&plugin, run, &id, body);
            }),
        );
        None
    }

    fn activation_problem(
        state: &super::State,
        name: &str,
        hash: &str,
    ) -> Option<Result<u64, String>> {
        if state.active(name).is_none() {
            return Some(Err(format!("{name} was turned off.")));
        }
        if state.listings.get(name).and_then(|l| l.hash.as_deref()) != Some(hash) {
            return Some(Err(format!("{name} changed while it was starting.")));
        }
        if let Some(run) = state.ready_run(name) {
            return Some(Ok(run));
        }
        match state.supervised.get(name).map(|s| &s.state) {
            Some(ProcessState::Crashed(reason) | ProcessState::Failed(reason)) => {
                Some(Err(format!("{name} couldn't start: {reason}.")))
            }
            Some(ProcessState::Exited) => Some(Err(format!("{name} exited before it was ready."))),
            _ => None,
        }
    }

    fn readiness(&self, name: &str, activate: bool) -> Readiness {
        let state = self.state.lock();
        let settled = |outcome: Result<u64, String>| Readiness::Settled(outcome);
        let Some(m) = state.active(name) else {
            return settled(Err(format!("There's no plugin {name} that is on.")));
        };
        if let Some(run) = state.ready_run(name) {
            return settled(Ok(run));
        }
        if !m.needs_host() {
            return settled(Err(format!("{name} has no main or sidecar to run.")));
        }
        if m.main.is_none() || !activate {
            return settled(Err(format!("{name}'s helper isn't running.")));
        }
        if let Some(ProcessState::Crashed(reason) | ProcessState::Failed(reason)) =
            state.supervised.get(name).map(|s| &s.state)
        {
            return settled(Err(format!(
                "{name} stopped: {reason}. Restart it in Settings › Plugins."
            )));
        }
        match state.listings.get(name).and_then(|l| l.hash.clone()) {
            Some(hash) => Readiness::Start(hash),
            None => settled(Err(format!("There's no plugin {name} that is on."))),
        }
    }

    pub(super) fn when_ready(
        &self,
        name: &str,
        activate: bool,
        asking: Option<(String, u64)>,
        done: ReadyDone,
    ) {
        let hash = match self.readiness(name, activate) {
            Readiness::Settled(outcome) => return done(outcome),
            Readiness::Start(hash) => hash,
        };
        let consent = ardia_telemetry::counts::consent_in_scope();
        self.ensure_activated(name);
        let registered = {
            let mut state = self.state.lock();
            if let Some((asker, asker_run)) = &asking
                && !live_run(&state, asker, *asker_run)
            {
                let asker = asker.clone();
                drop(state);
                return done(Err(format!("{asker}, which asked, stopped.")));
            }
            if let Some(problem) = registration_problem(&state, name, &hash) {
                drop(state);
                return done(Err(problem));
            }
            if state.activations.get(name) != Some(&hash) {
                state.activations.insert(name.to_owned(), hash.clone());
                ardia_telemetry::counts::add_for(consent.as_ref(), "plugin_activations", 1);
            }
            let waiters = state.ready_waiters.entry(name.to_owned()).or_default();
            waiters.push(ReadyWaiter {
                hash,
                asking,
                deadline: Instant::now() + ACTIVATION_TIMEOUT,
                consent,
                done,
            });
            state.ready_pollers.insert(name.to_owned())
        };
        if registered {
            self.poll_ready(name);
        }
    }

    fn poll_ready(&self, name: &str) {
        let me = self.me.clone();
        let name = name.to_owned();
        let carried = crate::counted::carried();
        std::thread::spawn(move || {
            let _counting = carried.enter();
            loop {
                let Some(service) = me.upgrade() else {
                    return;
                };
                let (settled, left) = service.settle_waiters(&name);
                drop(service);
                for (waiter, outcome) in settled {
                    let ReadyWaiter { consent, done, .. } = waiter;
                    ardia_telemetry::counts::counting_under(consent, || done(outcome));
                }
                if !left {
                    return;
                }
                std::thread::sleep(READY_POLL);
            }
        });
    }

    fn settle_waiters(&self, name: &str) -> (Vec<SettledWaiter>, bool) {
        let mut state = self.state.lock();
        let waiters = state.ready_waiters.remove(name).unwrap_or_default();
        let now = Instant::now();
        let mut settled = Vec::new();
        let mut kept = Vec::new();
        let mut startup_failed = false;
        for waiter in waiters {
            match Self::activation_problem(&state, name, &waiter.hash) {
                Some(Ok(run)) => settled.push((waiter, Ok(run))),
                Some(Err(reason)) => {
                    if !startup_failed {
                        startup_failed = true;
                        ardia_telemetry::counts::add_for(
                            waiter.consent.as_ref(),
                            "plugin_activation_failures",
                            1,
                        );
                    }
                    settled.push((waiter, Err(reason)));
                }
                None if now >= waiter.deadline => {
                    ardia_telemetry::counts::add_for(
                        waiter.consent.as_ref(),
                        "plugin_activation_failures",
                        1,
                    );
                    let reason = format!(
                        "{name} didn't get ready in {} s.",
                        ACTIVATION_TIMEOUT.as_secs()
                    );
                    settled.push((waiter, Err(reason)));
                }
                None => kept.push(waiter),
            }
        }
        let left = !kept.is_empty();
        if left {
            state.ready_waiters.insert(name.to_owned(), kept);
        } else {
            state.ready_pollers.remove(name);
        }
        (settled, left)
    }

    pub(super) fn call_when_ready(
        &self,
        name: &str,
        body: Map<String, Value>,
        caller: Value,
        asking: Option<(String, u64)>,
        timeout: Duration,
        done: CallDone,
    ) {
        let me = self.me.clone();
        let plugin = name.to_owned();
        let asker = asking.clone();
        self.when_ready(
            name,
            true,
            asker,
            Box::new(move |ready| {
                let Some(service) = me.upgrade() else {
                    return done(Err(format!("{plugin} stopped.")));
                };
                match ready {
                    Err(reason) => done(Err(reason)),
                    Ok(run) => {
                        service.call_plugin_from(
                            &plugin,
                            body,
                            caller,
                            asking,
                            Some(run),
                            timeout,
                            done,
                        );
                    }
                }
            }),
        );
    }

    fn tool_spec(
        &self,
        plugin: &str,
        tool: &str,
        gate: Option<&Permissions>,
        ready: Option<u64>,
    ) -> Result<(Option<u64>, Duration), (&'static str, String)> {
        let state = self.state.lock();
        let Some(m) = state.active(plugin) else {
            return Err(("refused", format!("There's no plugin {plugin} that is on.")));
        };
        let Some(spec) = m.contributes.tools.iter().find(|t| t.name == tool) else {
            return Err(("bad_request", format!("{plugin} has no tool {tool}.")));
        };
        if let Some(caller) = gate {
            let missing = missing_permissions(caller, &m.permissions);
            if !missing.is_empty() {
                return Err((
                    "refused",
                    format!(
                        "{plugin} has permissions this plugin doesn't ({}), so it can't call its tools.",
                        missing.join(", ")
                    ),
                ));
            }
        }
        let run = state.ready_run(plugin);
        if m.main.is_none() && run.is_none() {
            return Err(("failed", format!("{plugin}'s helper isn't running.")));
        }
        if ready.is_some() && run != ready {
            return Err((
                "failed",
                format!("{plugin} stopped before the call went out."),
            ));
        }
        Ok((run, Duration::from_secs(spec.timeout.max(1) as u64)))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a tool call carries who asks, with which permissions, and what"
    )]
    pub fn call_tool(
        &self,
        plugin: &str,
        tool: &str,
        input: Option<Value>,
        caller: Value,
        asking: Option<(String, u64)>,
        gate: Option<Permissions>,
        done: ToolDone,
    ) {
        if let Err(problem) = self.tool_spec(plugin, tool, gate.as_ref(), None) {
            return done(Err(problem));
        }
        let input = input.unwrap_or_else(|| json!({}));
        if input.to_string().len() > MAX_TOOL_JSON {
            return done(Err((
                "bad_request",
                "The call's input is over 1 MB.".to_owned(),
            )));
        }
        let me = self.me.clone();
        let (plugin, tool) = (plugin.to_owned(), tool.to_owned());
        self.when_ready(
            &plugin.clone(),
            true,
            asking.clone(),
            Box::new(move |ready| {
                let Some(service) = me.upgrade() else {
                    return done(Err(("failed", format!("{plugin} stopped."))));
                };
                let run = match ready {
                    Ok(run) => run,
                    Err(reason) => return done(Err(("failed", reason))),
                };
                let timeout = match service.tool_spec(&plugin, &tool, gate.as_ref(), Some(run)) {
                    Ok((_, timeout)) => timeout,
                    Err(problem) => return done(Err(problem)),
                };
                let mut body = Map::new();
                body.insert("tool".into(), Value::String(tool));
                body.insert("input".into(), input);
                service.call_plugin_from(
                    &plugin,
                    body,
                    caller,
                    asking,
                    Some(run),
                    timeout,
                    Box::new(move |outcome| done(outcome.map_err(|message| ("failed", message)))),
                );
            }),
        );
    }

    pub(super) fn tools_call(
        &self,
        name: &str,
        run: u64,
        m: &PluginManifest,
        id: &Value,
        params: &Map<String, Value>,
    ) -> Option<Value> {
        let (Some(plugin), Some(tool)) = (
            params.get("plugin").and_then(Value::as_str),
            params.get("tool").and_then(Value::as_str),
        ) else {
            return Some(failure(
                "bad_request",
                "tools.call needs a plugin and a tool.",
            ));
        };
        let missing = self
            .state
            .lock()
            .active(plugin)
            .map(|callee| missing_permissions(&m.permissions, &callee.permissions))
            .unwrap_or_default();
        if !missing.is_empty() {
            return Some(failure(
                "refused",
                format!(
                    "{plugin} has permissions this plugin doesn't ({}), so it can't call its tools.",
                    missing.join(", ")
                ),
            ));
        }
        let me = self.me.clone();
        let (caller, id) = (name.to_owned(), id.clone());
        self.call_tool(
            plugin,
            tool,
            params.get("input").cloned(),
            json!({ "kind": "plugin", "plugin": name }),
            Some((name.to_owned(), run)),
            Some(m.permissions.clone()),
            Box::new(move |outcome| {
                let Some(service) = me.upgrade() else {
                    return;
                };
                let body = match outcome {
                    Ok(result) => ok(result),
                    Err((code, message)) => failure(code, message),
                };
                service.reply(&caller, run, &id, body);
            }),
        );
        None
    }

    pub(super) fn programs_status(&self, name: &str) -> Value {
        use ardia_ui::plugins::model::ProgramsStatus;
        let state = self.state.lock();
        let names: Vec<String> = state
            .active(name)
            .map(|m| {
                m.contributes
                    .programs
                    .iter()
                    .map(|p| p.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let shaped = |state: &str, linked: Vec<String>, failed: Vec<Value>, bin: Option<String>| json!({ "state": state, "linked": linked, "failed": failed, "binDir": bin });
        if names.is_empty() {
            return shaped("none", Vec::new(), Vec::new(), None);
        }
        let hash = state.listings.get(name).and_then(|l| l.hash.as_deref());
        let entry = state
            .programs
            .get(name)
            .filter(|e| Some(e.hash.as_str()) == hash);
        match entry.map(|e| &e.status) {
            None | Some(ProgramsStatus::Linking) => shaped("linking", Vec::new(), Vec::new(), None),
            Some(ProgramsStatus::Failed { reason }) => shaped(
                "failed",
                Vec::new(),
                names
                    .iter()
                    .map(|program| json!({ "name": program, "reason": reason }))
                    .collect(),
                None,
            ),
            Some(ProgramsStatus::Linked {
                linked,
                refused,
                bin_dir,
            }) => {
                let failed: Vec<Value> = refused
                    .iter()
                    .map(|(program, reason)| json!({ "name": program, "reason": reason }))
                    .collect();
                let shown = if failed.is_empty() {
                    "linked"
                } else {
                    "failed"
                };
                shaped(shown, linked.clone(), failed, Some(bin_dir.clone()))
            }
        }
    }

    pub(super) fn programs_relink(&self, name: &str) -> Value {
        match self.relink_plugin_programs(name) {
            Ok(()) => ok(json!({ "ok": true })),
            Err(reason) => failure("refused", reason),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
