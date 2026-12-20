//! Centralized build-time configuration, network endpoints, and client identifiers.
//!
//! Mirrors upstream Prism Launcher's `BuildConfig.h` architecture by providing
//! single sources of truth for User-Agent headers, API credentials, and remote
//! service URLs with compile-time and runtime environment overrides.
//!
//! Runtime overrides are read from environment variables. A variable that is
//! unset, empty, or whitespace-only is ignored, and surrounding whitespace is
//! trimmed from values that are used.

use std::sync::OnceLock;

static USER_AGENT: OnceLock<String> = OnceLock::new();
pub const APP_DISPLAY_NAME: &str = "Prism Launcher (Rust)";
#[cfg(target_os = "linux")]
pub(crate) const LINUX_APP_ID: &str = "io.github.visagan2007.prismlauncherrust";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROJECT_REPOSITORY: &str = "https://github.com/Visagan2007/PrismLauncher-Rust";
const PROJECT_RELEASES: &str = "https://github.com/Visagan2007/PrismLauncher-Rust/releases";
const PROJECT_RELEASE_FEED: &str = "https://github.com/Visagan2007/PrismLauncher-Rust/releases.atom";

pub(crate) fn app_window_title() -> String {
    format!("{APP_DISPLAY_NAME} {APP_VERSION}")
}

/// Returns the standardized application User-Agent for all outgoing HTTP requests.
pub fn user_agent() -> &'static str {
    USER_AGENT.get_or_init(|| {
        format!(
            "PrismRust/{} ({}; {})",
            APP_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })
}

/// Default CurseForge Core API key used by upstream Prism Launcher
/// (`PrismLauncher/CMakeLists.txt`). Overridable via Settings -> Services,
/// `PRISM_CURSEFORGE_API_KEY`, or compile-time `PRISM_CURSEFORGE_BUILD_API_KEY`.
pub const DEFAULT_CURSEFORGE_API_KEY: &str =
    "$2a$10$wuAJuNZuted3NORVmpgUC.m8sI.pv1tOPKZyBgLFGjxFp/br0lZCC";

/// Returns the configured build-time CurseForge key, defaulting to
/// [`DEFAULT_CURSEFORGE_API_KEY`] when `PRISM_CURSEFORGE_BUILD_API_KEY` is unset.
pub fn curseforge_api_key() -> Option<&'static str> {
    match option_env!("PRISM_CURSEFORGE_BUILD_API_KEY") {
        Some(value) => non_empty(Some(value)),
        None => Some(DEFAULT_CURSEFORGE_API_KEY),
    }
}

/// Returns the configured Imgur application ID for screenshot uploads.
///
/// Resolution order: `PRISM_IMGUR_CLIENT_ID` -> build-time `PRISM_IMGUR_BUILD_CLIENT_ID`.
pub fn imgur_client_id() -> Option<String> {
    env_non_empty("PRISM_IMGUR_CLIENT_ID")
        .or_else(|| non_empty(option_env!("PRISM_IMGUR_BUILD_CLIENT_ID")).map(str::to_owned))
}

/// Default Microsoft Identity Platform public Client ID used by upstream Prism Launcher
/// (`PrismLauncher/CMakeLists.txt`). Overridable via Settings -> Services,
/// `PRISM_MSA_CLIENT_ID`, or compile-time `PRISM_MSA_BUILD_CLIENT_ID`.
pub const DEFAULT_MSA_CLIENT_ID: &str = "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb";

/// Validates a lowercase UUID v4 string (`8-4-4-4-12` hex with version `4` and variant `[89ab]`).
pub fn is_valid_msa_client_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &byte) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return false;
            }
        } else if !matches!(byte, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    bytes[14] == b'4' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

fn compile_time_msa_client_id() -> Option<&'static str> {
    match option_env!("PRISM_MSA_BUILD_CLIENT_ID") {
        Some(value) => non_empty(Some(value)),
        None => Some(DEFAULT_MSA_CLIENT_ID),
    }
}

