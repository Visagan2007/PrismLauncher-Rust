use super::{Instance, Store, read_config, write_config_value};
use anyhow::Result;

const MANAGED_PACK_URL: &str = "ManagedPackURL";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManagedPack {
    pub provider: String,
    pub name: String,
    pub project_id: String,
    pub version_id: String,
    pub version_name: String,
    pub local_url: String,
}

impl Instance {
    pub(crate) fn managed_pack(&self) -> Result<Option<ManagedPack>> {
        let config = read_config(&self.path)?;
        if !config.enabled("ManagedPack") {
            return Ok(None);
        }

        Ok(Some(ManagedPack {
            provider: config.get("ManagedPackType").unwrap_or_default(),
            name: config.get("ManagedPackName").unwrap_or_default(),
            project_id: config.get("ManagedPackID").unwrap_or_default(),
            version_id: config.get("ManagedPackVersionID").unwrap_or_default(),
            version_name: config.get("ManagedPackVersionName").unwrap_or_default(),
            local_url: config
                .get(MANAGED_PACK_URL)
                .unwrap_or_default()
                .trim()
                .to_owned(),
        }))
    }

    pub(crate) fn set_managed_pack_url(&self, url: &str) -> Result<()> {
        write_config_value(&self.path, MANAGED_PACK_URL, url.trim())
    }
}

impl Store {
    pub(crate) fn set_managed_pack_url(&self, instance: &Instance, url: &str) -> Result<()> {
        let _lock = self.lock()?;
        self.checked_instance(instance)?;
        instance.set_managed_pack_url(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::CONFIG;
    use std::fs;

    #[test]
    fn reads_existing_managed_pack_metadata_and_preserves_unknown_provider() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_path_buf())?;
        let instance = store.create("Existing Pack", "", "1.21.1", "grass")?;
        assert_eq!(instance.managed_pack()?, None);

        fs::write(
            instance.path.join(CONFIG),
            concat!(
                "[General]\n",
                "ManagedPack=1\n",
                "ManagedPackType=legacy_provider\n",
                "ManagedPackName=Legacy Pack\n",
                "ManagedPackID=pack-id\n",
                "ManagedPackVersionID=file-id\n",
                "ManagedPackVersionName=1.0 Release\n",
                "ManagedPackURL=\"  https://example.invalid/pack.zip  \"\n",
            ),
        )?;
        assert_eq!(
            instance.managed_pack()?,
            Some(ManagedPack {
                provider: "legacy_provider".to_owned(),
                name: "Legacy Pack".to_owned(),
                project_id: "pack-id".to_owned(),
                version_id: "file-id".to_owned(),
                version_name: "1.0 Release".to_owned(),
                local_url: "https://example.invalid/pack.zip".to_owned(),
            }),
        );
        Ok(())
    }

    #[test]
    fn managed_pack_url_survives_reload_without_altering_other_settings() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_path_buf())?;
        let instance = store.create("Local Pack", "", "1.21.1", "grass")?;
        let config_path = instance.path.join(CONFIG);
        fs::write(
            &config_path,
            concat!(
                "[General]\n",
                "name=Local Pack\n",
                "ManagedPack=true\n",
                "ManagedPackType=modrinth\n",
                "ManagedPackName=Local Pack\n",
                "unknownSetting=keep me\n",
                "[Other]\n",
                "ManagedPackURL=independent\n",
            ),
        )?;

        let url = "https://example.invalid/pack.mrpack?format=zip&release=2";
        store.set_managed_pack_url(&instance, &format!("  {url}  "))?;
        let reopened_store = Store::new(directory.path().to_path_buf())?;
        let reopened = reopened_store.list()?.remove(0);
        assert_eq!(
            reopened.managed_pack()?,
            Some(ManagedPack {
                provider: "modrinth".to_owned(),
                name: "Local Pack".to_owned(),
                project_id: String::new(),
                version_id: String::new(),
                version_name: String::new(),
                local_url: url.to_owned(),
            }),
        );
        let config = fs::read_to_string(config_path)?;
        assert!(config.contains("unknownSetting=keep me\n"));
        assert!(config.contains("[Other]\nManagedPackURL=independent\n"));

        reopened_store.set_managed_pack_url(&reopened, "  ")?;
        assert!(reopened.managed_pack()?.unwrap().local_url.is_empty());
        Ok(())
    }
}
