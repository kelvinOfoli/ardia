use std::path::PathBuf;

use ardia_ui::host::{PluginDetail, PluginLine};
use ardia_ui::plugins::model::{PluginRemoval, RemovalIdentity};

use super::super::consent::{ConsentContext, consent_lines, full_control_line};
use super::super::records::write_records;
use super::{PluginService, ProcessState};

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

pub fn process_text(state: Option<&ProcessState>, on_demand: bool) -> Option<String> {
    let Some(state) = state else {
        return on_demand.then(|| "Ready (on demand)".to_owned());
    };
    Some(match state {
        ProcessState::Running { .. } => "Running".to_owned(),
        ProcessState::Starting => "Starting…".to_owned(),
        ProcessState::Waiting { failures } => {
            if *failures == 1 {
                "Restarting after a crash…".to_owned()
            } else {
                format!("Restarting after {failures} crashes…")
            }
        }
        ProcessState::Crashed(reason) => format!("Its program crashed ({reason}) and was stopped"),
        ProcessState::Failed(reason) => format!("Its program couldn't start: {reason}"),
        ProcessState::Exited => {
            if on_demand {
                "Ready (on demand)".to_owned()
            } else {
                "Its program finished".to_owned()
            }
        }
    })
}

impl PluginService {
    pub fn never_chosen_profiles(&self) -> usize {
        self.env.state().map_or(0, |browser| {
            browser
                .profiles
                .keys()
                .filter(|id| ardia_ui::settings::extras::stored_choice(&browser, id).is_none())
                .count()
        })
    }

