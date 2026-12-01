use crate::ids::{DownloadId, ProfileId, WindowId};
use crate::json::{self, Fields};
use crate::macros::string_enum;
use crate::state::BrowserState;
use crate::windows::WindowKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

string_enum!(DownloadState { Downloading = "downloading", Finished = "finished", Failed = "failed", Cancelled = "cancelled" } default Downloading);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: DownloadId,
    #[serde(default, deserialize_with = "json::lenient")]
    pub url: String,
    #[serde(default, deserialize_with = "json::lenient")]
    pub filename: String,
    #[serde(default, deserialize_with = "json::lenient")]
    pub path: String,
    pub state: DownloadState,
    #[serde(default, deserialize_with = "json::lenient")]
    pub paused: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient"
    )]
    pub dangerous: Option<bool>,
    #[serde(
        default,
        deserialize_with = "json::finite_f64",
        serialize_with = "json::serialize_f64"
    )]
    pub received: f64,
    #[serde(
        default,
        deserialize_with = "json::finite_f64",
        serialize_with = "json::serialize_f64"
    )]
    pub total: f64,
    #[serde(
        default,
        deserialize_with = "json::finite_f64",
        serialize_with = "json::serialize_f64"
    )]
    pub speed: f64,
    #[serde(default, deserialize_with = "json::lenient")]
    pub mime_type: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient"
    )]
    pub profile: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient"
    )]
    pub off_the_record: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient"
    )]
    pub staging: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient",
        serialize_with = "json::serialize_option_f64"
    )]
    pub start_time: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "json::lenient_option"
    )]
    pub file: Option<FileIdentity>,
    #[serde(flatten)]
    pub extra: Fields,
}

impl Download {
    pub fn row_is_valid(row: &Value) -> bool {
        row.as_object().is_some_and(|f| {
            json::string(f.get("id"))
                && json::string(f.get("state"))
                && DownloadState::from_key(f["state"].as_str().unwrap_or("")).is_some()
                && f.get("profile")
                    .is_none_or(|p| p.is_null() || p.is_string())
        })
    }

    pub fn progress(&self) -> Option<f64> {
        (self.total > 0.0).then(|| (self.received / self.total).clamp(0.0, 1.0))
    }

    pub fn is_private(&self) -> bool {
        self.off_the_record == Some(true)
            || self
                .profile
                .as_deref()
                .is_some_and(|p| p.starts_with(crate::ids::INCOGNITO_PREFIX))
    }

    pub fn is_active(&self) -> bool {
        self.state == DownloadState::Downloading
    }

