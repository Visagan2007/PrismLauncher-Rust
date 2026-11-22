use crate::minecraft::Session;
use anyhow::{Context, Result, ensure};
use md5::{Digest, Md5};
use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use std::fmt;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use uuid::Uuid;

const ACCOUNTS_FILE: &str = "accounts.json";
const LEGACY_ACCOUNTS_FILE: &str = "microsoft-accounts.json";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Account {
    pub username: String,
    pub uuid: String,
}

#[derive(Deserialize)]
struct LegacyAccount {
    account: Account,
    #[serde(
        default,
        rename = "client_id",
        deserialize_with = "legacy_offline_marker"
    )]
    is_offline: bool,
}

fn legacy_offline_marker<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<bool, D::Error> {
    struct OfflineMarker;
    impl Visitor<'_> for OfflineMarker {
        type Value = bool;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a legacy account marker")
        }

        fn visit_str<E>(self, value: &str) -> std::result::Result<bool, E> {
            Ok(value == "offline")
        }
    }
    deserializer.deserialize_str(OfflineMarker)
}

pub fn accounts(root: &Path) -> Result<Vec<Account>> {
    read_accounts(root)
}

pub fn session(root: &Path, uuid: &str) -> Result<Session> {
    let stored = read_accounts(root)?;
    let account = stored
        .iter()
        .find(|account| account.uuid == uuid)
        .context("Account not found. Add an offline account first.")?;
    Ok(Session {
        username: account.username.clone(),
        uuid: account.uuid.clone(),
    })
}

