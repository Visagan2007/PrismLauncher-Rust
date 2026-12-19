use crate::instances::components::strip_windows_verbatim;
use crate::minecraft::{LaunchSkin, Session};
use crate::skins::model::{SkinArmModel, load_cape_image, load_skin_image};
use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use image::ImageFormat;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const ACCOUNTS_FILE: &str = "accounts.json";
const TWELVE_HOURS_SECS: i64 = 12 * 3600;
const TWENTY_FOUR_HOURS_SECS: i64 = 24 * 3600;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum AccountType {
    #[default]
    Offline,
    Msa,
}

impl AccountType {
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Offline => "Offline",
            Self::Msa => "MSA",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Validity {
    #[default]
    None,
    Assumed,
    Certain,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AccountState {
    #[default]
    Unchecked,
    Offline,
    Working,
    Online,
    Disabled,
    Errored,
    Expired,
    Gone,
}

impl AccountState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unchecked => "Unchecked",
            Self::Offline => "Offline",
            Self::Working => "Working",
            Self::Online => "Ready",
            Self::Disabled => "Disabled",
            Self::Errored => "Errored",
            Self::Expired => "Expired",
            Self::Gone => "Gone",
        }
    }

    pub fn is_warning(self) -> bool {
        matches!(self, Self::Disabled | Self::Errored | Self::Expired | Self::Gone)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredToken {
    #[serde(default)]
    pub issue_instant: i64,
    #[serde(default)]
    pub not_after: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, String>,
    #[serde(skip)]
    pub validity: Validity,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct MinecraftEntitlement {
    #[serde(default)]
    pub owns_minecraft: bool,
    #[serde(default)]
    pub can_play_minecraft: bool,
    #[serde(skip)]
    pub validity: Validity,
}

impl MinecraftEntitlement {
    pub fn is_empty(&self) -> bool {
        !self.owns_minecraft && !self.can_play_minecraft
    }
}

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
    pub texture_id: String,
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "AccountType::is_offline")]
    pub account_type: AccountType,
    pub username: String,
    pub uuid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub msa_client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msa_token: Option<StoredToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_token: Option<StoredToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mojangservices_token: Option<StoredToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yggdrasil_token: Option<StoredToken>,
    #[serde(default, skip_serializing_if = "MinecraftEntitlement::is_empty")]
    pub entitlement: MinecraftEntitlement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<AccountSkin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capes: Vec<AccountCape>,
    #[serde(skip)]
    pub validity: Validity,
}

impl Account {
    pub fn account_key(&self) -> &str {
        if !self.id.trim().is_empty() {
            self.id.as_str()
        } else {
            self.uuid.as_str()
        }
    }

    pub fn has_profile(&self) -> bool {
        !self.uuid.trim().is_empty() && !self.username.trim().is_empty()
    }

    pub fn owns_minecraft(&self) -> bool {
        self.account_type == AccountType::Msa && self.entitlement.owns_minecraft
    }

    pub fn display_name(&self, state: AccountState) -> String {
        let base = if self.username.trim().is_empty() {
            "No Minecraft profile"
        } else {
            self.username.as_str()
        };
        if self.account_type == AccountType::Msa && state.is_warning() {
            format!("⚠ {base}")
        } else {
            base.to_owned()
        }
    }

    pub fn should_refresh(&self, now_unix: i64, in_use: bool) -> bool {
        if in_use || self.account_type != AccountType::Msa {
            return false;
        }
        match self.validity {
            Validity::None => false,
            Validity::Assumed => true,
            Validity::Certain => {
                let Some(ygg) = &self.yggdrasil_token else {
                    return true;
                };
                let expires_at = if ygg.not_after > 0 {
                    ygg.not_after
                } else {
                    ygg.issue_instant.saturating_add(TWENTY_FOUR_HOURS_SECS)
                };
                expires_at.saturating_sub(now_unix) < TWELVE_HOURS_SECS
            }
        }
    }

    pub fn matches_key(&self, key: &str) -> bool {
        !key.is_empty() && (self.account_key() == key || self.uuid == key)
    }
}

pub fn sanitize_cache_stem(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        fallback.to_owned()
    } else {
        clean
    }
}

pub fn msa_skin_cache_path(root: &Path, account_key: &str) -> PathBuf {
    let stem = sanitize_cache_stem(account_key, "msa_skin");
    root.join("skins").join(".msa_cache").join(format!("{stem}.png"))
}

pub fn cape_cache_filename(cape_id: &str) -> String {
    format!("{}.png", sanitize_cache_stem(cape_id, "cape"))
}

pub fn accounts(root: &Path) -> Result<Vec<Account>> {
    Ok(read_accounts(root)?.entries)
}

#[derive(Default)]
pub(crate) struct AccountStore {
    pub(crate) entries: Vec<Account>,
    pub(crate) active: Option<String>,
    pub(crate) legacy: bool,
}

pub(crate) fn load_account_store(root: &Path) -> Result<AccountStore> {
    match read_accounts(root) {
        Err(error) if error.is::<UnsupportedAccountsVersion>() => {
            let _lock = lock_accounts(root)?;
            read_accounts_for_update(root)
        }
        result => result,
    }
}