/// Resolves the Microsoft OAuth client ID from override -> `PRISM_MSA_CLIENT_ID` ->
/// compile-time `PRISM_MSA_BUILD_CLIENT_ID` (defaulting to [`DEFAULT_MSA_CLIENT_ID`]).
pub fn msa_client_id(override_value: Option<&str>) -> Option<String> {
    if let Some(override_id) = non_empty(override_value) {
        return Some(override_id.to_owned());
    }
    if let Some(runtime_id) = env_non_empty("PRISM_MSA_CLIENT_ID") {
        return Some(runtime_id);
    }
    #[cfg(test)]
    if let Ok(test_build_id) = std::env::var("PRISM_MSA_BUILD_CLIENT_ID") {
        return non_empty(Some(&test_build_id)).map(str::to_owned);
    }
    compile_time_msa_client_id().map(str::to_owned)
}

/// Trims `value` and treats an empty result as absent.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Reads an environment variable, returning `None` if it is unset, not valid
/// Unicode, empty, or whitespace-only. The returned value is trimmed.
fn env_non_empty(key: &str) -> Option<String> {
    let value = std::env::var(key).ok()?;
    non_empty(Some(value.as_str())).map(str::to_owned)
}

/// Returns the (trimmed) environment override for `key`, or `default` if there is none.
fn env_or(key: &str, default: &str) -> String {
    env_non_empty(key).unwrap_or_else(|| default.to_owned())
}

pub mod endpoints {
    use super::env_or;
    use anyhow::Context as _;

    pub fn updater_repo() -> String {
        env_or("PRISM_UPDATER_REPO", super::PROJECT_REPOSITORY)
    }

    /// Returns the GitHub releases API URL for the updater.
    ///
    /// `PRISM_UPDATER_RELEASES_API_URL` wins if set. Otherwise the URL is derived
    /// from [`updater_repo`], which must be `https://github.com/<owner>/<repo>`
    /// (an optional `.git` suffix and trailing `/` are accepted).
    pub fn updater_releases_api() -> anyhow::Result<String> {
        if let Some(url) = super::env_non_empty("PRISM_UPDATER_RELEASES_API_URL") {
            return Ok(url);
        }
        releases_api_for_repo(&updater_repo())
    }

    pub(crate) fn releases_api_for_repo(repository: &str) -> anyhow::Result<String> {
        let repo = reqwest::Url::parse(repository)
            .context("Updater repository is not a valid URL")?;
        let (owner, name) = github_owner_and_repo(&repo)
            .context("Updater repository must be a GitHub repository URL")?;
        Ok(format!("https://api.github.com/repos/{owner}/{name}/releases"))
    }

    /// Extracts `(owner, repo)` from a plain `https://github.com/<owner>/<repo>` URL.
    fn github_owner_and_repo(repo: &reqwest::Url) -> Option<(&str, &str)> {
        if repo.scheme() != "https"
            || repo.host_str() != Some("github.com")
            || repo.port().is_some()
            || !repo.username().is_empty()
            || repo.password().is_some()
        {
            return None;
        }
        let path = repo.path().trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = path.split_once('/')?;
        let valid = |segment: &str| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        (valid(owner) && valid(name)).then_some((owner, name))
    }

    pub fn modrinth_api() -> String {
        env_or("PRISM_MODRINTH_API_URL", "https://api.modrinth.com/v2")
    }

    pub fn curseforge_api() -> String {
        env_or("PRISM_CURSEFORGE_API_URL", "https://api.curseforge.com/v1")
    }

    pub fn meta_base() -> String {
        env_or("PRISM_META_URL", "https://meta.prismlauncher.org/v1/")
    }

    pub fn news_feed() -> String {
        env_or("PRISM_NEWS_FEED_URL", super::PROJECT_RELEASE_FEED)
    }

    pub fn news_page() -> String {
        env_or("PRISM_NEWS_PAGE_URL", super::PROJECT_RELEASES)
    }

    pub(crate) fn support_url(key: &str, default: &str) -> Option<String> {
        let configured = std::env::var(key).unwrap_or_else(|_| default.to_owned());
        let parsed = reqwest::Url::parse(configured.trim()).ok()?;
        (matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some())
            .then(|| parsed.to_string())
    }

