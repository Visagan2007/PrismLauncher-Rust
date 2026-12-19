use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{
    Instance, Store, component_patch_path, friendly_component_name, is_instance_id,
    is_local_agent_uid, read_component_patch, read_pack_json, write_pack_json,
};
use crate::minecraft::compare_versions;
use crate::services::meta::{MetaClient, MetaComponent, MetaRequirement};

const MAX_RESOLUTION_STATES: usize = 1024;

#[derive(Default)]
pub(super) struct DependencyMetadata {
    pub requires: Vec<MetaRequirement>,
    pub conflicts: Vec<MetaRequirement>,
    volatile: bool,
}

impl DependencyMetadata {
    pub(super) fn from_entry(entry: &Value, patch: Option<&Value>) -> Self {
        if let Some(patch) = patch {
            Self::read(patch, "requires", "conflicts", "volatile")
        } else if entry["cachedVersion"]
            .as_str()
            .is_none_or(|cached| cached == component_version(entry, None) || cached.is_empty())
        {
            Self::read(entry, "cachedRequires", "cachedConflicts", "cachedVolatile")
        } else {
            Self::default()
        }
    }

    fn read(value: &Value, requires: &str, conflicts: &str, volatile: &str) -> Self {
        let requirements = |key: &str| {
            value[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| serde_json::from_value::<MetaRequirement>(item.clone()).ok())
                .filter(|item| !item.uid.is_empty())
                .collect()
        };
        Self {
            requires: requirements(requires),
            conflicts: requirements(conflicts),
            volatile: value[volatile].as_bool().unwrap_or(false),
        }
    }
}

pub(super) fn component_version<'a>(entry: &'a Value, patch: Option<&'a Value>) -> &'a str {
    patch
        .and_then(|patch| patch["version"].as_str())
        .or_else(|| entry["version"].as_str())
        .or_else(|| entry["cachedVersion"].as_str())
        .unwrap_or_default()
}

pub(crate) fn resolve_instance_dependencies(
    store: &Store,
    instance: &Instance,
    reload: bool,
) -> Result<bool> {
    let client = MetaClient::with_cache(&store.root, reload);
    resolve_instance_dependencies_with_fetch(
        store,
        instance,
        |uid, version| client.fetch_component(uid, version),
        |uid, minecraft| {
            let entries = client.fetch_compatible_entries(uid, minecraft)?;
            entries
                .into_iter()
                .max_by(|a, b| {
                    a.recommended
                        .cmp(&b.recommended)
                        .then_with(|| compare_versions(&a.version, &b.version))
                })
                .map(|entry| entry.version)
                .with_context(|| {
                    format!("No compatible version of {}", friendly_component_name(uid))
                })
        },
    )
}

pub(super) fn resolve_instance_dependencies_with_fetch(
    store: &Store,
    instance: &Instance,
    mut fetch: impl FnMut(&str, &str) -> Result<MetaComponent>,
    mut recommended: impl FnMut(&str, &str) -> Result<String>,
) -> Result<bool> {
    let directory = store.checked_instance(instance)?;
    let patches_dir = directory.join("patches");
    let original = read_pack_json(&directory)?;
    let mut pack = original.clone();
    let mut patches = HashMap::new();
    let mut metadata = HashMap::new();
    let result = resolve_graph(
        pack["components"]
            .as_array_mut()
            .context("Missing components")?,
        &patches_dir,
        &mut patches,
        &mut metadata,
        &mut fetch,
        &mut recommended,
    );
    if result.is_err() {
        // Keep the user's component selections and publish any metadata we verified for those versions.
        pack = original.clone();
        for entry in pack["components"]
            .as_array_mut()
            .context("Missing components")?
        {
            let uid = entry["uid"].as_str().unwrap_or_default();
            if let Some(component) =
                metadata.get(&(uid.to_owned(), component_version(entry, None).to_owned()))
            {
                cache_metadata(entry, component);
            }
        }
    }
    if pack == original {
        return result.map(|()| false);
    }

    let _lock = store.lock()?;
    let directory = store.checked_instance(instance)?;
    if read_pack_json(&directory)? != original
        || patches
            .iter()
            .any(|(uid, patch)| read_component_patch(&patches_dir, uid).as_ref() != patch.as_ref())
    {
        bail!(
            "The instance components changed while Prism resolved dependencies. Reload the Version page to retry."
        );
    }
    write_pack_json(&directory, &pack)?;
    result.map(|()| true)
}