/// Rewrite a copied account store using the current schema. The source profile is
/// never opened for writing, and unsupported stores are retained for recovery.
pub(crate) fn migrate_copied_accounts(
    root: &Path,
    preferred_active: &str,
    map_path: impl Fn(&str) -> String,
) -> Result<(Vec<String>, Option<String>, bool)> {
    if !root.join(ACCOUNTS_FILE).is_file() {
        return Ok((Vec::new(), None, false));
    }
    let original: serde_json::Value = match fs::read(root.join(ACCOUNTS_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(error) => return Err(error.into()),
    };
    let count = original.as_array().or_else(|| original.get("accounts").and_then(|value| value.as_array())).map(Vec::len);
    let mut store = match read_accounts(root) {
        Ok(store) => store,
        Err(error) => {
            log::warn!("The migrated account file needs recovery: {error:#}");
            fs::rename(root.join(ACCOUNTS_FILE), root.join("accounts-old.json"))?;
            return Ok((Vec::new(), None, true));
        }
    };
    let incomplete = count.is_some_and(|count| count > store.entries.len());
    if incomplete {
        fs::copy(root.join(ACCOUNTS_FILE), root.join("accounts-old.json"))?;
    }
    for account in &mut store.entries {
        if let Some(skin) = &mut account.skin
            && let Some(path) = &mut skin.path {
            *path = map_path(path);
        }
        for cape in &mut account.capes {
            cape.path = map_path(&cape.path);
        }
    }
    let active = store.active.or_else(|| store.entries.iter()
        .find(|account| account.matches_key(preferred_active))
        .map(|account| account.account_key().to_owned()));
    write_accounts(root, &store.entries, active.as_deref())?;
    Ok((store.entries.iter().map(|account| account.account_key().to_owned()).collect(), active, incomplete))
}

pub(crate) fn save_account_selection(root: &Path, active: &str, order: &[String]) -> Result<()> {
    let _lock = lock_accounts(root)?;
    let mut store = read_accounts_for_update(root)?;
    if store.entries.is_empty() && !root.join(ACCOUNTS_FILE).is_file() {
        return Ok(());
    }
    // Stable sorting preserves the order of accounts added since the GUI last read the file.
    store.entries.sort_by_key(|account| {
        order.iter().position(|key| account.matches_key(key)).unwrap_or(usize::MAX)
    });
    write_accounts(root, &store.entries, Some(active))
}

pub fn session(root: &Path, account_key: &str) -> Result<Session> {
    let stored = accounts(root)?;
    let account = stored
        .iter()
        .find(|account| account.matches_key(account_key))
        .context("Account not found. Add an account first.")?;
    Ok(match account.account_type {
        AccountType::Offline => Session {
            username: account.username.clone(),
            uuid: account.uuid.clone(),
            skin: resolve_launch_skin(root, account),
            access_token: "0".into(),
            session: "-".into(),
            user_type: "legacy".into(),
        },
        AccountType::Msa => {
            let token = account
                .yggdrasil_token
                .as_ref()
                .map(|t| t.token.trim())
                .filter(|t| !t.is_empty() && *t != "0")
                .map(str::to_owned)
                .unwrap_or_else(|| "0".into());
            let session_id = if token != "0" && !account.uuid.trim().is_empty() {
                format!("token:{token}:{}", account.uuid)
            } else {
                "-".into()
            };
            Session {
                username: account.username.clone(),
                uuid: account.uuid.clone(),
                skin: resolve_launch_skin(root, account),
                access_token: token,
                session: session_id,
                user_type: "msa".into(),
            }
        }
    })
}

pub(crate) fn offline_account_session(root: &Path, account_key: &str, name: &str) -> Result<Session> {
    let mut session = session(root, account_key)?;
    if session.uuid.is_empty() {
        session.uuid = offline_session(name).uuid;
    }
    session.username = name.to_owned();
    session.access_token = "0".into();
    session.session = "-".into();
    Ok(session)
}

pub(crate) fn attach_skin_for_username(root: &Path, session: &mut Session) {
    if session.skin.is_some() {
        return;
    }
    let Ok(stored) = accounts(root) else {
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
    let skin_png = encode_png_rgba(&loaded).ok()?;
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
        ..Default::default()
    }
}

pub(crate) fn demo_session(name: &str) -> Session {
    offline_session(name)
}

pub fn remove(root: &Path, account_key: &str) -> Result<()> {
    let _lock = lock_accounts(root)?;
    let AccountStore { mut entries, active, .. } = read_accounts_for_update(root)?;
    let stored = &mut entries;
    let count = stored.len();
    let candidate_caches: Vec<PathBuf> = stored
        .iter()
        .filter(|account| account.account_type == AccountType::Msa && account.matches_key(account_key))
        .map(|account| msa_skin_cache_path(root, account.account_key()))
        .collect();
    stored.retain(|account| !account.matches_key(account_key));
    if stored.len() != count {
        write_accounts(root, stored, active.as_deref())?;
        for path in candidate_caches {
            if !stored
                .iter()
                .any(|account| msa_skin_cache_path(root, account.account_key()) == path)
            {
                let _ = fs::remove_file(path);
            }
        }
    }
    Ok(())
}

pub fn add_offline(root: &Path, username: &str) -> Result<Account> {
    let username = username.trim();
    ensure!(valid_demo_name(username, true), "Username cannot be empty or contain control characters");
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts_for_update(root)?;
    let account = stored.iter()
        .position(|entry| entry.account_type == AccountType::Offline && entry.username == username)
        .map(|index| stored.remove(index))
        .unwrap_or_else(|| Account {
            account_type: AccountType::Offline,
            username: username.to_owned(),
            uuid: offline_session(username).uuid,
            yggdrasil_token: Some(offline_token(username)),
            validity: Validity::Certain,
            ..Default::default()
        });
    stored.push(account.clone());
    write_accounts(root, &stored, active.as_deref())?;
    Ok(account)
}

pub fn upsert_msa(root: &Path, mut account: Account) -> Result<Account> {
    account.account_type = AccountType::Msa;
    if account.id.trim().is_empty() {
        account.id = if !account.uuid.trim().is_empty() {
            account.uuid.clone()
        } else {
            Uuid::new_v4().simple().to_string()
        };
    }
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts_for_update(root)?;
    let existing_pos = stored.iter().position(|entry| {
        entry.account_type == AccountType::Msa
            && ((!account.uuid.trim().is_empty() && entry.uuid == account.uuid)
                || entry.matches_key(account.account_key()))
    });
    if let Some(pos) = existing_pos {
        // Keep the stable storage key if updating an existing MSA entry.
        if !stored[pos].id.trim().is_empty() {
            account.id.clone_from(&stored[pos].id);
        } else if !stored[pos].uuid.trim().is_empty() {
            account.id.clear();
        }
    }
    let target_key = account.account_key().to_owned();
    let target_skin_cache = msa_skin_cache_path(root, &target_key);
    if let Some(skin) = &mut account.skin
        && let Some(prev_path) = skin.path.clone()
    {
        let src = strip_windows_verbatim(PathBuf::from(&prev_path));
        if src != target_skin_cache
            && src.is_file()
            && let Some(cache_dir) = target_skin_cache.parent()
            && src.parent() == Some(cache_dir)
            && let Ok(bytes) = fs::read(&src)
            && fs::create_dir_all(cache_dir).is_ok()
            && let Ok(mut temp) = tempfile::NamedTempFile::new_in(cache_dir)
            && temp.write_all(&bytes).is_ok()
            && temp.as_file().flush().is_ok()
            && temp.persist(&target_skin_cache).is_ok()
        {
            skin.path = Some(target_skin_cache.to_string_lossy().into_owned());
            let still_used = stored.iter().enumerate().any(|(idx, entry)| {
                Some(idx) != existing_pos && msa_skin_cache_path(root, entry.account_key()) == src
            });
            if !still_used {
                let _ = fs::remove_file(&src);
            }
        }
    }
    if let Some(pos) = existing_pos {
        stored[pos] = account.clone();
    } else {
        stored.push(account.clone());
    }
    write_accounts(root, &stored, active.as_deref())?;
    Ok(account)
}

pub fn clear_msa_tokens_on_hard_failure(root: &Path, account_key: &str) -> Result<Option<Account>> {
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts_for_update(root)?;
    let Some(account) = stored
        .iter_mut()
        .find(|entry| entry.account_type == AccountType::Msa && entry.matches_key(account_key))
    else {
        return Ok(None);
    };
    clear_msa_tokens(account);
    let updated = account.clone();
    write_accounts(root, &stored, active.as_deref())?;
    Ok(Some(updated))
}

pub(crate) fn save_msa_refresh_result(
    root: &Path,
    original: &Account,
    refreshed: &Account,
    state: AccountState,
) -> Result<bool> {
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts_for_update(root)?;
    let Some(account) = stored.iter_mut().find(|entry| entry.account_key() == original.account_key()) else {
        return Ok(false);
    };
    if account != original {
        return Ok(false);
    }
    match state {
        AccountState::Online => {
            let mut updated = refreshed.clone();
            updated.id.clone_from(&account.id);
            if updated.id.is_empty() && updated.uuid != account.uuid {
                updated.id = account.account_key().to_owned();
            }
            *account = updated;
        }
        AccountState::Expired => clear_msa_tokens(account),
        _ => return Ok(true),
    }
    write_accounts(root, &stored, active.as_deref())?;
    Ok(true)
}

fn clear_msa_tokens(account: &mut Account) {
    if let Some(tok) = &mut account.msa_token {
        tok.token.clear();
        tok.refresh_token.clear();
        tok.validity = Validity::None;
    }
    for tok in [
        &mut account.user_token,
        &mut account.mojangservices_token,
        &mut account.yggdrasil_token,
    ]
    .into_iter()
    .flatten()
    {
        tok.token.clear();
        tok.validity = Validity::None;
    }
    account.validity = Validity::None;
}

pub fn set_account_skin(
    root: &Path,
    account_key: &str,
    skin: Option<AccountSkin>,
    capes: Option<Vec<AccountCape>>,
) -> Result<Account> {
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts_for_update(root)?;
    let account = stored
        .iter_mut()
        .find(|entry| entry.matches_key(account_key))
        .context("Account not found")?;
    account.skin = skin;
    if let Some(new_capes) = capes {
        account.capes = new_capes;
    }
    let updated = account.clone();
    write_accounts(root, &stored, active.as_deref())?;
    Ok(updated)
}

pub(crate) fn rename_account_skin_file(root: &Path, previous: &Path, renamed: &Path) -> Result<bool> {
    let previous_name = previous.file_stem().and_then(|name| name.to_str()).unwrap_or_default();
    let renamed_name = renamed.file_stem().and_then(|name| name.to_str()).context("Invalid skin filename")?;
    let previous = strip_windows_verbatim(previous.to_owned());
    let renamed = strip_windows_verbatim(renamed.to_owned());
    let _lock = lock_accounts(root)?;
    let AccountStore { entries: mut stored, active, .. } = read_accounts(root)?;
    let mut changed = false;
    for account in &mut stored {
        // A stored profile with an embedded texture can fall back to this cache
        // as soon as the gallery path moves.
        let cached = strip_windows_verbatim(msa_skin_cache_path(root, account.account_key()));
        let Some(skin) = &mut account.skin else {
            continue;
        };
        let path = skin.path.as_ref().map(|path| strip_windows_verbatim(PathBuf::from(path)));
        let uses_previous_file = path.as_deref() == Some(previous.as_path());
        let uses_gallery_name = skin.name == previous_name
            && path.as_ref().is_none_or(|path| path == &cached || !path.is_file());
        if uses_previous_file || uses_gallery_name {
            skin.name = renamed_name.to_owned();
            skin.path = Some(renamed.to_string_lossy().into_owned());
            changed = true;
        }
    }
    if changed {
        write_accounts(root, &stored, active.as_deref())?;
    }
    Ok(changed)
}

#[derive(Deserialize)]
struct UpstreamAccountsFile {
    #[serde(default)]
    accounts: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct UpstreamAccountEntry {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    active: bool,
    #[serde(default, rename = "msa-client-id")]
    msa_client_id: String,
    #[serde(default)]
    msa: Option<UpstreamToken>,
    #[serde(default)]
    utoken: Option<UpstreamToken>,
    #[serde(default, rename = "xrp-mc")]
    xrp_mc: Option<UpstreamToken>,
    #[serde(default)]
    ygg: Option<UpstreamToken>,
    #[serde(default)]
    profile: Option<UpstreamProfile>,
    #[serde(default)]
    entitlement: Option<UpstreamEntitlement>,
    #[serde(default, rename = "prismRust")]
    rust: RustAccountFields,
}

#[derive(Default, Deserialize, Serialize)]
struct RustAccountFields {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skin: Option<AccountSkin>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    cape_paths: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize)]
struct UpstreamToken {
    #[serde(default)]
    iat: i64,
    #[serde(default)]
    exp: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    refresh_token: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    extra: BTreeMap<String, serde_json::Value>,
}

impl UpstreamToken {
    fn into_stored(self, normalize_offline: bool) -> StoredToken {
        let mut extra = BTreeMap::new();
        for (k, v) in self.extra {
            if let Some(s) = v.as_str() {
                extra.insert(k, s.to_owned());
            } else if !v.is_null() {
                extra.insert(k, v.to_string());
            }
        }
        let token = if normalize_offline && self.token == "offline" {
            "0".to_owned()
        } else {
            self.token
        };
        StoredToken {
            issue_instant: self.iat,
            not_after: self.exp,
            token,
            refresh_token: self.refresh_token,
            extra,
            validity: Validity::Assumed,
        }
    }
}

#[derive(Deserialize)]
struct UpstreamProfile {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    cape: String,
    #[serde(default)]
    skin: Option<UpstreamSkin>,
    #[serde(default)]
    capes: Vec<UpstreamCape>,
}

#[derive(Deserialize)]
struct UpstreamSkin {
    #[serde(default)]
    id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    variant: String,
    #[serde(default)]
    data: String,
}

#[derive(Deserialize)]
struct UpstreamCape {
    #[serde(default)]
    id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    alias: String,
    #[serde(default)]
    data: String,
}

#[derive(Deserialize)]
struct UpstreamEntitlement {
    #[serde(default, rename = "ownsMinecraft")]
    owns_minecraft: bool,
    #[serde(default, rename = "canPlayMinecraft")]
    can_play_minecraft: bool,
}

fn initialize_loaded_account(account: &mut Account) {
    match account.account_type {
        AccountType::Offline => {
            account.validity = Validity::Certain;
            if let Some(tok) = &mut account.yggdrasil_token {
                tok.validity = Validity::Certain;
            }
        }
        AccountType::Msa => {
            let has_refresh = account
                .msa_token
                .as_ref()
                .is_some_and(|t| !t.refresh_token.trim().is_empty());
            account.validity = if has_refresh { Validity::Assumed } else { Validity::None };
            for tok in [
                &mut account.msa_token,
                &mut account.user_token,
                &mut account.mojangservices_token,
                &mut account.yggdrasil_token,
            ]
            .into_iter()
            .flatten()
            {
                tok.validity = account.validity;
            }
            if !account.entitlement.is_empty() {
                account.entitlement.validity = Validity::Assumed;
            }
        }
    }
}

fn decode_cached_texture_if_missing(dest: &Path, b64: &str) {
    let trimmed = b64.trim();
    if trimmed.is_empty() || dest.exists() {
        return;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) else {
        return;
    };
    if let Some(parent) = dest.parent()
        && fs::create_dir_all(parent).is_ok()
        && let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent)
        && temp.write_all(&bytes).is_ok()
    {
        let _ = temp.persist(dest);
    }
}

