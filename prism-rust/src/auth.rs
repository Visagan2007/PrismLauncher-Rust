use crate::minecraft::Session;
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, Response};
use reqwest::header::ACCEPT;
use reqwest::{StatusCode, Url, redirect};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const DEVICE_CODE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const XBOX_USER_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MINECRAFT_LOGIN_URL: &str = "https://api.minecraftservices.com/launcher/login";
const MINECRAFT_LICENSE_URL: &str = "https://api.minecraftservices.com/entitlements/license";
const MINECRAFT_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const XBOX_SCOPES: &str = "XboxLive.SignIn XboxLive.offline_access";
const ACCOUNTS_FILE: &str = "microsoft-accounts.json";
const ACCOUNTS_LOCK: &str = "microsoft-accounts.lock";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_DEVICE_WAIT: Duration = Duration::from_secs(900);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Account {
    pub username: String,
    pub uuid: String,
}

pub struct DevicePrompt {
    pub verification_url: String,
    pub user_code: String,
}

#[derive(Deserialize, Serialize)]
struct StoredAccount {
    account: Account,
    client_id: String,
    refresh_token: String,
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct OAuthTokens {
    access_token: String,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct XboxToken {
    token: String,
    display_claims: XboxClaims,
}

#[derive(Deserialize)]
struct XboxClaims {
    xui: Vec<XboxIdentity>,
}

#[derive(Deserialize)]
struct XboxIdentity {
    uhs: Option<String>,
    xid: Option<String>,
}

#[derive(Deserialize)]
struct XstsError {
    #[serde(rename = "XErr")]
    code: u64,
}

#[derive(Deserialize)]
struct MinecraftToken {
    access_token: String,
}

#[derive(Deserialize)]
struct MinecraftEntitlements {
    items: Vec<MinecraftEntitlement>,
}

#[derive(Deserialize)]
struct MinecraftEntitlement {
    name: String,
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    name: String,
}

pub fn accounts(root: &Path) -> Result<Vec<Account>> {
    Ok(read_accounts(root)?
        .into_iter()
        .map(|record| record.account)
        .collect())
}

pub fn sign_in_cancellable(
    root: &Path,
    client_id: &str,
    cancelled: &AtomicBool,
    notify: impl FnOnce(DevicePrompt),
) -> Result<Account> {
    let client_id = registered_client_id(client_id)?;
    let http = http_client()?;
    check_cancelled(Some(cancelled))?;

    let response = http
        .post(DEVICE_CODE_URL)
        .form(&[("client_id", client_id), ("scope", XBOX_SCOPES)])
        .send()
        .context("Could not request a Microsoft device code")?;
    let device: DeviceCode = decode(response, "Microsoft device authorization")?;
    ensure!(
        !device.device_code.is_empty() && !device.user_code.is_empty(),
        "Microsoft did not supply a complete device code"
    );
    let verification_url = microsoft_verification_url(&device.verification_uri)?;
    let deadline = Instant::now() + Duration::from_secs(device.expires_in).min(MAX_DEVICE_WAIT);
    check_cancelled(Some(cancelled))?;
    notify(DevicePrompt {
        verification_url,
        user_code: device.user_code,
    });

    let tokens = poll_device_code(
        &http,
        client_id,
        &device.device_code,
        device.interval,
        deadline,
        cancelled,
    )?;
    let refresh_token = tokens
        .refresh_token
        .filter(|token| !token.is_empty())
        .context("Microsoft did not grant refresh access")?;
    let session = minecraft_session(&http, client_id, &tokens.access_token, Some(cancelled))?;
    let account = Account {
        username: session.username,
        uuid: session.uuid,
    };
    let _lock = lock_accounts(root)?;
    check_cancelled(Some(cancelled))?;
    let mut stored = read_accounts(root)?;
    stored.retain(|record| record.account.uuid != account.uuid);
    stored.push(StoredAccount {
        account: account.clone(),
        client_id: client_id.to_owned(),
        refresh_token,
    });
    write_accounts(root, &stored)?;
    Ok(account)
}

pub fn session(root: &Path, client_id: &str, uuid: &str) -> Result<Session> {
    {
        let _lock = lock_accounts(root)?;
        let stored = read_accounts(root)?;
        if let Some(record) = stored.iter().find(|a| a.account.uuid == uuid) {
            if record.client_id == "offline" {
                return Ok(Session {
                    username: record.account.username.clone(),
                    uuid: record.account.uuid.clone(),
                    access_token: "offline".into(),
                    xuid: String::new(),
                    client_id: "offline".into(),
                });
            }
        }
    }
    let client_id = registered_client_id(client_id)?;
    let http = http_client()?;
    let tokens = {
        let _lock = lock_accounts(root)?;
        let mut stored = read_accounts(root)?;
        let record = find_account(&mut stored, uuid, client_id)?;
        let response = http
            .post(TOKEN_URL)
            .form(&[
                ("client_id", client_id),
                ("grant_type", "refresh_token"),
                ("refresh_token", record.refresh_token.as_str()),
                ("scope", XBOX_SCOPES),
            ])
            .send()
            .context("Could not renew the Microsoft sign-in")?;
        if response.status() == StatusCode::BAD_REQUEST {
            let status = response.status();
            if response
                .json::<OAuthError>()
                .is_ok_and(|error| error.error == "invalid_grant")
            {
                bail!("Microsoft sign-in expired or was revoked. Sign in again.");
            }
            bail!("Microsoft token refresh failed ({status})");
        }
        let tokens: OAuthTokens = decode(response, "Microsoft token refresh")?;
        if let Some(new_token) = tokens
            .refresh_token
            .as_ref()
            .filter(|token| !token.is_empty())
        {
            // A refresh can rotate this credential even if a later Minecraft request fails.
            record.refresh_token.clone_from(new_token);
            write_accounts(root, &stored)?;
        }
        tokens
    };

    let session = minecraft_session(&http, client_id, &tokens.access_token, None)?;
    ensure!(
        session.uuid == uuid,
        "Microsoft returned a different Minecraft profile. Sign in again."
    );
    let _lock = lock_accounts(root)?;
    let mut stored = read_accounts(root)?;
    let record = find_account(&mut stored, uuid, client_id)?;
    if record.account.username != session.username {
        record.account.username.clone_from(&session.username);
        write_accounts(root, &stored)?;
    }
    Ok(session)
}

pub fn remove(root: &Path, uuid: &str) -> Result<()> {
    let _lock = lock_accounts(root)?;
    let mut stored = read_accounts(root)?;
    let count = stored.len();
    stored.retain(|record| record.account.uuid != uuid);
    if stored.len() != count {
        write_accounts(root, &stored)?;
    }
    Ok(())
}

pub fn add_offline(root: &Path, username: &str) -> Result<Account> {
    let username = username.trim();
    ensure!(!username.is_empty(), "Username cannot be empty");
    let uuid = Uuid::new_v4().simple().to_string();
    let account = Account {
        username: username.to_owned(),
        uuid: uuid.clone(),
    };
    let _lock = lock_accounts(root)?;
    let mut stored = read_accounts(root)?;
    stored.retain(|a| a.account.username != username);
    stored.push(StoredAccount {
        account: account.clone(),
        client_id: "offline".into(),
        refresh_token: String::new(),
    });
    write_accounts(root, &stored)?;
    Ok(account)
}

fn poll_device_code(
    http: &Client,
    client_id: &str,
    device_code: &str,
    interval_secs: Option<u64>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<OAuthTokens> {
    let mut interval = Duration::from_secs(interval_secs.filter(|value| *value > 0).unwrap_or(5));
    loop {
        let remaining = wait_to_poll(interval, deadline, cancelled)?;
        let result = http
            .post(TOKEN_URL)
            .timeout(remaining.min(REQUEST_TIMEOUT))
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", device_code),
            ])
            .send();
        check_cancelled(Some(cancelled))?;
        let response = match result {
            Err(error) if error.is_timeout() => {
                interval = interval.saturating_mul(2);
                continue;
            }
            other => other.context("Could not check the Microsoft sign-in")?,
        };
        let status = response.status();
        if status.is_success() {
            return decode(response, "Microsoft token exchange");
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            interval = interval.saturating_add(Duration::from_secs(5));
            if let Some(seconds) = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
            {
                interval = interval.max(Duration::from_secs(seconds));
            }
            continue;
        }
        match response
            .json::<OAuthError>()
            .ok()
            .as_ref()
            .map(|error| error.error.as_str())
        {
            Some("authorization_pending") => continue,
            Some("slow_down") => interval = interval.saturating_add(Duration::from_secs(5)),
            Some("authorization_declined" | "access_denied") => {
                bail!("Microsoft sign-in was declined")
            }
            Some("expired_token" | "bad_verification_code") => {
                bail!("Microsoft device code expired. Start sign-in again.")
            }
            _ => bail!("Microsoft token exchange failed ({status})"),
        }
    }
}

fn wait_to_poll(interval: Duration, deadline: Instant, cancelled: &AtomicBool) -> Result<Duration> {
    let now = Instant::now();
    let next_poll = now.checked_add(interval).unwrap_or(deadline).min(deadline);
    loop {
        check_cancelled(Some(cancelled))?;
        let now = Instant::now();
        ensure!(
            now < deadline,
            "Microsoft device code expired. Start sign-in again."
        );
        if now >= next_poll {
            return Ok(deadline.duration_since(now));
        }
        thread::sleep(
            next_poll
                .duration_since(now)
                .min(Duration::from_millis(200)),
        );
    }
}

fn minecraft_session(
    http: &Client,
    client_id: &str,
    msa_token: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<Session> {
    check_cancelled(cancelled)?;
    ensure!(
        !msa_token.is_empty(),
        "Microsoft did not supply an access token"
    );
    let response = http
        .post(XBOX_USER_URL)
        .header("x-xbl-contract-version", "1")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={msa_token}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .context("Could not contact Xbox Live")?;
    let xbox: XboxToken = decode(response, "Xbox Live authentication")?;
    let xbox_user = xbox_identity(&xbox)?;

    check_cancelled(cancelled)?;
    let response = http
        .post(XSTS_URL)
        .header("x-xbl-contract-version", "1")
        .json(&json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbox.token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        }))
        .send()
        .context("Could not contact Xbox Secure Token Service")?;
    let xsts = decode_xsts(response)?;
    let minecraft_identity = xbox_identity(&xsts)?;
    ensure!(
        xbox_user.uhs == minecraft_identity.uhs,
        "Xbox returned a different identity for Minecraft"
    );
    let user_hash = minecraft_identity
        .uhs
        .as_deref()
        .context("Xbox did not supply a user hash")?;
    let xuid = minecraft_identity
        .xid
        .as_deref()
        .or(xbox_user.xid.as_deref())
        .unwrap_or_default();

