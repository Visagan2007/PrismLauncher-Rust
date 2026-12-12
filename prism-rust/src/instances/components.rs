use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Instance, PACK, Store, is_file, is_instance_id, read_config, read_optional, write_atomic};
use crate::services::meta::MetaClient;

const MAX_PATCH_BYTES: u64 = 8 * 1024 * 1024;
const AGENT_PREFIX: &str = "custom.agent.";

const REVERTIBLE_META_UIDS: &[&str] = &[
    "net.minecraft",
    "org.lwjgl3",
    "org.lwjgl",
    "net.fabricmc.intermediary",
    "org.quiltmc.hashed",
    "net.fabricmc.fabric-loader",
    "org.quiltmc.quilt-loader",
    "net.minecraftforge",
    "net.neoforged",
    "com.mumfrey.liteloader",
];

const CHANGEABLE_UIDS: &[&str] = &[
    "net.minecraft",
    "org.lwjgl3",
    "org.lwjgl",
    "net.fabricmc.intermediary",
    "org.quiltmc.hashed",
    "net.fabricmc.fabric-loader",
    "org.quiltmc.quilt-loader",
    "net.minecraftforge",
    "net.neoforged",
    "com.mumfrey.liteloader",
];

const ALL_LOADER_UIDS: &[&str] = &[
    "net.fabricmc.fabric-loader",
    "org.quiltmc.quilt-loader",
    "net.minecraftforge",
    "net.neoforged",
    "com.mumfrey.liteloader",
];