#[derive(Debug)]
struct UnsupportedAccountsVersion(u32);

impl std::fmt::Display for UnsupportedAccountsVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Unsupported accounts store formatVersion {}", self.0)
    }
}

impl std::error::Error for UnsupportedAccountsVersion {}

fn lock_accounts(root: &Path) -> Result<fs::File> {
    fs::create_dir_all(root).context("Could not create the launcher data directory")?;
    let path = root.join("accounts.lock");
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        ensure!(metadata.is_file(), "Invalid accounts lock file");
    }
    let lock = fs::File::options().read(true).write(true).create(true).truncate(false).open(path)?;
    lock.lock().context("Could not lock the accounts store")?;
    Ok(lock)
}

// Callers hold the accounts lock so none of the launcher's writers can replace the file during recovery.
fn read_accounts_for_update(root: &Path) -> Result<AccountStore> {
    match read_accounts(root) {
        Err(error) if error.is::<UnsupportedAccountsVersion>() => {
            for index in 0..1_000 {
                let name = if index == 0 { "accounts-old.json".to_owned() } else { format!("accounts-old-{index}.json") };
                let backup = root.join(name);
                if fs::symlink_metadata(&backup).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
                    fs::rename(root.join(ACCOUNTS_FILE), &backup)
                        .with_context(|| format!("Preserve the accounts store at {}", backup.display()))?;
                    log::warn!(target: "launcher::accounts", "{error}. Saved a recovery copy at {}", backup.display());
                    return Ok(AccountStore::default());
                }
            }
            Err(error.context("No available recovery filename for the accounts store"))
        }
        result => result,
    }
}