fn cache_metadata(entry: &mut Value, component: &MetaComponent) {
    if !component.name.is_empty() {
        entry["cachedName"] = json!(component.name);
    }
    entry["cachedVersion"] = json!(component.version);
    entry["cachedRequires"] = json!(component.requires);
    entry["cachedConflicts"] = json!(component.conflicts);
    entry["cachedVolatile"] = json!(component.volatile);
    entry["cachedTraits"] = json!({ "version": component.version, "values": component.traits });
}

fn refresh_metadata(
    entry: &mut Value,
    patches_dir: &Path,
    patches: &mut HashMap<String, Option<Value>>,
    metadata: &mut HashMap<(String, String), MetaComponent>,
    fetch: &mut impl FnMut(&str, &str) -> Result<MetaComponent>,
) -> Result<()> {
    let uid = entry["uid"].as_str().context("Missing component UID")?;
    let patch = patches
        .entry(uid.to_owned())
        .or_insert_with(|| read_component_patch(patches_dir, uid));
    if let Some(patch) = patch {
        let (errors, _) = super::patch_problems(uid, patch);
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        for field in ["requires", "conflicts"] {
            if let Some(value) = patch.get(field) {
                let requirements: Vec<MetaRequirement> = serde_json::from_value(value.clone())
                    .with_context(|| format!("Invalid {field} in component patch {uid}"))?;
                ensure!(
                    requirements.iter().all(|req| is_instance_id(&req.uid)),
                    "Invalid component UID in {field} in patch {uid}"
                );
            }
        }
        return Ok(());
    }
    if super::super::is_local_jar_mod(uid) || is_local_agent_uid(uid) {
        return Ok(());
    }
    ensure!(
        !component_patch_path(patches_dir, uid).is_some_and(|path| path.exists()),
        "Could not read component patch for {uid}"
    );
    let version = component_version(entry, None);
    ensure!(
        !version.is_empty(),
        "{} has no selected version",
        friendly_component_name(uid)
    );
    let key = (uid.to_owned(), version.to_owned());
    let component = match metadata.entry(key) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(slot) => match fetch(uid, version) {
            Ok(component) => slot.insert(component),
            Err(_)
                if entry["cachedVersion"]
                    .as_str()
                    .is_none_or(|cached| cached == version)
                    && entry["cachedRequires"].is_array() =>
            {
                return Ok(());
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Read dependency metadata for {} {version}",
                        friendly_component_name(uid)
                    )
                });
            }
        },
    };
    cache_metadata(entry, component);
    Ok(())
}

struct Node<'a> {
    version: &'a str,
    enabled: bool,
    removable: bool,
    custom: bool,
    automatic: bool,
    follows_recommendation: bool,
    dependencies: DependencyMetadata,
}

fn graph_nodes<'a>(
    entries: &'a [Value],
    patches: &'a HashMap<String, Option<Value>>,
) -> Result<HashMap<&'a str, Node<'a>>> {
    let mut graph = HashMap::with_capacity(entries.len());
    for entry in entries {
        let uid = entry["uid"].as_str().context("Missing component UID")?;
        ensure!(is_instance_id(uid), "Invalid component UID {uid}");
        let patch = patches.get(uid).and_then(Option::as_ref);
        let dependencies = DependencyMetadata::from_entry(entry, patch);
        let version = component_version(entry, patch);
        let automatic = entry["dependencyOnly"].as_bool() == Some(true);
        let enabled = entry["disabled"].as_bool() != Some(true);
        let removable = automatic
            && enabled
            && dependencies.volatile
            && entry["important"].as_bool() != Some(true)
            && uid != "net.minecraft"
            && patch.is_none();
        ensure!(
            graph
                .insert(
                    uid,
                    Node {
                        version,
                        enabled,
                        removable,
                        custom: patch.is_some(),
                        automatic,
                        follows_recommendation: automatic
                            && patch.is_none()
                            && entry["cachedRecommendation"].as_str() == Some(version),
                        dependencies,
                    }
                )
                .is_none(),
            "The instance has multiple {uid} components"
        );
    }
    Ok(graph)
}

