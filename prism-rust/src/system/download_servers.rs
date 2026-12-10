use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use reqwest::{Url, blocking::Client, redirect::Policy};
use sha2::{Digest, Sha256};

use super::http;

pub(crate) const METADATA: &str = "https://meta.prismlauncher.org/v1/";
pub(crate) const ASSETS: &str = "https://resources.download.minecraft.net/";
pub(crate) const LEGACY_FML: &str = "https://files.prismlauncher.org/fmllibs/";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DownloadServers {
    pub(crate) metadata: Option<Url>,
    pub(crate) assets: Option<Url>,
    pub(crate) legacy_fml: Option<Url>,
}

impl DownloadServers {
    pub(crate) fn from_settings(metadata: &str, assets: &str, legacy_fml: &str) -> Self {
        Self {
            metadata: normalize(metadata).filter(|url| url.as_str() != METADATA),
            assets: normalize(assets).filter(|url| url.as_str() != ASSETS),
            legacy_fml: normalize(legacy_fml).filter(|url| url.as_str() != LEGACY_FML),
        }
    }

    pub(crate) fn metadata_base(&self) -> Url {
        self.metadata
            .clone()
            .or_else(|| normalize(&crate::build_config::endpoints::meta_base()))
            .unwrap_or_else(|| Url::parse(METADATA).expect("built-in metadata server"))
    }

    pub(crate) fn legacy_fml_base(&self) -> Url {
        self.legacy_fml
            .clone()
            .unwrap_or_else(|| Url::parse(LEGACY_FML).expect("built-in FML server"))
    }
}

pub(crate) fn normalize(raw: &str) -> Option<Url> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() || !plain_url(&url) {
        return None;
    }
    if url.scheme() == "http"
        && !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    {
        url.set_scheme("https").ok()?;
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().ok()?.push("");
    }
    Some(url)
}

fn plain_url(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

pub(crate) fn serves(base: &Url, url: &Url) -> bool {
    plain_url(url) && url.origin() == base.origin() && url.path().starts_with(base.path())
}

pub(crate) fn client(
    builder: reqwest::blocking::ClientBuilder,
    allowed: impl Fn(&Url) -> bool + Send + Sync + 'static,
) -> Result<Client> {
    builder
        .redirect(Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 || !allowed(attempt.url()) {
                attempt.error("Download redirect left the configured repository")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("Initialize repository downloads")
}

pub(crate) fn metadata_client(base: &Url) -> Result<Client> {
    let base = base.clone();
    client(
        http::client_builder(http::configured_timeout())?,
        move |url| serves(&base, url),
    )
}

pub(crate) fn metadata_cache(root: &Path, base: &Url) -> PathBuf {
    if base.as_str() == METADATA {
        root.to_path_buf()
    } else {
        root.join("mirrors")
            .join(format!("{:x}", Sha256::digest(base.as_str())))
    }
}