    check_cancelled(cancelled)?;
    let response = http.post(MINECRAFT_LOGIN_URL)
        .json(&json!({ "xtoken": format!("XBL3.0 x={user_hash};{}", xsts.token), "platform": "PC_LAUNCHER" }))
        .send().context("Could not contact Minecraft Services")?;
    if response.status() == StatusCode::FORBIDDEN {
        bail!(
            "Minecraft Services denied the application. Verify that this Microsoft client ID has Minecraft Java Edition Game Service API approval."
        );
    }
    let minecraft: MinecraftToken = decode(response, "Minecraft Services sign-in")?;
    ensure!(
        !minecraft.access_token.is_empty(),
        "Minecraft Services did not supply an access token"
    );

    check_cancelled(cancelled)?;
    let response = http
        .get(MINECRAFT_LICENSE_URL)
        .query(&[("requestId", Uuid::new_v4().to_string())])
        .bearer_auth(&minecraft.access_token)
        .send()
        .context("Could not check Minecraft Java Edition entitlements")?;
    let entitlements: MinecraftEntitlements = decode(response, "Minecraft entitlement check")?;
    ensure!(
        entitlements.can_play_java(),
        "This Microsoft account does not have a Minecraft Java Edition entitlement"
    );

    check_cancelled(cancelled)?;
    let response = http
        .get(MINECRAFT_PROFILE_URL)
        .bearer_auth(&minecraft.access_token)
        .send()
        .context("Could not load the Minecraft Java Edition profile")?;
    if response.status() == StatusCode::NOT_FOUND {
        bail!(
            "This account has no Minecraft Java Edition profile. Set up your Java Edition profile first."
        );
    }
    let profile: Profile = decode(response, "Minecraft profile request")?;
    let uuid = Uuid::parse_str(&profile.id)
        .context("Minecraft Services returned an invalid profile ID")?
        .simple()
        .to_string();
    ensure!(
        !profile.name.is_empty(),
        "Minecraft Services returned an empty profile name"
    );
    Ok(Session {
        username: profile.name,
        uuid,
        access_token: minecraft.access_token,
        xuid: xuid.to_owned(),
        client_id: client_id.to_owned(),
    })
}