    pub fn settings_detail(&self, name: &str) -> Option<PluginDetail> {
        let control_off = !self.env.control_on();
        let moves_profiles = self.never_chosen_profiles();
        let state = self.state.lock();
        let listing = state.listings.get(name)?;
        let record = state.records.get(name);
        let active = state.active(name).is_some();
        let enabled = record.is_some_and(|r| r.enabled);
        let hash = listing.hash.as_ref();
        let approved = |h: &Option<String>| h.as_ref().is_some_and(|h| Some(h) == hash);
        let needs_review = enabled
            && !active
            && listing.read.manifest.is_some()
            && record.is_some_and(|r| !approved(&r.approved) && !approved(&r.previous));
        let process = state.supervised.get(name).map(|s| s.state.clone());
        let manifest = listing.read.manifest.as_ref();
        let context = ConsentContext {
            control_off,
            official: listing.official && !active,
            moves_profiles,
            installed: active,
        };
        let program = manifest.and_then(|m| {
            if let Some(sidecar) = &m.sidecar {
                Some(("Its program".to_owned(), sidecar.run.join(" ")))
            } else {
                m.main
                    .as_ref()
                    .map(|main| ("Its code".to_owned(), main.entry.clone()))
            }
        });
        let shows_program = manifest
            .is_some_and(|m| m.sidecar.is_some() || (m.main.is_some() && process.is_some()));
        Some(PluginDetail {
            name: name.to_owned(),
            title: manifest.map_or_else(|| name.to_owned(), |m| m.title.clone()),
            version: manifest.and_then(|m| m.version.clone()),
            description: manifest.map(|m| m.description.clone()).unwrap_or_default(),
            icon: manifest.and_then(|m| {
                m.icon
                    .clone()
                    .or_else(|| m.page.as_ref().map(|p| p.icon.clone()))
            }),
            loads: manifest.is_some(),
            official: listing.official,
            ignores_user_folder: listing.ignores_user_folder,
            active,
            enabled,
            needs_review,
            status: if active {
                process_text(process.as_ref(), manifest.is_some_and(|m| m.main.is_some()))
            } else {
                None
            },
            program: program.filter(|_| active && shows_program),
            programs: manifest
                .map(|m| {
                    m.contributes
                        .programs
                        .iter()
                        .map(|p| p.name.clone())
                        .collect()
                })
                .unwrap_or_default(),
            full_control: manifest.is_some_and(|m| full_control_line(m, context).is_some()),
            consent: manifest
                .map(|m| {
                    consent_lines(m, context)
                        .into_iter()
                        .map(|line| PluginLine {
                            icon: line.icon,
                            text: line.text,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            problems: listing.read.problems.clone(),
            password_manager: manifest.is_some_and(|m| m.contributes.password_manager.is_some()),
            unsaved: state.unsaved.as_deref() == Some(name),
            auto_update: record
                .filter(|r| listing.official && r.approved.is_some() && r.approved == listing.hash)
                .and_then(|r| r.updated.as_ref())
                .map(super::official_updates::auto_update_note),
            plugins_folder: self.folders.user_root().to_string_lossy().into_owned(),
        })
    }

    pub fn restart_plugin(&self, name: &str) {
        self.stop_process(name);
        self.supervise(name);
    }

    pub fn remove_plugin(&self, name: &str) -> bool {
        let Some(identity) = self.removal_identity(name) else {
            return false;
        };
        self.remove_confirmed(name, &identity).removed
    }

    pub fn removal_identity(&self, name: &str) -> Option<RemovalIdentity> {
        let state = self.state.lock();
        let listing = state.listings.get(name)?;
        Some(RemovalIdentity {
            official: listing.official,
            folder_id: listing.folder_id.clone(),
        })
    }

    pub fn remove_confirmed(&self, name: &str, confirmed: &RemovalIdentity) -> PluginRemoval {
        self.remove_confirmed_while(name, confirmed, &|| true)
    }

    pub fn remove_confirmed_while(
        &self,
        name: &str,
        confirmed: &RemovalIdentity,
        may_go_on: &dyn Fn() -> bool,
    ) -> PluginRemoval {
        if self.state.lock().refuses_removal {
            return PluginRemoval {
                removed: false,
                reason: Some(super::watch::BACKGROUND_KEEPS_PLUGINS.to_owned()),
            };
        }
        if self.removal_identity(name).as_ref() != Some(confirmed) {
            return PluginRemoval {
                removed: false,
                reason: Some("It changed while you were deciding. Try again.".into()),
            };
        }
        let official = confirmed.official;
        let enabled = self
            .state
            .lock()
            .records
            .get(name)
            .is_some_and(|r| r.enabled);
        if enabled && !self.turn_plugin_off(name) {
            return PluginRemoval {
                removed: false,
                reason: Some(
                    "It couldn't be turned off, because plugins.json couldn't be saved.".into(),
                ),
            };
        }
        if !may_go_on() {
            return PluginRemoval {
                removed: false,
                reason: Some("Control was turned off after Ardia turned it off, so its files are still there.".into()),
            };
        }
        self.stop_process(name);
        self.remove_plugin_programs(name);
        if !may_go_on() {
            return PluginRemoval {
                removed: false,
                reason: Some("Control was turned off after Ardia unlinked its programs, so its files are still there.".into()),
            };
        }
        let files = {
            let _closed = self.close_storage(name);
            if official {
                if self.official_store().remove(name) {
                    Ok(None)
                } else {
                    Err("Its downloaded copy couldn't be removed.".to_owned())
                }
            } else {
                self.remove_user_folder(name, &confirmed.folder_id)
            }
        };
        let data_left = match files {
            Ok(left) => left,
            Err(reason) => {
                self.rescan();
                return PluginRemoval {
                    removed: false,
                    reason: Some(reason),
                };
            }
        };
        let secrets = if official {
            Ok(())
        } else {
            self.secrets.clear(name)
        };
        let forgotten = self.forget_record(name);
        self.rescan();
        let reason = match (forgotten, secrets, data_left) {
            (false, _, _) => Some("Its files are removed, but plugins.json couldn't be updated; Ardia drops its record the next time it can save.".to_owned()),
            (true, Err(reason), _) => Some(format!("Its files are removed, but {}", lower_first(&reason))),
            (true, Ok(()), Some(left)) => Some(left),
            (true, Ok(()), None) => None,
        };
        if let Some(reason) = &reason {
            ardia_telemetry::counts::count("plugin_removals_partial");
            log::warn!("[plugins] {name}: {reason}");
        }
        PluginRemoval {
            removed: true,
            reason,
        }
    }

    fn remove_user_folder(&self, name: &str, folder_id: &str) -> Result<Option<String>, String> {
        let entry = self.folders.user_root().join(name);
        if std::fs::symlink_metadata(&entry).is_ok() {
            if super::super::folders::folder_id(&entry).as_deref() != Some(folder_id) {
                log::warn!("[plugins] another folder took {name}'s place, so nothing was removed");
                return Err("Another folder took its place while it was being removed, so nothing was deleted. Try again.".into());
            }
            let trash_free = {
                let state = self.state.lock();
                state.isolated || state.trash_free
            };
            if trash_free && !super::watch::inside(&entry, &self.folders.data_dir) {
                return Err(
                    "Its folder isn't inside this instance's data folder, so nothing was deleted."
                        .into(),
                );
            }
            let gone = if trash_free {
                let link = std::fs::symlink_metadata(&entry).is_ok_and(|m| !m.is_dir());
                if link {
                    std::fs::remove_file(&entry).is_ok()
                } else {
                    std::fs::remove_dir_all(&entry).is_ok()
                }
            } else {
                crate::native_ui::move_to_trash(&entry.to_string_lossy()).moved()
            };
            if !gone && trash_free {
                return Err("Its folder couldn't be deleted.".into());
            }
            if !gone {
                return Err("Its folder couldn't be moved to the Trash.".into());
            }
        }
        if self.delete_plugin_data(name) {
            return Ok(None);
        }
        self.state.lock().data_to_delete.insert(name.to_owned());
        Ok(Some(
            "Its folder is gone, but its data couldn't be deleted yet; Ardia tries again the next time it looks for plugins.".into(),
        ))
    }

    pub(super) fn delete_plugin_data(&self, name: &str) -> bool {
        let data = self
            .folders
            .data_dir
            .join(super::super::folders::DATA_FOLDER)
            .join(name);
        match std::fs::symlink_metadata(&data) {
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            Ok(meta) if !meta.is_dir() => std::fs::remove_file(&data).is_ok(),
            Ok(_) => {
                super::watch::inside(&data, &self.folders.data_dir)
                    && std::fs::remove_dir_all(&data).is_ok()
            }
        }
    }

    pub(super) fn delete_left_data(&self) {
        let left: Vec<String> = self.state.lock().data_to_delete.iter().cloned().collect();
        for name in left {
            if self.delete_plugin_data(&name) {
                ardia_telemetry::counts::count("plugin_data_cleanups_retried");
                self.state.lock().data_to_delete.remove(&name);
            }
        }
    }

    pub(super) fn forget_record(&self, name: &str) -> bool {
        let mut state = self.state.lock();
        if state.records.remove(name).is_none() {
            return true;
        }
        match write_records(&self.folders.data_dir, &state.records) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("[plugins] couldn't forget {name} in plugins.json: {error}");
                false
            }
        }
    }

    pub fn plugin_log(&self, name: &str) -> Option<PathBuf> {
        let log = self.folders.data_folder(name)?.join("plugin.log");
        log.exists().then_some(log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_lines_match_the_old_plugins_pane() {
        assert_eq!(process_text(None, false), None);
        assert_eq!(
            process_text(None, true).as_deref(),
            Some("Ready (on demand)")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Running { run: 1 }), false).as_deref(),
            Some("Running")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Waiting { failures: 1 }), false).as_deref(),
            Some("Restarting after a crash…")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Waiting { failures: 3 }), false).as_deref(),
            Some("Restarting after 3 crashes…")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Crashed("signal 9".into())), false).as_deref(),
            Some("Its program crashed (signal 9) and was stopped")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Failed("no node".into())), false).as_deref(),
            Some("Its program couldn't start: no node")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Exited), true).as_deref(),
            Some("Ready (on demand)")
        );
        assert_eq!(
            process_text(Some(&ProcessState::Exited), false).as_deref(),
            Some("Its program finished")
        );
    }
}
