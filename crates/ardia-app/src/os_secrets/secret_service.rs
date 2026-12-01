use std::future::Future;
use std::time::Duration;

use oo7::dbus::{Collection, Item, Service, ServiceError};
use oo7::{Secret, XDG_SCHEMA_ATTRIBUTE};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schema {
    pub name: &'static str,
    pub label: &'static str,
}

pub const CONNECTED_ACCOUNTS: Schema = Schema {
    name: "dev.ardia.linux.ConnectedAccount",
    label: "Ardia Connected Accounts",
};

pub const SYNC_KEY: Schema = Schema {
    name: "dev.ardia.linux.SyncKey",
    label: "Ardia Sync Key",
};

pub const ACCOUNT_ATTRIBUTE: &str = "account";
pub const MAX_SECRET_BYTES: usize = 256 * 1024;
const PROMPT_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NoService(String),
    Locked,
    TooLarge,
    Failed(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::NoService(_) => "No Secret Service is running, so Ardia can't keep secrets. Start GNOME Keyring, KWallet or another Secret Service, then try again.".into(),
            Failure::Locked => "The keyring stayed locked. Unlock it, then try again.".into(),
            Failure::TooLarge => "The keyring holds a secret too large for Ardia to read.".into(),
            Failure::Failed(detail) => format!("The keyring refused: {detail}"),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::NoService(detail) => write!(f, "{} ({detail})", self.message()),
            _ => f.write_str(&self.message()),
        }
    }
}

fn absent(error: &oo7::zbus::Error) -> bool {
    match error {
        oo7::zbus::Error::Address(_) => true,
        oo7::zbus::Error::InputOutput(io) => matches!(
            io.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        ),
        oo7::zbus::Error::MethodError(name, _, _) => {
            name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner"
        }
        _ => false,
    }
}

pub fn connect_failure(error: oo7::dbus::Error) -> Failure {
    let missing = match &error {
        oo7::dbus::Error::ZBus(inner) => absent(inner),
        oo7::dbus::Error::Service(ServiceError::ZBus(inner)) => absent(inner),
        _ => false,
    };
    if missing {
        Failure::NoService(error.to_string())
    } else {
        Failure::Failed(error.to_string())
    }
}

pub fn failure_of(error: oo7::dbus::Error) -> Failure {
    match error {
        oo7::dbus::Error::Dismissed => Failure::Locked,
        oo7::dbus::Error::Service(ServiceError::IsLocked(_)) => Failure::Locked,
        oo7::dbus::Error::ZBus(oo7::zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            Failure::NoService(name.to_string())
        }
        other => Failure::Failed(other.to_string()),
    }
}

pub fn run<T>(work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
    async_io::block_on(futures_lite::future::or(work, async {
        async_io::Timer::after(PROMPT_WAIT).await;
        Err(Failure::Locked)
    }))
}

pub fn account_attributes<'a>(schema: &Schema, account: &'a str) -> [(&'static str, &'a str); 2] {
    [
        (XDG_SCHEMA_ATTRIBUTE, schema.name),
        (ACCOUNT_ATTRIBUTE, account),
    ]
}

async fn connect() -> Result<Service, Failure> {
    Service::new().await.map_err(connect_failure)
}

async fn collections(service: &Service) -> Result<Vec<Collection>, Failure> {
    let default = service
        .with_alias(Service::DEFAULT_COLLECTION)
        .await
        .map_err(failure_of)?;
    let mut all = service.collections().await.map_err(failure_of)?;
    if let Some(default) = default {
        all.retain(|collection| collection.path() != default.path());
        all.insert(0, default);
    }
    Ok(all)
}

async fn matching(
    service: &Service,
    attributes: &impl oo7::AsAttributes,
) -> Result<Vec<Item>, Failure> {
    let mut found = Vec::new();
    for collection in collections(service).await? {
        found.extend(
            collection
                .search_items(attributes)
                .await
                .map_err(failure_of)?,
        );
    }
    Ok(found)
}

async fn secret_of(item: &Item) -> Result<Zeroizing<Vec<u8>>, Failure> {
    if item.is_locked().await.map_err(failure_of)? {
        item.unlock(None).await.map_err(failure_of)?;
    }
    let secret = {
        use futures::FutureExt;
        std::panic::AssertUnwindSafe(item.secret())
            .catch_unwind()
            .await
            .map_err(|_| Failure::Failed("the keyring sent a malformed secret".into()))?
            .map_err(failure_of)?
    };
    if secret.as_bytes().len() > MAX_SECRET_BYTES {
        return Err(Failure::TooLarge);
    }
    Ok(Zeroizing::new(secret.as_bytes().to_vec()))
}