impl MinecraftEntitlements {
    fn can_play_java(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item.name.as_str(), "game_minecraft" | "product_minecraft"))
    }
}

fn decode_xsts(response: Response) -> Result<XboxToken> {
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err(
            match response.json::<XstsError>().ok().map(|error| error.code) {
                Some(2148916233) => anyhow::anyhow!("This Microsoft account has no Xbox profile"),
                Some(2148916235) => {
                    anyhow::anyhow!("Xbox Live is unavailable in this account's region")
                }
                Some(2148916236) => {
                    anyhow::anyhow!("Xbox requires this Microsoft account to verify its age")
                }
                Some(2148916238) => anyhow::anyhow!(
                    "This Xbox child account needs to be linked to a Microsoft family"
                ),
                _ => anyhow::anyhow!("Xbox declined authorization for Minecraft Services"),
            },
        );
    }
    decode(response, "Xbox authorization")
}

fn xbox_identity(token: &XboxToken) -> Result<&XboxIdentity> {
    ensure!(
        !token.token.is_empty(),
        "Xbox did not supply an access token"
    );
    token
        .display_claims
        .xui
        .iter()
        .find(|entry| entry.uhs.as_deref().is_some_and(|hash| !hash.is_empty()))
        .context("Xbox did not supply a Minecraft identity claim")
}