pub(crate) fn loader_components_conflict(first: &str, second: &str) -> bool {
    first != second
        && ALL_LOADER_UIDS.contains(&first)
        && ALL_LOADER_UIDS.contains(&second)
        && !matches!((first, second),
            ("net.minecraftforge", "com.mumfrey.liteloader")
                | ("com.mumfrey.liteloader", "net.minecraftforge"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentSeverity {
    Good,
    Yellow,
    Bad,
}

#[derive(Clone, Debug)]
pub struct ProfileComponent {
    pub index: usize,
    pub uid: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub important: bool,
    pub dependency_only: bool,
    pub is_custom: bool,
    pub is_auto_update: bool,
    pub patch_path: Option<PathBuf>,
    pub notes: String,
    pub requires: Vec<(String, Option<String>)>,
    pub severity: ComponentSeverity,
    pub problems: Vec<String>,
    pub is_local_jarmod: bool,
    pub is_local_agent: bool,
}

impl ProfileComponent {
    pub fn is_removable(&self) -> bool {
        !self.important && self.uid != "net.minecraft"
    }

    pub fn is_moveable(&self) -> bool {
        true
    }

    pub fn is_version_changeable(&self) -> bool {
        !self.is_custom && CHANGEABLE_UIDS.contains(&self.uid.as_str())
    }

    pub fn is_customizable(&self) -> bool {
        !self.is_custom
            && !self.is_local_jarmod
            && !self.is_local_agent
            && REVERTIBLE_META_UIDS.contains(&self.uid.as_str())
    }

    pub fn is_revertible(&self) -> bool {
        self.is_custom
            && !self.is_local_jarmod
            && !self.is_local_agent
            && REVERTIBLE_META_UIDS.contains(&self.uid.as_str())
    }

    pub fn can_toggle_enabled(&self) -> bool {
        self.is_removable() && !self.dependency_only
    }

    pub fn version_display(&self) -> String {
        if self.version.is_empty() {
            if self.is_custom {
                "(Custom)".into()
            } else {
                String::new()
            }
        } else if self.is_auto_update {
            format!("{} (auto-update)", self.version)
        } else if self.is_custom {
            format!("{} (Custom)", self.version)
        } else {
            self.version.clone()
        }
    }
}

pub(crate) fn friendly_component_name(uid: &str) -> &str {
    match uid {
        "org.lwjgl3" => "LWJGL 3",
        "org.lwjgl" => "LWJGL 2",
        "net.minecraft" => "Minecraft",
        "net.fabricmc.intermediary" => "Intermediary Mappings",
        "org.quiltmc.hashed" => "Hashed Mappings",
        "net.fabricmc.fabric-loader" => "Fabric Loader",
        "net.minecraftforge" => "Forge",
        "net.neoforged" => "NeoForge",
        "org.quiltmc.quilt-loader" => "Quilt Loader",
        "com.mumfrey.liteloader" => "LiteLoader",
        _ => uid,
    }
}

pub(crate) fn is_local_agent_uid(uid: &str) -> bool {
    uid.strip_prefix(AGENT_PREFIX)
        .is_some_and(|id| !id.is_empty() && is_instance_id(uid))
}

fn read_pack_json(instance_dir: &Path) -> Result<Value> {
    let path = instance_dir.join(PACK);
    let raw = read_optional(&path)?.context("Instance component profile (mmc-pack.json) is missing")?;
    let pack: Value = serde_json::from_str(&raw).context("Read mmc-pack.json")?;
    ensure!(
        pack["components"].is_array(),
        "Instance components must be an array"
    );
    Ok(pack)
}

fn write_pack_json(instance_dir: &Path, pack: &Value) -> Result<()> {
    let path = instance_dir.join(PACK);
    write_atomic(&path, &serde_json::to_vec_pretty(pack)?)
}

pub(in crate::instances) fn update_profile_version_and_loader(
    directory: &Path,
    version: &str,
    loader: Option<(&str, &str)>,
) -> Result<()> {
    let path = directory.join(PACK);
    let mut profile: Value =
        serde_json::from_reader(File::open(&path)?).context("Read the installed pack profile")?;
    let components = profile["components"]
        .as_array_mut()
        .context("The instance has no component list")?;
    components.retain(|component| {
        !matches!(
            component["uid"].as_str(),
            Some(
                "net.minecraft"
                    | "net.fabricmc.fabric-loader"
                    | "org.quiltmc.quilt-loader"
                    | "net.minecraftforge"
                    | "net.neoforged"
                    | "com.mumfrey.liteloader"
            )
        )
    });
    components.insert(
        0,
        json!({"uid": "net.minecraft", "version": version, "important": true}),
    );
    if let Some((uid, version)) = loader {
        components.push(json!({"uid": uid, "version": version}));
    }
    write_atomic(&path, &serde_json::to_vec_pretty(&profile)?)
}

pub(crate) fn resolve_instance_dependencies(root: &Path, instance_dir: &Path, reload: bool) -> Result<bool> {
    let client = MetaClient::with_cache(root, reload);
    resolve_instance_dependencies_with_fetch(instance_dir, |uid, ver| {
        client.fetch_component(uid, ver)
    })
}

pub(crate) fn resolve_instance_dependencies_with_fetch<F>(
    instance_dir: &Path,
    mut fetch_meta: F,
) -> Result<bool>
where
    F: FnMut(&str, &str) -> Result<crate::services::meta::MetaComponent>,
{
    let mut pack = read_pack_json(instance_dir)?;
    let original = pack.clone();
    let patches_dir = instance_dir.join("patches");
    let mut fetched_cache: BTreeMap<(String, String), crate::services::meta::MetaComponent> =
        BTreeMap::new();
    let mut any_fetch_succeeded = false;
    let mut first_fetch_err: Option<anyhow::Error> = None;

    for _pass in 0..8 {
        let Some(arr) = pack["components"].as_array_mut() else {
            bail!("mmc-pack.json components missing");
        };
        let mc_version = arr
            .iter()
            .find(|c| c["uid"].as_str() == Some("net.minecraft") && c["disabled"].as_bool() != Some(true))
            .and_then(|c| c["version"].as_str().or_else(|| c["cachedVersion"].as_str()))
            .unwrap_or_default()
            .to_owned();

        // Collect requirements in component order, remembering which component UID first required each target.
        struct PendingReq {
            uid: String,
            equals: Option<String>,
            suggests: Option<String>,
            dependee_uid: String,
        }
        let mut reqs: Vec<PendingReq> = Vec::new();

        for entry in arr.iter_mut() {
            let uid = entry["uid"].as_str().unwrap_or_default().to_owned();
            if uid.is_empty() || entry["disabled"].as_bool() == Some(true) {
                continue;
            }
            let ver = entry["version"]
                .as_str()
                .or_else(|| entry["cachedVersion"].as_str())
                .unwrap_or_default()
                .to_owned();
            let patch = read_component_patch(&patches_dir, &uid);
            let is_local = super::is_local_jar_mod(&uid) || is_local_agent_uid(&uid);

            let meta_opt = if let Some(patch_val) = &patch {
                let mut req_list = Vec::new();
                if let Some(req_arr) = patch_val["requires"].as_array() {
                    for r in req_arr {
                        if let Some(req_uid) = r["uid"].as_str() {
                            req_list.push(crate::services::meta::MetaRequirement {
                                uid: req_uid.to_owned(),
                                equals: r["equals"].as_str().map(ToOwned::to_owned),
                                suggests: r["suggests"].as_str().map(ToOwned::to_owned),
                            });
                        }
                    }
                }
                Some(crate::services::meta::MetaComponent {
                    format_version: 1,
                    name: patch_val["name"].as_str().unwrap_or_default().to_owned(),
                    uid: uid.clone(),
                    version: ver.clone(),
                    release_time: None,
                    main_class: None,
                    minecraft_arguments: None,
                    order: None,
                    libraries: Vec::new(),
                    traits: Vec::new(),
                    requires: req_list,
                })
            } else if !is_local && !ver.is_empty() {
                let key = (uid.clone(), ver.clone());
                if let Some(cached) = fetched_cache.get(&key) {
                    Some(cached.clone())
                } else {
                    match fetch_meta(&uid, &ver) {
                        Ok(comp) => {
                            any_fetch_succeeded = true;
                            fetched_cache.insert(key, comp.clone());
                            Some(comp)
                        }
                        Err(err) => {
                            if first_fetch_err.is_none() {
                                first_fetch_err = Some(err);
                            }
                            None
                        }
                    }
                }
            } else {
                None
            };

            if let Some(meta) = meta_opt {
                if patch.is_none() {
                    entry["cachedTraits"] = json!({ "version": ver, "values": meta.traits });
                }
                if !meta.name.is_empty() && entry.get("cachedName").and_then(Value::as_str).is_none_or(str::is_empty) {
                    entry["cachedName"] = json!(meta.name);
                }
                if entry.get("cachedVersion").and_then(Value::as_str).is_none_or(str::is_empty) && !ver.is_empty() {
                    entry["cachedVersion"] = json!(ver);
                }
                if !meta.requires.is_empty() {
                    let cached_reqs: Vec<Value> = meta
                        .requires
                        .iter()
                        .map(|r| {
                            let mut obj = serde_json::Map::new();
                            obj.insert("uid".into(), json!(r.uid));
                            if let Some(eq) = &r.equals {
                                obj.insert("equals".into(), json!(eq));
                            }
                            if let Some(sug) = &r.suggests {
                                obj.insert("suggests".into(), json!(sug));
                            }
                            Value::Object(obj)
                        })
                        .collect();
                    entry["cachedRequires"] = Value::Array(cached_reqs);
                }
                for r in meta.requires {
                    if let Some(existing) = reqs.iter_mut().find(|x| x.uid == r.uid) {
                        if existing.equals.is_none() {
                            existing.equals = r.equals;
                        }
                        if existing.suggests.is_none() {
                            existing.suggests = r.suggests;
                        }
                    } else {
                        reqs.push(PendingReq {
                            uid: r.uid,
                            equals: r.equals,
                            suggests: r.suggests,
                            dependee_uid: uid.clone(),
                        });
                    }
                }
            } else if let Some(req_arr) = entry["cachedRequires"].as_array() {
                for r in req_arr {
                    if let Some(req_uid) = r["uid"].as_str() {
                        let equals = r["equals"].as_str().map(ToOwned::to_owned);
                        let suggests = r["suggests"].as_str().map(ToOwned::to_owned);
                        if !reqs.iter().any(|x| x.uid == req_uid) {
                            reqs.push(PendingReq {
                                uid: req_uid.to_owned(),
                                equals,
                                suggests,
                                dependee_uid: uid.clone(),
                            });
                        }
                    }
                }
            }
        }

        let mut pass_changed = false;
        if let Some(req_err) = &first_fetch_err
            && !any_fetch_succeeded
            && reqs.is_empty()
        {
            return Err(anyhow::anyhow!("{req_err:#}"));
        }

        let req_uids: HashSet<String> = reqs.iter().map(|r| r.uid.clone()).collect();
        let before_len = arr.len();
        arr.retain(|c| {
            c["dependencyOnly"].as_bool() != Some(true)
                || c["uid"].as_str().is_some_and(|u| req_uids.contains(u))
        });
        if arr.len() != before_len {
            pass_changed = true;
        }

        for req in reqs {
            if let Some(existing) = arr.iter_mut().find(|c| c["uid"].as_str() == Some(req.uid.as_str())) {
                if let Some(eq) = req.equals
                    && existing["dependencyOnly"].as_bool() == Some(true)
                    && existing["version"].as_str() != Some(eq.as_str())
                {
                    existing["version"] = json!(eq);
                    existing["cachedVersion"] = json!(eq);
                    pass_changed = true;
                }
                continue;
            }
            let chosen_ver = req
                .equals
                .filter(|v| !v.is_empty())
                .or_else(|| req.suggests.filter(|v| !v.is_empty()))
                .or_else(|| match req.uid.as_str() {
                    "net.fabricmc.intermediary" | "org.quiltmc.hashed" if !mc_version.is_empty() => {
                        Some(mc_version.clone())
                    }
                    "org.lwjgl3" => Some("3.1.2".to_owned()),
                    "org.lwjgl" => Some("2.9.1".to_owned()),
                    _ => None,
                })
                .unwrap_or_default();
            if chosen_ver.is_empty() {
                continue;
            }
            let insert_idx = arr
                .iter()
                .position(|c| c["uid"].as_str() == Some(req.dependee_uid.as_str()))
                .unwrap_or(arr.len());
            arr.insert(
                insert_idx,
                json!({
                    "uid": req.uid,
                    "version": chosen_ver,
                    "cachedName": friendly_component_name(&req.uid),
                    "cachedVersion": chosen_ver,
                    "dependencyOnly": true
                }),
            );
            pass_changed = true;
        }

        if !pass_changed {
            break;
        }
    }

    if pack == original {
        return Ok(false);
    }
    // Metadata lookups may finish after someone has edited the profile.
    if read_pack_json(instance_dir)? != original {
        return Ok(false);
    }
    write_pack_json(instance_dir, &pack)?;
    Ok(true)
}

fn read_patch_value(path: &Path) -> Option<Value> {
    if !is_file(path) {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut raw = Vec::new();
    file.take(MAX_PATCH_BYTES + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX_PATCH_BYTES {
        return None;
    }
    serde_json::from_slice(&raw).ok()
}

pub(crate) fn read_component_patch(patches_dir: &Path, uid: &str) -> Option<Value> {
    read_patch_value(&component_patch_path(patches_dir, uid)?)
}

fn component_patch_path(patches_dir: &Path, uid: &str) -> Option<PathBuf> {
    is_instance_id(uid).then(|| patches_dir.join(format!("{uid}.json")))
}

pub fn load_instance_components(instance: &Instance) -> Result<Vec<ProfileComponent>> {
    let pack = read_pack_json(&instance.path)?;
    let arr = pack["components"]
        .as_array()
        .context("mmc-pack.json components missing")?;
    let cfg = read_config(&instance.path).unwrap_or_default();
    let auto_update_mc = cfg.get("UseLatestMinecraftVersion").as_deref() == Some("true");
    let patches_dir = instance.path.join("patches");

    let mut mc_version = String::new();
    let mut active_versions: BTreeMap<String, String> = BTreeMap::new();
    let mut enabled_loaders = Vec::new();

    for entry in arr {
        let uid = entry["uid"].as_str().unwrap_or_default();
        let ver = entry["version"]
            .as_str()
            .or_else(|| entry["cachedVersion"].as_str())
            .unwrap_or_default();
        let enabled = entry["disabled"].as_bool() != Some(true);
        if enabled && !uid.is_empty() {
            active_versions.insert(uid.to_owned(), ver.to_owned());
            if ALL_LOADER_UIDS.contains(&uid) {
                enabled_loaders.push(uid);
            }
            if uid == "net.minecraft" {
                mc_version = ver.to_owned();
            }
        }
    }
    let loader_conflict = match enabled_loaders.as_slice() {
        [] | [_] => false,
        [first, second] => first == second || loader_components_conflict(first, second),
        _ => true,
    };

    let mut result = Vec::with_capacity(arr.len());
    for (index, entry) in arr.iter().enumerate() {
        let uid = entry["uid"].as_str().unwrap_or_default().to_owned();
        if uid.is_empty() {
            continue;
        }
        let patch_candidate = component_patch_path(&patches_dir, &uid);
        let patch_value = patch_candidate.as_deref().and_then(read_patch_value);
        let patch_path = patch_candidate.filter(|_| patch_value.is_some());
        let is_custom = patch_path.is_some();

        let version = patch_value
            .as_ref()
            .and_then(|v| v["version"].as_str())
            .or_else(|| entry["version"].as_str())
            .or_else(|| entry["cachedVersion"].as_str())
            .unwrap_or_default()
            .to_owned();
        let name = patch_value
            .as_ref()
            .and_then(|v| v["name"].as_str())
            .or_else(|| entry["cachedName"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| friendly_component_name(&uid))
            .to_owned();

        let enabled = entry["disabled"].as_bool() != Some(true);
        let important = uid == "net.minecraft" || entry["important"].as_bool() == Some(true);
        let dependency_only = entry["dependencyOnly"].as_bool() == Some(true);
        let is_local_jarmod = super::is_local_jar_mod(&uid);
        let is_local_agent = is_local_agent_uid(&uid)
            || patch_value
                .as_ref()
                .is_some_and(|v| v.get("+agents").is_some() || v.get("agents").is_some());
        let notes = patch_value
            .as_ref()
            .and_then(|v| v["notes"].as_str().or_else(|| v["description"].as_str()))
            .unwrap_or_default()
            .to_owned();

        let mut requires = Vec::new();
        let req_src = patch_value
            .as_ref()
            .and_then(|v| v["requires"].as_array())
            .or_else(|| entry["cachedRequires"].as_array());
        if let Some(req_arr) = req_src {
            for r in req_arr {
                if let Some(req_uid) = r["uid"].as_str() {
                    let eq = r["equals"]
                        .as_str()
                        .filter(|version| !version.is_empty())
                        .or_else(|| r["suggests"].as_str())
                        .map(ToOwned::to_owned);
                    requires.push((req_uid.to_owned(), eq));
                }
            }
        }

        let mut problems = Vec::new();
        let mut severity = ComponentSeverity::Good;

        if enabled {
            if is_local_jarmod && !is_custom {
                severity = ComponentSeverity::Bad;
                problems.push(format!("Missing jar mod patch file patches/{uid}.json."));
            }
            if is_local_agent_uid(&uid) && !is_custom {
                severity = ComponentSeverity::Bad;
                problems.push(format!("Missing agent patch file patches/{uid}.json."));
            }
            if ALL_LOADER_UIDS.contains(&uid.as_str()) && loader_conflict {
                severity = ComponentSeverity::Bad;
                problems.push("Conflicting mod loaders are enabled.".into());
            }
            for (req_uid, req_eq) in &requires {
                match active_versions.get(req_uid) {
                    None => {
                        severity = ComponentSeverity::Bad;
                        problems.push(format!(
                            "Requires component {} which is missing or disabled.",
                            friendly_component_name(req_uid)
                        ));
                    }
                    Some(actual_ver) if req_eq.as_deref().is_some_and(|e| e != actual_ver) => {
                        severity = ComponentSeverity::Yellow;
                        problems.push(format!(
                            "Expects {} {}, found {actual_ver}.",
                            friendly_component_name(req_uid),
                            req_eq.as_deref().unwrap_or_default()
                        ));
                    }
                    _ => {}
                }
            }
            if uid == "net.fabricmc.intermediary" && !mc_version.is_empty() && version != mc_version {
                if severity == ComponentSeverity::Good {
                    severity = ComponentSeverity::Yellow;
                }
                problems.push(format!(
                    "Intermediary mappings version ({version}) differs from Minecraft ({mc_version})."
                ));
            }
        }

        result.push(ProfileComponent {
            index,
            uid: uid.clone(),
            name,
            version,
            enabled,
            important,
            dependency_only,
            is_custom,
            is_auto_update: uid == "net.minecraft" && auto_update_mc,
            patch_path,
            notes,
            requires,
            severity,
            problems,
            is_local_jarmod,
            is_local_agent,
        });
    }
    Ok(result)
}

/// Strips the Windows verbatim (`\\?\` / `\\?\UNC\`) prefix after canonicalization
/// so paths passed to Java, native libraries, agents, and external wrappers work reliably.
pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(local) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(local);
        }
    }
    path
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ComponentPatchOverrides {
    pub main_class: Option<String>,
    pub applet_class: Option<String>,
    pub minecraft_arguments: Option<String>,
    pub tweakers: Vec<String>,
    pub traits: Vec<String>,
    pub compatible_java_majors: Vec<u32>,
    pub compatible_java_name: Option<String>,
    pub libraries: Vec<Value>,
}

/// Collects enabled component overrides from `patches/<uid>.json` in component order.
pub(crate) fn resolve_component_patch_overrides(
    instance: &Instance,
) -> Result<ComponentPatchOverrides> {
    let pack = read_pack_json(&instance.path)?;
    let Some(arr) = pack["components"].as_array() else {
        return Ok(ComponentPatchOverrides::default());
    };
    let patches_dir = instance.path.join("patches");
    let mut out = ComponentPatchOverrides::default();
    for entry in arr {
        if entry["disabled"].as_bool() == Some(true) {
            continue;
        }
        let Some(uid) = entry["uid"].as_str() else {
            continue;
        };
        let Some(patch) = read_component_patch(&patches_dir, uid) else {
            continue;
        };
        if let Some(main_class) = patch["mainClass"].as_str().filter(|s| !s.trim().is_empty()) {
            out.main_class = Some(main_class.trim().to_owned());
        }
        if let Some(applet_class) = patch["appletClass"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            out.applet_class = Some(applet_class.trim().to_owned());
        }
        if let Some(mc_args) = patch["minecraftArguments"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            out.minecraft_arguments = Some(mc_args.trim().to_owned());
        }
        if let Some(tweakers) = patch.get("+tweakers").and_then(Value::as_array) {
            for item in tweakers {
                if let Some(t) = item.as_str().filter(|s| !s.trim().is_empty()) {
                    let owned = t.trim().to_owned();
                    out.tweakers.retain(|existing| existing != &owned);
                    out.tweakers.push(owned);
                }
            }
        }
        if let Some(traits) = patch.get("+traits").and_then(Value::as_array) {
            for item in traits {
                if let Some(t) = item.as_str().filter(|s| !s.trim().is_empty()) {
                    let owned = t.trim().to_owned();
                    if !out.traits.contains(&owned) {
                        out.traits.push(owned);
                    }
                }
            }
        }
        if let Some(majors) = patch.get("compatibleJavaMajors").and_then(Value::as_array) {
            for item in majors {
                if let Some(major) = item.as_u64().and_then(|v| u32::try_from(v).ok())
                    && major > 0
                    && !out.compatible_java_majors.contains(&major)
                {
                    out.compatible_java_majors.push(major);
                }
            }
        }
        if let Some(java_name) = patch["compatibleJavaName"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            out.compatible_java_name = Some(java_name.trim().to_owned());
        }
        for key in ["libraries", "+libraries"] {
            if let Some(libs) = patch.get(key).and_then(Value::as_array) {
                out.libraries.extend(libs.iter().cloned());
            }
        }
    }
    Ok(out)
}

/// Resolves enabled agent `-javaagent:...` arguments and any custom `+jvmArgs` from component patches.
pub fn patch_jvm_agent_args(instance: &Instance) -> Result<Vec<String>> {
    let pack = read_pack_json(&instance.path)?;
    let Some(arr) = pack["components"].as_array() else {
        return Ok(Vec::new());
    };
    let patches_dir = instance.path.join("patches");
    let agents_dir = instance.path.join("agents");
    let mut args = Vec::new();
    for entry in arr {
        if entry["disabled"].as_bool() == Some(true) {
            continue;
        }
        let Some(uid) = entry["uid"].as_str() else {
            continue;
        };
        if !is_instance_id(uid) {
            continue;
        }
        let patch_path = patches_dir.join(format!("{uid}.json"));
        let Some(patch) = read_patch_value(&patch_path) else {
            continue;
        };
        for key in ["+agents", "agents"] {
            if let Some(agent_list) = patch.get(key).and_then(Value::as_array) {
                for agent in agent_list {
                    let lib = agent.get("library").unwrap_or(agent);
                    let filename = lib["MMC-filename"]
                        .as_str()
                        .or_else(|| lib["filename"].as_str());
                    if let Some(filename) = filename
                        && is_instance_id(filename)
                    {
                        let agent_file = agents_dir.join(filename);
                        if is_file(&agent_file) {
                            let canonical = strip_windows_verbatim(
                                agent_file.canonicalize().unwrap_or(agent_file),
                            );
                            let mut flag = format!("-javaagent:{}", canonical.display());
                            if let Some(agent_arg) = agent["argument"].as_str().filter(|s| !s.is_empty()) {
                                flag.push('=');
                                flag.push_str(agent_arg);
                            }
                            args.push(flag);
                        }
                    }
                }
            }
        }
        if let Some(jvm_args) = patch.get("+jvmArgs").and_then(Value::as_array) {
            for arg in jvm_args {
                if let Some(s) = arg.as_str()
                    && !s.is_empty()
                {
                    args.push(s.to_owned());
                }
            }
        }
    }
    Ok(args)
}

impl Store {
    pub fn toggle_component_enabled(&self, instance: &Instance, index: usize) -> Result<bool> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        let entry = components
            .get_mut(index)
            .and_then(Value::as_object_mut)
            .context("Component index out of bounds")?;
        let uid = entry.get("uid").and_then(Value::as_str).unwrap_or_default();
        let important = uid == "net.minecraft"
            || entry.get("important").and_then(Value::as_bool) == Some(true);
        let dep_only = entry.get("dependencyOnly").and_then(Value::as_bool) == Some(true);
        ensure!(!important && !dep_only, "This component cannot be disabled");
        let currently_disabled = entry.get("disabled").and_then(Value::as_bool) == Some(true);
        if currently_disabled {
            entry.remove("disabled");
        } else {
            entry.insert("disabled".into(), json!(true));
        }
        write_pack_json(&dir, &pack)?;
        Ok(currently_disabled)
    }

    pub fn move_component(&self, instance: &Instance, index: usize, delta: isize) -> Result<usize> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        let len = components.len();
        ensure!(index < len, "Component index out of bounds");
        let target = index
            .checked_add_signed(delta)
            .filter(|&next| next < len)
            .context("Cannot move component beyond list bounds")?;
        components.swap(index, target);
        write_pack_json(&dir, &pack)?;
        Ok(target)
    }

    pub fn remove_component(&self, instance: &Instance, index: usize) -> Result<()> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        ensure!(index < components.len(), "Component index out of bounds");
        let entry = &components[index];
        let uid = entry["uid"].as_str().unwrap_or_default().to_owned();
        let important =
            uid == "net.minecraft" || entry["important"].as_bool() == Some(true);
        ensure!(!important, "Minecraft component cannot be removed");

        components.remove(index);
        write_pack_json(&dir, &pack)?;

        if is_instance_id(&uid) {
            let patch_path = dir.join("patches").join(format!("{uid}.json"));
            if let Some(patch) = read_patch_value(&patch_path) {
                for group in ["jarMods", "mainJar"] {
                    if let Some(val) = patch.get(group) {
                        let items: Vec<&Value> = match val {
                            Value::Array(arr) => arr.iter().collect(),
                            Value::Object(_) => vec![val],
                            _ => Vec::new(),
                        };
                        for item in items {
                            if let Some(fname) = item["MMC-filename"].as_str()
                                && is_instance_id(fname)
                            {
                                let _ = fs::remove_file(dir.join("jarmods").join(fname));
                            }
                        }
                    }
                }
                for key in ["+agents", "agents"] {
                    if let Some(items) = patch.get(key).and_then(Value::as_array) {
                        for item in items {
                            let lib = item.get("library").unwrap_or(item);
                            if let Some(fname) = lib["MMC-filename"]
                                .as_str()
                                .or_else(|| lib["filename"].as_str())
                                && is_instance_id(fname)
                            {
                                let _ = fs::remove_file(dir.join("agents").join(fname));
                            }
                        }
                    }
                }
                let _ = fs::remove_file(&patch_path);
            }
        }
        Ok(())
    }

    pub fn customize_component(&self, instance: &Instance, index: usize) -> Result<PathBuf> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array().context("Missing components")?;
        let entry = components.get(index).context("Component index out of bounds")?;
        let uid = entry["uid"].as_str().context("Missing component uid")?;
        ensure!(
            REVERTIBLE_META_UIDS.contains(&uid),
            "Component {uid} cannot be customized"
        );
        let version = entry["version"]
            .as_str()
            .or_else(|| entry["cachedVersion"].as_str())
            .unwrap_or_default();
        let patches_dir = dir.join("patches");
        fs::create_dir_all(&patches_dir)?;
        let patch_path = patches_dir.join(format!("{uid}.json"));
        ensure!(!patch_path.exists(), "Patch file already exists for {uid}");

        let name = entry["cachedName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| friendly_component_name(uid));

        let patch_value = if !version.is_empty() {
            MetaClient::with_cache(&self.root, false)
                .fetch_component_raw(uid, version)
                .unwrap_or_else(|_| {
                    json!({
                        "formatVersion": 1,
                        "name": name,
                        "uid": uid,
                        "version": version,
                    })
                })
        } else {
            json!({
                "formatVersion": 1,
                "name": name,
                "uid": uid,
                "version": version,
            })
        };
        write_atomic(&patch_path, &serde_json::to_vec_pretty(&patch_value)?)?;
        Ok(patch_path)
    }

    pub fn revert_component(&self, instance: &Instance, index: usize) -> Result<()> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array().context("Missing components")?;
        let entry = components.get(index).context("Component index out of bounds")?;
        let uid = entry["uid"].as_str().context("Missing component uid")?;
        ensure!(
            REVERTIBLE_META_UIDS.contains(&uid),
            "Component {uid} has no upstream metadata to revert to"
        );
        let patch_path = dir.join("patches").join(format!("{uid}.json"));
        ensure!(patch_path.is_file(), "Component {uid} is not customized");
        fs::remove_file(&patch_path).with_context(|| format!("Remove {}", patch_path.display()))?;
        Ok(())
    }

    pub fn set_component_version(
        &self,
        instance: &Instance,
        uid: &str,
        version: &str,
        automatic_java_switch: bool,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        let mut found = false;
        for entry in components.iter_mut() {
            if entry["uid"].as_str() == Some(uid) {
                let obj = entry.as_object_mut().context("Invalid component object")?;
                for field in [
                    "cachedVersion",
                    "cachedName",
                    "cachedRequires",
                    "cachedConflicts",
                    "cachedVolatile",
                ] {
                    obj.remove(field);
                }
                obj.insert("version".into(), json!(version));
                found = true;
                break;
            }
        }
        if !found {
            components.push(json!({
                "uid": uid,
                "version": version,
            }));
        }
        write_pack_json(&dir, &pack)?;
        if uid == "net.minecraft" {
            let mut config = read_config(&dir)?;
            config.set("UseLatestMinecraftVersion", "false");
            if automatic_java_switch && config.enabled("AutomaticJava") && config.enabled("OverrideJavaLocation") {
                config.set("OverrideJavaLocation", "false");
                config.set("JavaPath", "");
            }
            write_atomic(&dir.join("instance.cfg"), (config.lines.join("\n") + "\n").as_bytes())?;
        }
        Ok(())
    }

    /// Installs or updates a mod loader after any UI conflict resolution has already completed.
    pub fn install_loader_component_allowing_conflicts(
        &self,
        instance: &Instance,
        uid: &str,
        version: &str,
    ) -> Result<()> {
        ensure!(ALL_LOADER_UIDS.contains(&uid), "Unsupported loader {uid}");
        ensure!(!version.trim().is_empty(), "Specify a loader version");
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;

        if let Some(entry) = components
            .iter_mut()
            .find(|c| c["uid"].as_str() == Some(uid))
            .and_then(Value::as_object_mut)
        {
            for field in [
                "cachedVersion",
                "cachedName",
                "cachedRequires",
                "cachedConflicts",
                "cachedVolatile",
            ] {
                entry.remove(field);
            }
            entry.insert("version".into(), json!(version));
            entry.remove("disabled");
            entry.remove("dependencyOnly");
        } else {
            components.push(json!({
                "uid": uid,
                "version": version,
            }));
        }
        write_pack_json(&dir, &pack)?;
        Ok(())
    }

    pub fn add_empty_component(&self, instance: &Instance, uid: &str, name: &str) -> Result<()> {
        let uid = uid.trim();
        let name = name.trim();
        ensure!(!uid.is_empty(), "Component UID cannot be empty");
        ensure!(is_instance_id(uid), "Component UID contains invalid characters");
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        ensure!(
            !components.iter().any(|c| c["uid"].as_str() == Some(uid)),
            "Component with UID {uid} already exists in this instance"
        );
        let display_name = if name.is_empty() { uid } else { name };
        let patches_dir = dir.join("patches");
        fs::create_dir_all(&patches_dir)?;
        let patch = json!({
            "formatVersion": 1,
            "name": display_name,
            "uid": uid,
            "version": "1.0.0",
        });
        write_atomic(
            &patches_dir.join(format!("{uid}.json")),
            &serde_json::to_vec_pretty(&patch)?,
        )?;
        components.push(json!({
            "uid": uid,
            "cachedName": display_name,
            "cachedVersion": "1.0.0",
        }));
        write_pack_json(&dir, &pack)
    }

    pub fn import_component_files(&self, instance: &Instance, files: &[PathBuf]) -> Result<usize> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        let patch_key = |uid: &str| {
            if cfg!(windows) { uid.to_ascii_lowercase() } else { uid.to_owned() }
        };
        let mut existing: HashSet<String> = components
            .iter()
            .filter_map(|c| c["uid"].as_str().map(patch_key))
            .collect();
        let patches_dir = dir.join("patches");
        let staging = tempfile::Builder::new().prefix(".component-import-").tempdir_in(&dir)?;
        let mut pending = Vec::with_capacity(files.len());

        for source in files {
            ensure!(is_file(source), "Missing component file {}", source.display());
            let mut raw = Vec::new();
            File::open(source)?
                .take(MAX_PATCH_BYTES + 1)
                .read_to_end(&mut raw)?;
            ensure!(
                raw.len() as u64 <= MAX_PATCH_BYTES,
                "Component JSON {} is too large",
                source.display()
            );
            let patch: Value = serde_json::from_slice(&raw)
                .with_context(|| format!("Invalid JSON in {}", source.display()))?;
            let uid = patch["uid"]
                .as_str()
                .context("Imported component JSON must define a string \"uid\"")?;
            ensure!(is_instance_id(uid), "Invalid component uid \"{uid}\"");
            ensure!(
                existing.insert(patch_key(uid)),
                "Component \"{uid}\" is already present in this instance"
            );
            let name = patch["name"].as_str().unwrap_or(uid);
            let version = patch["version"].as_str().unwrap_or_default();
            let staged = staging.path().join(format!("component-{}", pending.len()));
            write_atomic(&staged, &raw)?;
            pending.push((staged, patches_dir.join(format!("{uid}.json"))));
            let mut entry = json!({
                "uid": uid,
                "cachedName": name,
            });
            if !version.is_empty() {
                entry["cachedVersion"] = json!(version);
            }
            components.push(entry);
        }

        fs::create_dir_all(&patches_dir)?;
        let mut published = Vec::with_capacity(pending.len());
        let result = (|| {
            for (index, (source, target)) in pending.iter().enumerate() {
                let previous = match fs::symlink_metadata(target) {
                    Ok(metadata) => {
                        ensure!(metadata.is_file(), "Component patch path is not a regular file: {}", target.display());
                        let copy = staging.path().join(format!("previous-{index}"));
                        fs::copy(target, &copy).with_context(|| format!("Back up {}", target.display()))?;
                        #[cfg(unix)]
                        let _ = fs::set_permissions(source, metadata.permissions());
                        Some(copy)
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error).with_context(|| format!("Inspect {}", target.display())),
                };
                fs::rename(source, target).with_context(|| format!("Install {}", target.display()))?;
                published.push((target, previous));
            }
            write_pack_json(&dir, &pack)
        })();
        if let Err(error) = result {
            let mut recovery = Vec::new();
            for (target, previous) in published.into_iter().rev() {
                let restored = match previous {
                    Some(copy) => fs::rename(copy, target),
                    None => fs::remove_file(target),
                };
                if let Err(failure) = restored {
                    recovery.push(format!("{} ({failure})", target.display()));
                }
            }
            if !recovery.is_empty() {
                return Err(error).context(format!(
                    "Could not restore {} after component import failed. Backups are in {}",
                    recovery.join(", "),
                    staging.keep().display(),
                ));
            }
            return Err(error);
        }
        Ok(pending.len())
    }

    pub fn add_java_agents(&self, instance: &Instance, files: &[PathBuf]) -> Result<usize> {
        let _lock = self.lock()?;
        let dir = self.checked_instance(instance)?;
        let mut pack = read_pack_json(&dir)?;
        let components = pack["components"].as_array_mut().context("Missing components")?;
        let agents_dir = dir.join("agents");
        let patches_dir = dir.join("patches");
        fs::create_dir_all(&agents_dir)?;
        fs::create_dir_all(&patches_dir)?;

        let mut added = 0usize;
        for source in files {
            ensure!(is_file(source), "Select a regular .jar agent file");
            let id = Uuid::new_v4().to_string();
            let uid = format!("{AGENT_PREFIX}{id}");
            let filename = format!("{id}.jar");
            let title = source
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Java Agent");
            let display_name = format!("{title} (agent)");
            fs::copy(source, agents_dir.join(&filename))?;
            let patch = json!({
                "formatVersion": 1,
                "name": display_name,
                "uid": uid,
                "+agents": [{
                    "name": format!("custom.agents:{id}:1"),
                    "MMC-hint": "local",
                    "MMC-filename": filename,
                    "MMC-displayname": title,
                }]
            });
            write_atomic(
                &patches_dir.join(format!("{uid}.json")),
                &serde_json::to_vec_pretty(&patch)?,
            )?;
            components.push(json!({
                "uid": uid,
                "cachedName": display_name,
                "cachedVersion": "",
            }));
            added += 1;
        }
        write_pack_json(&dir, &pack)?;
        Ok(added)
    }
}