    pub fn saved(&self) -> Download {
        let mut out = self.clone();
        if out.state == DownloadState::Downloading {
            out.state = DownloadState::Failed;
        }
        out.extra.shift_remove("stagingId");
        out.extra.shift_remove("destination");
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIdentity {
    device: u64,
    inode: u64,
    #[serde(rename = "size")]
    len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified_ns: Option<u64>,
}

#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

impl FileIdentity {
    #[cfg(unix)]
    pub fn of(path: &str) -> Option<FileIdentity> {
        if path.is_empty() {
            return None;
        }
        std::fs::metadata(path)
            .ok()
            .map(|found| Self::from_metadata(&found))
    }

    #[cfg(unix)]
    pub fn without_following(path: &str) -> Option<FileIdentity> {
        if path.is_empty() {
            return None;
        }
        std::fs::symlink_metadata(path)
            .ok()
            .map(|found| Self::from_metadata(&found))
    }

    #[cfg(unix)]
    pub fn of_file(file: &std::fs::File) -> Option<FileIdentity> {
        file.metadata()
            .ok()
            .map(|found| Self::from_metadata(&found))
    }

    #[cfg(unix)]
    pub fn from_metadata(found: &std::fs::Metadata) -> FileIdentity {
        use std::os::unix::fs::MetadataExt as _;
        Self::with_id(found.dev(), found.ino(), found)
    }

    #[cfg(windows)]
    pub fn of(path: &str) -> Option<FileIdentity> {
        Self::opened(path, 0)
    }

    #[cfg(windows)]
    pub fn without_following(path: &str) -> Option<FileIdentity> {
        Self::opened(path, FILE_FLAG_OPEN_REPARSE_POINT)
    }

    #[cfg(windows)]
    fn opened(path: &str, flags: u32) -> Option<FileIdentity> {
        use std::os::windows::fs::OpenOptionsExt as _;
        if path.is_empty() {
            return None;
        }
        let file = std::fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
            .open(path)
            .ok()?;
        Self::of_file(&file)
    }

    #[cfg(windows)]
    pub fn of_file(file: &std::fs::File) -> Option<FileIdentity> {
        let found = file.metadata().ok()?;
        let info = winapi_util::file::information(winapi_util::HandleRef::from_file(file)).ok()?;
        Some(Self::with_id(
            info.volume_serial_number(),
            info.file_index(),
            &found,
        ))
    }

    fn with_id(device: u64, inode: u64, found: &std::fs::Metadata) -> FileIdentity {
        FileIdentity {
            device,
            inode,
            len: found.len(),
            modified_ns: found
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|since| u64::try_from(since.as_nanos()).ok()),
        }
    }

    pub fn same_file(&self, other: &FileIdentity) -> bool {
        self.device == other.device && self.inode == other.inode
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrashRequest {
    pub download: Download,
}

impl TrashRequest {
    pub fn path(&self) -> &str {
        &self.download.path
    }

    pub fn still_names(&self, current: Option<&Download>) -> bool {
        let chosen = &self.download;
        current.is_some_and(|row| {
            row.id == chosen.id
                && row.state == DownloadState::Finished
                && chosen.state == DownloadState::Finished
                && !row.path.is_empty()
                && row.path == chosen.path
                && row.start_time == chosen.start_time
        })
    }

    pub fn may_move(
        &self,
        current: Option<&Download>,
        downloaded: Option<FileIdentity>,
        on_disk: Option<FileIdentity>,
    ) -> bool {
        self.still_names(current) && downloaded.is_some() && on_disk == downloaded
    }
}

pub fn private_session(state: &BrowserState, profile: &ProfileId) -> Option<String> {
    profile
        .is_incognito()
        .then(|| state.engine_profile(&profile.incognito_original()))
}

pub fn engine_profile_of_folder(profile: &str) -> &str {
    let Some((_, folder)) = profile.trim_end_matches('/').rsplit_once('/') else {
        return profile;
    };
    match folder {
        "Default" => "",
        _ => folder.strip_prefix("Profile ").unwrap_or(folder),
    }
}

pub fn download_engine_profile(download: &Download) -> &str {
    engine_profile_of_folder(download.profile.as_deref().unwrap_or(""))
}

pub fn download_session(state: &BrowserState, download: &Download) -> Option<String> {
    if download.off_the_record == Some(true) {
        return Some(download_engine_profile(download).to_owned());
    }
    let profile = ProfileId::new(download.profile.as_deref()?);
    private_session(state, &profile)
}

pub fn private_session_open(state: &BrowserState, session: &str) -> bool {
    state.windows.values().any(|w| {
        w.kind == WindowKind::Incognito
            && private_session(state, &w.profile_id).as_deref() == Some(session)
    })
}

pub fn download_visible_in(state: &BrowserState, download: &Download, window: &WindowId) -> bool {
    let Some(shown) = state.window(window.as_str()) else {
        return false;
    };
    let session = download_session(state, download);
    if shown.kind == WindowKind::Incognito {
        return session.is_some() && session == private_session(state, &shown.profile_id);
    }
    session.is_none()
        && download_engine_profile(download) == state.engine_profile(&shown.profile_id)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DownloadList {
    items: Vec<Download>,
    ended: HashSet<DownloadId>,
}

impl DownloadList {
    pub fn from_saved(rows: Vec<Download>) -> Self {
        let mut seen = std::collections::HashSet::new();
        let items = rows
            .into_iter()
            .filter(|d| !d.is_private())
            .filter(|d| {
                let Some(start) = d.start_time.filter(|_| !d.path.is_empty()) else {
                    return true;
                };
                seen.insert((
                    d.profile.clone().unwrap_or_default(),
                    d.url.clone(),
                    d.path.clone(),
                    start.to_bits(),
                ))
            })
            .enumerate()
            .map(|(i, mut d)| {
                d.id = DownloadId::from(format!("saved-{i}"));
                if d.state == DownloadState::Downloading {
                    d.state = DownloadState::Failed;
                    d.staging = None;
                }
                d
            })
            .collect();
        DownloadList {
            items,
            ended: HashSet::new(),
        }
    }

    pub fn items(&self) -> &[Download] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Download> {
        self.items.iter().find(|d| d.id == id)
    }

    pub fn upsert(&mut self, download: Download) {
        match self.items.iter_mut().find(|d| d.id == download.id) {
            Some(existing) => *existing = download,
            None => self.items.insert(0, download),
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        let ended = &mut self.ended;
        self.items.retain(|d| {
            let kept = d.id != id;
            if !kept && d.is_private() {
                ended.insert(d.id.clone());
            }
            kept
        });
        before != self.items.len()
    }

    pub fn clear_inactive(&mut self) -> usize {
        self.clear_inactive_where(|_| true)
    }

    pub fn clear_inactive_where(&mut self, cleared: impl Fn(&Download) -> bool) -> usize {
        let before = self.items.len();
        let ended = &mut self.ended;
        self.items.retain(|d| {
            let kept = d.is_active() || !cleared(d);
            if !kept && d.is_private() {
                ended.insert(d.id.clone());
            }
            kept
        });
        before - self.items.len()
    }

    pub fn has_ended(&self, id: &str) -> bool {
        self.ended.contains(id)
    }

    pub fn end(&mut self, id: DownloadId) {
        self.ended.insert(id);
    }

    pub fn forget_ended(&mut self, gone: impl Fn(&Download) -> bool) -> Vec<Download> {
        let (forgotten, kept): (Vec<Download>, Vec<Download>) =
            std::mem::take(&mut self.items).into_iter().partition(gone);
        self.items = kept;
        self.ended.extend(forgotten.iter().map(|d| d.id.clone()));
        forgotten
    }

    pub fn active_progress(&self) -> Option<f64> {
        let active: Vec<&Download> = self
            .items
            .iter()
            .filter(|d| d.is_active() && !d.paused)
            .collect();
        let total: f64 = active.iter().map(|d| d.total).sum();
        (total > 0.0).then(|| active.iter().map(|d| d.received).sum::<f64>() / total)
    }

    pub fn saved(&self) -> Vec<Download> {
        self.items
            .iter()
            .filter(|d| !d.is_private())
            .map(Download::saved)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn real_row() -> Value {
        json!({"offTheRecord": false, "id": "saved-0", "startTime": 1795614276481.391, "filename": "clip.mp4", "dangerous": false, "total": 6315552, "sha256": "dd6b", "mimeType": "video/mp4", "path": "/Users/me/Downloads/clip.mp4", "paused": false, "state": "finished", "url": "https://x.example/clip.mp4", "error": null, "profile": "", "speed": 0, "received": 6315552})
    }

    #[test]
    fn real_download_rows_round_trip_with_extra_fields() {
        assert!(Download::row_is_valid(&real_row()));
        let d: Download = serde_json::from_value(real_row()).unwrap();
        assert_eq!(d.progress(), Some(1.0));
        let out = serde_json::to_value(&d).unwrap();
        assert_eq!(out["sha256"], json!("dd6b"));
        assert_eq!(out["total"], json!(6315552));
        assert_eq!(out["startTime"], json!(1795614276481.391));
        assert!(!Download::row_is_valid(
            &json!({"id": "x", "state": "exploded"})
        ));
        assert!(!Download::row_is_valid(
            &json!({"id": "x", "state": "failed", "profile": 3})
        ));
    }

    #[test]
    fn saved_lists_drop_private_rows_and_fail_unfinished_ones() {
        let mut active: Download = serde_json::from_value(real_row()).unwrap();
        active.state = DownloadState::Downloading;
        active.url = "https://x.example/b".into();
        let mut private = active.clone();
        private.off_the_record = Some(true);
        private.url = "https://x.example/c".into();
        let finished: Download = serde_json::from_value(real_row()).unwrap();
        let list = DownloadList::from_saved(vec![finished.clone(), finished, active, private]);
        assert_eq!(list.len(), 2);
        assert_eq!(list.items()[1].state, DownloadState::Failed);
        assert_eq!(list.items()[1].id.as_str(), "saved-1");
        let mut list = list;
        let mut live: Download = serde_json::from_value(real_row()).unwrap();
        live.id = DownloadId::new("live");
        live.state = DownloadState::Downloading;
        live.received = 1.0;
        live.total = 4.0;
        list.upsert(live);
        assert_eq!(list.active_progress(), Some(0.25));
        assert_eq!(list.saved()[0].state, DownloadState::Failed);
        assert_eq!(list.clear_inactive(), 2);
        assert!(list.remove("live"));
        assert!(list.is_empty());
    }

    #[test]
    fn move_to_trash_only_moves_the_row_and_file_the_user_chose() {
        let dir = std::env::temp_dir().join(format!("ardia-trash-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"first").expect("file");
        let mut chosen: Download = serde_json::from_value(real_row()).unwrap();
        chosen.path = file.to_string_lossy().into_owned();
        let downloaded = FileIdentity::of(&chosen.path);
        assert!(downloaded.is_some());
        let request = TrashRequest {
            download: chosen.clone(),
        };
        assert!(request.may_move(Some(&chosen), downloaded, FileIdentity::of(&chosen.path)));
        assert!(
            !request.may_move(Some(&chosen), None, FileIdentity::of(&chosen.path)),
            "nothing recorded which file was downloaded"
        );
        assert!(
            !request.may_move(None, downloaded, downloaded),
            "the row was removed"
        );
        let mut again = chosen.clone();
        again.state = DownloadState::Downloading;
        assert!(
            !request.may_move(Some(&again), downloaded, downloaded),
            "the same id is downloading again"
        );
        let mut redone = chosen.clone();
        redone.start_time = Some(1.0);
        assert!(
            !request.may_move(Some(&redone), downloaded, downloaded),
            "the same id finished a new download"
        );
        let mut moved = chosen.clone();
        moved.path = dir.join("other.mp4").to_string_lossy().into_owned();
        assert!(
            !request.may_move(Some(&moved), downloaded, downloaded),
            "a new path"
        );
        std::fs::rename(&file, dir.join("aside.mp4")).expect("gone");
        assert!(
            !request.may_move(Some(&chosen), downloaded, FileIdentity::of(&chosen.path)),
            "the file is gone"
        );
        std::fs::write(&file, b"another file").expect("replaced");
        let replacement = FileIdentity::of(&chosen.path);
        assert!(
            !request.may_move(Some(&chosen), downloaded, replacement),
            "a different file sits at the path"
        );
        assert!(
            !downloaded
                .expect("downloaded")
                .same_file(&replacement.expect("replacement"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_history_keeps_the_same_file_from_another_profile_and_rows_without_a_time() {
        let mine: Download = serde_json::from_value(real_row()).unwrap();
        let mut theirs = mine.clone();
        theirs.profile = Some("work".into());
        let mut untimed = mine.clone();
        untimed.start_time = None;
        let list =
            DownloadList::from_saved(vec![mine.clone(), theirs, untimed.clone(), untimed, mine]);
        assert_eq!(list.len(), 4);
    }
}
