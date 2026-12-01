use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const MAX_SEALED_BYTES: u64 = 256 * 1024;
pub const MAX_ACCOUNT_BYTES: usize = 1024;
const MAX_HEX_NAME_BYTES: usize = 96;

pub trait Sealer: Send + Sync {
    fn seal(&self, plain: &[u8], entropy: &str) -> Result<Vec<u8>, String>;
    fn open(&self, sealed: &[u8], entropy: &str) -> Option<Zeroizing<Vec<u8>>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub folder: &'static str,
    pub stem: &'static str,
    pub purpose: &'static str,
}

pub const SYNC_KEYS: Layout = Layout {
    folder: "Sync",
    stem: "sync-key-",
    purpose: "ardia-sync-key/v1",
};

pub const CONNECTED_ACCOUNTS: Layout = Layout {
    folder: "Secrets",
    stem: "account-",
    purpose: "ardia-connected-account/v1",
};

fn lower_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct SealedFolder {
    dir: PathBuf,
    layout: Layout,
    test_instance: bool,
    sealer: Box<dyn Sealer>,
}

impl SealedFolder {
    pub fn new(
        data_dir: &Path,
        layout: Layout,
        test_instance: bool,
        sealer: Box<dyn Sealer>,
    ) -> SealedFolder {
        SealedFolder {
            dir: data_dir.join(layout.folder),
            layout,
            test_instance,
            sealer,
        }
    }

    pub fn file_name(&self, account: &str) -> Option<String> {
        if account.is_empty() || account.len() > MAX_ACCOUNT_BYTES {
            return None;
        }
        Some(if account.len() <= MAX_HEX_NAME_BYTES {
            format!(
                "{}x{}.dpapi",
                self.layout.stem,
                lower_hex(account.as_bytes())
            )
        } else {
            format!(
                "{}h{}.dpapi",
                self.layout.stem,
                lower_hex(&Sha256::digest(account.as_bytes()))
            )
        })
    }

    pub fn entropy(&self, account: &str) -> String {
        format!(
            "{}{}/{account}",
            self.layout.purpose,
            if self.test_instance {
                "/test-instance"
            } else {
                ""
            }
        )
    }

    fn path(&self, account: &str) -> Result<PathBuf, String> {
        self.file_name(account)
            .map(|name| self.dir.join(name))
            .ok_or_else(|| "That secret's name isn't one Ardia can keep.".to_owned())
    }

    pub fn load(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        let path = self.path(account)?;
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("The saved secret can't be read: {error}")),
        };
        if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
            return Err("The saved secret isn't a file.".into());
        }
        let mut sealed = Vec::new();
        file.take(MAX_SEALED_BYTES + 1)
            .read_to_end(&mut sealed)
            .map_err(|error| format!("The saved secret can't be read: {error}"))?;
        if sealed.len() as u64 > MAX_SEALED_BYTES {
            return Err("The saved secret is too large to be one of Ardia's.".into());
        }
        self.sealer
            .open(&sealed, &self.entropy(account))
            .map(Some)
            .ok_or_else(|| "The saved secret can't be opened by this Windows user.".to_owned())
    }

    pub fn save(&self, account: &str, secret: &[u8]) -> Result<(), String> {
        let target = self.path(account)?;
        let sealed = self.sealer.seal(secret, &self.entropy(account))?;
        if sealed.len() as u64 > MAX_SEALED_BYTES {
            return Err("The secret is too large to keep.".into());
        }
        std::fs::create_dir_all(&self.dir)
            .map_err(|error| format!("Ardia's secrets folder can't be made: {error}"))?;
        let staging = self
            .dir
            .join(format!(".staging-{}", uuid::Uuid::new_v4().simple()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .map_err(|error| format!("The secret couldn't be saved: {error}"))?;
        let written = file
            .write_all(&sealed)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                drop(file);
                std::fs::rename(&staging, &target)
            });
        if let Err(error) = written {
            let _ = std::fs::remove_file(&staging);
            return Err(format!("The secret couldn't be saved: {error}"));
        }
        Ok(())
    }

    pub fn delete(&self, account: &str) -> Result<(), String> {
        let path = self.path(account)?;
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("The saved secret couldn't be removed: {error}")),
        }
    }
}

