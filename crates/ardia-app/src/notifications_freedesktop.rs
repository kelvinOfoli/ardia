use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use futures_lite::StreamExt;
use oo7::zbus;
use oo7::zbus::zvariant::Value;
use parking_lot::Mutex;

use super::{NotificationResponse, Notifier, PostDone, PostReport, Responder, RichNotification};

pub const DESTINATION: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";
pub const INTERFACE: &str = "org.freedesktop.Notifications";
pub const MAX_TRACKED: usize = 64;
pub const MAX_EARLY: usize = 16;
pub const MAX_TITLE_BYTES: usize = 1024;
pub const MAX_BODY_BYTES: usize = 4096;
const CLOSED_BY_USER: u32 = 2;
const CALL_WAIT: Duration = Duration::from_secs(5);
const LISTENER_WAIT: Duration = Duration::from_secs(2);

pub fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

pub fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

pub fn shown_body(note: &RichNotification) -> String {
    let body = match note.subtitle.as_deref().filter(|s| !s.is_empty()) {
        Some(subtitle) if note.body.is_empty() => subtitle.to_owned(),
        Some(subtitle) => format!("{subtitle}\n{}", note.body),
        None => note.body.clone(),
    };
    cut(&body, MAX_BODY_BYTES)
}

#[derive(Clone, Debug, PartialEq)]
struct Shown {
    id: String,
    server: u32,
    dismissible: bool,
    info: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Invoked,
    Closed(u32),
}

#[derive(Default)]
pub struct Tracked {
    shown: VecDeque<Shown>,
    early: VecDeque<(u32, Signal)>,
    posting: bool,
}

pub struct Added {
    pub evicted: Vec<u32>,
    pub answered: Option<NotificationResponse>,
}

impl Tracked {
    pub fn forget_all(&mut self) {
        self.shown.clear();
        self.finish_post();
    }

    fn begin_post(&mut self) {
        self.posting = true;
    }

    fn finish_post(&mut self) {
        self.posting = false;
        self.early.clear();
    }

    pub fn server_of(&self, id: &str) -> Option<u32> {
        self.shown.iter().find(|s| s.id == id).map(|s| s.server)
    }

    pub fn add(
        &mut self,
        id: &str,
        server: u32,
        dismissible: bool,
        info: Vec<(String, String)>,
    ) -> Added {
        self.shown.retain(|s| s.id != id && s.server != server);
        self.shown.push_back(Shown {
            id: id.to_owned(),
            server,
            dismissible,
            info,
        });
        let mut evicted = Vec::new();
        while self.shown.len() > MAX_TRACKED {
            if let Some(oldest) = self.shown.pop_front() {
                evicted.push(oldest.server);
            }
        }
        let answered = self
            .early
            .iter()
            .position(|(early, _)| *early == server)
            .and_then(|at| self.early.remove(at))
            .and_then(|(_, signal)| self.response(server, signal));
        Added { evicted, answered }
    }

    pub fn take_ids(&mut self, ids: &[String]) -> Vec<u32> {
        let (gone, kept): (Vec<_>, Vec<_>) =
            self.shown.drain(..).partition(|s| ids.contains(&s.id));
        self.shown = kept.into();
        gone.into_iter().map(|s| s.server).collect()
    }

    pub fn response(&mut self, server: u32, signal: Signal) -> Option<NotificationResponse> {
        let Some(at) = self.shown.iter().position(|s| s.server == server) else {
            if !self.posting {
                return None;
            }
            self.early.push_back((server, signal));
            while self.early.len() > MAX_EARLY {
                self.early.pop_front();
            }
            return None;
        };
        let shown = self.shown.remove(at)?;
        let action = match signal {
            Signal::Invoked => "click",
            Signal::Closed(CLOSED_BY_USER) if shown.dismissible => "close",
            Signal::Closed(_) => return None,
        };
        Some(NotificationResponse {
            id: shown.id,
            action: action.to_owned(),
            info: shown.info,
        })
    }
}

static RESPONDER: Mutex<Option<Responder>> = Mutex::new(None);

