use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const PRISM_META_BASE: &str = "https://meta.prismlauncher.org/v1/";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaRequirement {
    pub uid: String,
    #[serde(default)]
    pub equals: Option<String>,
    #[serde(default)]
    pub suggests: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaVersionEntry {
    pub version: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(default)]
    pub requires: Vec<MetaRequirement>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaIndex {
    #[serde(rename = "formatVersion", default)]
    pub format_version: u32,
    pub name: String,
    pub uid: String,
    #[serde(default)]
    pub versions: Vec<MetaVersionEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaLibrary {
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaComponent {
    #[serde(rename = "formatVersion", default)]
    pub format_version: u32,
    pub name: String,
    pub uid: String,
    pub version: String,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(rename = "mainClass", default)]
    pub main_class: Option<String>,
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
    #[serde(default)]
    pub order: Option<i32>,
    #[serde(default)]
    pub libraries: Vec<MetaLibrary>,
    #[serde(default)]
    pub requires: Vec<MetaRequirement>,
}

pub struct MetaClient {
    base_url: String,
    client: reqwest::blocking::Client,
}

impl Default for MetaClient {
    fn default() -> Self {
        Self::new(PRISM_META_BASE)
    }
}

impl MetaClient {
    pub fn new(base_url: &str) -> Self {
        let client = reqwest::blocking::Client::builder()
            .user_agent("PrismLauncher/11.1.1 (Rust)")
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client,
        }
    }

    /// Fetches the loader index (e.g. net.minecraftforge, net.neoforged, net.fabricmc.fabric-loader)
    pub fn fetch_index(&self, uid: &str) -> Result<MetaIndex> {
        let url = format!("{}/{}/index.json", self.base_url, uid);
        let resp = self
            .client
            .get(&url)
            .send()
            .with_context(|| format!("Failed to request meta index from {url}"))?;
        if !resp.status().is_success() {
            bail!("Meta server returned status {} for {url}", resp.status());
        }
        resp.json::<MetaIndex>()
            .with_context(|| format!("Failed to parse meta index JSON from {url}"))
    }

    /// Fetches available loader versions that match a specific Minecraft version
    pub fn fetch_compatible_versions(&self, uid: &str, mc_version: &str) -> Result<Vec<String>> {
        let index = self.fetch_index(uid)?;
        let mut matching: Vec<String> = index
            .versions
            .into_iter()
            .filter(|entry| {
                if mc_version.is_empty() {
                    return true;
                }
                entry.requires.iter().any(|req| {
                    req.uid == "net.minecraft"
                        && req.equals.as_deref().map(|eq| eq == mc_version).unwrap_or(false)
                })
            })
            .map(|entry| entry.version)
            .collect();
        // Fallback: if no version matched with strict equals, return all if non-empty
        if matching.is_empty() && !mc_version.is_empty() {
            let index = self.fetch_index(uid)?;
            matching = index.versions.into_iter().map(|e| e.version).collect();
        }
        Ok(matching)
    }

    /// Fetches component specification JSON
    pub fn fetch_component(&self, uid: &str, version: &str) -> Result<MetaComponent> {
        let url = format!("{}/{}/{}.json", self.base_url, uid, version);
        let resp = self
            .client
            .get(&url)
            .send()
            .with_context(|| format!("Failed to fetch component from {url}"))?;
        if !resp.status().is_success() {
            bail!("Meta server returned status {} for {url}", resp.status());
        }
        resp.json::<MetaComponent>()
            .with_context(|| format!("Failed to parse component JSON from {url}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meta_index_and_filters_mc_version() {
        let json = r#"{
            "formatVersion": 1,
            "name": "Forge",
            "uid": "net.minecraftforge",
            "versions": [
                {
                    "version": "47.4.29",
                    "recommended": true,
                    "requires": [
                        { "uid": "net.minecraft", "equals": "1.20.1" }
                    ]
                },
                {
                    "version": "50.2.15",
                    "recommended": false,
                    "requires": [
                        { "uid": "net.minecraft", "equals": "1.20.6" }
                    ]
                }
            ]
        }"#;

        let index: MetaIndex = serde_json::from_str(json).unwrap();
        assert_eq!(index.name, "Forge");
        assert_eq!(index.versions.len(), 2);

        let v1_20_1: Vec<String> = index
            .versions
            .iter()
            .filter(|e| {
                e.requires.iter().any(|r| r.uid == "net.minecraft" && r.equals.as_deref() == Some("1.20.1"))
            })
            .map(|e| e.version.clone())
            .collect();

        assert_eq!(v1_20_1, vec!["47.4.29"]);
    }
}
