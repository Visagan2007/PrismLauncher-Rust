use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Instance, PACK, Store, is_file, is_instance_id, read_config, write_atomic};
use crate::services::meta::MetaClient;
mod dependencies;
pub(crate) use dependencies::resolve_instance_dependencies;
use dependencies::{DependencyMetadata, blocked_by_cycle, component_version};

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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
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
        // A local patch overrides the resolved metadata until Revert. The
        // underlying version is still selectable when the UID has a catalogue.
        REVERTIBLE_META_UIDS.contains(&self.uid.as_str())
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
    let raw = super::linked_copy::read_profile(&path)?.context("Instance component profile (mmc-pack.json) is missing")?;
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
    let mut patch = read_patch_value(&component_patch_path(patches_dir, uid)?)?;
    normalize_legacy_component(&mut patch);
    Some(patch)
}

pub(crate) fn component_uid(patch: &Value) -> Option<&str> {
    patch.get("uid").or_else(|| patch.get("fileId"))?.as_str()
}

/// Normalize OneSix aliases for launch and dependency resolution without rewriting user patches.
pub(crate) fn normalize_legacy_component(patch: &mut Value) {
    if patch.get("uid").is_none() && let Some(uid) = component_uid(patch) {
        patch["uid"] = json!(uid);
    }
    if let Some(version) = patch["mcVersion"].as_str().filter(|version| !version.is_empty()) {
        // Upstream's RequireSet uses the UID as its key. An explicit requirement wins.
        let minecraft = json!({"uid": "net.minecraft", "equals": version});
        if let Some(requires) = patch.get_mut("requires") {
            if let Some(entries) = requires.as_array_mut()
                && !entries.iter().any(|entry| entry["uid"] == "net.minecraft")
            {
                entries.push(minecraft);
            }
        } else {
            patch["requires"] = json!([minecraft]);
        }
    }
}

pub(crate) fn component_asset_index(patch: &Value) -> Option<Value> {
    patch.get("assetIndex").cloned().or_else(|| {
        let id = patch["assets"].as_str().filter(|id| !id.is_empty())?;
        Some(json!({"id": id}))
    })
}

