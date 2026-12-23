use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::model::{
    SkinArmModel, SkinIndexEntry, SkinModel, decode_skin_bytes, load_cape_image, read_skin_png,
    sanitize_skin_stem,
};
use super::requests::normalize_minecraft_texture_url;
use crate::system::auth::{Account, AccountType};

const INDEX_FILE: &str = "index.json";
const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct SkinIndexDocument {
    #[serde(default)]
    skins: Vec<SkinIndexEntry>,
}

#[derive(Clone)]
pub struct CapeOption {
    pub id: String,
    pub alias: String,
    pub url: String,
    pub path: Option<PathBuf>,
    pub image: Option<RgbaImage>,
}

#[derive(Clone)]
pub struct SkinList {
    pub dir: PathBuf,
    pub skins: Vec<SkinModel>,
}

impl SkinList {
    pub fn load(dir: PathBuf, account: Option<&Account>) -> Result<Self> {
        let mut list = Self {
            dir,
            skins: Vec::new(),
        };
        list.reload(account)?;
        Ok(list)
    }

    pub fn capes_dir(&self) -> PathBuf {
        self.dir.join("capes")
    }

    pub fn reload(&mut self, account: Option<&Account>) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Create skins folder {}", self.dir.display()))?;
        let mut loaded = Vec::new();
        let mut seen_names = HashSet::new();
        let mut needs_save = false;

        let index_path = self.dir.join(INDEX_FILE);
        if let Ok(meta) = fs::symlink_metadata(&index_path)
            && meta.is_file()
            && !meta.is_symlink()
            && meta.len() <= MAX_INDEX_BYTES
            && let Ok(raw) = fs::read(&index_path)
            && let Ok(doc) = serde_json::from_slice::<SkinIndexDocument>(&raw)
        {
            for entry in &doc.skins {
                if let Ok(skin) = SkinModel::from_index_entry(&self.dir, entry) {
                    let key = skin.name_str().to_lowercase();
                    if seen_names.insert(key) {
                        loaded.push(skin);
                    }
                } else {
                    needs_save = true;
                }
            }
        }

        for entry in fs::read_dir(&self.dir)
            .with_context(|| format!("Read skins folder {}", self.dir.display()))?
        {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !is_visible_png(&path, &meta) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = stem.to_lowercase();
            if seen_names.contains(&key) {
                continue;
            }
            if let Ok(skin) = SkinModel::from_path(path) {
                seen_names.insert(key);
                loaded.push(skin);
                needs_save = true;
            }
        }

        sort_skins(&mut loaded);
        self.skins = loaded;
        if let Some(acct_skin) = account.and_then(|a| a.skin.as_ref())
            && let Some(idx) = self.selected_account_skin_index(account)
        {
            let existing = &mut self.skins[idx];
            existing.cape_id.clone_from(&acct_skin.cape_id);
            if !acct_skin.model.is_empty() {
                existing.set_model(SkinArmModel::from_api_str(&acct_skin.model));
            }
        }
        if needs_save {
            self.save()?;
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Create skins folder {}", self.dir.display()))?;
        let doc = SkinIndexDocument {
            skins: self.skins.iter().map(SkinModel::to_index_entry).collect(),
        };
        let bytes = serde_json::to_vec_pretty(&doc).context("Serialize skin index")?;
        let mut temp = NamedTempFile::new_in(&self.dir).context("Create skin index temp file")?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(self.dir.join(INDEX_FILE))
            .map_err(|err| err.error)
            .context("Save skins index.json")?;
        Ok(())
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.skins.iter().position(|s| s.name_str() == name)
    }