#[cfg(test)]
pub struct MixingSealer;

#[cfg(test)]
impl Sealer for MixingSealer {
    fn seal(&self, plain: &[u8], entropy: &str) -> Result<Vec<u8>, String> {
        let pad = Sha256::digest(entropy.as_bytes());
        let mut out: Vec<u8> = plain
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ pad[i % pad.len()])
            .collect();
        out.extend(
            Sha256::new()
                .chain_update(entropy)
                .chain_update(plain)
                .finalize(),
        );
        Ok(out)
    }

    fn open(&self, sealed: &[u8], entropy: &str) -> Option<Zeroizing<Vec<u8>>> {
        let body = sealed.get(..sealed.len().checked_sub(32)?)?;
        let pad = Sha256::digest(entropy.as_bytes());
        let plain = Zeroizing::new(
            body.iter()
                .enumerate()
                .map(|(i, b)| b ^ pad[i % pad.len()])
                .collect::<Vec<u8>>(),
        );
        (self.seal(&plain, entropy).ok()?.as_slice() == sealed).then_some(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(dir: &Path, test_instance: bool) -> SealedFolder {
        SealedFolder::new(
            dir,
            CONNECTED_ACCOUNTS,
            test_instance,
            Box::new(MixingSealer),
        )
    }

    #[test]
    fn names_and_entropy_match_the_windows_web_ui_layout() {
        let dir = tempfile::tempdir().unwrap();
        let real = folder(dir.path(), false);
        assert_eq!(real.file_name("Ab").as_deref(), Some("account-x4162.dpapi"));
        assert_eq!(real.entropy("Ab"), "ardia-connected-account/v1/Ab");
        let scratch = folder(dir.path(), true);
        assert_eq!(
            scratch.entropy("Ab"),
            "ardia-connected-account/v1/test-instance/Ab"
        );
        let sync = SealedFolder::new(dir.path(), SYNC_KEYS, false, Box::new(MixingSealer));
        assert_eq!(
            sync.file_name("D1").as_deref(),
            Some("sync-key-x4431.dpapi")
        );
        assert_eq!(sync.entropy("D1"), "ardia-sync-key/v1/D1");
        let long = "p".repeat(200);
        let name = real.file_name(&long).unwrap();
        assert!(name.starts_with("account-h") && name.len() < 100);
        assert_eq!(real.file_name(""), None);
        assert_eq!(real.file_name(&"x".repeat(MAX_ACCOUNT_BYTES + 1)), None);
    }

    #[test]
    fn a_sealed_secret_round_trips_and_leaves_no_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = folder(dir.path(), false);
        assert_eq!(store.load("github").unwrap(), None);
        store.save("github", b"one").unwrap();
        store.save("github", b"two").unwrap();
        assert_eq!(store.load("github").unwrap().unwrap().as_slice(), b"two");
        let names: Vec<String> = std::fs::read_dir(dir.path().join("Secrets"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["account-x676974687562.dpapi"]);
        let on_disk = std::fs::read(dir.path().join("Secrets").join(&names[0])).unwrap();
        assert!(!on_disk.windows(3).any(|w| w == b"two"));
        store.delete("github").unwrap();
        store.delete("github").unwrap();
        assert_eq!(store.load("github").unwrap(), None);
    }

    #[test]
    fn a_secret_from_another_instance_or_oversized_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        folder(dir.path(), false).save("a", b"real").unwrap();
        assert!(folder(dir.path(), true).load("a").is_err());
        let path = dir.path().join("Secrets").join("account-x62.dpapi");
        std::fs::write(&path, vec![0u8; MAX_SEALED_BYTES as usize + 1]).unwrap();
        assert!(folder(dir.path(), false).load("b").is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(folder(dir.path(), false).load("b").is_err());
        let huge = vec![b'x'; MAX_SEALED_BYTES as usize];
        assert!(folder(dir.path(), false).save("c", &huge).is_err());
        assert!(folder(dir.path(), false).load("c").unwrap().is_none());
    }
}