fn registered_client_id(client_id: &str) -> Result<&str> {
    let client_id = client_id.trim();
    ensure!(
        !client_id.is_empty(),
        "Set an approved Microsoft application client ID before signing in"
    );
    Ok(client_id)
}

fn microsoft_verification_url(value: &str) -> Result<String> {
    let url = Url::parse(value).context("Microsoft returned an invalid verification link")?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(
                url.host_str(),
                Some(
                    "microsoft.com"
                        | "www.microsoft.com"
                        | "login.microsoftonline.com"
                        | "login.live.com"
                        | "aka.ms"
                )
            ),
        "Microsoft returned an unexpected verification link"
    );
    Ok(url.into())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Microsoft sign-in cancelled"
    );
    Ok(())
}

fn http_client() -> Result<Client> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .default_headers(headers)
        .user_agent(concat!("PrismRust/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("Could not initialize the authentication client")
}

fn decode<T: DeserializeOwned>(response: Response, stage: &str) -> Result<T> {
    let status = response.status();
    ensure!(status.is_success(), "{stage} failed ({status})");
    response
        .json()
        .with_context(|| format!("Could not decode the {stage} response"))
}

fn find_account<'a>(
    stored: &'a mut [StoredAccount],
    uuid: &str,
    client_id: &str,
) -> Result<&'a mut StoredAccount> {
    let record = stored
        .iter_mut()
        .find(|entry| entry.account.uuid == uuid)
        .context("This Microsoft account has been removed. Sign in again.")?;
    ensure!(
        record.client_id.eq_ignore_ascii_case(client_id),
        "The Microsoft client ID changed. Sign in again."
    );
    Ok(record)
}