pub async fn find(
    attributes: &impl oo7::AsAttributes,
) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
    let service = connect().await?;
    match matching(&service, attributes).await?.first() {
        Some(item) => secret_of(item).await.map(Some),
        None => Ok(None),
    }
}

pub fn lookup(schema: &Schema, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
    run(find(&account_attributes(schema, account)))
}

pub fn store(schema: &Schema, account: &str, secret: &[u8]) -> Result<(), Failure> {
    if secret.len() > MAX_SECRET_BYTES {
        return Err(Failure::TooLarge);
    }
    let attributes = account_attributes(schema, account);
    run(async {
        let service = connect().await?;
        let collection = service.default_collection().await.map_err(failure_of)?;
        if collection.is_locked().await.map_err(failure_of)? {
            collection.unlock(None).await.map_err(failure_of)?;
        }
        let value = match std::str::from_utf8(secret) {
            Ok(text) => Secret::text(text),
            Err(_) => Secret::blob(secret),
        };
        let kept = collection
            .create_item(schema.label, &attributes, value, true, None)
            .await
            .map_err(failure_of)?;
        match matching(&service, &attributes).await {
            Ok(found) => {
                for stale in found.iter().filter(|stale| stale.path() != kept.path()) {
                    if let Err(problem) = stale.delete(None).await {
                        log::warn!("[secrets] an older copy stayed in the keyring: {problem}");
                    }
                }
            }
            Err(problem) => log::warn!("[secrets] older copies weren't looked for: {problem}"),
        }
        Ok(())
    })
}

pub fn clear(schema: &Schema, account: &str) -> Result<(), Failure> {
    let attributes = account_attributes(schema, account);
    run(async {
        let service = connect().await?;
        for item in matching(&service, &attributes).await? {
            if item.is_locked().await.map_err(failure_of)? {
                item.unlock(None).await.map_err(failure_of)?;
            }
            item.delete(None).await.map_err(failure_of)?;
        }
        Ok(())
    })
}

pub mod chromium {
    use zeroize::Zeroizing;

    use super::{Failure, XDG_SCHEMA_ATTRIBUTE, find, run};

    pub const SCHEMA_V2: &str = "chrome_libsecret_os_crypt_password_v2";
    pub const SCHEMA_V1: &str = "chrome_libsecret_os_crypt_password";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SafeStorage {
        pub application: &'static str,
        pub product: &'static str,
    }

    pub fn safe_storage(browser_id: &str) -> Option<SafeStorage> {
        const ENTRIES: [(&str, &str, &str); 7] = [
            ("chromium", "chromium", "Chromium"),
            ("chrome", "chrome", "Chrome"),
            ("brave", "brave", "Brave"),
            ("edge", "microsoft-edge", "Microsoft Edge"),
            ("vivaldi", "vivaldi", "Vivaldi"),
            ("opera", "opera", "Opera"),
            ("helium", "helium", "Helium"),
        ];
        ENTRIES
            .iter()
            .find(|(prefix, _, _)| browser_id.starts_with(prefix))
            .map(|(_, application, product)| SafeStorage {
                application,
                product,
            })
    }

    pub fn with_kwallet_fallback(
        secret_service: Result<Option<Zeroizing<Vec<u8>>>, Failure>,
        kwallet: impl FnOnce() -> Result<Option<Zeroizing<Vec<u8>>>, Failure>,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        match secret_service {
            Ok(Some(secret)) => Ok(Some(secret)),
            Ok(None) => match kwallet() {
                Err(Failure::NoService(_)) => Ok(None),
                other => other,
            },
            Err(Failure::NoService(detail)) => match kwallet() {
                Err(Failure::NoService(_)) => Err(Failure::NoService(detail)),
                other => other,
            },
            Err(other) => Err(other),
        }
    }

    pub fn keyring_secret(storage: SafeStorage) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        let secret_service = run(async {
            for schema in [Some(SCHEMA_V2), Some(SCHEMA_V1), None] {
                let mut attributes = vec![("application", storage.application)];
                if let Some(schema) = schema {
                    attributes.push((XDG_SCHEMA_ATTRIBUTE, schema));
                }
                if let Some(secret) = find(&attributes).await? {
                    return Ok(Some(secret));
                }
            }
            Ok(None)
        });
        with_kwallet_fallback(secret_service, || super::kwallet::read(storage))
    }
}