#[cfg(test)]
mod component_tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    fn test_store_with_instance() -> Result<(tempfile::TempDir, Store, Instance)> {
        let root = tempdir()?;
        let store = Store::new(root.path().to_path_buf())?;
        let instance = store.create("Test", "", "1.20.1", "default")?;
        Ok((root, store, instance))
    }

    #[test]
    fn customize_and_revert_component_lifecycle() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        store.install_loader_component_allowing_conflicts(
            &instance,
            "net.fabricmc.fabric-loader",
            "0.16.10",
        )?;
        let comps = load_instance_components(&instance)?;
        let fabric_idx = comps
            .iter()
            .position(|c| c.uid == "net.fabricmc.fabric-loader")
            .unwrap();
        assert!(comps[fabric_idx].is_customizable());
        assert!(!comps[fabric_idx].is_custom);

        let patch_path = store.customize_component(&instance, fabric_idx)?;
        assert!(patch_path.is_file());
        let custom_comps = load_instance_components(&instance)?;
        assert!(custom_comps[fabric_idx].is_custom);
        assert!(custom_comps[fabric_idx].is_revertible());

        store.revert_component(&instance, fabric_idx)?;
        assert!(!patch_path.exists());
        let reverted = load_instance_components(&instance)?;
        assert!(!reverted[fabric_idx].is_custom);
        Ok(())
    }

    #[test]
    fn move_toggle_and_remove_respect_bounds_and_important_flag() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        store.add_empty_component(&instance, "org.example.custom", "Custom Patch")?;
        let comps = load_instance_components(&instance)?;
        let mc_idx = comps.iter().position(|c| c.uid == "net.minecraft").unwrap();
        let custom_idx = comps
            .iter()
            .position(|c| c.uid == "org.example.custom")
            .unwrap();

        assert!(!comps[mc_idx].is_removable());
        assert!(store.remove_component(&instance, mc_idx).is_err());
        assert!(store.toggle_component_enabled(&instance, mc_idx).is_err());

        assert!(comps[custom_idx].is_removable());
        let now_enabled = store.toggle_component_enabled(&instance, custom_idx)?;
        assert!(!now_enabled);
        let moved_idx = store.move_component(&instance, custom_idx, -1)?;
        assert!(moved_idx < custom_idx);
        store.remove_component(&instance, moved_idx)?;
        assert!(
            load_instance_components(&instance)?
                .iter()
                .all(|c| c.uid != "org.example.custom")
        );
        Ok(())
    }

    #[test]
    fn empty_component_and_import_validate_uids_and_duplicates() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        assert!(store.add_empty_component(&instance, "", "Bad").is_err());
        assert!(
            store
                .add_empty_component(&instance, "net.minecraft", "Duplicate")
                .is_err()
        );
        store.add_empty_component(&instance, "org.test.pack", "My Pack")?;

        let import_dir = tempdir()?;
        let valid_json = import_dir.path().join("extra.json");
        fs::write(
            &valid_json,
            r#"{"formatVersion":1,"uid":"org.test.imported","name":"Imported","version":"2.0"}"#,
        )?;
        let count = store.import_component_files(&instance, std::slice::from_ref(&valid_json))?;
        assert_eq!(count, 1);
        assert!(store.import_component_files(&instance, &[valid_json]).is_err());
        Ok(())
    }

    #[test]
    fn component_import_restores_patches_when_a_later_input_fails() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        let incoming = tempdir()?;
        let first = incoming.path().join("first.json");
        let second = incoming.path().join("second.json");
        let files = [first, second];
        fs::write(&files[0], br#"{"uid":"org.example.first","name":"First"}"#)?;
        fs::write(&files[1], b"invalid JSON")?;
        let profile = fs::read(instance.path.join(PACK))?;
        let patches = instance.path.join("patches");
        fs::create_dir_all(&patches)?;
        let existing = patches.join("org.example.first.json");
        fs::write(&existing, b"previous unlisted contents")?;
        assert!(store.import_component_files(&instance, &files).is_err());
        assert_eq!(fs::read(&existing)?, b"previous unlisted contents");
        assert_eq!(fs::read(instance.path.join(PACK))?, profile);

        fs::write(&files[1], br#"{"uid":"org.example.second","name":"Second"}"#)?;
        let blocked = patches.join("org.example.second.json");
        fs::create_dir(&blocked)?;
        assert!(store.import_component_files(&instance, &files).is_err());
        assert_eq!(fs::read(&existing)?, b"previous unlisted contents");
        assert_eq!(fs::read(instance.path.join(PACK))?, profile);

        fs::remove_dir(&blocked)?;
        assert_eq!(store.import_component_files(&instance, &files)?, 2);
        assert_eq!(fs::read(&existing)?, fs::read(&files[0])?);
        assert_eq!(fs::read(&blocked)?, fs::read(&files[1])?);
        Ok(())
    }

    #[test]
    fn listed_components_only_load_flat_patch_filenames() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        store.add_empty_component(&instance, "org.example.valid", "Recognized Patch")?;
        let mut profile = read_pack_json(&instance.path)?;
        profile["components"]
            .as_array_mut()
            .context("Missing components")?
            .push(json!({"uid": "category/example", "cachedName": "Listed Only"}));
        write_pack_json(&instance.path, &profile)?;
        let folder = instance.path.join("patches/category");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("example.json"), br#"{"name":"Nested Patch"}"#)?;

        let components = load_instance_components(&instance)?;
        let flat = components
            .iter()
            .find(|entry| entry.uid == "org.example.valid")
            .context("Missing flat component")?;
        assert!(flat.is_custom);
        let nested = components
            .iter()
            .find(|entry| entry.uid == "category/example")
            .context("Missing displayed nested component")?;
        assert_eq!(nested.name, "Listed Only");
        assert!(nested.patch_path.is_none());
        Ok(())
    }

    #[test]
    fn java_agents_and_replace_jar_emit_expected_launch_artifacts() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        let scratch = tempdir()?;
        let agent_jar = scratch.path().join("my-agent.jar");
        let mut f = File::create(&agent_jar)?;
        f.write_all(b"PK\x03\x04agent")?;

        assert_eq!(store.add_java_agents(&instance, &[agent_jar])?, 1);
        let args = patch_jvm_agent_args(&instance)?;
        assert_eq!(args.len(), 1);
        assert!(args[0].starts_with("-javaagent:"));
        assert!(args[0].contains(".jar"));
        Ok(())
    }

    #[test]
    fn resolves_lwjgl_and_intermediary_in_upstream_component_order() -> Result<()> {
        let (_root, store, _) = test_store_with_instance()?;
        let instance = store.create_with_loader(
            "Fabric Pack",
            "",
            "1.21.4",
            "",
            Some(("net.fabricmc.fabric-loader", "0.16.14")),
            None,
        )?;
        let mock_fetch = |uid: &str, ver: &str| {
            let requires = match (uid, ver) {
                ("net.minecraft", _) => vec![crate::services::meta::MetaRequirement {
                    uid: "org.lwjgl3".into(),
                    equals: None,
                    suggests: Some("3.4.3".into()),
                }],
                ("net.fabricmc.fabric-loader", _) => vec![crate::services::meta::MetaRequirement {
                    uid: "net.fabricmc.intermediary".into(),
                    equals: None,
                    suggests: None,
                }],
                _ => Vec::new(),
            };
            Ok(crate::services::meta::MetaComponent {
                format_version: 1,
                name: friendly_component_name(uid).to_owned(),
                uid: uid.to_owned(),
                version: ver.to_owned(),
                release_time: None,
                main_class: None,
                minecraft_arguments: None,
                order: None,
                libraries: Vec::new(),
                traits: if uid == "net.minecraft" { vec!["no-texturepacks".into()] } else { Vec::new() },
                requires,
            })
        };
        let comps = resolve_instance_dependencies_with_fetch(&instance.path, mock_fetch)?;
        assert!(comps);
        let pack = read_pack_json(&instance.path)?;
        let minecraft = pack["components"].as_array().unwrap().iter()
            .find(|entry| entry["uid"] == "net.minecraft").unwrap();
        assert_eq!(minecraft["cachedTraits"], json!({ "version": "1.21.4", "values": ["no-texturepacks"] }));

        let loaded = load_instance_components(&instance)?;
        let summary: Vec<(&str, String, bool)> = loaded
            .iter()
            .map(|c| (c.uid.as_str(), c.version.clone(), c.dependency_only))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("org.lwjgl3", "3.4.3".to_owned(), true),
                ("net.minecraft", "1.21.4".to_owned(), false),
                ("net.fabricmc.intermediary", "1.21.4".to_owned(), true),
                ("net.fabricmc.fabric-loader", "0.16.14".to_owned(), false),
            ]
        );
        // Second pass with identical metadata should be a no-op
        assert!(!resolve_instance_dependencies_with_fetch(
            &instance.path,
            mock_fetch
        )?);
        Ok(())
    }

    #[test]
    fn manually_changing_minecraft_disables_auto_update_and_clears_auto_java() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let fixture = store.create("Fixture", "", "1.20.1", "grass")?;
        for (key, value) in [
            ("UseLatestMinecraftVersion", "true"),
            ("AutomaticJava", "true"),
            ("OverrideJavaLocation", "true"),
            ("JavaPath", "selected-runtime"),
        ] {
            crate::instances::write_config_value(&fixture.path, key, value)?;
        }
        let component = load_instance_components(&fixture)?.remove(0);
        assert_eq!(component.version_display(), "1.20.1 (auto-update)");
        store.set_component_version(&fixture, "net.minecraft", "1.21.1", true)?;
        let config = read_config(&fixture.path)?;
        assert!(!config.enabled("UseLatestMinecraftVersion"));
        assert!(!config.enabled("OverrideJavaLocation"));
        assert_eq!(config.get("JavaPath").as_deref(), Some(""));
        assert_eq!(load_instance_components(&fixture)?.remove(0).version_display(), "1.21.1");
        Ok(())
    }
}