fn read_accounts(root: &Path) -> Result<AccountStore> {
    let bytes = match fs::read(root.join(ACCOUNTS_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(AccountStore::default()),
        Err(error) => return Err(error).context("Could not open the accounts store"),
    };
    let raw: serde_json::Value =
        serde_json::from_slice(&bytes).context("Could not read the accounts store")?;
    if let Some(entries) = raw.as_array() {
        let mut profiles = HashSet::new();
        let parsed = entries.iter().filter_map(|entry| {
            let mut account = serde_json::from_value::<Account>(entry.clone()).ok()?;
            if !remember_account_profile(&mut profiles, &account.uuid) {
                return None;
            }
            initialize_loaded_account(&mut account);
            Some(account)
        }).collect::<Vec<_>>();
        ensure!(entries.is_empty() || !parsed.is_empty(), "The accounts store contains no readable account entries");
        return Ok(AccountStore { entries: parsed, active: None, legacy: true });
    }

    if let Some(version) = raw.get("formatVersion").filter(|version| !version.is_null()) {
        let version: u32 = serde_json::from_value(version.clone()).context("Invalid accounts store formatVersion")?;
        if version != 3 {
            return Err(UnsupportedAccountsVersion(version).into());
        }
    }
    let upstream: UpstreamAccountsFile = serde_json::from_value(raw).context("Could not read the accounts store")?;
    let total = upstream.accounts.len();
    let mut parsed = Vec::with_capacity(total);
    let mut profiles = HashSet::new();
    let mut active_key = None;
    for raw in upstream.accounts {
        let Ok(entry) = serde_json::from_value::<UpstreamAccountEntry>(raw) else { continue };
        let account_type = if entry.kind.eq_ignore_ascii_case("MSA") {
            AccountType::Msa
        } else if entry.kind.eq_ignore_ascii_case("Offline") {
            AccountType::Offline
        } else {
            continue;
        };
        let msa_token = entry.msa.map(|t| t.into_stored(false));
        let user_token = entry.utoken.map(|t| t.into_stored(false));
        let mojangservices_token = entry.xrp_mc.map(|t| t.into_stored(false));
        let yggdrasil_token = entry.ygg.map(|t| t.into_stored(true));
        let profile = entry.profile;
        let uuid = profile.as_ref().map(|p| p.id.clone()).unwrap_or_default();
        if !remember_account_profile(&mut profiles, &uuid) {
            continue;
        }
        let username = profile.as_ref().map(|p| p.name.clone()).unwrap_or(entry.rust.name);
        let id = if !entry.rust.id.is_empty() {
            entry.rust.id
        } else if account_type == AccountType::Msa && uuid.trim().is_empty() {
            let ref_tok = msa_token
                .as_ref()
                .map(|t| t.refresh_token.as_str())
                .unwrap_or_default();
            let uhs = user_token
                .as_ref()
                .and_then(|t| t.extra.get("uhs").map(String::as_str))
                .unwrap_or_default();
            let seed = format!("{}:{ref_tok}:{uhs}", entry.msa_client_id);
            format!("msa-{}", &sha256_hex(seed.as_bytes())[..24])
        } else {
            String::new()
        };
        let entitlement = match entry.entitlement {
            Some(ent) => MinecraftEntitlement {
                owns_minecraft: ent.owns_minecraft,
                can_play_minecraft: ent.can_play_minecraft,
                validity: if ent.owns_minecraft || ent.can_play_minecraft { Validity::Assumed } else { Validity::None },
            },
            None if profile.is_some() && !uuid.trim().is_empty() => MinecraftEntitlement {
                owns_minecraft: true,
                can_play_minecraft: true,
                validity: Validity::Assumed,
            },
            None => MinecraftEntitlement::default(),
        };

        let mut account = Account {
            id,
            account_type,
            username,
            uuid,
            msa_client_id: entry.msa_client_id,
            msa_token,
            user_token,
            mojangservices_token,
            yggdrasil_token,
            entitlement,
            skin: entry.rust.skin,
            capes: Vec::new(),
            validity: Validity::None,
        };
        let key_owned = account.account_key().to_owned();
        if let Some(prof) = profile {
            let cape_id = prof.cape;
            if let Some(skin) = prof.skin {
                let cache_path = msa_skin_cache_path(root, &key_owned);
                decode_cached_texture_if_missing(&cache_path, &skin.data);
                if account.skin.is_some() || !skin.id.is_empty() || !skin.url.is_empty()
                    || !skin.variant.is_empty() || !cape_id.is_empty() || !skin.data.is_empty()
                {
                    let selected = account.skin.get_or_insert_with(AccountSkin::default);
                    selected.texture_id = skin.id;
                    selected.model = skin.variant;
                    selected.url = skin.url;
                    selected.cape_id = cape_id;
                    if !skin.data.is_empty() && selected.path.as_ref().is_none_or(|path| !Path::new(path).is_file()) {
                        selected.path = Some(cache_path.to_string_lossy().into_owned());
                    }
                }
            }
            for cape in prof.capes {
                let cached = if !cape.id.is_empty() {
                    let cape_file = cape_cache_filename(&cape.id);
                    let p = root.join("skins").join("capes").join(&cape_file);
                    decode_cached_texture_if_missing(&p, &cape.data);
                    format!("capes/{cape_file}")
                } else {
                    String::new()
                };
                account.capes.push(AccountCape {
                    path: entry.rust.cape_paths.get(&cape.id).cloned().unwrap_or(cached),
                    id: cape.id,
                    alias: cape.alias,
                    url: cape.url,
                });
            }
        }
        initialize_loaded_account(&mut account);
        if entry.active && !account.account_key().is_empty() {
            active_key = Some(account.account_key().to_owned());
        }
        parsed.push(account);
    }
    ensure!(total == 0 || !parsed.is_empty(), "The accounts store contains no readable account entries");
    Ok(AccountStore { entries: parsed, active: active_key, legacy: false })
}

fn remember_account_profile(profiles: &mut HashSet<String>, id: &str) -> bool {
    let id = id.trim();
    id.is_empty() || profiles.insert(
        Uuid::parse_str(id).map(|uuid| uuid.simple().to_string())
            .unwrap_or_else(|_| id.to_ascii_lowercase()),
    )
}

fn offline_token(username: &str) -> StoredToken {
    StoredToken {
        issue_instant: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs() as i64),
        token: "0".into(),
        extra: BTreeMap::from([
            ("userName".to_owned(), username.to_owned()),
            ("clientToken".to_owned(), Uuid::new_v4().simple().to_string()),
        ]),
        validity: Validity::Certain,
        ..StoredToken::default()
    }
}