pub fn install_responder(responder: Responder) {
    *RESPONDER.lock() = Some(responder);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Service {
    owner: Option<String>,
    markup: Option<bool>,
}

struct Shared {
    tracked: Mutex<Tracked>,
    responder: Option<Responder>,
    listening: AtomicBool,
    service: Mutex<Service>,
    bus: Option<String>,
}

async fn bus_of(address: Option<&str>) -> zbus::Result<zbus::Connection> {
    match address {
        Some(address) => zbus::connection::Builder::address(address)?.build().await,
        None => zbus::Connection::session().await,
    }
}

impl Shared {
    fn adopt(&self, owner: Option<String>) {
        let mut known = self.service.lock();
        if known.owner != owner {
            self.tracked.lock().forget_all();
            *known = Service {
                owner,
                markup: None,
            };
        }
    }

    fn answer(&self, response: NotificationResponse) {
        let responder = self.responder.clone().or_else(|| RESPONDER.lock().clone());
        if let Some(responder) = responder {
            responder(response);
        }
    }
}

enum Job {
    Show(RichNotification, Option<PostDone>),
    Remove(Vec<String>),
}

impl Job {
    fn fail(self) {
        if let Self::Show(_, Some(done)) = self {
            done(PostReport {
                failed: true,
                ..PostReport::default()
            });
        }
    }
}

pub struct DesktopNotifications {
    shared: Arc<Shared>,
    jobs: Mutex<Option<mpsc::Sender<crate::counted::Counted<Job>>>>,
}

impl Default for DesktopNotifications {
    fn default() -> Self {
        DesktopNotifications::answering(None, None)
    }
}

fn run<T>(work: impl std::future::Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    async_io::block_on(futures_lite::future::or(work, async {
        async_io::Timer::after(CALL_WAIT).await;
        Err(zbus::Error::Failure(
            "the notification service didn't answer".into(),
        ))
    }))
}

async fn close(connection: &zbus::Connection, owner: &str, server: u32) -> zbus::Result<()> {
    connection
        .call_method(
            Some(owner),
            PATH,
            Some(INTERFACE),
            "CloseNotification",
            &(server,),
        )
        .await
        .map(|_| ())
}

async fn service_owner(connection: &zbus::Connection) -> Option<String> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(DESTINATION,),
        )
        .await
        .ok()?;
    reply.body().deserialize::<String>().ok()
}

async fn activate_service(connection: &zbus::Connection) -> Option<String> {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "StartServiceByName",
            &(DESTINATION, 0u32),
        )
        .await
        .ok()?;
    service_owner(connection).await
}