    pub fn mclogs_api() -> String {
        env_or("PRISM_MCLOGS_API_URL", "https://api.mclo.gs/1/log")
    }

    pub fn mojang_version_manifest() -> String {
        env_or(
            "PRISM_MOJANG_MANIFEST_URL",
            "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
        )
    }

    pub fn atlauncher_api() -> String {
        env_or("PRISM_ATLAUNCHER_API_URL", "https://api.atlauncher.com/v1/")
    }

    pub fn atlauncher_cdn() -> String {
        env_or(
            "PRISM_ATLAUNCHER_CONTENT_URL",
            "https://download.nodecdn.net/containers/atl/",
        )
    }

    pub fn technic_platform() -> String {
        env_or("PRISM_TECHNIC_PLATFORM_URL", "https://api.technicpack.net/")
    }

    pub fn ftb_api() -> String {
        env_or(
            "PRISM_FTB_API_URL",
            "https://api.feed-the-beast.com/v1/modpacks/public/",
        )
    }

    pub fn ftb_legacy_cdn() -> String {
        env_or("PRISM_FTB_LEGACY_CDN_URL", "https://dist.creeper.host/FTB2/")
    }

    pub fn minecraft_libraries_cdn() -> String {
        env_or(
            "PRISM_MINECRAFT_LIBRARIES_URL",
            "https://libraries.minecraft.net/",
        )
    }

    pub fn fabric_meta() -> String {
        env_or(
            "PRISM_FABRIC_META_URL",
            "https://meta.fabricmc.net/v2/versions/loader",
        )
    }

    pub fn quilt_meta() -> String {
        env_or(
            "PRISM_QUILT_META_URL",
            "https://meta.quiltmc.org/v3/versions/loader",
        )
    }

    pub fn neoforge_maven_metadata() -> String {
        env_or(
            "PRISM_NEOFORGE_MAVEN_URL",
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml",
        )
    }

    pub fn forge_maven_metadata() -> String {
        env_or(
            "PRISM_FORGE_MAVEN_URL",
            "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml",
        )
    }

    pub fn forge_promotions() -> String {
        env_or(
            "PRISM_FORGE_PROMOTIONS_URL",
            "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json",
        )
    }

    pub fn liteloader_versions() -> String {
        env_or(
            "PRISM_LITELOADER_VERSIONS_URL",
            "https://dl.liteloader.com/versions/versions.json",
        )
    }

    pub fn imgur_api() -> String {
        env_or("PRISM_IMGUR_API_URL", "https://api.imgur.com/3/")
    }

    pub fn msa_authorize_url() -> String {
        env_or(
            "PRISM_MSA_AUTHORIZE_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
        )
    }

    pub fn msa_token_url() -> String {
        env_or(
            "PRISM_MSA_TOKEN_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
        )
    }

    pub fn msa_devicecode_url() -> String {
        env_or(
            "PRISM_MSA_DEVICECODE_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode",
        )
    }

    pub fn msa_login_callback_url() -> String {
        env_or(
            "PRISM_MSA_LOGIN_CALLBACK_URL",
            "https://prismlauncher.org/successful-login",
        )
    }

    pub fn xbox_user_auth_url() -> String {
        env_or(
            "PRISM_XBOX_USER_AUTH_URL",
            "https://user.auth.xboxlive.com/user/authenticate",
        )
    }

    pub fn xbox_xsts_auth_url() -> String {
        env_or(
            "PRISM_XBOX_XSTS_AUTH_URL",
            "https://xsts.auth.xboxlive.com/xsts/authorize",
        )
    }

    pub fn minecraft_launcher_login_url() -> String {
        env_or(
            "PRISM_MC_LAUNCHER_LOGIN_URL",
            "https://api.minecraftservices.com/launcher/login",
        )
    }

    pub fn minecraft_entitlements_url() -> String {
        env_or(
            "PRISM_MC_ENTITLEMENTS_URL",
            "https://api.minecraftservices.com/entitlements/license",
        )
    }