fn texture_for_export(
    candidates: impl IntoIterator<Item = PathBuf>,
    load: fn(&Path) -> Result<image::RgbaImage>,
) -> Option<String> {
    for path in candidates {
        if let Ok(image) = load(&strip_windows_verbatim(path))
            && let Ok(bytes) = encode_png_rgba(&image)
        {
            return Some(base64::engine::general_purpose::STANDARD.encode(bytes));
        }
    }
    None
}

fn upstream_profile(root: &Path, account: &Account) -> serde_json::Value {
    use serde_json::json;

    let blank_skin = AccountSkin::default();
    let skin = account.skin.as_ref().unwrap_or(&blank_skin);
    let mut skin_data = json!({ "id": skin.texture_id, "url": skin.url, "variant": skin.model });
    let candidates = skin.path.as_ref().map(PathBuf::from).into_iter()
        .chain((!skin.name.is_empty()).then(|| root.join("skins").join(format!("{}.png", skin.name))));
    if let Some(data) = texture_for_export(candidates, load_skin_image) {
        skin_data["data"] = json!(data);
    }
    let capes: Vec<_> = account.capes.iter().map(|cape| {
        let folder = root.join("skins");
        let path = PathBuf::from(&cape.path);
        let file = if path.is_absolute() { path } else { folder.join(path) };
        let mut cape_data = json!({ "id": cape.id, "url": cape.url, "alias": cape.alias });
        if let Some(data) = texture_for_export(
            [file, folder.join("capes").join(cape_cache_filename(&cape.id))], load_cape_image,
        ) {
            cape_data["data"] = json!(data);
        }
        cape_data
    }).collect();
    let mut profile = json!({ "id": account.uuid, "name": account.username, "skin": skin_data, "capes": capes });
    if !skin.cape_id.is_empty() {
        profile["cape"] = json!(skin.cape_id);
    }
    profile
}

fn upstream_entry(root: &Path, account: &Account, active: bool) -> serde_json::Value {
    use serde_json::json;

    let msa = account.account_type == AccountType::Msa;
    let mut account_json = json!({
        "type": if msa { "MSA" } else { "Offline" },
        "entitlement": {
            "ownsMinecraft": account.entitlement.owns_minecraft,
            "canPlayMinecraft": account.entitlement.can_play_minecraft,
        }
    });
    if active {
        account_json["active"] = json!(true);
    }
    if msa {
        account_json["msa-client-id"] = json!(account.msa_client_id);
    }
    let mut tokens = vec![("ygg", account.yggdrasil_token.as_ref())];
    if msa {
        tokens.extend([
            ("msa", account.msa_token.as_ref()),
            ("utoken", account.user_token.as_ref()),
            ("xrp-mc", account.mojangservices_token.as_ref()),
        ]);
    }
    let legacy_offline_token = (!msa && account.yggdrasil_token.is_none()).then(|| offline_token(&account.username));
    if let Some(token) = &legacy_offline_token {
        tokens[0].1 = Some(token);
    }
    for (key, token) in tokens {
        if let Some(token) = token {
            account_json[key] = json!(UpstreamToken {
                iat: token.issue_instant,
                exp: token.not_after,
                token: token.token.clone(),
                refresh_token: token.refresh_token.clone(),
                extra: token.extra.iter().map(|(key, value)| (key.clone(), json!(value))).collect(),
            });
        }
    }
    if !account.uuid.is_empty() || !account.capes.is_empty() {
        account_json["profile"] = upstream_profile(root, account);
    }
    let rust = RustAccountFields {
        id: account.id.clone(),
        name: if account.has_profile() { String::new() } else { account.username.clone() },
        skin: account.skin.clone(),
        cape_paths: account.capes.iter().filter(|cape| !cape.path.is_empty())
            .map(|cape| (cape.id.clone(), cape.path.clone())).collect(),
    };
    if !rust.id.is_empty() || !rust.name.is_empty() || rust.skin.is_some() || !rust.cape_paths.is_empty() {
        account_json["prismRust"] = json!(rust);
    }
    account_json
}

