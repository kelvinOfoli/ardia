use super::{Notifier, RichNotification};

pub const APP_ID: &str = "Ardia.Browser";
pub const MAX_TITLE_BYTES: usize = 1024;
pub const MAX_BODY_BYTES: usize = 4096;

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

pub fn toast_sound(silent: bool) -> Option<&'static str> {
    (!silent).then_some("Default")
}

#[derive(Default)]
pub struct DesktopNotifications;

impl DesktopNotifications {
    fn show(&self, note: &RichNotification) -> bool {
        let mut toast = notify_rust::Notification::new();
        toast
            .app_id(APP_ID)
            .summary(&cut(&note.title, MAX_TITLE_BYTES))
            .body(&shown_body(note));
        if let Some(sound) = toast_sound(note.silent) {
            toast.sound_name(sound);
        }
        let shown = toast.show();
        if let Err(problem) = &shown {
            log::warn!("[notifications] a toast wasn't shown: {problem}");
        }
        shown.is_ok()
    }
}

impl Notifier for DesktopNotifications {
    fn post(&self, id: &str, title: &str, body: &str) {
        self.show(&RichNotification {
            id: id.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            ..RichNotification::default()
        });
    }

    fn post_rich(&self, note: &RichNotification) {
        self.show(note);
    }

    fn post_rich_reporting(&self, note: &RichNotification, done: super::PostDone) {
        let failed = !self.show(note);
        done(super::PostReport {
            failed,
            ..super::PostReport::default()
        });
    }

    fn remove(&self, _ids: &[String]) {}

    fn app_active(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_note_asks_for_no_sound_and_others_for_the_default_one() {
        assert_eq!(toast_sound(true), None);
        assert_eq!(toast_sound(false), Some("Default"));
        let note = RichNotification {
            title: "t".repeat(MAX_TITLE_BYTES + 5),
            body: "b".into(),
            subtitle: Some("s".into()),
            ..RichNotification::default()
        };
        assert_eq!(shown_body(&note), "s\nb");
        assert_eq!(cut(&note.title, MAX_TITLE_BYTES).len(), MAX_TITLE_BYTES);
    }
}
