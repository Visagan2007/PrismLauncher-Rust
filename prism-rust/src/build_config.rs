//! Centralized build-time configuration, network endpoints, and client identifiers.
//!
//! Mirrors upstream Prism Launcher's `BuildConfig.h` architecture by providing
//! single sources of truth for User-Agent headers, API credentials, and remote
//! service URLs with compile-time and runtime environment overrides.

use std::sync::OnceLock;

static USER_AGENT: OnceLock<String> = OnceLock::new();
pub const APP_DISPLAY_NAME: &str = "Prism Launcher (Rust)";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROJECT_REPOSITORY: &str = "https://github.com/Visagan2007/PrismLauncher-Rust";

/// Returns the standardized application User-Agent for all outgoing HTTP requests.
pub fn user_agent() -> &'static str {
    USER_AGENT.get_or_init(|| {
        format!(
            "PrismRust/{} ({}; {})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })
}

/// Returns an explicitly configured build-time CurseForge key.
pub fn curseforge_api_key() -> Option<&'static str> {
    non_empty(option_env!("PRISM_CURSEFORGE_BUILD_API_KEY"))
}

/// Returns the configured Imgur application ID for screenshot uploads.
pub fn imgur_client_id() -> Option<String> {
    let runtime = std::env::var("PRISM_IMGUR_CLIENT_ID").ok();
    non_empty(runtime.as_deref())
        .or_else(|| non_empty(option_env!("PRISM_IMGUR_BUILD_CLIENT_ID")))
        .map(str::to_owned)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

pub mod endpoints {
    pub fn updater_repo() -> String {
        std::env::var("PRISM_UPDATER_REPO")
            .unwrap_or_else(|_| super::PROJECT_REPOSITORY.into())
    }

    pub fn updater_releases_api() -> anyhow::Result<String> {
        if let Ok(url) = std::env::var("PRISM_UPDATER_RELEASES_API_URL") {
            return Ok(url);
        }
        let repo = reqwest::Url::parse(&updater_repo())?;
        let path = repo.path().trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let mut parts = path.trim_start_matches('/').split('/');
        anyhow::ensure!(
            repo.scheme() == "https"
                && repo.host_str() == Some("github.com")
                && parts.next().is_some_and(|part| !part.is_empty())
                && parts.next().is_some_and(|part| !part.is_empty())
                && parts.next().is_none(),
            "PRISM_UPDATER_REPO must be a GitHub repository URL"
        );
        Ok(format!("https://api.github.com/repos{path}/releases"))
    }

    pub fn modrinth_api() -> String {
        std::env::var("PRISM_MODRINTH_API_URL")
            .unwrap_or_else(|_| "https://api.modrinth.com/v2".to_string())
    }

    pub fn curseforge_api() -> String {
        std::env::var("PRISM_CURSEFORGE_API_URL")
            .unwrap_or_else(|_| "https://api.curseforge.com/v1".to_string())
    }

    pub fn meta_base() -> String {
        std::env::var("PRISM_META_URL")
            .unwrap_or_else(|_| "https://meta.prismlauncher.org/v1/".to_string())
    }

    pub fn news_feed() -> String {
        std::env::var("PRISM_NEWS_FEED_URL")
            .unwrap_or_else(|_| "https://prismlauncher.org/feed/feed.xml".to_string())
    }

    pub fn news_page() -> String {
        std::env::var("PRISM_NEWS_PAGE_URL")
            .unwrap_or_else(|_| "https://prismlauncher.org/news/".to_string())
    }

    pub fn mclogs_api() -> String {
        std::env::var("PRISM_MCLOGS_API_URL")
            .unwrap_or_else(|_| "https://api.mclo.gs/1/log".to_string())
    }

    pub fn mojang_version_manifest() -> String {
        std::env::var("PRISM_MOJANG_MANIFEST_URL")
            .unwrap_or_else(|_| "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json".to_string())
    }

    pub fn atlauncher_api() -> String {
        std::env::var("PRISM_ATLAUNCHER_API_URL")
            .unwrap_or_else(|_| "https://api.atlauncher.com/v1/".to_string())
    }

    pub fn atlauncher_cdn() -> String {
        std::env::var("PRISM_ATLAUNCHER_CONTENT_URL")
            .unwrap_or_else(|_| "https://download.nodecdn.net/containers/atl/".to_string())
    }

    pub fn technic_platform() -> String {
        std::env::var("PRISM_TECHNIC_PLATFORM_URL")
            .unwrap_or_else(|_| "https://api.technicpack.net/".to_string())
    }

    pub fn ftb_api() -> String {
        std::env::var("PRISM_FTB_API_URL")
            .unwrap_or_else(|_| "https://api.feed-the-beast.com/v1/modpacks/public/".to_string())
    }

    pub fn ftb_legacy_cdn() -> String {
        std::env::var("PRISM_FTB_LEGACY_CDN_URL")
            .unwrap_or_else(|_| "https://dist.creeper.host/FTB2/".to_string())
    }

    pub fn minecraft_libraries_cdn() -> String {
        std::env::var("PRISM_MINECRAFT_LIBRARIES_URL")
            .unwrap_or_else(|_| "https://libraries.minecraft.net/".to_string())
    }

    pub fn fabric_meta() -> String {
        std::env::var("PRISM_FABRIC_META_URL")
            .unwrap_or_else(|_| "https://meta.fabricmc.net/v2/versions/loader".to_string())
    }

    pub fn quilt_meta() -> String {
        std::env::var("PRISM_QUILT_META_URL")
            .unwrap_or_else(|_| "https://meta.quiltmc.org/v3/versions/loader".to_string())
    }

    pub fn neoforge_maven_metadata() -> String {
        std::env::var("PRISM_NEOFORGE_MAVEN_URL")
            .unwrap_or_else(|_| "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml".to_string())
    }

    pub fn forge_maven_metadata() -> String {
        std::env::var("PRISM_FORGE_MAVEN_URL")
            .unwrap_or_else(|_| "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml".to_string())
    }

    pub fn forge_promotions() -> String {
        std::env::var("PRISM_FORGE_PROMOTIONS_URL")
            .unwrap_or_else(|_| "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json".to_string())
    }

    pub fn liteloader_versions() -> String {
        std::env::var("PRISM_LITELOADER_VERSIONS_URL")
            .unwrap_or_else(|_| "https://dl.liteloader.com/versions/versions.json".to_string())
    }

    pub fn imgur_api() -> String {
        std::env::var("PRISM_IMGUR_API_URL")
            .unwrap_or_else(|_| "https://api.imgur.com/3/".to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};

    /// Serializes tests that read or mutate process-wide environment variables.
    pub(crate) static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Restores an environment variable on drop while holding [`TEST_ENV_LOCK`].
    pub(crate) struct EnvVarGuard {
        _lock: MutexGuard<'static, ()>,
        key: &'static str,
        previous: Option<OsString>,
    }

    impl EnvVarGuard {
        pub(crate) fn set(key: &'static str, value: &str) -> Self {
            let lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let previous = std::env::var_os(key);
            unsafe { std::env::set_var(key, value) };
            Self {
                _lock: lock,
                key,
                previous,
            }
        }

        pub(crate) fn remove(key: &'static str) -> Self {
            let lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let previous = std::env::var_os(key);
            unsafe { std::env::remove_var(key) };
            Self {
                _lock: lock,
                key,
                previous,
            }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(prev) => unsafe { std::env::set_var(self.key, prev) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
    }

    #[test]
    fn test_user_agent_format() {
        let ua = user_agent();
        assert!(ua.starts_with("PrismRust/"));
        assert!(ua.contains('('));
        assert!(ua.contains(')'));
    }

    #[test]
    fn service_credentials_require_explicit_configuration() {
        assert_eq!(non_empty(Some("  configured-id  ")), Some("configured-id"));
        assert_eq!(non_empty(Some(" \n ")), None);
        assert_eq!(non_empty(None), None);
        assert_eq!(
            curseforge_api_key(),
            non_empty(option_env!("PRISM_CURSEFORGE_BUILD_API_KEY"))
        );

        let _env = EnvVarGuard::remove("PRISM_IMGUR_CLIENT_ID");
        assert_eq!(
            imgur_client_id().as_deref(),
            non_empty(option_env!("PRISM_IMGUR_BUILD_CLIENT_ID"))
        );
    }

    #[test]
    fn test_endpoints_and_env_override() {
        let _guard = EnvVarGuard::remove("PRISM_META_URL");
        assert_eq!(endpoints::modrinth_api(), "https://api.modrinth.com/v2");
        assert_eq!(endpoints::meta_base(), "https://meta.prismlauncher.org/v1/");
        assert_eq!(endpoints::mclogs_api(), "https://api.mclo.gs/1/log");
        assert_eq!(endpoints::curseforge_api(), "https://api.curseforge.com/v1");
        assert_eq!(endpoints::technic_platform(), "https://api.technicpack.net/");
        assert_eq!(endpoints::ftb_api(), "https://api.feed-the-beast.com/v1/modpacks/public/");
        assert_eq!(endpoints::mojang_version_manifest(), "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
        assert_eq!(endpoints::atlauncher_api(), "https://api.atlauncher.com/v1/");
        assert_eq!(endpoints::atlauncher_cdn(), "https://download.nodecdn.net/containers/atl/");
        assert_eq!(endpoints::ftb_legacy_cdn(), "https://dist.creeper.host/FTB2/");
        assert_eq!(endpoints::minecraft_libraries_cdn(), "https://libraries.minecraft.net/");
        assert_eq!(endpoints::fabric_meta(), "https://meta.fabricmc.net/v2/versions/loader");
        assert_eq!(endpoints::quilt_meta(), "https://meta.quiltmc.org/v3/versions/loader");
        assert_eq!(endpoints::neoforge_maven_metadata(), "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml");
        assert_eq!(endpoints::forge_maven_metadata(), "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml");
        assert_eq!(endpoints::forge_promotions(), "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json");
        assert_eq!(endpoints::liteloader_versions(), "https://dl.liteloader.com/versions/versions.json");

        unsafe { std::env::set_var("PRISM_META_URL", "https://custom-meta.example/v1/") };
        assert_eq!(endpoints::meta_base(), "https://custom-meta.example/v1/");
        unsafe { std::env::remove_var("PRISM_META_URL") };
        assert_eq!(endpoints::meta_base(), "https://meta.prismlauncher.org/v1/");
    }
}