fn unused_volatile<'a>(graph: &'a HashMap<&'a str, Node<'_>>) -> HashSet<&'a str> {
    let mut pending: Vec<_> = graph
        .iter()
        .filter_map(|(&uid, node)| (!node.removable).then_some(uid))
        .collect();
    let mut reachable = HashSet::new();
    while let Some(uid) = pending.pop() {
        if reachable.insert(uid)
            && let Some(node) = graph.get(uid).filter(|node| node.enabled)
        {
            pending.extend(
                node.dependencies
                    .requires
                    .iter()
                    .map(|requirement| requirement.uid.as_str()),
            );
        }
    }
    graph
        .iter()
        .filter_map(|(&uid, node)| (node.removable && !reachable.contains(uid)).then_some(uid))
        .collect()
}

#[derive(Default)]
struct Choice<'a> {
    owner: &'a str,
    exact: Option<(&'a str, &'a str, bool)>,
    suggestion: Option<&'a str>,
}

fn gather_requirements<'a>(
    entries: &'a [Value],
    graph: &'a HashMap<&'a str, Node<'_>>,
    issues: &mut Vec<String>,
) -> Result<BTreeMap<&'a str, Choice<'a>>> {
    let mut choices = BTreeMap::new();
    for entry in entries {
        let owner = entry["uid"].as_str().context("Missing component UID")?;
        let node = &graph[owner];
        if !node.enabled {
            continue;
        }
        for requirement in &node.dependencies.requires {
            let uid = requirement.uid.as_str();
            ensure!(
                is_instance_id(uid),
                "Invalid dependency UID {uid} in {owner}"
            );
            let choice = choices.entry(uid).or_insert(Choice {
                owner,
                ..Default::default()
            });
            if let Some(exact) = requirement.exact() {
                let explicit = !node.automatic || node.custom;
                if let Some((previous, first, first_explicit)) = choice.exact {
                    if previous != exact {
                        issues.push(format!(
                            "{} requires {} {previous}, but {} requires {exact}",
                            friendly_component_name(first),
                            friendly_component_name(uid),
                            friendly_component_name(owner)
                        ));
                    }
                    if explicit && !first_explicit {
                        choice.exact = Some((exact, owner, true));
                    }
                } else {
                    choice.exact = Some((exact, owner, explicit));
                }
            }
            if let Some(version) = requirement.suggestion()
                && choice
                    .suggestion
                    .is_none_or(|previous| compare_versions(previous, version).is_lt())
            {
                choice.suggestion = Some(version);
            }
        }
    }
    Ok(choices)
}

fn fallback_version<'a>(uid: &str, minecraft: &'a str) -> Option<&'a str> {
    match uid {
        "org.lwjgl" => Some("2.9.1"),
        "org.lwjgl3" => Some("3.1.2"),
        "net.fabricmc.intermediary" | "org.quiltmc.hashed" if !minecraft.is_empty() => {
            Some(minecraft)
        }
        _ => None,
    }
}