pub(crate) fn component_main_jar(patch: &Value) -> Option<Value> {
    if let Some(main) = patch.get("mainJar") {
        return Some(main.clone());
    }
    let id = patch["id"].as_str().filter(|id| !id.is_empty())?;
    let client = patch["downloads"].get("client")?;
    Some(json!({
        "name": format!("com.mojang:minecraft:{id}:client"),
        "downloads": {"artifact": client}
    }))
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
    let mut active_versions = BTreeMap::new();
    let mut patches = BTreeMap::new();
    let mut graph_metadata = BTreeMap::new();
    let mut duplicate_uids = HashSet::new();
    let mut enabled_loaders = Vec::new();

    for entry in arr {
        let uid = entry["uid"].as_str().unwrap_or_default();
        let patch = read_component_patch(&patches_dir, uid);
        graph_metadata.insert(uid, DependencyMetadata::from_entry(entry, patch.as_ref()));
        let enabled = entry["disabled"].as_bool() != Some(true);
        if enabled && !uid.is_empty() {
            let version = component_version(entry, patch.as_ref());
            if active_versions.insert(uid, (version.to_owned(), patch.is_some())).is_some() {
                duplicate_uids.insert(uid);
            }
            if ALL_LOADER_UIDS.contains(&uid) {
                enabled_loaders.push(uid);
            }
            if uid == "net.minecraft" {
                mc_version = version.to_owned();
            }
        }
        patches.insert(uid, patch);
    }
    let active_graph = active_versions.keys().map(|&uid| (uid, graph_metadata[uid].requires.as_slice())).collect();
    let cycles = blocked_by_cycle(&active_graph);
    let mut exact_versions = BTreeMap::<&str, HashSet<&str>>::new();
    for uid in active_versions.keys() {
        for req in &graph_metadata[uid].requires {
            if let Some(version) = req.exact() {
                exact_versions.entry(&req.uid).or_default().insert(version);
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
        let patch_value = patches[uid.as_str()].as_ref();
        let patch_exists = patch_candidate.as_ref().is_some_and(|path| path.exists());
        let patch_path = patch_candidate.filter(|_| patch_value.is_some());
        let is_custom = patch_path.is_some();

        let version = component_version(entry, patch_value).to_owned();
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

        let dependencies = &graph_metadata[uid.as_str()];
        let requires = dependencies.requires.iter().map(|req| {
            (req.uid.clone(), req.exact().or(req.suggestion()).map(ToOwned::to_owned))
        }).collect();

        let mut problems = Vec::new();
        let mut severity = ComponentSeverity::Good;

        if enabled {
            if duplicate_uids.contains(uid.as_str()) {
                severity = ComponentSeverity::Bad;
                problems.push("Multiple copies of this component are enabled.".into());
            }
            if let Some(patch) = patch_value {
                let (errors, warnings) = patch_problems(&uid, patch);
                if !errors.is_empty() {
                    severity = ComponentSeverity::Bad;
                } else if !warnings.is_empty() {
                    severity = severity.max(ComponentSeverity::Yellow);
                }
                problems.extend(errors);
                problems.extend(warnings);
            } else if patch_exists {
                severity = ComponentSeverity::Bad;
                problems.push(format!("Could not read component patch patches/{uid}.json."));
            }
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
            if cycles.contains(uid.as_str()) {
                severity = ComponentSeverity::Bad;
                problems.push("A dependency cycle prevents resolution of this component.".into());
            }
            for req in &dependencies.requires {
                let name = friendly_component_name(&req.uid);
                if req.exact().is_some() && exact_versions.get(req.uid.as_str()).is_some_and(|versions| versions.len() > 1) {
                    severity = ComponentSeverity::Bad;
                    problems.push(format!("Enabled components require conflicting versions of {name}."));
                }
                match active_versions.get(req.uid.as_str()) {
                    None => {
                        severity = ComponentSeverity::Bad;
                        problems.push(format!(
                            "Requires component {} which is missing or disabled.",
                            name
                        ));
                    }
                    Some((actual, _)) => {
                        if let Some(required) = req.exact().filter(|required| *required != actual) {
                            severity = ComponentSeverity::Bad;
                            problems.push(format!("Requires {name} {required}, found {actual}."));
                        } else if let Some(suggested) = req.suggestion().filter(|suggested| *suggested != actual) {
                            severity = severity.max(ComponentSeverity::Yellow);
                            problems.push(format!("Suggests {name} {suggested}, found {actual}."));
                        }
                    }
                }
            }
            for conflict in &dependencies.conflicts {
                if active_versions.get(conflict.uid.as_str()).is_some_and(|(_, custom)| !custom) {
                    severity = severity.max(ComponentSeverity::Yellow);
                    problems.push(format!("{} and {} are known to conflict.", name, friendly_component_name(&conflict.uid)));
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
    propagate_dependency_problems(&mut result);
    Ok(result)
}

fn propagate_dependency_problems(components: &mut [ProfileComponent]) {
    let indexes: BTreeMap<_, _> = components.iter().enumerate()
        .filter(|(_, component)| component.enabled)
        .map(|(index, component)| (component.uid.clone(), index)).collect();
    let mut dependents = vec![Vec::new(); components.len()];
    for &index in indexes.values() {
        for (uid, _) in &components[index].requires {
            if let Some(&dependency) = indexes.get(uid) {
                dependents[dependency].push(index);
            }
        }
    }
    let mut pending: Vec<_> = indexes.values().copied().filter(|&index| {
        components[index].severity != ComponentSeverity::Good
    }).collect();
    while let Some(index) = pending.pop() {
        for &owner in &dependents[index] {
            if components[owner].severity < components[index].severity {
                components[owner].severity = components[index].severity;
                pending.push(owner);
            }
        }
    }
    for (index, owners) in dependents.into_iter().enumerate() {
        if components[index].severity != ComponentSeverity::Good {
            let message = format!("Dependency {} has reported issues.", components[index].name);
            for owner in owners {
                if owner != index && !components[owner].problems.contains(&message) {
                    components[owner].problems.push(message.clone());
                }
            }
        }
    }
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
    pub maven_files: Vec<Value>,
    pub mods: Vec<Value>,
    pub minecraft_version: Option<String>,
    pub minecraft_type: Option<String>,
    pub assets: Option<Value>,
    pub warnings: Vec<String>,
    pub main_jar: Option<PatchJar>,
    pub jar_mods: Vec<PatchJar>,
}

#[derive(Clone, Debug)]
pub(crate) enum PatchJar {
    Local(PathBuf),
    Library { definition: Value, local_root: PathBuf },
}

fn patch_problems(uid: &str, patch: &Value) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if !patch.is_object() {
        errors.push(format!("Component {uid} must be a JSON object."));
        return (errors, warnings);
    }
    if let Some(version) = patch.get("formatVersion")
        && !matches!(version.as_i64(), Some(0 | 1))
    {
        errors.push(format!("Component {uid} has an unsupported formatVersion."));
    }
    if let Some(identity) = patch.get("uid").or_else(|| patch.get("fileId"))
        && identity.as_str() != Some(uid)
    {
        errors.push(format!("Component {uid} does not match the UID in its patch file."));
    }
    if let Some(version) = patch.get("minimumLauncherVersion") {
        match version.as_i64() {
            Some(version) if version > 18 => warnings.push(format!(
                "Component {uid} requires launcher format {version}. This launcher supports format 18."
            )),
            Some(_) => {}
            None => errors.push(format!("Component {uid} has an invalid minimumLauncherVersion.")),
        }
    }
    for key in ["tweakers", "-libraries", "-tweakers", "-minecraftArguments", "+minecraftArguments"] {
        if patch.get(key).is_some() {
            errors.push(format!("Component {uid} uses the unsupported field {key}."));
        }
    }
    if patch.get("libraries").is_some() && patch.get("+libraries").is_some() {
        warnings.push(format!("Component {uid} uses both libraries and +libraries."));
    }
    for key in ["libraries", "+libraries", "mavenFiles", "mods", "+mods", "jarMods", "+jarMods", "+agents", "agents"] {
        if let Some(value) = patch.get(key)
            && !value.as_array().is_some_and(|entries| entries.iter().all(Value::is_object))
        {
            errors.push(format!("Component {uid} requires an array of objects for {key}."));
        }
    }
    for key in ["+tweakers", "+traits", "+jvmArgs"] {
        if let Some(value) = patch.get(key)
            && !value.as_array().is_some_and(|entries| entries.iter().all(Value::is_string))
        {
            errors.push(format!("Component {uid} requires an array of strings for {key}."));
        }
    }
    if let Some(main_jar) = patch.get("mainJar")
        && !main_jar.is_object()
    {
        errors.push(format!("Component {uid} requires an object for mainJar."));
    } else if patch.get("mainJar").is_none() && patch["id"].as_str().is_some_and(|id| !id.is_empty())
        && !patch["downloads"]["client"].is_object()
    {
        errors.push(format!("Component {uid} is missing its Minecraft client download."));
    }
    (errors, warnings)
}

/// Collects enabled component overrides from `patches/<uid>.json` in component order.
#[cfg(test)]
pub(crate) fn resolve_component_patch_overrides(
    instance: &Instance,
) -> Result<ComponentPatchOverrides> {
    resolve_local_patches(instance).map(|(overrides, _)| overrides)
}

#[cfg(test)]
fn resolve_local_patches(instance: &Instance) -> Result<(ComponentPatchOverrides, PatchJvmArguments)> {
    let mut out = ComponentPatchOverrides::default();
    let mut jvm = PatchJvmArguments::default();
    let pack = read_pack_json(&instance.path)?;
    for entry in pack["components"].as_array().into_iter().flatten() {
        if entry["disabled"] == true {
            continue;
        }
        if let Some(uid) = entry["uid"].as_str()
            && let Some(patch) = enabled_component_patch(instance, uid)?
        {
            apply_component_patch(instance, uid, &patch, &mut out, &mut jvm)?;
        }
    }
    Ok((out, jvm))
}

pub(crate) fn enabled_component_patch(instance: &Instance, uid: &str) -> Result<Option<Value>> {
    let dir = instance.path.join("patches");
    let path = component_patch_path(&dir, uid).context("Invalid component UID in instance profile")?;
    if let Some(patch) = read_component_patch(&dir, uid) {
        return Ok(Some(patch));
    }
    ensure!(!super::is_local_jar_mod(uid), "Read jar mod component {uid}: the patch file is missing or invalid");
    ensure!(!path.exists(), "Read component patch at {}", path.display());
    Ok(None)
}

/// Apply a local or catalog version file in pack order. Keep JVM additions and
/// profile overrides on the same snapshot so they cannot disagree mid-launch.
pub(crate) fn apply_component_patch(
    instance: &Instance,
    uid: &str,
    patch: &Value,
    out: &mut ComponentPatchOverrides,
    args: &mut PatchJvmArguments,
) -> Result<()> {
    let (errors, warnings) = patch_problems(uid, patch);
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    out.warnings.extend(warnings);
    collect_component_jars(instance, uid, patch, out)?;
    if uid == "net.minecraft" {
        out.minecraft_version = patch["version"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
        out.minecraft_type = patch["type"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
        out.assets = component_asset_index(patch);
    }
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
    if let Some(files) = patch["mavenFiles"].as_array() {
        out.maven_files.extend(files.iter().cloned());
    }
    for key in ["mods", "+mods"] {
        if let Some(mods) = patch[key].as_array() {
            out.mods.extend(mods.iter().cloned());
        }
    }
    let agents_dir = instance.path.join("agents");
    for key in ["+agents", "agents"] {
        if let Some(agent_list) = patch.get(key).and_then(Value::as_array) {
            for agent in agent_list {
                let lib = agent.get("library").unwrap_or(agent);
                let mut library = lib.clone();
                let filename = lib["MMC-filename"]
                    .as_str()
                    .or_else(|| lib["filename"].as_str());
                // Pre-parity Rust profiles stored their local agents under agents/.
                let in_agents_dir = filename.is_some_and(|name| {
                    is_instance_id(name) && is_file(&agents_dir.join(name))
                        && !is_file(&instance.path.join("libraries").join(name))
                });
                let local_root = if in_agents_dir {
                    if let Some(filename) = filename {
                        library["MMC-filename"] = filename.into();
                        library["MMC-hint"] = "local".into();
                    }
                    agents_dir.clone()
                } else {
                    instance.path.join("libraries")
                };
                let argument = agent["argument"].as_str().filter(|arg| !arg.is_empty()).map(str::to_owned);
                args.agents.push(PatchAgent { library, argument, local_root });
            }
        }
    }
    if let Some(jvm_args) = patch.get("+jvmArgs").and_then(Value::as_array) {
        for arg in jvm_args {
            if let Some(s) = arg.as_str()
                && !s.is_empty()
            {
                args.extra.push(s.to_owned());
            }
        }
    }
    Ok(())
}

fn collect_component_jars(
    instance: &Instance, uid: &str, patch: &Value, out: &mut ComponentPatchOverrides,
) -> Result<()> {
    let main = component_main_jar(patch);
    let jars = patch.get("jarMods").and_then(Value::as_array);
    let local_mods = instance.path.join("jarmods");
    let legacy = patch["+jarMods"].as_array();
    if super::is_local_jar_mod(uid) && legacy.is_none()
        && main.iter().chain(jars.into_iter().flatten()).all(|jar| jar["MMC-hint"] == "local")
    {
        let resolved = super::resolve_jar_mods(&instance.path, &[uid.to_owned()])?;
        if let Some(path) = resolved.main_jar {
            out.main_jar = Some(PatchJar::Local(path));
        }
        out.jar_mods.extend(resolved.jar_mods.into_iter().map(PatchJar::Local));
        return Ok(());
    }
    if let Some(main) = main {
        let local_root = if super::is_local_jar_mod(uid) { local_mods.clone() } else { instance.path.join("libraries") };
        out.main_jar = Some(PatchJar::Library { definition: main, local_root });
    }
    if let Some(jars) = jars {
        for jar in jars {
            if jar["MMC-hint"] == "local"
                && let Some(name) = jar["MMC-filename"].as_str()
                && is_instance_id(name)
                && (name.ends_with(".disabled")
                    || !is_file(&local_mods.join(name)) && is_file(&local_mods.join(format!("{name}.disabled"))))
            {
                continue;
            }
            out.jar_mods.push(PatchJar::Library { definition: jar.clone(), local_root: local_mods.clone() });
        }
    } else if let Some(legacy) = legacy {
        for jar in legacy {
            let name = jar["name"].as_str().filter(|name| is_instance_id(name))
                .with_context(|| format!("Component {uid} has an invalid legacy jar mod filename"))?;
            if name.ends_with(".disabled")
                || !is_file(&local_mods.join(name)) && is_file(&local_mods.join(format!("{name}.disabled")))
            {
                continue;
            }
            out.jar_mods.push(PatchJar::Library {
                definition: serde_json::json!({"MMC-hint": "local", "MMC-filename": name}),
                local_root: local_mods.clone(),
            });
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct PatchJvmArguments {
    pub(crate) extra: Vec<String>,
    pub(crate) agents: Vec<PatchAgent>,
}

pub(crate) struct PatchAgent {
    pub(crate) library: Value,
    pub(crate) argument: Option<String>,
    pub(crate) local_root: PathBuf,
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
                if uid == super::jarmods::CUSTOM_JAR && patch["mainJar"]["name"] == "custom:customjar:1"
                    && super::is_directory(&dir.join("libraries"))
                {
                    let _ = fs::remove_file(dir.join("libraries").join(super::jarmods::CUSTOM_FILENAME));
                }
                for group in ["jarMods", "mainJar"] {
                    if group == "mainJar" && uid == super::jarmods::CUSTOM_JAR {
                        continue;
                    }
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
                                let library = dir.join("libraries").join(fname);
                                if let Some(id) = uid.strip_prefix(AGENT_PREFIX)
                                    && fname == format!("{id}.jar")
                                    && super::is_directory(&dir.join("libraries")) && is_file(&library)
                                {
                                    let _ = fs::remove_file(library);
                                } else if super::is_directory(&dir.join("agents")) {
                                    let _ = fs::remove_file(dir.join("agents").join(fname));
                                }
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
                    "cachedRecommendation",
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
                "cachedRecommendation",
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
            "version": "1",
        });
        write_atomic(
            &patches_dir.join(format!("{uid}.json")),
            &serde_json::to_vec_pretty(&patch)?,
        )?;
        components.push(json!({
            "uid": uid,
            "cachedName": display_name,
            "cachedVersion": "1",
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
            let uid = component_uid(&patch)
                .context("Imported component JSON must define a string \"uid\" or \"fileId\"")?;
            ensure!(
                is_instance_id(uid) && uid.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                }),
                "Invalid component uid \"{uid}\""
            );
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
        let agents_dir = dir.join("libraries");
        let patches_dir = dir.join("patches");
        fs::create_dir_all(&agents_dir)?;
        fs::create_dir_all(&patches_dir)?;
        ensure!(super::is_directory(&agents_dir) && super::is_directory(&patches_dir), "Invalid agent directory");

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
    use super::dependencies::resolve_instance_dependencies_with_fetch;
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
    fn legacy_component_import_resolves_file_id_and_minecraft_requirement() -> Result<()> {
        let (_root, store, instance) = test_store_with_instance()?;
        let incoming = tempdir()?;
        let source = incoming.path().join("old-format.json");
        let patch = json!({
            "fileId": "org.example.legacy",
            "name": "Legacy",
            "version": "1",
            "mcVersion": "1.19.4",
            "requires": [{"uid": "org.lwjgl3"}]
        });
        let bytes = serde_json::to_vec(&patch)?;
        fs::write(&source, &bytes)?;
        assert_eq!(store.import_component_files(&instance, std::slice::from_ref(&source))?, 1);
        let path = instance.path.join("patches/org.example.legacy.json");
        assert_eq!(fs::read(path)?, bytes);
        let components = load_instance_components(&instance)?;
        let legacy = components.iter().find(|c| c.uid == "org.example.legacy").unwrap();
        assert_eq!(legacy.severity, ComponentSeverity::Bad);
        assert!(legacy.problems.iter().any(|p| p.contains("1.19.4") && p.contains("1.20.1")));
        assert!(legacy.requires.contains(&("org.lwjgl3".into(), None)));
        assert!(legacy.requires.contains(&("net.minecraft".into(), Some("1.19.4".into()))));
        assert!(crate::minecraft::validate_launch_profile(&instance).is_err());
        assert!(store.import_component_files(&instance, std::slice::from_ref(&source)).is_err());

        for invalid in [
            json!({"fileId": "../invalid"}),
            json!({"fileId": "invalid:stream"}),
            json!({"uid": null, "fileId": "valid"}),
        ] {
            fs::write(&source, serde_json::to_vec(&invalid)?)?;
            assert!(store.import_component_files(&instance, std::slice::from_ref(&source)).is_err());
        }
        Ok(())
    }

    #[test]
    fn legacy_minecraft_requirement_preserves_explicit_selection() {
        let mut patch = json!({
            "uid": "modern", "fileId": "old", "mcVersion": "1.7.10",
            "requires": [{"uid": "net.minecraft", "equals": "1.8.9"}]
        });
        let original = patch.clone();
        normalize_legacy_component(&mut patch);
        assert_eq!(patch, original);
    }

    #[test]
    fn legacy_mojang_component_derives_client_and_assets_until_explicitly_overridden() -> Result<()> {
        let (_root, _store, instance) = test_store_with_instance()?;
        let folder = instance.path.join("patches");
        fs::create_dir_all(&folder)?;
        let path = folder.join("net.minecraft.json");
        let client = json!({
            "url": "https://example.invalid/client.jar",
            "sha1": "a".repeat(40),
            "size": 100
        });
        let mut patch = json!({
            "fileId": "net.minecraft", "id": "1.20.1", "assets": "legacy",
            "downloads": {"client": client}
        });
        fs::write(&path, serde_json::to_vec(&patch)?)?;
        let profile = resolve_component_patch_overrides(&instance)?;
        assert_eq!(profile.assets, Some(json!({"id": "legacy"})));
        let Some(PatchJar::Library { definition, .. }) = profile.main_jar else {
            anyhow::bail!("Missing reconstructed main JAR");
        };
        assert_eq!(definition["name"], "com.mojang:minecraft:1.20.1:client");
        assert_eq!(definition["downloads"]["artifact"], client);

        patch["mainJar"] = json!({"name": "org.example:replacement:1"});
        patch["assetIndex"] = json!({"id": "modern", "url": "https://example.invalid/index.json"});
        fs::write(&path, serde_json::to_vec(&patch)?)?;
        let profile = resolve_component_patch_overrides(&instance)?;
        assert_eq!(profile.assets.as_ref(), Some(&patch["assetIndex"]));
        assert!(matches!(profile.main_jar, Some(PatchJar::Library { definition, .. }) if definition == patch["mainJar"]));

        patch.as_object_mut().unwrap().remove("mainJar");
        patch.as_object_mut().unwrap().remove("downloads");
        fs::write(&path, serde_json::to_vec(&patch)?)?;
        assert!(resolve_component_patch_overrides(&instance).is_err());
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
        let args = resolve_local_patches(&instance)?.1.agents;
        assert_eq!(args.len(), 1);
        let libraries = instance.path.join("libraries");
        assert_eq!(args[0].local_root, libraries);
        let name = args[0].library["MMC-filename"].as_str().unwrap();
        let installed = libraries.join(name);
        assert_eq!(fs::read(&installed)?, b"PK\x03\x04agent");
        let legacy = instance.path.join("agents");
        fs::create_dir_all(&legacy)?;
        fs::rename(&installed, legacy.join(name))?;
        assert_eq!(resolve_local_patches(&instance)?.1.agents[0].local_root, legacy);
        fs::rename(legacy.join(name), &installed)?;
        let components = load_instance_components(&instance)?;
        let idx = components.iter().position(|c| is_local_agent_uid(&c.uid)).unwrap();
        store.remove_component(&instance, idx)?;
        assert!(!installed.exists());
        assert!(resolve_local_patches(&instance)?.1.agents.is_empty());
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
                conflicts: Vec::new(),
                volatile: false,
            })
        };
        let recommend = |_: &str, _: &str| anyhow::bail!("Unexpected recommendation lookup");
        let comps = resolve_instance_dependencies_with_fetch(&store, &instance, mock_fetch, recommend)?;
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
            &store, &instance, mock_fetch, recommend,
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