    pub fn get(&self, name: &str) -> Option<&SkinModel> {
        self.skins.iter().find(|s| s.name_str() == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut SkinModel> {
        self.skins.iter_mut().find(|s| s.name_str() == name)
    }

    pub fn selected_account_skin_index(&self, account: Option<&Account>) -> Option<usize> {
        let skin = account.and_then(|acct| acct.skin.as_ref())?;
        if !skin.name.is_empty()
            && let Some(idx) = self
                .skins
                .iter()
                .position(|s| s.name_str().eq_ignore_ascii_case(&skin.name))
        {
            return Some(idx);
        }
        let url = normalize_minecraft_texture_url(&skin.url);
        if !url.is_empty()
            && let Some(idx) = self
                .skins
                .iter()
                .position(|s| normalize_minecraft_texture_url(&s.url) == url)
        {
            return Some(idx);
        }
        None
    }

    pub fn install_skin(&mut self, source: &Path, custom_name: Option<&str>) -> Result<String> {
        let desired_stem = match custom_name {
            Some(name) => sanitize_skin_stem(name)?,
            None => sanitize_skin_stem(
                source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("Selected PNG file has an invalid filename")?,
            )?,
        };
        let bytes = read_skin_png(source)
            .with_context(|| format!("Read skin file {}", source.display()))?;
        self.install_skin_bytes(&bytes, &desired_stem, SkinArmModel::Classic, "", "")
    }

    pub fn install_skin_bytes(
        &mut self,
        bytes: &[u8],
        stem_hint: &str,
        arm_model: SkinArmModel,
        url: &str,
        cape_id: &str,
    ) -> Result<String> {
        let texture = decode_skin_bytes(bytes)?;
        let stem = sanitize_skin_stem(stem_hint)?;
        fs::create_dir_all(&self.dir)?;
        let target = get_unique_png_path(&self.dir, &stem)?;
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&target)
            .map_err(|err| err.error)
            .with_context(|| format!("Save skin to {}", target.display()))?;

        let mut skin = SkinModel::with_texture(target, texture);
        skin.set_model(arm_model);
        skin.url = url.to_owned();
        skin.cape_id = cape_id.to_owned();
        let name = skin.name();
        self.skins.push(skin);
        sort_skins(&mut self.skins);
        self.save()?;
        Ok(name)
    }

    pub fn rename_skin(&mut self, old_name: &str, new_name: &str) -> Result<String> {
        let clean = sanitize_skin_stem(new_name)?;
        let idx = self
            .index_of(old_name)
            .with_context(|| format!("Skin \"{old_name}\" was not found"))?;
        if old_name == clean {
            return Ok(clean);
        }
        ensure!(
            !self
                .skins
                .iter()
                .enumerate()
                .any(|(other, skin)| other != idx && cmp_ignore_case(skin.name_str(), &clean).is_eq()),
            "A skin named {clean} already exists"
        );
        self.rename_skin_file(old_name, self.dir.join(format!("{clean}.png")))?;
        Ok(clean)
    }

    pub(crate) fn rename_skin_file(&mut self, old_name: &str, new_path: PathBuf) -> Result<()> {
        ensure!(new_path.parent() == Some(self.dir.as_path()), "Skin must stay in the gallery");
        let idx = self
            .index_of(old_name)
            .with_context(|| format!("Skin \"{old_name}\" was not found"))?;
        let old_path = self.skins[idx].path.clone();
        self.skins[idx].rename_to(new_path)?;
        if let Err(error) = self.save() {
            self.skins[idx].rename_to(old_path)
                .with_context(|| format!("Could not restore skin after saving the index failed: {error:#}"))?;
            return Err(error);
        }
        sort_skins(&mut self.skins);
        Ok(())
    }

    pub fn delete_skin(&mut self, name: &str, use_trash: bool) -> Result<()> {
        let idx = self
            .index_of(name)
            .with_context(|| format!("Skin \"{name}\" was not found"))?;
        let path = self.skins[idx].path.clone();
        if path.exists() {
            if use_trash {
                crate::system::desktop_services::trash_or_remove(&path, |path| fs::remove_file(path))
                    .with_context(|| format!("Delete skin {}", path.display()))?;
            } else {
                fs::remove_file(&path)
                    .with_context(|| format!("Delete skin {}", path.display()))?;
            }
        }
        self.skins.remove(idx);
        self.save()?;
        Ok(())
    }

    pub fn load_capes(&self, account: Option<&Account>) -> Vec<CapeOption> {
        let mut capes = Vec::new();
        let mut seen_ids = HashSet::new();
        let capes_dir = self.capes_dir();

        if let Some(account) = account {
            for acct_cape in &account.capes {
                if acct_cape.id.is_empty() || !seen_ids.insert(acct_cape.id.clone()) {
                    continue;
                }
                let cape_file = crate::system::auth::cape_cache_filename(&acct_cape.id);
                let cached = (!acct_cape.path.is_empty())
                    .then(|| self.dir.join(&acct_cape.path))
                    .filter(|p| {
                        p.is_file()
                            && !acct_cape.path.contains("..")
                            && p.starts_with(&self.dir)
                    })
                    .unwrap_or_else(|| capes_dir.join(&cape_file));
                let cached_exists = cached.is_file();
                let image = cached_exists.then(|| load_cape_image(&cached).ok()).flatten();
                capes.push(CapeOption {
                    id: acct_cape.id.clone(),
                    alias: if acct_cape.alias.is_empty() {
                        acct_cape.id.clone()
                    } else {
                        acct_cape.alias.clone()
                    },
                    url: acct_cape.url.clone(),
                    path: cached_exists.then_some(cached),
                    image,
                });
            }
        }

        if !account.is_some_and(|account| account.account_type == AccountType::Msa)
            && let Ok(entries) = fs::read_dir(&capes_dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !is_visible_png(&path, &meta) {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if sanitize_skin_stem(stem).is_err() || !seen_ids.insert(stem.to_owned()) {
                    continue;
                }
                if let Ok(img) = load_cape_image(&path) {
                    capes.push(CapeOption {
                        id: stem.to_owned(),
                        alias: stem.to_owned(),
                        url: String::new(),
                        path: Some(path),
                        image: Some(img),
                    });
                }
            }
        }

        capes
    }
}

pub fn get_unique_png_path(root: &Path, stem: &str) -> Result<PathBuf> {
    let clean = sanitize_skin_stem(stem)?;
    let initial = root.join(format!("{clean}.png"));
    if !initial.exists() {
        return Ok(initial);
    }
    for n in 1..=256 {
        let candidate = root.join(format!("{clean}{n}.png"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("Too many duplicate skin files named {clean}")
}

fn is_visible_png(path: &Path, meta: &Metadata) -> bool {
    if !meta.is_file() || meta.is_symlink() {
        return false;
    }
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
            return false;
        }
    }
    #[cfg(not(windows))]
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
    {
        return false;
    }
    true
}

fn cmp_ignore_case(left: &str, right: &str) -> std::cmp::Ordering {
    if left.is_ascii() && right.is_ascii() {
        left.bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
    } else {
        left.to_lowercase().cmp(&right.to_lowercase())
    }
}

fn sort_skins(skins: &mut [SkinModel]) {
    skins.sort_by(|a, b| {
        cmp_ignore_case(a.name_str(), b.name_str()).then_with(|| a.path.cmp(&b.path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};

    fn sample_png_bytes(width: u32, height: u32) -> Result<Vec<u8>> {
        let img = RgbaImage::from_pixel(width, height, Rgba([60, 120, 180, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, ImageFormat::Png)?;
        Ok(cursor.into_inner())
    }

    #[test]
    fn loads_discovers_installs_renames_and_deletes_skins_in_index_json() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("skins");
        fs::create_dir_all(&dir)?;

        // Drop an untracked 64x64 PNG and ensure reload registers it into index.json
        fs::write(dir.join("Hero.png"), sample_png_bytes(64, 64)?)?;
        let mut list = SkinList::load(dir.clone(), None)?;
        assert_eq!(list.skins.len(), 1);
        assert_eq!(list.skins[0].name(), "Hero");
        assert!(dir.join("index.json").is_file());

        // Reject invalid dimensions (e.g. 32x32)
        let bad = temp.path().join("bad.png");
        fs::write(&bad, sample_png_bytes(32, 32)?)?;
        assert!(list.install_skin(&bad, None).is_err());

        // Unique naming on duplicate install + variant/cape preservation
        let installed = list.install_skin_bytes(
            &sample_png_bytes(64, 32)?,
            "Hero",
            SkinArmModel::Slim,
            "https://textures.minecraft.net/texture/hero",
            "cape-1",
        )?;
        assert_eq!(installed, "Hero1");
        assert_eq!(list.get("Hero1").unwrap().model, SkinArmModel::Slim);
        assert_eq!(list.get("Hero1").unwrap().cape_id, "cape-1");

        let renamed = list.rename_skin("Hero1", "AlexVariant")?;
        assert_eq!(renamed, "AlexVariant");
        assert!(dir.join("AlexVariant.png").is_file());
        assert!(!dir.join("Hero1.png").exists());

        list.delete_skin("AlexVariant", false)?;
        assert!(list.get("AlexVariant").is_none());
        assert!(!dir.join("AlexVariant.png").exists());

        // Ensure index.json persisted metadata across fresh reload
        let reloaded = SkinList::load(dir, None)?;
        assert_eq!(reloaded.skins.len(), 1);
        assert_eq!(reloaded.skins[0].name(), "Hero");
        Ok(())
    }
}