pub(crate) fn valid_demo_name(name: &str, allow_invalid: bool) -> bool {
    !name.trim().is_empty()
        && !name.chars().any(char::is_control)
        && (allow_invalid
            || ((3..=16).contains(&name.len())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')))
}

pub(crate) fn demo_session(name: &str) -> Session {
    let mut digest: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    Session {
        username: name.to_owned(),
        uuid: Uuid::from_bytes(digest).simple().to_string(),
    }
}

pub fn remove(root: &Path, uuid: &str) -> Result<()> {
    let mut stored = read_accounts(root)?;
    let count = stored.len();
    stored.retain(|account| account.uuid != uuid);
    if stored.len() != count {
        write_accounts(root, &stored)?;
    }
    Ok(())
}

pub fn add_offline(root: &Path, username: &str) -> Result<Account> {
    let username = username.trim();
    ensure!(!username.is_empty(), "Username cannot be empty");
    let account = Account {
        username: username.to_owned(),
        uuid: Uuid::new_v4().simple().to_string(),
    };
    let mut stored = read_accounts(root)?;
    stored.retain(|entry| entry.username != username);
    stored.push(account.clone());
    write_accounts(root, &stored)?;
    Ok(account)
}

fn read_accounts(root: &Path) -> Result<Vec<Account>> {
    match File::open(root.join(ACCOUNTS_FILE)) {
        Ok(file) => {
            return serde_json::from_reader(file).context("Could not read the accounts store");
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Could not open the accounts store"),
    }

    let legacy = match File::open(root.join(LEGACY_ACCOUNTS_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not open the legacy accounts store"),
    };
    let legacy: Vec<LegacyAccount> =
        serde_json::from_reader(legacy).context("Could not read the legacy accounts store")?;
    let accounts: Vec<Account> = legacy
        .into_iter()
        .filter(|record| record.is_offline)
        .map(|record| record.account)
        .collect();
    // Keep the original store for recovery, but never copy its online credentials.
    write_accounts(root, &accounts)?;
    Ok(accounts)
}

fn write_accounts(root: &Path, accounts: &[Account]) -> Result<()> {
    fs::create_dir_all(root).context("Could not create the launcher data directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(root)
        .context("Could not create a temporary accounts file")?;
    serde_json::to_writer(temporary.as_file_mut(), accounts)
        .context("Could not write the accounts store")?;
    temporary
        .as_file()
        .sync_all()
        .context("Could not save the accounts store")?;
    temporary
        .persist(root.join(ACCOUNTS_FILE))
        .map_err(|error| error.error)
        .context("Could not replace the accounts store")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_session_uses_the_expected_name_uuid_without_storing_an_account() {
        assert!(valid_demo_name("Demo_User", false));
        assert!(!valid_demo_name("a name with spaces", false));
        assert!(valid_demo_name("a name with spaces", true));
        assert!(!valid_demo_name("   ", true));
        assert!(!valid_demo_name("A\nname", true));
        let session = demo_session("Notch");
        assert_eq!(session.username, "Notch");
        assert_eq!(session.uuid, "b50ad385829d3141a2167e7d7539ba7f");
    }

    #[test]
    fn offline_accounts_persist_and_removing_one_preserves_the_other() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("new-data-directory");
        assert!(accounts(&root)?.is_empty());
        let first = add_offline(&root, "  First  ")?;
        let second = add_offline(&root, "Second")?;
        assert_eq!(first.username, "First");
        assert_eq!(Uuid::parse_str(&first.uuid)?.get_version_num(), 4);
        assert_eq!(first.uuid.len(), 32);
        assert_ne!(first.uuid, second.uuid);
        assert_eq!(accounts(&root)?, vec![first.clone(), second.clone()]);
        let saved: serde_json::Value =
            serde_json::from_reader(File::open(root.join(ACCOUNTS_FILE))?)?;
        assert_eq!(
            saved,
            serde_json::json!([
                {"username": first.username, "uuid": first.uuid},
                {"username": second.username, "uuid": second.uuid},
            ])
        );
        remove(&root, &first.uuid)?;
        remove(&root, "missing-account")?;
        assert_eq!(accounts(&root)?, vec![second]);
        Ok(())
    }

    #[test]
    fn replacing_an_offline_username_and_rejecting_blank_names_preserves_other_accounts()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        assert!(add_offline(root, " \t\n").is_err());
        assert!(!root.join(ACCOUNTS_FILE).exists());
        let first = add_offline(root, "First")?;
        let second = add_offline(root, "Second")?;
        let replacement = add_offline(root, " First ")?;
        assert_ne!(first.uuid, replacement.uuid);
        assert_eq!(accounts(root)?, vec![second, replacement]);
        Ok(())
    }

    #[test]
    fn sessions_use_persisted_offline_identity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        assert!(session(root, "missing").is_err());
        let account = add_offline(root, "OfflinePlayer")?;
        let session = session(root, &account.uuid)?;
        assert_eq!(session.username, account.username);
        assert_eq!(session.uuid, account.uuid);
        remove(root, &account.uuid)?;
        assert!(super::session(root, &account.uuid).is_err());
        Ok(())
    }

    #[test]
    fn migration_preserves_only_offline_identities_and_does_not_restore_removed_accounts()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let offline = Account {
            username: "OfflinePlayer".into(),
            uuid: Uuid::new_v4().simple().to_string(),
        };
        let legacy = serde_json::to_vec(&serde_json::json!([
            {
                "account": offline,
                "client_id": "offline",
                "refresh_token": "",
            },
            {
                "account": {"username": "OnlinePlayer", "uuid": "online-uuid"},
                "client_id": "old-application",
                "refresh_token": {"shape": "ignored"},
            },
            {
                "account": {"username": "UnmarkedPlayer", "uuid": "unmarked-uuid"},
            },
        ]))?;
        fs::write(root.join(LEGACY_ACCOUNTS_FILE), &legacy)?;
        assert_eq!(accounts(root)?, vec![offline.clone()]);
        let migrated = fs::read_to_string(root.join(ACCOUNTS_FILE))?;
        let migrated: serde_json::Value = serde_json::from_str(&migrated)?;
        assert_eq!(migrated, serde_json::json!([offline]));
        assert_eq!(fs::read(root.join(LEGACY_ACCOUNTS_FILE))?, legacy);
        assert_eq!(session(root, &offline.uuid)?.uuid, offline.uuid);
        remove(root, &offline.uuid)?;
        assert!(accounts(root)?.is_empty());
        assert!(session(root, "online-uuid").is_err());
        assert!(session(root, "unmarked-uuid").is_err());
        Ok(())
    }

    #[test]
    fn current_store_takes_precedence_over_legacy_data() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let current = add_offline(root, "CurrentPlayer")?;
        fs::write(root.join(LEGACY_ACCOUNTS_FILE), b"invalid legacy JSON")?;
        assert_eq!(accounts(root)?, vec![current]);
        Ok(())
    }

    #[test]
    fn malformed_stores_are_reported_without_overwriting_data() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let broken = b"invalid JSON";
        fs::write(root.join(LEGACY_ACCOUNTS_FILE), broken)?;
        assert!(accounts(root).is_err());
        assert!(add_offline(root, "NewPlayer").is_err());
        assert!(!root.join(ACCOUNTS_FILE).exists());
        assert_eq!(fs::read(root.join(LEGACY_ACCOUNTS_FILE))?, broken);
        fs::write(root.join(ACCOUNTS_FILE), broken)?;
        assert!(accounts(root).is_err());
        assert!(add_offline(root, "NewPlayer").is_err());
        assert!(remove(root, "missing").is_err());
        assert_eq!(fs::read(root.join(ACCOUNTS_FILE))?, broken);
        Ok(())
    }
}
