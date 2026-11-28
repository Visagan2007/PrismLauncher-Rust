use crate::instances::components::strip_windows_verbatim;
use crate::minecraft::{LaunchSkin, Session};
use crate::skins::model::{SkinArmModel, improve_skin, load_cape_image, load_skin_image};
use anyhow::{Context, Result, ensure};
use image::ImageFormat;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const ACCOUNTS_FILE: &str = "accounts.json";

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct AccountCape {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alias: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct AccountSkin {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cape_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Account {
    pub username: String,
    pub uuid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<AccountSkin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capes: Vec<AccountCape>,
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
        skin: resolve_launch_skin(root, account),
    })
}

pub(crate) fn attach_skin_for_username(root: &Path, session: &mut Session) {
    if session.skin.is_some() {
        return;
    }
    let Ok(stored) = read_accounts(root) else {
        return;
    };
    if let Some(account) = stored
        .iter()
        .find(|account| account.username.eq_ignore_ascii_case(&session.username))
    {
        session.skin = resolve_launch_skin(root, account);
    }
}

fn resolve_launch_skin(root: &Path, account: &Account) -> Option<LaunchSkin> {
    let skin = account.skin.as_ref()?;
    let mut candidates = Vec::new();
    if let Some(path) = &skin.path {
        candidates.push(strip_windows_verbatim(PathBuf::from(path)));
    }
    if !skin.name.is_empty() {
        candidates.push(root.join("skins").join(format!("{}.png", skin.name)));
    }
    let skin_path = candidates.into_iter().find(|p| p.is_file())?;
    let loaded = load_skin_image(&skin_path).ok()?;
    let normalized = improve_skin(&loaded);
    let skin_png = encode_png_rgba(&normalized).ok()?;
    let skin_sha256 = sha256_hex(&skin_png);
    let slim = SkinArmModel::from_api_str(&skin.model).is_slim();

    let (cape_png, cape_sha256) = resolve_launch_cape(root, account, &skin.cape_id)
        .map(|bytes| {
            let hash = sha256_hex(&bytes);
            (Some(bytes), Some(hash))
        })
        .unwrap_or((None, None));

    Some(LaunchSkin {
        skin_png,
        skin_sha256,
        slim,
        cape_png,
        cape_sha256,
    })
}

fn resolve_launch_cape(root: &Path, account: &Account, cape_id: &str) -> Option<Vec<u8>> {
    if cape_id.is_empty() {
        return None;
    }
    let skins_dir = root.join("skins");
    let capes_dir = skins_dir.join("capes");
    let mut candidates = Vec::new();
    if let Some(entry) = account.capes.iter().find(|c| c.id == cape_id) {
        if !entry.path.is_empty() {
            let p = PathBuf::from(&entry.path);
            if p.is_absolute() {
                candidates.push(strip_windows_verbatim(p));
            } else {
                candidates.push(skins_dir.join(&p));
                candidates.push(capes_dir.join(&p));
            }
        }
        if !entry.alias.is_empty() {
            candidates.push(capes_dir.join(format!("{}.png", entry.alias)));
        }
    }
    candidates.push(capes_dir.join(format!("{cape_id}.png")));
    let cape_path = candidates.into_iter().find(|p| p.is_file())?;
    let cape_img = load_cape_image(&cape_path).ok()?;
    encode_png_rgba(&cape_img).ok()
}

fn encode_png_rgba(img: &image::RgbaImage) -> Result<Vec<u8>> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    img.write_to(&mut cursor, ImageFormat::Png)?;
    Ok(cursor.into_inner())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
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

/// Builds an offline Minecraft session from a player name using the standard offline UUID.
pub(crate) fn offline_session(name: &str) -> Session {
    let mut digest: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    Session {
        username: name.to_owned(),
        uuid: Uuid::from_bytes(digest).simple().to_string(),
        skin: None,
    }
}

pub(crate) fn demo_session(name: &str) -> Session {
    offline_session(name)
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
        skin: None,
        capes: Vec::new(),
    };
    let mut stored = read_accounts(root)?;
    stored.retain(|entry| entry.username != username);
    stored.push(account.clone());
    write_accounts(root, &stored)?;
    Ok(account)
}

pub fn set_account_skin(
    root: &Path,
    uuid: &str,
    skin: Option<AccountSkin>,
    capes: Option<Vec<AccountCape>>,
) -> Result<Account> {
    let mut stored = read_accounts(root)?;
    let account = stored
        .iter_mut()
        .find(|entry| entry.uuid == uuid)
        .context("Account not found")?;
    account.skin = skin;
    if let Some(new_capes) = capes {
        account.capes = new_capes;
    }
    let updated = account.clone();
    write_accounts(root, &stored)?;
    Ok(updated)
}