fn resolve_graph(
    entries: &mut Vec<Value>,
    patches_dir: &Path,
    patches: &mut HashMap<String, Option<Value>>,
    metadata: &mut HashMap<(String, String), MetaComponent>,
    fetch: &mut impl FnMut(&str, &str) -> Result<MetaComponent>,
    recommended: &mut impl FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut recommendation_cache = HashMap::<(String, String), String>::new();
    loop {
        let state: Vec<_> = entries
            .iter()
            .map(|entry| {
                (
                    entry["uid"].as_str().unwrap_or_default().to_owned(),
                    component_version(entry, None).to_owned(),
                )
            })
            .collect();
        ensure!(
            seen.len() < MAX_RESOLUTION_STATES && seen.insert(state),
            "Component dependency resolution did not converge"
        );
        let mut metadata_errors = Vec::new();
        for entry in entries
            .iter_mut()
            .filter(|entry| entry["disabled"].as_bool() != Some(true))
        {
            if let Err(error) = refresh_metadata(entry, patches_dir, patches, metadata, fetch) {
                metadata_errors.push(format!("{error:#}"));
            }
        }
        ensure!(metadata_errors.is_empty(), "{}", metadata_errors.join("\n"));
        let graph = graph_nodes(entries, patches)?;
        let unused = unused_volatile(&graph);
        if !unused.is_empty() {
            let unused: HashSet<_> = unused.into_iter().map(ToOwned::to_owned).collect();
            entries.retain(|entry| {
                !entry["uid"]
                    .as_str()
                    .is_some_and(|uid| unused.contains(uid))
            });
            continue;
        }

        let mut issues = Vec::new();
        let choices = gather_requirements(entries, &graph, &mut issues)?;
        let minecraft = graph
            .get("net.minecraft")
            .filter(|node| node.enabled)
            .map_or("", |node| node.version);
        let mut updates = Vec::new();
        for (uid, choice) in choices {
            let exact = choice.exact.map(|(version, _, _)| version);
            let preferred = exact
                .or(choice.suggestion)
                .or_else(|| fallback_version(uid, minecraft));
            let existing = graph.get(uid);
            if let Some(node) = existing {
                if !node.enabled {
                    issues.push(format!(
                        "{} requires {} which is disabled",
                        friendly_component_name(choice.owner),
                        friendly_component_name(uid)
                    ));
                    continue;
                }
                if let Some(exact) = exact.filter(|version| *version != node.version) {
                    if !node.automatic || node.custom {
                        issues.push(format!(
                            "{} requires {} {exact}, but {} is selected",
                            friendly_component_name(choice.owner),
                            friendly_component_name(uid),
                            node.version
                        ));
                        continue;
                    }
                } else if !node.follows_recommendation {
                    continue;
                }
            }
            let version = if let Some(version) = preferred {
                version.to_owned()
            } else {
                let key = (uid.to_owned(), minecraft.to_owned());
                match recommendation_cache.entry(key) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let version = match recommended(uid, minecraft) {
                            Ok(version) => version,
                            Err(_) if existing.is_some() => continue,
                            Err(error) => return Err(error),
                        };
                        ensure!(
                            !version.is_empty(),
                            "{} has no recommended version",
                            friendly_component_name(uid)
                        );
                        entry.insert(version).clone()
                    }
                }
            };
            if existing.is_none_or(|node| node.version != version) {
                updates.push((uid.to_owned(), choice.owner.to_owned(), version));
            }
        }
        if updates.is_empty() {
            ensure!(issues.is_empty(), "{}", issues.join("\n"));
            let graph = graph
                .iter()
                .filter(|(_, node)| node.enabled)
                .map(|(&uid, node)| (uid, node.dependencies.requires.as_slice()))
                .collect();
            let mut cycles: Vec<_> = blocked_by_cycle(&graph).into_iter().collect();
            cycles.sort_unstable();
            ensure!(
                cycles.is_empty(),
                "Dependency cycle affects {}",
                cycles.join(", ")
            );
            return Ok(());
        }
        for (uid, owner, version) in updates {
            if let Some(entry) = entries.iter_mut().find(|entry| entry["uid"] == uid) {
                entry["version"] = json!(version);
                entry["cachedRecommendation"] = json!(version);
            } else {
                let index = entries
                    .iter()
                    .position(|entry| entry["uid"] == owner)
                    .unwrap_or(entries.len());
                entries.insert(index, json!({"uid":uid, "version":version, "dependencyOnly":true, "cachedRecommendation":version}));
            }
        }
    }
}

/// Remove nodes whose dependencies can all be resolved without crossing a cycle.
pub(super) fn blocked_by_cycle<'a>(
    graph: &HashMap<&'a str, &[MetaRequirement]>,
) -> HashSet<&'a str> {
    let mut counts = HashMap::new();
    let mut dependents = HashMap::<&str, Vec<&str>>::new();
    let mut ready = VecDeque::new();
    for (&uid, requirements) in graph {
        let count = requirements
            .iter()
            .filter(|requirement| graph.contains_key(requirement.uid.as_str()))
            .inspect(|requirement| {
                dependents
                    .entry(requirement.uid.as_str())
                    .or_default()
                    .push(uid)
            })
            .count();
        counts.insert(uid, count);
        if count == 0 {
            ready.push_back(uid);
        }
    }
    while let Some(uid) = ready.pop_front() {
        if let Some(owners) = dependents.get(uid) {
            for owner in owners {
                if let Some(count) = counts.get_mut(owner) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push_back(owner);
                    }
                }
            }
        }
    }
    counts
        .into_iter()
        .filter_map(|(uid, count)| (count > 0).then_some(uid))
        .collect()
}

#[cfg(test)]
mod tests;