fn lock_accounts(root: &Path) -> Result<File> {
    fs::create_dir_all(root).context("Could not create the launcher data directory")?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options
        .open(root.join(ACCOUNTS_LOCK))
        .context("Could not open the Microsoft accounts lock")?;
    lock.lock()
        .context("Could not lock the Microsoft accounts store")?;
    Ok(lock)
}

fn read_accounts(root: &Path) -> Result<Vec<StoredAccount>> {
    let file = match File::open(root.join(ACCOUNTS_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not open the Microsoft accounts store"),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            file.metadata()?.permissions().mode() & 0o077 == 0,
            "The Microsoft account store must be accessible only to its owner"
        );
    }
    serde_json::from_reader(file).context("Could not read the Microsoft accounts store")
}

fn write_accounts(root: &Path, accounts: &[StoredAccount]) -> Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(root)
        .context("Could not create a private temporary accounts file")?;
    serde_json::to_writer(temporary.as_file_mut(), accounts)
        .context("Could not write the Microsoft accounts store")?;
    temporary
        .as_file()
        .sync_all()
        .context("Could not save the Microsoft accounts store")?;
    temporary
        .persist(root.join(ACCOUNTS_FILE))
        .map_err(|error| error.error)
        .context("Could not replace the Microsoft accounts store")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_updates_keep_credentials_private_and_preserve_other_accounts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let records = ["First", "Second"].map(|name| StoredAccount {
            account: Account {
                username: name.to_owned(),
                uuid: Uuid::new_v4().simple().to_string(),
            },
            client_id: "test-app".to_owned(),
            refresh_token: "test-refresh".to_owned(),
        });
        assert!(accounts(root)?.is_empty());
        {
            let _lock = lock_accounts(root)?;
            write_accounts(root, &records)?;
        }
        assert_eq!(accounts(root)?.len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(root.join(ACCOUNTS_FILE))?.permissions().mode() & 0o777,
                0o600
            );
        }
        remove(root, &records[0].account.uuid)?;
        assert_eq!(accounts(root)?, vec![records[1].account.clone()]);
        assert_eq!(read_accounts(root)?[0].refresh_token, "test-refresh");
        Ok(())
    }

    #[test]
    fn accepts_only_official_https_verification_links() {
        assert!(microsoft_verification_url("https://www.microsoft.com/link").is_ok());
        assert!(microsoft_verification_url("http://www.microsoft.com/link").is_err());
        assert!(microsoft_verification_url("https://www.microsoft.com.example.com/link").is_err());
        assert!(microsoft_verification_url("https://example.com@www.microsoft.com/link").is_err());
    }

    #[test]
    fn excludes_bedrock_only_entitlements_and_stops_polling_when_cancelled() -> Result<()> {
        let bedrock: MinecraftEntitlements =
            serde_json::from_str(r#"{"items":[{"name":"game_minecraft_bedrock"}]}"#)?;
        let java: MinecraftEntitlements =
            serde_json::from_str(r#"{"items":[{"name":"game_minecraft"}]}"#)?;
        assert!(!bedrock.can_play_java());
        assert!(java.can_play_java());
        let cancelled = AtomicBool::new(true);
        assert!(
            wait_to_poll(
                Duration::from_secs(1),
                Instant::now() + Duration::from_secs(2),
                &cancelled
            )
            .is_err()
        );
        Ok(())
    }
}