fn write_accounts(root: &Path, accounts: &[Account], active: Option<&str>) -> Result<()> {
    use std::io::Write;
    fs::create_dir_all(root).context("Could not create the launcher data directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(root)
        .context("Could not create a temporary accounts file")?;
    let active_index = active.filter(|key| !key.is_empty())
        .and_then(|key| accounts.iter().position(|account| account.matches_key(key)));
    let entries: Vec<_> = accounts.iter().enumerate()
        .map(|(index, account)| upstream_entry(root, account, active_index == Some(index))).collect();
    serde_json::to_writer(temporary.as_file_mut(), &serde_json::json!({ "formatVersion": 3, "accounts": entries }))
        .context("Could not write the accounts store")?;
    temporary
        .as_file()
        .flush()
        .and_then(|_| temporary.as_file().sync_all())
        .context("Could not save the accounts store")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o600))
            .context("Could not set permissions on accounts store")?;
    }
    temporary
        .persist(root.join(ACCOUNTS_FILE))
        .map_err(|error| error.error)
        .context("Could not replace the accounts store")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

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
        assert_eq!(Uuid::parse_str(&first.uuid)?.get_version_num(), 3);
        assert_eq!(first.uuid.len(), 32);
        assert_ne!(first.uuid, second.uuid);
        assert_eq!(accounts(&root)?, vec![first.clone(), second.clone()]);
        let saved: serde_json::Value =
            serde_json::from_reader(File::open(root.join(ACCOUNTS_FILE))?)?;
        assert_eq!(saved["formatVersion"], 3);
        assert_eq!(saved["accounts"][0]["profile"]["name"], first.username);
        assert_eq!(saved["accounts"][0]["profile"]["id"], first.uuid);
        assert_eq!(saved["accounts"][0]["ygg"]["token"], "0");
        assert_eq!(saved["accounts"][1]["profile"]["id"], second.uuid);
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
        assert_eq!(first.uuid, offline_session("First").uuid);
        let second = add_offline(root, "Second")?;
        let replacement = add_offline(root, " First ")?;
        assert_eq!(first.uuid, replacement.uuid);
        assert_eq!(accounts(root)?, vec![second, replacement]);
        Ok(())
    }

    #[test]
    fn readding_a_legacy_offline_name_keeps_its_saved_uuid() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let account = Account {
            account_type: AccountType::Offline,
            username: "LegacyPlayer".into(),
            uuid: Uuid::new_v4().simple().to_string(),
            validity: Validity::Certain,
            ..Default::default()
        };
        fs::write(directory.path().join(ACCOUNTS_FILE), serde_json::to_vec(&[&account])?)?;
        let readded = add_offline(directory.path(), "LegacyPlayer")?;
        assert_eq!(readded.uuid, account.uuid);
        assert_eq!(session(directory.path(), &readded.uuid)?.uuid, account.uuid);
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
        assert_eq!(raw_before["accounts"][0]["profile"]["skin"]["id"], "");
        assert_eq!(raw_before["accounts"][0]["profile"]["capes"], serde_json::json!([]));

        let updated = set_account_skin(
            root,
            &account.uuid,
            Some(AccountSkin {
                texture_id: String::new(),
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
                texture_id: String::new(),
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

        // The portable profile still provides its cached skin after the source file is removed.
        fs::remove_file(&skin_path)?;
        let cached_skin = session(root, &account.uuid)?.skin.context("Missing embedded skin")?;
        assert_eq!(cached_skin.skin_sha256, launch_skin.skin_sha256);
        Ok(())
    }

    #[test]
    fn upstream_v3_accounts_json_loads_non_destructively_and_derives_deterministic_id() -> Result<()> {
        use base64::Engine as _;
        use image::{Rgba, RgbaImage};

        let dir = tempfile::tempdir()?;
        let root = dir.path();

        let mut skin_bytes = Vec::new();
        RgbaImage::from_pixel(64, 64, Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut skin_bytes), ImageFormat::Png)?;
        let skin_b64 = base64::engine::general_purpose::STANDARD.encode(&skin_bytes);

        let mut cape_bytes = Vec::new();
        RgbaImage::from_pixel(64, 32, Rgba([40, 50, 60, 255]))
            .write_to(&mut std::io::Cursor::new(&mut cape_bytes), ImageFormat::Png)?;
        let cape_b64 = base64::engine::general_purpose::STANDARD.encode(&cape_bytes);

        let v3_json = serde_json::json!({
            "formatVersion": 3,
            "accounts": [
                {"type": "Unsupported provider", "active": true},
                {"type": "MSA", "profile": "not an object"},
                {
                    "type": "MSA",
                    "active": true,
                    "msa-client-id": "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
                    "msa": { "iat": 1700000000, "exp": 1700003600, "token": "msa-tok", "refresh_token": "msa-ref" },
                    "utoken": { "iat": 1700000000, "exp": 1700086400, "token": "xbox-tok", "extra": { "uhs": "12345" } },
                    "xrp-mc": { "iat": 1700000000, "exp": 1700086400, "token": "xsts-tok", "extra": { "uhs": "12345" } },
                    "ygg": { "iat": 1700000000, "exp": 1700086400, "token": "mc-jwt" },
                    "entitlement": { "ownsMinecraft": true, "canPlayMinecraft": true },
                    "profile": {
                        "id": "069a79f444e94726a5befca90e38aaf5",
                        "name": "Notch",
                        "cape": "cape-1",
                        "skin": {
                            "id": "skin-1",
                            "url": "https://textures.minecraft.net/texture/abc",
                            "variant": "SLIM",
                            "data": skin_b64
                        },
                        "capes": [{
                            "id": "cape-1",
                            "url": "https://textures.minecraft.net/texture/cape1",
                            "alias": "Migrator",
                            "data": cape_b64
                        }]
                    }
                },
                {
                    "type": "MSA",
                    "msa-client-id": "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
                    "msa": { "iat": 1700000000, "exp": 1700003600, "token": "msa-2", "refresh_token": "ref-2" },
                    "utoken": { "iat": 1700000000, "exp": 1700086400, "token": "ut-2", "extra": { "uhs": "uhs-2" } },
                    "entitlement": { "ownsMinecraft": true, "canPlayMinecraft": true }
                },
                {
                    "type": "Offline",
                    "ygg": { "token": "offline", "extra": { "userName": "LocalOffline" } },
                    "profile": { "id": "11112222333344445555666677778888", "name": "LocalOffline" }
                },
                {
                    "type": "Offline",
                    "active": true,
                    "profile": { "id": "069A79F4-44E9-4726-A5BE-FCA90E38AAF5", "name": "Duplicate" }
                }
            ]
        });
        let raw_bytes = serde_json::to_vec_pretty(&v3_json)?;
        fs::write(root.join(ACCOUNTS_FILE), &raw_bytes)?;

        let AccountStore { entries: loaded1, active: active1, .. } = load_account_store(root)?;
        let AccountStore { entries: loaded2, active: active2, .. } = load_account_store(root)?;
        assert_eq!(active1.as_deref(), Some("069a79f444e94726a5befca90e38aaf5"));
        assert_eq!(active1, active2);
        assert_eq!(loaded1.len(), 3);
        assert_eq!(loaded1[0].account_type, AccountType::Msa);
        assert!(loaded1[0].owns_minecraft());
        assert!(loaded1[0].has_profile());
        assert_eq!(loaded1[0].validity, Validity::Assumed);
        assert!(loaded1[0].should_refresh(1700000100, false));
        assert!(!loaded1[1].has_profile());
        assert!(!loaded1[1].account_key().is_empty());
        assert_eq!(loaded1[1].account_key(), loaded2[1].account_key());
        assert_eq!(loaded1[2].account_type, AccountType::Offline);
        assert_eq!(loaded1[2].username, "LocalOffline");
        // Disk v3 file must stay untouched on read.
        assert_eq!(fs::read(root.join(ACCOUNTS_FILE))?, raw_bytes);
        // Cached MSA skin lives outside top-level skins gallery.
        let cached_skin = msa_skin_cache_path(root, loaded1[0].account_key());
        assert!(cached_skin.is_file());
        assert!(
            fs::read_dir(root.join("skins"))?
                .filter_map(|e| e.ok())
                .all(|e| e.path().extension().is_none_or(|ext| ext != "png"))
        );

        // Persist the reordered v3 file and read it from a fresh launcher data directory.
        let order = [loaded1[2].uuid.clone(), loaded1[0].uuid.clone()];
        save_account_selection(root, &loaded1[1].account_key(), &order)?;
        let saved = fs::read(root.join(ACCOUNTS_FILE))?;
        let wire: serde_json::Value = serde_json::from_slice(&saved)?;
        assert_eq!(wire["accounts"][0]["type"], "Offline");
        assert_eq!(wire["accounts"][1]["profile"]["skin"]["id"], "skin-1");
        assert_eq!(wire["accounts"][1]["ygg"]["exp"], 1700086400_i64);
        assert!(wire["accounts"][1]["profile"]["skin"]["data"].is_string());
        assert!(wire["accounts"][1]["profile"]["capes"][0]["data"].is_string());
        assert_eq!(wire["accounts"][2]["active"], true);
        let restored = tempfile::tempdir()?;
        fs::write(restored.path().join(ACCOUNTS_FILE), saved)?;
        let store = load_account_store(restored.path())?;
        assert!(!store.legacy);
        assert_eq!(store.active.as_deref(), Some(loaded1[1].account_key()));
        assert_eq!(store.entries[1].skin.as_ref().unwrap().texture_id, "skin-1");
        assert!(msa_skin_cache_path(restored.path(), store.entries[1].account_key()).is_file());
        assert!(restored.path().join("skins/capes/cape-1.png").is_file());
        save_account_selection(restored.path(), "", &order)?;
        assert!(load_account_store(restored.path())?.active.is_none());
        Ok(())
    }

    #[test]
    fn account_format_recovery_preserves_both_old_and_unrecognized_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::write(root.join("accounts-old.json"), b"existing backup")?;
        let future = br#"{"formatVersion": 87, "accounts": {"future": true}}"#;
        fs::write(root.join(ACCOUNTS_FILE), future)?;
        assert!(load_account_store(root)?.entries.is_empty());
        assert!(!root.join(ACCOUNTS_FILE).exists());
        assert_eq!(fs::read(root.join("accounts-old.json"))?, b"existing backup");
        assert_eq!(fs::read(root.join("accounts-old-1.json"))?, future);
        let offline = add_offline(root, "LocalUser")?;
        assert_eq!(accounts(root)?, vec![offline]);
        Ok(())
    }

    #[test]
    fn should_refresh_respects_in_use_validity_and_12_hour_threshold() {
        let now = 1_700_000_000;
        let mut offline = Account {
            account_type: AccountType::Offline,
            username: "Off".into(),
            uuid: "u1".into(),
            validity: Validity::Assumed,
            ..Default::default()
        };
        assert!(!offline.should_refresh(now, false));
        offline.account_type = AccountType::Msa;
        assert!(offline.should_refresh(now, false));
        assert!(!offline.should_refresh(now, true));

        let mut none = offline.clone();
        none.validity = Validity::None;
        assert!(!none.should_refresh(now, false));

        let mut certain = offline;
        certain.validity = Validity::Certain;
        certain.yggdrasil_token = Some(StoredToken {
            issue_instant: now,
            not_after: now + 12 * 3600,
            token: "tok".into(),
            ..Default::default()
        });
        assert!(!certain.should_refresh(now, false));
        certain.yggdrasil_token.as_mut().unwrap().not_after = now + 12 * 3600 - 1;
        assert!(certain.should_refresh(now, false));

        // Fallback to issue_instant + 24h when not_after == 0.
        certain.yggdrasil_token.as_mut().unwrap().not_after = 0;
        certain.yggdrasil_token.as_mut().unwrap().issue_instant = now - 11 * 3600;
        assert!(!certain.should_refresh(now, false));
        certain.yggdrasil_token.as_mut().unwrap().issue_instant = now - 13 * 3600;
        assert!(certain.should_refresh(now, false));
    }

    #[test]
    fn hard_auth_failure_wipes_tokens_and_preserves_other_accounts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let off = add_offline(root, "OfflineSibling")?;
        let msa = upsert_msa(
            root,
            Account {
                id: "msa-key-1".into(),
                account_type: AccountType::Msa,
                username: "OnlineUser".into(),
                uuid: "aaaa1111bbbb2222cccc3333dddd4444".into(),
                msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
                msa_token: Some(StoredToken {
                    token: "secret-msa-token".into(),
                    refresh_token: "secret-refresh-token".into(),
                    validity: Validity::Certain,
                    ..Default::default()
                }),
                yggdrasil_token: Some(StoredToken {
                    token: "secret-mc-token".into(),
                    validity: Validity::Certain,
                    ..Default::default()
                }),
                validity: Validity::Certain,
                ..Default::default()
            },
        )?;

        let wiped = clear_msa_tokens_on_hard_failure(root, msa.account_key())?
            .context("expected wiped account")?;
        assert!(wiped.msa_token.as_ref().is_none_or(|t| t.token.is_empty() && t.refresh_token.is_empty()));
        assert_eq!(wiped.validity, Validity::None);

        let all = accounts(root)?;
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], off);
        assert!(all[1].msa_token.as_ref().is_none_or(|t| t.refresh_token.is_empty()));
        assert_eq!(all[1].validity, Validity::None);
        Ok(())
    }

    #[test]
    fn upsert_msa_deduplicates_preserving_position_and_offline_json_stays_minimal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let off1 = add_offline(root, "Off1")?;
        let msa1 = upsert_msa(
            root,
            Account {
                id: "msa-internal-1".into(),
                account_type: AccountType::Msa,
                username: "PlayerOne".into(),
                uuid: "12345678123456781234567812345678".into(),
                msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
                msa_token: Some(StoredToken {
                    refresh_token: "ref-1".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )?;
        let off2 = add_offline(root, "Off2")?;

        let updated = upsert_msa(
            root,
            Account {
                id: "different-id".into(),
                account_type: AccountType::Msa,
                username: "RenamedPlayer".into(),
                uuid: msa1.uuid.clone(),
                msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
                msa_token: Some(StoredToken {
                    refresh_token: "ref-2".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )?;
        let stored = accounts(root)?;
        assert_eq!(stored.len(), 3);
        assert_eq!(stored[0].username, off1.username);
        assert_eq!(stored[1].username, updated.username);
        assert_eq!(stored[1].uuid, msa1.uuid);
        assert_eq!(stored[2].username, off2.username);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(root.join(ACCOUNTS_FILE))?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        Ok(())
    }

    #[test]
    fn msa_session_populates_online_fields_and_keeps_offline_uuid_v4() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let off = add_offline(root, "OffSess")?;
        let msa = upsert_msa(
            root,
            Account {
                account_type: AccountType::Msa,
                username: "OnlineSess".into(),
                uuid: "abcdefabcdefabcdefabcdefabcdef12".into(),
                yggdrasil_token: Some(StoredToken {
                    token: "live-mc-jwt".into(),
                    ..Default::default()
                }),
                validity: Validity::Certain,
                ..Default::default()
            },
        )?;

        let off_sess = session(root, off.account_key())?;
        assert_eq!(off_sess.uuid, off.uuid);
        assert_eq!(off_sess.access_token, "0");
        assert_eq!(off_sess.session, "-");
        assert_eq!(off_sess.user_type, "legacy");
        assert!(!off_sess.is_online());

        let msa_sess = session(root, msa.account_key())?;
        assert_eq!(msa_sess.uuid, msa.uuid);
        assert_eq!(msa_sess.access_token, "live-mc-jwt");
        assert_eq!(
            msa_sess.session,
            "token:live-mc-jwt:abcdefabcdefabcdefabcdefabcdef12"
        );
        assert_eq!(msa_sess.user_type, "msa");
        assert!(msa_sess.is_online());

        let offline_msa = offline_account_session(root, msa.account_key(), "LocalAlias")?;
        assert_eq!(offline_msa.uuid, msa.uuid);
        assert_eq!(offline_msa.username, "LocalAlias");
        assert_eq!(offline_msa.access_token, "0");
        assert_eq!(offline_msa.session, "-");
        assert!(!offline_msa.is_online());
        let online_again = session(root, msa.account_key())?;
        assert_eq!(online_again.username, msa.username);
        assert_eq!(online_again.access_token, "live-mc-jwt");
        Ok(())
    }

    #[test]
    fn refresh_results_cannot_restore_removed_accounts_or_overwrite_new_sign_in() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        upsert_msa(root, Account {
            id: "refresh-first".into(),
            uuid: "1234567890abcdef1234567890abcdef".into(),
            username: "RefreshFirst".into(),
            msa_token: Some(StoredToken { refresh_token: "original".into(), ..Default::default() }),
            ..Default::default()
        })?;
        let second = add_offline(root, "DefaultChanged")?;
        let original = accounts(root)?.remove(0);
        save_account_selection(root, second.account_key(), &[])?;
        let mut fresh = original.clone();
        fresh.yggdrasil_token = Some(StoredToken { token: "renewed".into(), ..Default::default() });
        assert!(save_msa_refresh_result(root, &original, &fresh, AccountState::Online)?);
        assert_eq!(load_account_store(root)?.active.as_deref(), Some(second.account_key()));

        assert!(!save_msa_refresh_result(root, &original, &original, AccountState::Expired)?);
        assert_eq!(session(root, original.account_key())?.access_token, "renewed");
        let current = accounts(root)?.remove(0);
        assert!(save_msa_refresh_result(root, &current, &current, AccountState::Offline)?);
        assert_eq!(session(root, original.account_key())?.access_token, "renewed");
        assert!(save_msa_refresh_result(root, &current, &current, AccountState::Expired)?);
        assert_eq!(session(root, original.account_key())?.access_token, "0");

        remove(root, original.account_key())?;
        assert!(!save_msa_refresh_result(root, &current, &fresh, AccountState::Online)?);
        assert_eq!(accounts(root)?.len(), 1);
        Ok(())
    }

    #[test]
    fn upsert_msa_keeps_stable_uuid_key_promotes_cache_and_hard_failure_wipes_all_tokens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();

        // Imported v3-style MSA account with empty `id` and non-empty `uuid`.
        let imported = Account {
            id: String::new(),
            account_type: AccountType::Msa,
            username: "ImportedPlayer".into(),
            uuid: "fedcba9876543210fedcba9876543210".into(),
            msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
            msa_token: Some(StoredToken {
                token: "msa-old".into(),
                refresh_token: "ref-old".into(),
                ..Default::default()
            }),
            user_token: Some(StoredToken {
                token: "ut-old".into(),
                ..Default::default()
            }),
            mojangservices_token: Some(StoredToken {
                token: "xsts-old".into(),
                ..Default::default()
            }),
            yggdrasil_token: Some(StoredToken {
                token: "ygg-old".into(),
                ..Default::default()
            }),
            validity: Validity::Certain,
            ..Default::default()
        };
        upsert_msa(root, imported)?;
        // Force empty `id` on disk to simulate imported v3 shape.
        let v3_loaded = Account {
            id: String::new(),
            account_type: AccountType::Msa,
            username: "ImportedPlayer".into(),
            uuid: "fedcba9876543210fedcba9876543210".into(),
            msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
            ..Default::default()
        };
        write_accounts(root, &[v3_loaded], None)?;

        // Login flow constructs a temporary `id` and writes `.msa_cache/<temp_id>.png`.
        let temp_id = "temp-login-id-9999";
        let temp_cache = msa_skin_cache_path(root, temp_id);
        fs::create_dir_all(temp_cache.parent().context("cache parent")?)?;
        fs::write(&temp_cache, b"png-bytes")?;

        let relogin = Account {
            id: temp_id.into(),
            account_type: AccountType::Msa,
            username: "ImportedRenamed".into(),
            uuid: "fedcba9876543210fedcba9876543210".into(),
            msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
            msa_token: Some(StoredToken {
                token: "msa-new".into(),
                refresh_token: "ref-new".into(),
                ..Default::default()
            }),
            user_token: Some(StoredToken {
                token: "ut-new".into(),
                ..Default::default()
            }),
            mojangservices_token: Some(StoredToken {
                token: "xsts-new".into(),
                ..Default::default()
            }),
            yggdrasil_token: Some(StoredToken {
                token: "ygg-new".into(),
                ..Default::default()
            }),
            skin: Some(AccountSkin {
                path: Some(temp_cache.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            validity: Validity::Certain,
            ..Default::default()
        };
        let saved = upsert_msa(root, relogin)?;
        assert_eq!(saved.account_key(), "fedcba9876543210fedcba9876543210");
        let stable_cache = msa_skin_cache_path(root, saved.account_key());
        assert!(stable_cache.is_file());
        assert!(!temp_cache.exists());
        assert_eq!(
            saved.skin.as_ref().and_then(|s| s.path.as_deref()),
            Some(stable_cache.to_string_lossy().as_ref())
        );

        let wiped = clear_msa_tokens_on_hard_failure(root, saved.account_key())?
            .context("wiped account")?;
        assert!(wiped.msa_token.as_ref().is_none_or(|t| t.token.is_empty() && t.refresh_token.is_empty()));
        assert!(wiped.user_token.as_ref().is_none_or(|t| t.token.is_empty()));
        assert!(wiped.mojangservices_token.as_ref().is_none_or(|t| t.token.is_empty()));
        assert!(wiped.yggdrasil_token.as_ref().is_none_or(|t| t.token.is_empty()));
        assert_eq!(session(root, saved.account_key())?.access_token, "0");

        remove(root, saved.account_key())?;
        assert!(!stable_cache.exists());
        Ok(())
    }
}
