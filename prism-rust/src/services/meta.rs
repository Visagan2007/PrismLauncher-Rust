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
        Ok(compatible_versions(index, uid, mc_version))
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

fn compatible_versions(mut index: MetaIndex, uid: &str, minecraft: &str) -> Vec<String> {
    let has_exact_parent = matches!(
        uid,
        "net.minecraftforge" | "net.neoforged" | "com.mumfrey.liteloader"
    );
    index.versions.retain(|entry| {
        minecraft.is_empty() || {
            let parent = entry
                .requires
                .iter()
                .find(|req| req.uid == "net.minecraft")
                .and_then(|req| req.equals.as_deref())
                .filter(|version| !version.is_empty());
            match parent {
                Some(parent) => parent == minecraft,
                None => !has_exact_parent,
            }
        }
    });
    if let Some(recommended) = index.versions.iter().position(|entry| entry.recommended) {
        let entry = index.versions.remove(recommended);
        index.versions.insert(0, entry);
    }
    let mut seen = std::collections::HashSet::new();
    index
        .versions
        .into_iter()
        .map(|entry| entry.version)
        .filter(|version| seen.insert(version.clone()))
        .collect()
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

        assert_eq!(
            compatible_versions(index.clone(), "net.minecraftforge", "1.20.1"),
            ["47.4.29"]
        );
        assert!(compatible_versions(index, "net.minecraftforge", "1.19.2").is_empty());
    }

    #[test]
    fn independent_loader_can_recommend_a_release_without_a_minecraft_parent() {
        let index = serde_json::from_value(serde_json::json!({
            "name":"Fabric Loader",
            "uid":"net.fabricmc.fabric-loader",
            "versions":[
                {"version":"0.17.0"},
                {"version":"0.16.10","recommended":true},
                {"version":"0.16.10"},
                {"version":"0.15.0","requires":[{"uid":"net.minecraft","equals":"1.20.4"}]}
            ]
        }))
        .unwrap();
        assert_eq!(
            compatible_versions(index, "net.fabricmc.fabric-loader", "1.21.1"),
            ["0.16.10", "0.17.0"]
        );
    }
}