fn read_accounts(root: &Path) -> Result<Vec<Account>> {
    match File::open(root.join(ACCOUNTS_FILE)) {
        Ok(file) => serde_json::from_reader(file).context("Could not read the accounts store"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).context("Could not open the accounts store"),
    }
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
    fn malformed_stores_are_reported_without_overwriting_data() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let broken = b"invalid JSON";
        fs::write(root.join(ACCOUNTS_FILE), broken)?;
        assert!(accounts(root).is_err());
        assert!(add_offline(root, "NewPlayer").is_err());
        assert!(remove(root, "missing").is_err());
        assert_eq!(fs::read(root.join(ACCOUNTS_FILE))?, broken);
        Ok(())
    }

    #[test]
    fn account_skin_and_capes_persist_without_breaking_plain_offline_json() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let account = add_offline(root, "SkinTester")?;
        let raw_before: serde_json::Value =
            serde_json::from_reader(File::open(root.join(ACCOUNTS_FILE))?)?;
        assert!(raw_before[0].get("skin").is_none());
        assert!(raw_before[0].get("capes").is_none());

        let updated = set_account_skin(
            root,
            &account.uuid,
            Some(AccountSkin {
                name: "Hero".into(),
                model: "SLIM".into(),
                url: "https://textures.minecraft.net/texture/hero".into(),
                cape_id: "cape-1".into(),
                path: None,
            }),
            Some(vec![AccountCape {
                id: "cape-1".into(),
                alias: "Migrator".into(),
                url: "https://textures.minecraft.net/texture/cape1".into(),
                path: "capes/cape-1.png".into(),
            }]),
        )?;
        assert_eq!(updated.skin.as_ref().unwrap().model, "SLIM");
        assert_eq!(accounts(root)?[0].capes[0].alias, "Migrator");

        let cleared = set_account_skin(root, &account.uuid, None, None)?;
        assert!(cleared.skin.is_none());
        assert_eq!(cleared.capes.len(), 1);
        Ok(())
    }

    #[test]
    fn session_resolves_skin_and_cape_even_with_windows_verbatim_path() -> Result<()> {
        use image::{Rgba, RgbaImage};

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let skins_dir = root.join("skins");
        let capes_dir = skins_dir.join("capes");
        fs::create_dir_all(&capes_dir)?;

        // Write a legacy 64x32 skin and a 64x32 cape
        let skin_path = skins_dir.join("Hero.png");
        let mut skin_img = RgbaImage::from_pixel(64, 32, Rgba([20, 100, 180, 255]));
        skin_img.put_pixel(44, 20, Rgba([220, 30, 40, 255]));
        skin_img.write_to(&mut File::create(&skin_path)?, ImageFormat::Png)?;

        let cape_path = capes_dir.join("Cape1.png");
        RgbaImage::from_pixel(64, 32, Rgba([200, 180, 30, 255]))
            .write_to(&mut File::create(&cape_path)?, ImageFormat::Png)?;

        let account = add_offline(root, "SkinLaunchUser")?;
        let verbatim_or_plain = format!(r"\\?\{}", skin_path.display());
        set_account_skin(
            root,
            &account.uuid,
            Some(AccountSkin {
                name: "Hero".into(),
                model: "SLIM".into(),
                url: String::new(),
                cape_id: "cape-1".into(),
                path: Some(verbatim_or_plain),
            }),
            Some(vec![AccountCape {
                id: "cape-1".into(),
                alias: "Cape1".into(),
                url: String::new(),
                path: "capes/Cape1.png".into(),
            }]),
        )?;

        let mut loaded_session = session(root, &account.uuid)?;
        let launch_skin = loaded_session.skin.take().context("expected resolved launch skin")?;
        assert!(launch_skin.slim);
        assert_eq!(launch_skin.skin_sha256.len(), 64);
        let decoded_skin = image::load_from_memory(&launch_skin.skin_png)?;
        // Upgraded to normalized 64x64 with left arm mirrored from right arm
        assert_eq!((decoded_skin.width(), decoded_skin.height()), (64, 64));
        assert!(launch_skin.cape_png.is_some());
        assert_eq!(launch_skin.cape_sha256.as_ref().map(String::len), Some(64));

        // Offline session with matching username attaches skin too
        let mut offline = offline_session("SkinLaunchUser");
        attach_skin_for_username(root, &mut offline);
        assert!(offline.skin.is_some());

        // Missing skin file degrades cleanly without failing session()
        fs::remove_file(&skin_path)?;
        let missing_skin_session = session(root, &account.uuid)?;
        assert!(missing_skin_session.skin.is_none());
        Ok(())
    }
}