fn listen(shared: &Arc<Shared>) {
    if shared.listening.swap(true, Ordering::AcqRel) {
        return;
    }
    let (ready, readied) = mpsc::channel::<()>();
    let heard = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("ardia-notifications".into())
        .spawn(move || {
            let listened = async_io::block_on(async {
                let connection = bus_of(heard.bus.as_deref()).await?;
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(INTERFACE)?
                    .path(PATH)?
                    .build();
                let mut stream =
                    zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
                let _ = ready.send(());
                while let Some(message) = stream.next().await {
                    let Ok(message) = message else { continue };
                    let header = message.header();
                    let Some(sender) = header.sender() else {
                        continue;
                    };
                    let signal = match header.member().map(|m| m.as_str()) {
                        Some("ActionInvoked") => message
                            .body()
                            .deserialize::<(u32, String)>()
                            .ok()
                            .filter(|(_, action)| action == "default")
                            .map(|(server, _)| (server, Signal::Invoked)),
                        Some("NotificationClosed") => message
                            .body()
                            .deserialize::<(u32, u32)>()
                            .ok()
                            .map(|(server, reason)| (server, Signal::Closed(reason))),
                        _ => None,
                    };
                    let Some((server, signal)) = signal else {
                        continue;
                    };
                    let response = {
                        let service = heard.service.lock();
                        if service.owner.as_deref() != Some(sender.as_str()) {
                            continue;
                        }
                        heard.tracked.lock().response(server, signal)
                    };
                    if let Some(response) = response {
                        heard.answer(response);
                    }
                }
                zbus::Result::Ok(())
            });
            if let Err(problem) = listened {
                log::warn!("[notifications] responses can't be heard: {problem}");
            }
            heard.listening.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        shared.listening.store(false, Ordering::Release);
        return;
    }
    let _ = readied.recv_timeout(LISTENER_WAIT);
}

async fn markup_capable(connection: &zbus::Connection, owner: &str) -> bool {
    let Ok(reply) = connection
        .call_method(Some(owner), PATH, Some(INTERFACE), "GetCapabilities", &())
        .await
    else {
        return false;
    };
    reply
        .body()
        .deserialize::<Vec<String>>()
        .is_ok_and(|capabilities| capabilities.iter().any(|c| c == "body-markup"))
}

fn current_service(shared: &Arc<Shared>, connection: &zbus::Connection, activate: bool) -> Service {
    let owner = run(async {
        let mut owner = service_owner(connection).await;
        if owner.is_none() && activate {
            owner = activate_service(connection).await;
        }
        Ok(owner)
    })
    .unwrap_or(None);
    shared.adopt(owner.clone());
    if let Some(markup) = shared.service.lock().markup {
        return Service {
            owner,
            markup: Some(markup),
        };
    }
    let markup = owner.as_deref().is_some_and(|owner| {
        run(async { Ok(markup_capable(connection, owner).await) }).unwrap_or(false)
    });
    let mut known = shared.service.lock();
    if known.owner == owner {
        known.markup = Some(markup);
    }
    Service {
        owner,
        markup: Some(markup),
    }
}

fn show(
    shared: &Arc<Shared>,
    connection: &zbus::Connection,
    note: &RichNotification,
) -> zbus::Result<()> {
    listen(shared);
    let service = current_service(shared, connection, true);
    let owner = service.owner.as_deref().ok_or_else(|| {
        zbus::Error::Failure("no desktop notification service owns the bus name".into())
    })?;
    let summary = cut(&note.title, MAX_TITLE_BYTES);
    let body = if service.markup == Some(true) {
        escaped(&shown_body(note))
    } else {
        shown_body(note)
    };
    let icon = note
        .icon
        .as_ref()
        .and_then(|path| path.to_str())
        .unwrap_or("ardia")
        .to_owned();
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("desktop-entry", Value::from("ardia"));
    if note.silent {
        hints.insert("suppress-sound", Value::from(true));
    }
    let replaces = {
        let mut tracked = shared.tracked.lock();
        tracked.begin_post();
        tracked.server_of(&note.id).unwrap_or(0)
    };
    let server = run(async {
        let reply = connection
            .call_method(
                Some(owner),
                PATH,
                Some(INTERFACE),
                "Notify",
                &(
                    "Ardia",
                    replaces,
                    icon.as_str(),
                    summary.as_str(),
                    body.as_str(),
                    vec!["default", "Open"],
                    hints,
                    -1i32,
                ),
            )
            .await?;
        reply.body().deserialize()
    });
    let added = {
        let mut tracked = shared.tracked.lock();
        let added =
            server.map(|server| tracked.add(&note.id, server, note.dismissible, note.info.clone()));
        tracked.finish_post();
        added?
    };
    if let Some(response) = added.answered {
        shared.answer(response);
    }
    for old in added.evicted {
        let _ = run(close(connection, owner, old));
    }
    Ok(())
}

fn remove(shared: &Arc<Shared>, connection: &zbus::Connection, ids: &[String]) {
    let service = current_service(shared, connection, false);
    let Some(owner) = service.owner.as_deref() else {
        return;
    };
    let servers = shared.tracked.lock().take_ids(ids);
    for server in servers {
        if let Err(problem) = run(close(connection, owner, server)) {
            log::warn!("[notifications] a notification wasn't removed: {problem}");
        }
    }
}

fn work(shared: Arc<Shared>, jobs: mpsc::Receiver<crate::counted::Counted<Job>>) {
    let mut connection: Option<zbus::Connection> = None;
    for job in jobs {
        job.run(|job| {
            if connection.is_none() {
                connection = run(bus_of(shared.bus.as_deref()))
                    .inspect_err(|problem| {
                        log::warn!("[notifications] the session bus isn't reachable: {problem}")
                    })
                    .ok();
            }
            match job {
                Job::Show(note, done) => {
                    let shown = match &connection {
                        Some(connection) => show(&shared, connection, &note),
                        None => Err(zbus::Error::Failure("no session bus".into())),
                    };
                    if let Err(problem) = &shown {
                        log::warn!("[notifications] a notification wasn't shown: {problem}");
                        connection = None;
                    }
                    if let Some(done) = done {
                        done(PostReport {
                            failed: shown.is_err(),
                            ..PostReport::default()
                        });
                    }
                }
                Job::Remove(ids) => {
                    if let Some(connection) = &connection {
                        remove(&shared, connection, &ids);
                    }
                }
            }
        });
    }
}

impl DesktopNotifications {
    fn answering(responder: Option<Responder>, bus: Option<String>) -> Self {
        DesktopNotifications {
            shared: Arc::new(Shared {
                tracked: Mutex::new(Tracked::default()),
                responder,
                listening: AtomicBool::new(false),
                service: Mutex::new(Service::default()),
                bus,
            }),
            jobs: Mutex::new(None),
        }
    }

    fn send(&self, job: Job) {
        let mut jobs = self.jobs.lock();
        if jobs.is_none() {
            let (sender, receiver) = mpsc::channel();
            let shared = self.shared.clone();
            let started = crate::counted::thread_under(
                "ardia-notifications-worker",
                crate::counted::token(),
                move || work(shared, receiver),
            );
            if let Err(problem) = started {
                log::warn!("[notifications] notifications can't be shown: {problem}");
                drop(jobs);
                job.fail();
                return;
            }
            *jobs = Some(sender);
        }
        if let Some(sender) = jobs.as_ref()
            && let Err(problem) = sender.send(crate::counted::Counted::new(job))
        {
            *jobs = None;
            drop(jobs);
            problem.0.into_inner().fail();
        }
    }
}

impl Notifier for DesktopNotifications {
    fn post(&self, id: &str, title: &str, body: &str) {
        self.post_rich(&RichNotification {
            id: id.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            ..RichNotification::default()
        });
    }

    fn post_rich(&self, note: &RichNotification) {
        self.send(Job::Show(note.clone(), None));
    }

    fn post_rich_reporting(&self, note: &RichNotification, done: PostDone) {
        self.send(Job::Show(note.clone(), Some(done)));
    }

    fn remove(&self, ids: &[String]) {
        self.send(Job::Remove(ids.to_vec()));
    }

    fn app_active(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use oo7::zbus::zvariant::OwnedValue;

    use super::*;

    fn note(id: &str) -> RichNotification {
        RichNotification {
            id: id.to_owned(),
            title: "Standup".into(),
            body: "In 5 minutes".into(),
            subtitle: Some("Calendar".into()),
            dismissible: true,
            info: vec![("tabId".into(), "7".into())],
            ..RichNotification::default()
        }
    }

    #[test]
    fn text_is_cut_on_character_boundaries_and_the_subtitle_leads_the_body() {
        assert_eq!(cut("héllo", 2), "h");
        assert_eq!(cut("abc", 10), "abc");
        assert_eq!(shown_body(&note("a")), "Calendar\nIn 5 minutes");
        let mut bare = note("b");
        bare.subtitle = None;
        assert_eq!(shown_body(&bare), "In 5 minutes");
        bare.body = "é".repeat(MAX_BODY_BYTES);
        assert!(shown_body(&bare).len() <= MAX_BODY_BYTES);
    }

    #[test]
    fn at_most_64_are_tracked_and_only_user_closes_of_dismissible_ones_answer() {
        let mut tracked = Tracked::default();
        let mut evicted = Vec::new();
        for n in 0..(MAX_TRACKED as u32 + 2) {
            evicted.extend(
                tracked
                    .add(&format!("n{n}"), n + 1, n % 2 == 0, Vec::new())
                    .evicted,
            );
        }
        assert_eq!(evicted, vec![1, 2]);
        assert_eq!(tracked.server_of("n0"), None);
        assert_eq!(tracked.server_of("n2"), Some(3));
        let click = tracked.response(3, Signal::Invoked).unwrap();
        assert_eq!((click.id.as_str(), click.action.as_str()), ("n2", "click"));
        assert_eq!(tracked.response(3, Signal::Invoked), None);
        assert_eq!(tracked.response(5, Signal::Closed(1)), None);
        assert_eq!(tracked.response(6, Signal::Closed(CLOSED_BY_USER)), None);
        let closed = tracked.response(7, Signal::Closed(CLOSED_BY_USER)).unwrap();
        assert_eq!(closed.action, "close");
        assert_eq!(tracked.take_ids(&["n8".into(), "missing".into()]), vec![9]);
        assert_eq!(tracked.server_of("n8"), None);
    }

    type NotifyCall = (
        String,
        u32,
        String,
        String,
        String,
        Vec<String>,
        HashMap<String, OwnedValue>,
        i32,
    );

    #[test]
    fn markup_characters_are_shown_as_text() {
        assert_eq!(
            escaped("<b>hi</b> & 'x' \"y\""),
            "&lt;b&gt;hi&lt;/b&gt; &amp; &apos;x&apos; &quot;y&quot;"
        );
        assert_eq!(escaped("plain"), "plain");
        let mut tracked = Tracked::default();
        tracked.add("a", 5, true, Vec::new());
        assert_eq!(tracked.response(77, Signal::Invoked), None);
        tracked.forget_all();
        assert_eq!(tracked.server_of("a"), None);
        assert!(tracked.add("b", 77, true, Vec::new()).answered.is_none());
    }

    #[test]
    fn a_click_heard_before_its_notification_was_recorded_still_answers() {
        let mut tracked = Tracked::default();
        assert_eq!(tracked.response(899, Signal::Invoked), None);
        tracked.begin_post();
        assert!(
            tracked
                .add("old", 899, false, Vec::new())
                .answered
                .is_none()
        );
        assert_eq!(tracked.response(900, Signal::Invoked), None);
        for foreign in 0..(MAX_EARLY as u32 + 4) {
            assert_eq!(tracked.response(1000 + foreign, Signal::Closed(1)), None);
        }
        assert!(
            tracked
                .add("late", 900, false, Vec::new())
                .answered
                .is_none()
        );
        assert_eq!(tracked.response(901, Signal::Invoked), None);
        let added = tracked.add("early", 901, false, vec![("k".into(), "v".into())]);
        let answered = added.answered.expect("the early click answers");
        assert_eq!(answered.id, "early");
        assert_eq!(answered.action, "click");
        assert_eq!(tracked.server_of("early"), None);
    }

    #[derive(Debug)]
    enum Heard {
        Notify {
            summary: String,
            body: String,
            replaces: u32,
        },
        Close(u32),
    }

    struct PrivateBus {
        daemon: std::process::Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> PrivateBus {
            use std::io::BufRead;
            let mut daemon = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("dbus-daemon starts a private bus for this test");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .expect("the private bus prints its address");
            PrivateBus {
                daemon,
                address: address.trim().to_owned(),
            }
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    fn fake_service(
        address: String,
        heard: mpsc::Sender<Heard>,
        ready: mpsc::Sender<()>,
    ) -> mpsc::Receiver<()> {
        let (gone, went) = mpsc::channel();
        std::thread::spawn(move || {
            async_io::block_on(async {
                let connection = zbus::connection::Builder::address(address.as_str())?
                    .name(DESTINATION)?
                    .build()
                    .await?;
                let _ = ready.send(());
                let mut stream = zbus::MessageStream::from(&connection);
                let mut next = 41u32;
                while let Some(message) = stream.next().await {
                    let Ok(message) = message else { continue };
                    let header = message.header();
                    if header.message_type() != zbus::message::Type::MethodCall {
                        continue;
                    }
                    match header.member().map(|m| m.as_str().to_owned()).as_deref() {
                        Some("Notify") => {
                            let (_, replaces, _, summary, body, _, _, _): NotifyCall =
                                message.body().deserialize()?;
                            next += 1;
                            let _ = heard.send(Heard::Notify {
                                summary,
                                body,
                                replaces,
                            });
                            connection.reply(&header, &(next,)).await?;
                            let action = if next == 42 { "default" } else { "other" };
                            connection
                                .emit_signal(
                                    None::<()>,
                                    PATH,
                                    INTERFACE,
                                    "ActionInvoked",
                                    &(next, action),
                                )
                                .await?;
                        }
                        Some("CloseNotification") => {
                            let (server,): (u32,) = message.body().deserialize()?;
                            let _ = heard.send(Heard::Close(server));
                            connection.reply(&header, &()).await?;
                        }
                        Some("GetCapabilities") => {
                            connection.reply(&header, &(vec!["body"],)).await?;
                        }
                        Some("Quit") => {
                            connection.release_name(DESTINATION).await?;
                            connection.reply(&header, &()).await?;
                            break;
                        }
                        _ => {}
                    }
                }
                zbus::Result::Ok(())
            })
            .expect("the fake notification service runs");
            let _ = gone.send(());
        });
        went
    }

    fn quit_service(address: &str) {
        async_io::block_on(async {
            let connection = zbus::connection::Builder::address(address)?.build().await?;
            connection
                .call_method(Some(DESTINATION), PATH, Some(INTERFACE), "Quit", &())
                .await?;
            zbus::Result::Ok(())
        })
        .expect("the fake service quits");
    }

    #[test]
    fn a_restarted_service_that_reuses_an_id_answers_the_new_notification() {
        let bus = PrivateBus::start();
        let wait = std::time::Duration::from_secs(10);
        let (heard, hearing) = mpsc::channel();
        let (ready, readied) = mpsc::channel();
        let first = fake_service(bus.address.clone(), heard.clone(), ready.clone());
        readied
            .recv_timeout(wait)
            .expect("the first service starts");
        let (clicked, clicks) = mpsc::channel();
        let clicked = parking_lot::Mutex::new(clicked);
        let notifier = DesktopNotifications::answering(
            Some(Arc::new(move |response| {
                let _ = clicked.lock().send(response);
            })),
            Some(bus.address.clone()),
        );
        notifier.post_rich(&note("before"));
        assert!(matches!(
            hearing.recv_timeout(wait).unwrap(),
            Heard::Notify { .. }
        ));
        assert_eq!(clicks.recv_timeout(wait).expect("first click").id, "before");
        quit_service(&bus.address);
        first
            .recv_timeout(wait)
            .expect("the first service leaves the bus");
        let _second = fake_service(bus.address.clone(), heard, ready);
        readied
            .recv_timeout(wait)
            .expect("the restarted service starts");
        notifier.post_rich(&note("after"));
        assert!(matches!(
            hearing.recv_timeout(wait).unwrap(),
            Heard::Notify { replaces: 0, .. }
        ));
        let click = clicks
            .recv_timeout(wait)
            .expect("the restarted service's click comes back");
        assert_eq!(click.id, "after");
        assert!(
            clicks
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err()
        );
    }

    #[test]
    fn notifications_reach_the_desktop_service_and_clicks_come_back() {
        let bus = PrivateBus::start();
        let (heard, hearing) = mpsc::channel();
        let (ready, readied) = mpsc::channel();
        fake_service(bus.address.clone(), heard, ready);
        readied
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the fake service owns org.freedesktop.Notifications");
        let (clicked, clicks) = mpsc::channel();
        let clicked = parking_lot::Mutex::new(clicked);
        let notifier = DesktopNotifications::answering(
            Some(Arc::new(move |response| {
                let _ = clicked.lock().send(response);
            })),
            Some(bus.address.clone()),
        );
        notifier.post_rich(&note("meeting"));
        let wait = std::time::Duration::from_secs(10);
        match hearing.recv_timeout(wait).unwrap() {
            Heard::Notify {
                summary,
                body,
                replaces,
            } => {
                assert_eq!(summary, "Standup");
                assert_eq!(body, "Calendar\nIn 5 minutes");
                assert_eq!(replaces, 0);
            }
            other => panic!("expected a notification, got {other:?}"),
        }
        let click = clicks.recv_timeout(wait).expect("the click comes back");
        assert_eq!(click.id, "meeting");
        assert_eq!(click.action, "click");
        assert_eq!(click.info, vec![("tabId".to_owned(), "7".to_owned())]);
        notifier.post_rich(&note("kept"));
        assert!(matches!(
            hearing.recv_timeout(wait).unwrap(),
            Heard::Notify { .. }
        ));
        notifier.remove(&["kept".to_owned()]);
        assert!(matches!(
            hearing.recv_timeout(wait).unwrap(),
            Heard::Close(43)
        ));
        assert!(clicks.try_recv().is_err());
    }
}
