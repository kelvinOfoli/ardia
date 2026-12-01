use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_lite::StreamExt;
use oo7::zbus;
use oo7::zbus::zvariant::Value;
use parking_lot::Mutex;

use super::{NotificationResponse, Notifier, Responder, RichNotification};

pub const DESTINATION: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";
pub const INTERFACE: &str = "org.freedesktop.Notifications";
pub const MAX_TRACKED: usize = 64;
pub const MAX_TITLE_BYTES: usize = 1024;
pub const MAX_BODY_BYTES: usize = 4096;
const CLOSED_BY_USER: u32 = 2;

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

#[derive(Default)]
pub struct Tracked {
    shown: VecDeque<Shown>,
}

impl Tracked {
    pub fn server_of(&self, id: &str) -> Option<u32> {
        self.shown.iter().find(|s| s.id == id).map(|s| s.server)
    }

    pub fn add(
        &mut self,
        id: &str,
        server: u32,
        dismissible: bool,
        info: Vec<(String, String)>,
    ) -> Vec<u32> {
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
        evicted
    }

    pub fn take_ids(&mut self, ids: &[String]) -> Vec<u32> {
        let (gone, kept): (Vec<_>, Vec<_>) =
            self.shown.drain(..).partition(|s| ids.contains(&s.id));
        self.shown = kept.into();
        gone.into_iter().map(|s| s.server).collect()
    }

    pub fn response(&mut self, server: u32, signal: Signal) -> Option<NotificationResponse> {
        let at = self.shown.iter().position(|s| s.server == server)?;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Invoked,
    Closed(u32),
}

pub struct DesktopNotifications {
    tracked: Arc<Mutex<Tracked>>,
    listening: AtomicBool,
}

static RESPONDER: Mutex<Option<Responder>> = Mutex::new(None);

pub fn install_responder(responder: Responder) {
    *RESPONDER.lock() = Some(responder);
}

impl Default for DesktopNotifications {
    fn default() -> Self {
        DesktopNotifications {
            tracked: Arc::new(Mutex::new(Tracked::default())),
            listening: AtomicBool::new(false),
        }
    }
}

fn run<T>(work: impl std::future::Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    async_io::block_on(futures_lite::future::or(work, async {
        async_io::Timer::after(std::time::Duration::from_secs(5)).await;
        Err(zbus::Error::Failure(
            "the notification service didn't answer".into(),
        ))
    }))
}

async fn close(connection: &zbus::Connection, server: u32) -> zbus::Result<()> {
    connection
        .call_method(
            Some(DESTINATION),
            PATH,
            Some(INTERFACE),
            "CloseNotification",
            &(server,),
        )
        .await
        .map(|_| ())
}

impl DesktopNotifications {
    fn listen(&self) {
        if self.listening.swap(true, Ordering::AcqRel) {
            return;
        }
        let tracked = self.tracked.clone();
        let spawned = std::thread::Builder::new()
            .name("ardia-notifications".into())
            .spawn(move || {
                let listened = async_io::block_on(async {
                    let connection = zbus::Connection::session().await?;
                    let rule = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .interface(INTERFACE)?
                        .build();
                    let mut stream =
                        zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
                    while let Some(message) = stream.next().await {
                        let Ok(message) = message else { continue };
                        let header = message.header();
                        let signal = match header.member().map(|m| m.as_str()) {
                            Some("ActionInvoked") => message
                                .body()
                                .deserialize::<(u32, String)>()
                                .ok()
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
                        let response = tracked.lock().response(server, signal);
                        if let Some(response) = response
                            && let Some(responder) = RESPONDER.lock().clone()
                        {
                            responder(response);
                        }
                    }
                    zbus::Result::Ok(())
                });
                if let Err(problem) = listened {
                    log::warn!("[notifications] responses can't be heard: {problem}");
                }
            });
        if spawned.is_err() {
            self.listening.store(false, Ordering::Release);
        }
    }

    fn show(&self, note: &RichNotification) -> zbus::Result<()> {
        self.listen();
        let replaces = self.tracked.lock().server_of(&note.id).unwrap_or(0);
        let summary = cut(&note.title, MAX_TITLE_BYTES);
        let body = shown_body(note);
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
        let server = run(async {
            let connection = zbus::Connection::session().await?;
            let reply = connection
                .call_method(
                    Some(DESTINATION),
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
            let server: u32 = reply.body().deserialize()?;
            let evicted =
                self.tracked
                    .lock()
                    .add(&note.id, server, note.dismissible, note.info.clone());
            for old in evicted {
                let _ = close(&connection, old).await;
            }
            Ok(server)
        })?;
        log::debug!("[notifications] shown as {server}");
        Ok(())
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
        if let Err(problem) = self.show(note) {
            log::warn!("[notifications] a notification wasn't shown: {problem}");
        }
    }

    fn post_rich_reporting(&self, note: &RichNotification, done: super::PostDone) {
        let failed = self.show(note).is_err();
        done(super::PostReport {
            failed,
            ..super::PostReport::default()
        });
    }

    fn remove(&self, ids: &[String]) {
        let servers = self.tracked.lock().take_ids(ids);
        if servers.is_empty() {
            return;
        }
        let closed = run(async {
            let connection = zbus::Connection::session().await?;
            for server in servers {
                let _ = close(&connection, server).await;
            }
            Ok(())
        });
        if let Err(problem) = closed {
            log::warn!("[notifications] notifications weren't removed: {problem}");
        }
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
            evicted.extend(tracked.add(&format!("n{n}"), n + 1, n % 2 == 0, Vec::new()));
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

    #[derive(Debug)]
    enum Heard {
        Notify {
            summary: String,
            body: String,
            replaces: u32,
        },
        Close(u32),
    }

    fn fake_service(heard: mpsc::Sender<Heard>, ready: mpsc::Sender<()>) {
        std::thread::spawn(move || {
            async_io::block_on(async {
                let connection = zbus::connection::Builder::session()?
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
                            if next == 42 {
                                connection
                                    .emit_signal(
                                        None::<()>,
                                        PATH,
                                        INTERFACE,
                                        "ActionInvoked",
                                        &(next, "default"),
                                    )
                                    .await?;
                            }
                        }
                        Some("CloseNotification") => {
                            let (server,): (u32,) = message.body().deserialize()?;
                            let _ = heard.send(Heard::Close(server));
                            connection.reply(&header, &()).await?;
                        }
                        _ => {}
                    }
                }
                zbus::Result::Ok(())
            })
            .expect("the fake notification service runs");
        });
    }

    #[test]
    fn notifications_reach_the_desktop_service_and_clicks_come_back() {
        let (heard, hearing) = mpsc::channel();
        let (ready, readied) = mpsc::channel();
        fake_service(heard, ready);
        readied
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the fake service owns org.freedesktop.Notifications");
        let (clicked, clicks) = mpsc::channel();
        let clicked = parking_lot::Mutex::new(clicked);
        install_responder(Arc::new(move |response| {
            let _ = clicked.lock().send(response);
        }));
        let notifier = DesktopNotifications::default();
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
            Heard::Close(_)
        ));
    }
}
