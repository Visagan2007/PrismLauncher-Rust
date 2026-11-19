use std::fs::File;
use std::io::Read;
use std::path::Path;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

pub const CURSEFORGE_API_BASE: &str = "https://api.curseforge.com/v1";
pub const MINECRAFT_GAME_ID: u32 = 432;
pub const MODPACK_CLASS_ID: u32 = 4471;
pub const MOD_CLASS_ID: u32 = 6;

// Standard public proxy or CurseForge client key used in open-source launchers
pub const CURSEFORGE_KEY: &str = "$2a$10$bL4bIL5pUWqfcO7KQtnMReakwtfHbNKh6v1uTpKlzhwoueEJQnPnm";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameModLoader {
    pub id: String,
    #[serde(default)]
    pub primary: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameMinecraftInfo {
    pub version: String,
    #[serde(rename = "modLoaders", default)]
    pub mod_loaders: Vec<FlameModLoader>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameFileRef {
    #[serde(rename = "projectID")]
    pub project_id: u32,
    #[serde(rename = "fileID")]
    pub file_id: u32,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlameManifest {
    pub minecraft: FlameMinecraftInfo,
    #[serde(rename = "manifestType", default)]
    pub manifest_type: String,
    #[serde(rename = "manifestVersion", default)]
    pub manifest_version: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub files: Vec<FlameFileRef>,
    #[serde(default = "default_overrides")]
    pub overrides: String,
}

fn default_overrides() -> String {
    "overrides".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlameSearchItem {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(rename = "downloadCount", default)]
    pub download_count: u64,
    #[serde(rename = "logo", default)]
    pub logo: Option<FlameLogo>,
}

pub type CurseForgeModpack = FlameSearchItem;

#[derive(Debug, Clone, Deserialize)]
pub struct FlameLogo {
    #[serde(rename = "thumbnailUrl")]
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlameSearchResponse {
    pub data: Vec<FlameSearchItem>,
}

pub struct CurseForgeClient {
    client: reqwest::blocking::Client,
    api_key: String,
}

impl Default for CurseForgeClient {
    fn default() -> Self {
        Self::new(CURSEFORGE_KEY)
    }
}

impl CurseForgeClient {
    pub fn new(api_key: &str) -> Self {
        let client = reqwest::blocking::Client::builder()
            .user_agent("PrismLauncher/11.1.1 (Rust)")
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .unwrap_or_default();
        Self {
            client,
            api_key: api_key.to_string(),
        }
    }

    /// Searches CurseForge modpacks
    pub fn search_modpacks(&self, query: &str) -> Result<Vec<FlameSearchItem>> {
        let url = format!(
            "{}/mods/search?gameId={}&classId={}&searchFilter={}&pageSize=20",
            CURSEFORGE_API_BASE,
            MINECRAFT_GAME_ID,
            MODPACK_CLASS_ID,
            urlencoding(query)
        );

        let resp = self
            .client
            .get(&url)
            .header("x-api-key", &self.api_key)
            .send()
            .with_context(|| format!("Failed to search CurseForge modpacks at {url}"))?;

        if !resp.status().is_success() {
            bail!("CurseForge search returned HTTP {}", resp.status());
        }

        let body: FlameSearchResponse = resp.json().context("Failed to parse CurseForge search JSON")?;
        Ok(body.data)
    }

    /// Fetches download URL for a file in a CurseForge project
    pub fn get_file_download_url(&self, project_id: u32, file_id: u32) -> Result<String> {
        let url = format!("{}/mods/{project_id}/files/{file_id}/download-url", CURSEFORGE_API_BASE);
        let resp = self
            .client
            .get(&url)
            .header("x-api-key", &self.api_key)
            .send()
            .with_context(|| format!("Failed to fetch file download URL for project {project_id} file {file_id}"))?;

        if !resp.status().is_success() {
            bail!("CurseForge file download URL returned HTTP {}", resp.status());
        }

        #[derive(Deserialize)]
        struct DownloadUrlResponse {
            data: String,
        }

        let body: DownloadUrlResponse = resp.json()?;
        Ok(body.data)
    }
}

/// Parses manifest.json from a CurseForge modpack zip archive
pub fn read_manifest_from_zip(zip_path: &Path) -> Result<FlameManifest> {
    let file = File::open(zip_path)?;
    let mut zip = ZipArchive::new(file)?;
    let mut entry = zip
        .by_name("manifest.json")
        .context("Archive is missing manifest.json (not a valid CurseForge pack)")?;

    let mut content = String::new();
    entry.read_to_string(&mut content)?;
    let manifest: FlameManifest = serde_json::from_str(&content)
        .context("Failed to parse CurseForge manifest.json")?;
    Ok(manifest)
}

fn urlencoding(s: &str) -> String {
    s.replace(' ', "%20")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curseforge_manifest_json() {
        let json = r#"{
            "minecraft": {
                "version": "1.20.1",
                "modLoaders": [
                    { "id": "forge-47.2.0", "primary": true }
                ]
            },
            "manifestType": "minecraftModpack",
            "manifestVersion": 1,
            "name": "Test Pack",
            "version": "1.0",
            "author": "Author",
            "files": [
                { "projectID": 238222, "fileID": 4811029, "required": true }
            ],
            "overrides": "overrides"
        }"#;

        let m: FlameManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.name, "Test Pack");
        assert_eq!(m.minecraft.version, "1.20.1");
        assert_eq!(m.minecraft.mod_loaders[0].id, "forge-47.2.0");
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].project_id, 238222);
    }
}