mod kwallet {
    use oo7::zbus;
    use zeroize::Zeroizing;

    use super::chromium::SafeStorage;
    use super::{Failure, MAX_SECRET_BYTES, run};

    const APP_ID: &str = "Ardia";
    const DAEMONS: [(&str, &str); 2] = [
        ("org.kde.kwalletd6", "/modules/kwalletd6"),
        ("org.kde.kwalletd5", "/modules/kwalletd5"),
    ];
    const INTERFACE: &str = "org.kde.KWallet";

    fn failed(error: zbus::Error) -> Failure {
        match &error {
            zbus::Error::MethodError(name, _, _)
                if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                    || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
            {
                Failure::NoService(name.to_string())
            }
            _ => Failure::Failed(error.to_string()),
        }
    }

    pub fn read(storage: SafeStorage) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        run(async {
            let connection = zbus::Connection::session()
                .await
                .map_err(|error| Failure::NoService(error.to_string()))?;
            let mut answered = false;
            for (name, path) in DAEMONS {
                let proxy = zbus::Proxy::new(&connection, name, path, INTERFACE)
                    .await
                    .map_err(failed)?;
                let wallet: String = match proxy.call("networkWallet", &()).await {
                    Ok(wallet) => wallet,
                    Err(error) => match failed(error) {
                        Failure::NoService(_) => continue,
                        other => return Err(other),
                    },
                };
                answered = true;
                let folder = format!("{} Keys", storage.product);
                let key = format!("{} Safe Storage", storage.product);
                let missing: bool = proxy
                    .call(
                        "keyDoesNotExist",
                        &(wallet.as_str(), folder.as_str(), key.as_str()),
                    )
                    .await
                    .map_err(failed)?;
                if missing {
                    continue;
                }
                let handle: i32 = proxy
                    .call("open", &(wallet.as_str(), 0i64, APP_ID))
                    .await
                    .map_err(failed)?;
                if handle < 0 {
                    return Err(Failure::Locked);
                }
                let read = entry(&proxy, handle, storage).await;
                let _: Result<i32, _> = proxy.call("close", &(handle, false, APP_ID)).await;
                return read;
            }
            if answered {
                Ok(None)
            } else {
                Err(Failure::NoService("no KWallet daemon".into()))
            }
        })
    }

    async fn entry(
        proxy: &zbus::Proxy<'_>,
        handle: i32,
        storage: SafeStorage,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        let folder = format!("{} Keys", storage.product);
        let key = format!("{} Safe Storage", storage.product);
        let present: bool = proxy
            .call("hasEntry", &(handle, folder.as_str(), key.as_str(), APP_ID))
            .await
            .map_err(failed)?;
        if !present {
            return Ok(None);
        }
        let password: String = proxy
            .call(
                "readPassword",
                &(handle, folder.as_str(), key.as_str(), APP_ID),
            )
            .await
            .map_err(failed)?;
        let password = Zeroizing::new(password);
        if password.is_empty() || password.len() > MAX_SECRET_BYTES {
            return Err(Failure::Failed(
                "KWallet holds an empty or oversized Safe Storage key".into(),
            ));
        }
        Ok(Some(Zeroizing::new(password.as_bytes().to_vec())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(name: &str) -> String {
        format!("{name}-{}", uuid::Uuid::new_v4().simple())
    }

    #[test]
    fn a_secret_round_trips_through_the_running_secret_service() {
        let account = unique("roundtrip");
        assert_eq!(lookup(&CONNECTED_ACCOUNTS, &account), Ok(None));
        store(&CONNECTED_ACCOUNTS, &account, b"first").unwrap();
        store(&CONNECTED_ACCOUNTS, &account, b"second").unwrap();
        assert_eq!(
            lookup(&CONNECTED_ACCOUNTS, &account)
                .unwrap()
                .as_deref()
                .map(Vec::as_slice),
            Some(&b"second"[..])
        );
        assert_eq!(lookup(&SYNC_KEY, &account), Ok(None));
        clear(&CONNECTED_ACCOUNTS, &account).unwrap();
        assert_eq!(lookup(&CONNECTED_ACCOUNTS, &account), Ok(None));
        clear(&CONNECTED_ACCOUNTS, &account).unwrap();
    }

    #[test]
    fn items_carry_the_attributes_libsecret_matches() {
        let account = unique("libsecret");
        store(&SYNC_KEY, &account, b"0a0b").unwrap();
        let found = run(async {
            let service = connect().await?;
            let items = matching(
                &service,
                &[
                    ("xdg:schema", "dev.ardia.linux.SyncKey"),
                    ("account", account.as_str()),
                ],
            )
            .await?;
            assert_eq!(items.len(), 1);
            let attributes = items[0].attributes().await.map_err(failure_of)?;
            let label = items[0].label().await.map_err(failure_of)?;
            let secret = items[0].secret().await.map_err(failure_of)?;
            Ok((attributes, label, secret))
        })
        .unwrap();
        assert_eq!(found.0.get("account"), Some(&account));
        assert_eq!(found.1, "Ardia Sync Key");
        assert_eq!(found.2.content_type(), oo7::ContentType::Text);
        assert_eq!(found.2.as_bytes(), b"0a0b");
        clear(&SYNC_KEY, &account).unwrap();
    }

    #[test]
    fn a_chromium_keyring_item_is_found_by_its_application() {
        let application: &'static str = Box::leak(unique("ardia-test-app").into_boxed_str());
        let product: &'static str = Box::leak(unique("Ardia Test").into_boxed_str());
        let storage = chromium::SafeStorage {
            application,
            product,
        };
        assert_eq!(chromium::keyring_secret(storage), Ok(None));
        let password = unique("chromium-password");
        run(async {
            let service = connect().await?;
            let collection = service.default_collection().await.map_err(failure_of)?;
            collection
                .create_item(
                    "Ardia Test Safe Storage",
                    &[
                        ("application", application),
                        ("xdg:schema", chromium::SCHEMA_V2),
                    ],
                    Secret::text(&password),
                    false,
                    None,
                )
                .await
                .map_err(failure_of)?;
            Ok(())
        })
        .unwrap();
        let found = chromium::keyring_secret(storage).unwrap().unwrap();
        assert_eq!(found.as_slice(), password.as_bytes());
        run(async {
            let service = connect().await?;
            for item in matching(&service, &[("application", application)]).await? {
                item.delete(None).await.map_err(failure_of)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(chromium::keyring_secret(storage), Ok(None));
    }

    #[test]
    fn kwallet_is_asked_only_when_the_secret_service_has_nothing_and_its_refusals_count() {
        use chromium::with_kwallet_fallback as fallback;
        let key = || Ok(Some(Zeroizing::new(b"k".to_vec())));
        let none = || Ok(None);
        let absent = || Err(Failure::NoService("kwalletd".into()));
        let locked = || Err(Failure::Locked);
        let unasked = || -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
            panic!("KWallet isn't asked once the Secret Service answered")
        };
        assert!(fallback(key(), unasked).unwrap().is_some());
        assert_eq!(
            fallback(Err(Failure::Locked), unasked),
            Err(Failure::Locked)
        );
        assert!(fallback(none(), key).unwrap().is_some());
        assert_eq!(fallback(none(), none), Ok(None));
        assert_eq!(fallback(none(), absent), Ok(None));
        assert_eq!(fallback(none(), locked), Err(Failure::Locked));
        assert!(fallback(absent(), key).unwrap().is_some());
        assert_eq!(fallback(absent(), locked), Err(Failure::Locked));
        assert!(matches!(
            fallback(absent(), absent),
            Err(Failure::NoService(_))
        ));
    }

    #[test]
    fn a_missing_service_is_an_explicit_error_not_an_empty_store() {
        let failure = connect_failure(oo7::dbus::Error::ZBus(oo7::zbus::Error::Address(
            "no session bus".into(),
        )));
        assert!(matches!(failure, Failure::NoService(_)));
        assert!(matches!(
            connect_failure(oo7::dbus::Error::ZBus(oo7::zbus::Error::InputOutput(
                std::sync::Arc::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
            ))),
            Failure::NoService(_)
        ));
        assert!(matches!(
            connect_failure(oo7::dbus::Error::ZBus(oo7::zbus::Error::InputOutput(
                std::sync::Arc::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            ))),
            Failure::Failed(_)
        ));
        assert!(matches!(
            connect_failure(oo7::dbus::Error::Deleted),
            Failure::Failed(_)
        ));
        assert!(failure.message().contains("No Secret Service is running"));
        assert_eq!(failure_of(oo7::dbus::Error::Dismissed), Failure::Locked);
        assert!(chromium::safe_storage("braveBeta").is_some());
        assert_eq!(
            chromium::safe_storage("edgeDev").unwrap().application,
            "microsoft-edge"
        );
        assert!(chromium::safe_storage("safari").is_none());
    }
}