    pub fn minecraft_profile_url() -> String {
        env_or(
            "PRISM_MC_PROFILE_URL",
            "https://api.minecraftservices.com/minecraft/profile",
        )
    }

    pub fn minecraft_name_available_url() -> String {
        env_or(
            "PRISM_MC_NAME_AVAILABLE_URL",
            "https://api.minecraftservices.com/minecraft/profile/name/",
        )
    }
}

#[cfg(test)]
pub(crate) use tests::EnvVarGuard;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};

    /// Serializes tests that read or mutate process-wide environment variables.
    pub(crate) static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Restores environment variables on drop while holding [`TEST_ENV_LOCK`].
    pub(crate) struct EnvVarGuard {
        _lock: MutexGuard<'static, ()>,
        entries: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvVarGuard {
        pub(crate) fn set(key: &'static str, value: &str) -> Self {
            Self::set_many(&[(key, Some(value))])
        }

        pub(crate) fn set_many(vars: &[(&'static str, Option<&str>)]) -> Self {
            let lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut entries = Vec::with_capacity(vars.len());
            for &(key, value) in vars {
                entries.push((key, std::env::var_os(key)));
                // SAFETY: every test that touches the environment holds `TEST_ENV_LOCK`.
                match value {
                    Some(val) => unsafe { std::env::set_var(key, val) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
            Self {
                _lock: lock,
                entries,
            }
        }

        pub(crate) fn remove(key: &'static str) -> Self {
            Self::set_many(&[(key, None)])
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // Reverse order so a key listed twice ends up with its original value.
            for (key, previous) in self.entries.iter().rev() {
                // SAFETY: `_lock` is still held; it is released after this runs.
                match previous {
                    Some(prev) => unsafe { std::env::set_var(key, prev) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    /// `(env var, default value, endpoint fn)` for every plain endpoint.
    type EndpointSpec = (&'static str, &'static str, fn() -> String);

    const ENDPOINTS: &[EndpointSpec] = &[
        ("PRISM_UPDATER_REPO", PROJECT_REPOSITORY, endpoints::updater_repo),
        ("PRISM_MODRINTH_API_URL", "https://api.modrinth.com/v2", endpoints::modrinth_api),
        ("PRISM_CURSEFORGE_API_URL", "https://api.curseforge.com/v1", endpoints::curseforge_api),
        ("PRISM_META_URL", "https://meta.prismlauncher.org/v1/", endpoints::meta_base),
        ("PRISM_NEWS_FEED_URL", PROJECT_RELEASE_FEED, endpoints::news_feed),
        ("PRISM_NEWS_PAGE_URL", PROJECT_RELEASES, endpoints::news_page),
        ("PRISM_MCLOGS_API_URL", "https://api.mclo.gs/1/log", endpoints::mclogs_api),
        (
            "PRISM_MOJANG_MANIFEST_URL",
            "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
            endpoints::mojang_version_manifest,
        ),
        ("PRISM_ATLAUNCHER_API_URL", "https://api.atlauncher.com/v1/", endpoints::atlauncher_api),
        (
            "PRISM_ATLAUNCHER_CONTENT_URL",
            "https://download.nodecdn.net/containers/atl/",
            endpoints::atlauncher_cdn,
        ),
        ("PRISM_TECHNIC_PLATFORM_URL", "https://api.technicpack.net/", endpoints::technic_platform),
        (
            "PRISM_FTB_API_URL",
            "https://api.feed-the-beast.com/v1/modpacks/public/",
            endpoints::ftb_api,
        ),
        ("PRISM_FTB_LEGACY_CDN_URL", "https://dist.creeper.host/FTB2/", endpoints::ftb_legacy_cdn),
        (
            "PRISM_MINECRAFT_LIBRARIES_URL",
            "https://libraries.minecraft.net/",
            endpoints::minecraft_libraries_cdn,
        ),
        (
            "PRISM_FABRIC_META_URL",
            "https://meta.fabricmc.net/v2/versions/loader",
            endpoints::fabric_meta,
        ),
        (
            "PRISM_QUILT_META_URL",
            "https://meta.quiltmc.org/v3/versions/loader",
            endpoints::quilt_meta,
        ),
        (
            "PRISM_NEOFORGE_MAVEN_URL",
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml",
            endpoints::neoforge_maven_metadata,
        ),
        (
            "PRISM_FORGE_MAVEN_URL",
            "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml",
            endpoints::forge_maven_metadata,
        ),
        (
            "PRISM_FORGE_PROMOTIONS_URL",
            "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json",
            endpoints::forge_promotions,
        ),
        (
            "PRISM_LITELOADER_VERSIONS_URL",
            "https://dl.liteloader.com/versions/versions.json",
            endpoints::liteloader_versions,
        ),
        ("PRISM_IMGUR_API_URL", "https://api.imgur.com/3/", endpoints::imgur_api),
        (
            "PRISM_MSA_AUTHORIZE_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
            endpoints::msa_authorize_url,
        ),
        (
            "PRISM_MSA_TOKEN_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
            endpoints::msa_token_url,
        ),
        (
            "PRISM_MSA_DEVICECODE_URL",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode",
            endpoints::msa_devicecode_url,
        ),
        (
            "PRISM_MSA_LOGIN_CALLBACK_URL",
            "https://prismlauncher.org/successful-login",
            endpoints::msa_login_callback_url,
        ),
        (
            "PRISM_XBOX_USER_AUTH_URL",
            "https://user.auth.xboxlive.com/user/authenticate",
            endpoints::xbox_user_auth_url,
        ),
        (
            "PRISM_XBOX_XSTS_AUTH_URL",
            "https://xsts.auth.xboxlive.com/xsts/authorize",
            endpoints::xbox_xsts_auth_url,
        ),
        (
            "PRISM_MC_LAUNCHER_LOGIN_URL",
            "https://api.minecraftservices.com/launcher/login",
            endpoints::minecraft_launcher_login_url,
        ),
        (
            "PRISM_MC_ENTITLEMENTS_URL",
            "https://api.minecraftservices.com/entitlements/license",
            endpoints::minecraft_entitlements_url,
        ),
        (
            "PRISM_MC_PROFILE_URL",
            "https://api.minecraftservices.com/minecraft/profile",
            endpoints::minecraft_profile_url,
        ),
        (
            "PRISM_MC_NAME_AVAILABLE_URL",
            "https://api.minecraftservices.com/minecraft/profile/name/",
            endpoints::minecraft_name_available_url,
        ),
    ];

    const VALID_MSA_ID: &str = "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb";

    /// Removes every endpoint override so default-value assertions are not
    /// affected by the developer's or CI's environment.
    fn clean_endpoint_env() -> EnvVarGuard {
        let vars: Vec<(&'static str, Option<&str>)> =
            ENDPOINTS.iter().map(|&(key, _, _)| (key, None)).collect();
        EnvVarGuard::set_many(&vars)
    }

    fn releases_api_for(repo: &str) -> anyhow::Result<String> {
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_UPDATER_REPO", Some(repo)),
            ("PRISM_UPDATER_RELEASES_API_URL", None),
        ]);
        endpoints::updater_releases_api()
    }

    #[test]
    fn test_user_agent_format() {
        let ua = user_agent();
        assert!(ua.starts_with("PrismRust/"));
        assert!(ua.contains(APP_VERSION));
        assert!(ua.contains(std::env::consts::OS));
        assert!(ua.contains(std::env::consts::ARCH));
        assert!(ua.contains('('));
        assert!(ua.ends_with(')'));
        assert!(std::ptr::eq(ua, user_agent()), "user agent is cached");
    }

    #[test]
    fn service_credentials_require_explicit_configuration() {
        assert_eq!(non_empty(Some("  configured-id  ")), Some("configured-id"));
        assert_eq!(non_empty(Some(" \n ")), None);
        assert_eq!(non_empty(None), None);

        let _env = EnvVarGuard::remove("PRISM_IMGUR_CLIENT_ID");
        assert_eq!(
            imgur_client_id().as_deref(),
            non_empty(option_env!("PRISM_IMGUR_BUILD_CLIENT_ID"))
        );
    }

    #[test]
    fn curseforge_api_key_defaults_to_upstream_prism_key() {
        let expected = match option_env!("PRISM_CURSEFORGE_BUILD_API_KEY") {
            Some(value) => non_empty(Some(value)),
            None => Some(DEFAULT_CURSEFORGE_API_KEY),
        };
        assert_eq!(curseforge_api_key(), expected);
        if option_env!("PRISM_CURSEFORGE_BUILD_API_KEY").is_none() {
            assert_eq!(
                curseforge_api_key(),
                Some("$2a$10$wuAJuNZuted3NORVmpgUC.m8sI.pv1tOPKZyBgLFGjxFp/br0lZCC")
            );
        }
    }

    #[test]
    fn imgur_client_id_prefers_trimmed_runtime_value() {
        let build = non_empty(option_env!("PRISM_IMGUR_BUILD_CLIENT_ID")).map(str::to_owned);
        {
            let _env = EnvVarGuard::set("PRISM_IMGUR_CLIENT_ID", "  runtime-id \n");
            assert_eq!(imgur_client_id().as_deref(), Some("runtime-id"));
        }
        {
            let _env = EnvVarGuard::set("PRISM_IMGUR_CLIENT_ID", "   ");
            assert_eq!(imgur_client_id(), build);
        }
    }

    #[test]
    fn endpoint_defaults_apply_without_overrides() {
        let _env = clean_endpoint_env();
        for &(key, default, endpoint) in ENDPOINTS {
            assert_eq!(endpoint(), default, "{key}");
        }
    }

    #[test]
    fn endpoint_env_overrides_apply_and_are_trimmed() {
        for &(key, _, endpoint) in ENDPOINTS {
            let _env = EnvVarGuard::set(key, "  https://override.example/x/ \n");
            assert_eq!(endpoint(), "https://override.example/x/", "{key}");
        }
    }

    #[test]
    fn blank_endpoint_env_falls_back_to_default() {
        for &(key, default, endpoint) in ENDPOINTS {
            for blank in ["", "   ", "\t\n"] {
                let _env = EnvVarGuard::set(key, blank);
                assert_eq!(endpoint(), default, "{key} = {blank:?}");
            }
        }
    }

    #[test]
    fn endpoint_override_does_not_leak_after_guard_drops() {
        {
            let _env = EnvVarGuard::set("PRISM_META_URL", "https://custom-meta.example/v1/");
            assert_eq!(endpoints::meta_base(), "https://custom-meta.example/v1/");
        }
        let _env = EnvVarGuard::remove("PRISM_META_URL");
        assert_eq!(endpoints::meta_base(), "https://meta.prismlauncher.org/v1/");
    }

    #[test]
    fn updater_releases_api_derives_from_repo() {
        let expected = "https://api.github.com/repos/Visagan2007/PrismLauncher-Rust/releases";
        for repo in [
            "https://github.com/Visagan2007/PrismLauncher-Rust",
            "https://github.com/Visagan2007/PrismLauncher-Rust/",
            "https://github.com/Visagan2007/PrismLauncher-Rust.git",
            "https://github.com/Visagan2007/PrismLauncher-Rust.git/",
        ] {
            assert_eq!(releases_api_for(repo).unwrap(), expected, "{repo}");
        }
        assert_eq!(
            releases_api_for("https://github.com/owner/some.repo_name-1").unwrap(),
            "https://api.github.com/repos/owner/some.repo_name-1/releases"
        );
    }

    #[test]
    fn updater_releases_api_rejects_non_github_repo_urls() {
        for repo in [
            "http://github.com/owner/repo",
            "https://gitlab.com/owner/repo",
            "https://github.com.evil.example/owner/repo",
            "https://github.com/owner",
            "https://github.com/",
            "https://github.com/owner/repo/extra",
            "https://github.com/owner//repo",
            "https://github.com/owner/.git",
            "https://github.com/owner/re%2Fpo",
            "https://github.com:8443/owner/repo",
            "https://user@github.com/owner/repo",
            "https://user:pass@github.com/owner/repo",
            "not a url",
        ] {
            assert!(releases_api_for(repo).is_err(), "{repo} should be rejected");
        }
        let err = releases_api_for("https://gitlab.com/owner/repo").unwrap_err();
        assert!(err.to_string().contains("must be a GitHub repository URL"));
    }

    #[test]
    fn updater_releases_api_env_override_wins_and_ignores_blank() {
        {
            let _env = EnvVarGuard::set_many(&[
                ("PRISM_UPDATER_REPO", Some("https://gitlab.com/not/github")),
                ("PRISM_UPDATER_RELEASES_API_URL", Some("  https://example.test/releases \n")),
            ]);
            assert_eq!(
                endpoints::updater_releases_api().unwrap(),
                "https://example.test/releases"
            );
        }
        let _env = EnvVarGuard::set_many(&[
            ("PRISM_UPDATER_REPO", None),
            ("PRISM_UPDATER_RELEASES_API_URL", Some("   ")),
        ]);
        assert_eq!(
            endpoints::updater_releases_api().unwrap(),
            "https://api.github.com/repos/Visagan2007/PrismLauncher-Rust/releases"
        );
    }

    #[test]
    fn msa_client_id_validation() {
        assert!(is_valid_msa_client_id(VALID_MSA_ID));
        assert!(!is_valid_msa_client_id(""));
        assert!(!is_valid_msa_client_id("not-a-uuid"));
        assert!(!is_valid_msa_client_id("C36A9FB6-4F2A-41FF-90BD-AE7CC92031EB"));
        assert!(!is_valid_msa_client_id("c36a9fb6-4f2a-51ff-90bd-ae7cc92031eb"));
        assert!(!is_valid_msa_client_id("c36a9fb6-4f2a-41ff-c0bd-ae7cc92031eb"));
        assert!(!is_valid_msa_client_id("c36a9fb6_4f2a-41ff-90bd-ae7cc92031eb"));
        assert!(!is_valid_msa_client_id("g36a9fb6-4f2a-41ff-90bd-ae7cc92031eb"));
        assert!(!is_valid_msa_client_id("c36a9fb64f2a-41ff-90bd-ae7cc92031eb"));
        assert!(!is_valid_msa_client_id(" c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb"));
    }

    #[test]
    fn msa_client_id_follows_override_precedence() {
        let build = compile_time_msa_client_id().map(str::to_owned);
        {
            let _env = EnvVarGuard::set_many(&[
                ("PRISM_MSA_CLIENT_ID", None),
                ("PRISM_MSA_BUILD_CLIENT_ID", None),
            ]);
            assert_eq!(msa_client_id(None), build);
            assert_eq!(msa_client_id(None).as_deref(), Some(VALID_MSA_ID));
            assert_eq!(msa_client_id(Some("   ")), build);
            assert_eq!(
                msa_client_id(Some("  11111111-2222-4333-8444-555555555555  ")).as_deref(),
                Some("11111111-2222-4333-8444-555555555555")
            );
        }
        {
            let _env = EnvVarGuard::set_many(&[
                ("PRISM_MSA_CLIENT_ID", None),
                ("PRISM_MSA_BUILD_CLIENT_ID", Some("")),
            ]);
            assert_eq!(msa_client_id(None), None);
        }
        {
            let _env = EnvVarGuard::set_many(&[
                ("PRISM_MSA_CLIENT_ID", Some("  env-id \n")),
                ("PRISM_MSA_BUILD_CLIENT_ID", Some("")),
            ]);
            assert_eq!(msa_client_id(None).as_deref(), Some("env-id"));
            assert_eq!(msa_client_id(Some("")).as_deref(), Some("env-id"));
            assert_eq!(msa_client_id(Some("override-id")).as_deref(), Some("override-id"));
        }
        {
            let _env = EnvVarGuard::set_many(&[
                ("PRISM_MSA_CLIENT_ID", Some("  ")),
                ("PRISM_MSA_BUILD_CLIENT_ID", None),
            ]);
            assert_eq!(msa_client_id(None), build);
        }
    }
}
