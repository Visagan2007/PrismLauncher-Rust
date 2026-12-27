use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{Instance, Store, is_instance_id, read_optional, write_atomic};

pub(super) const GROUPS: &str = "instgroups.json";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Groups {
    pub(super) format_version: Value,
    pub(super) groups: BTreeMap<String, Group>,
    #[serde(flatten)]
    pub(super) other: BTreeMap<String, Value>,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            format_version: json!("1"),
            groups: BTreeMap::new(),
            other: BTreeMap::new(),
        }
    }
}

impl Groups {
    pub(super) fn into_collapsed_names(self) -> HashSet<String> {
        let ungrouped_hidden = self
            .other
            .get("ungrouped")
            .and_then(|group| group.get("hidden"))
            .and_then(Value::as_bool)
            == Some(true);
        let mut collapsed: HashSet<String> = self
            .groups
            .into_iter()
            .filter_map(|(name, data)| data.hidden.then_some(name))
            .collect();
        if ungrouped_hidden {
            collapsed.insert(String::new());
        }
        collapsed
    }

    /// Instance id -> group name, built once so `list()` is linear.
    /// When an id is (wrongly) in several groups the first one wins,
    /// exactly like `group_for`.
    pub(super) fn membership(&self) -> HashMap<&str, &str> {
        let mut map = HashMap::new();
        for (name, group) in &self.groups {
            for member in &group.instances {
                map.entry(member.as_str()).or_insert(name.as_str());
            }
        }
        map
    }

    pub(super) fn group_for(&self, id: &str) -> String {
        self.groups
            .iter()
            .find(|(_, group)| group.instances.iter().any(|member| member == id))
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Group {
    pub(super) instances: Vec<String>,
    #[serde(default)]
    pub(super) hidden: bool,
    #[serde(default)]
    pub(super) icon: String,
    #[serde(flatten)]
    pub(super) other: BTreeMap<String, Value>,
}

impl Store {
    pub(crate) fn move_external_group_membership(
        &self,
        previous_id: &str,
        instance: &Instance,
        uuid: uuid::Uuid,
    ) -> Result<Option<String>> {
        let _lock = self.lock()?;
        self.checked_instance(instance)?;
        if self.instance_path(previous_id).is_some() || instance.persisted_uuid() != Some(uuid) {
            return Ok(None);
        }
        let mut groups = self.read_groups()?;
        let previous = groups.group_for(previous_id);
        if previous.is_empty() {
            return Ok(None);
        }
        let current = groups.group_for(&instance.id);
        for group in groups.groups.values_mut() {
            group.instances.retain(|id| id != previous_id);
        }
        let group = if current.is_empty() {
            groups.groups.entry(previous.clone()).or_default().instances.push(instance.id.clone());
            previous
        } else {
            current
        };
        self.write_groups(&groups)?;
        Ok(Some(group))
    }

    pub(super) fn read_groups(&self) -> Result<Groups> {
        let data = match read_optional(&self.root.join(GROUPS))? {
            Some(current) => Some(current),
            None => read_optional(&self.primary_instances.join(GROUPS))?,
        };
        let Some(data) = data else {
            return Ok(Groups::default());
        };
        let groups: Groups = serde_json::from_str(&data).context("Read Prism instance groups")?;
        ensure!(
            groups.format_version.as_str() == Some("1")
                || groups.format_version.as_u64() == Some(1),
            "Unsupported Prism instance group format",
        );
        Ok(groups)
    }

    pub(crate) fn group_names(&self) -> Result<Vec<String>> {
        Ok(self.read_groups()?.groups.into_keys().filter(|name| !name.is_empty()).collect())
    }

    pub(crate) fn set_group_icon(&self, name: &str, icon: &str) -> Result<()> {
        ensure!(!name.is_empty(), "Ungrouped cannot have an instance group icon");
        ensure!(
            icon.is_empty() || is_instance_id(icon),
            "Invalid instance group icon"
        );
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        let group = groups
            .groups
            .get_mut(name)
            .context("Instance group no longer exists")?;
        if group.icon != icon {
            group.icon = icon.to_owned();
            self.write_groups(&groups)?;
        }
        Ok(())
    }

    pub(crate) fn set_group_collapsed(&self, name: &str, collapsed: bool) -> Result<()> {
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        if name.is_empty() {
            let ungrouped = groups
                .other
                .entry("ungrouped".to_owned())
                .or_insert_with(|| json!({}));
            let data = ungrouped
                .as_object_mut()
                .context("Invalid Ungrouped metadata")?;
            if collapsed {
                data.insert("hidden".to_owned(), Value::Bool(true));
            } else {
                data.remove("hidden");
                if data.is_empty() {
                    groups.other.remove("ungrouped");
                }
            }
        } else {
            groups
                .groups
                .get_mut(name)
                .context("Instance group no longer exists")?
                .hidden = collapsed;
        }
        self.write_groups(&groups)
    }

    pub(super) fn update_group(&self, id: &str, group: &str) -> Result<()> {
        let mut groups = self.read_groups()?;
        let group = group.trim();
        let previous = groups.group_for(id);
        if previous == group {
            return Ok(());
        }
        for data in groups.groups.values_mut() {
            data.instances.retain(|member| member != id);
        }
        if !previous.is_empty()
            && groups
                .groups
                .get(&previous)
                .is_some_and(|data| data.instances.is_empty() && data.other.is_empty())
        {
            groups.groups.remove(&previous);
        }
        if !group.is_empty() {
            let members = &mut groups.groups.entry(group.to_owned()).or_default().instances;
            members.push(id.to_owned());
            members.sort();
        }
        self.write_groups(&groups)
    }

    pub(super) fn rename_group_member(&self, old_id: &str, new_id: &str) -> Result<()> {
        let mut groups = self.read_groups()?;
        let mut changed = false;
        for data in groups.groups.values_mut() {
            let mut replaced = false;
            for member in &mut data.instances {
                if member == old_id {
                    *member = new_id.to_owned();
                    replaced = true;
                }
            }
            if replaced {
                data.instances.sort();
                data.instances.dedup();
                changed = true;
            }
        }
        if changed {
            self.write_groups(&groups)?;
        }
        Ok(())
    }

    fn write_groups(&self, groups: &Groups) -> Result<()> {
        write_atomic(&self.root.join(GROUPS), &serde_json::to_vec_pretty(groups)?)
    }

    pub(crate) fn rename_group(&self, old_name: &str, new_name: &str) -> Result<()> {
        let new_name = new_name.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(!old_name.is_empty(), "Ungrouped cannot be renamed.");
        ensure!(!new_name.is_empty(), "Cannot set empty name.");
        if old_name == new_name {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        let folded = new_name.to_lowercase();
        ensure!(
            !groups
                .groups
                .keys()
                .any(|name| name != old_name && name.to_lowercase() == folded),
            "Group already exists. :/"
        );
        let group = groups
            .groups
            .remove(old_name)
            .context("Instance group no longer exists")?;
        groups.groups.insert(new_name, group);
        self.write_groups(&groups)
    }

    pub(crate) fn delete_group(&self, name: &str) -> Result<()> {
        ensure!(!name.is_empty(), "Ungrouped cannot be deleted.");
        let _lock = self.lock()?;
        let mut groups = self.read_groups()?;
        groups
            .groups
            .remove(name)
            .context("Instance group no longer exists")?;
        self.write_groups(&groups)
    }
}
