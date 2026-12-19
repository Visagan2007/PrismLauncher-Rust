use super::*;
use crate::instances::components::{ComponentSeverity, load_instance_components};

fn profile(components: Value) -> Result<(tempfile::TempDir, Store, Instance)> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let instance = store.create("Graph fixture", "", "1.21.4", "grass")?;
    write_pack_json(
        &instance.path,
        &json!({"formatVersion":1, "components":components}),
    )?;
    Ok((temp, store, instance))
}

fn component(uid: &str, version: &str, requires: Value, volatile: bool) -> Result<MetaComponent> {
    Ok(serde_json::from_value(json!({
        "formatVersion":1, "name":uid, "uid":uid, "version":version,
        "requires":requires, "volatile":volatile,
    }))?)
}

fn unexpected_recommendation(uid: &str, _: &str) -> Result<String> {
    bail!("Unexpected recommendation lookup for {uid}")
}

#[test]
fn resolves_deep_dependencies_and_prunes_only_volatile_components() -> Result<()> {
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4"},
        {"uid":"fixture.retained", "version":"1", "dependencyOnly":true},
        {"uid":"fixture.disabled", "version":"1", "disabled":true},
    ]))?;
    let metadata = |uid: &str, version: &str| {
        assert_ne!(uid, "fixture.disabled");
        let next = if uid == "net.minecraft" {
            Some(0)
        } else {
            uid.strip_prefix("fixture.chain.")
                .and_then(|index| index.parse::<u32>().ok())
                .filter(|index| *index < 11)
                .map(|index| index + 1)
        };
        let requires = next.map_or_else(
            || json!([]),
            |index| {
                json!([
                    {"uid":format!("fixture.chain.{index}"), "equals":"1"}
                ])
            },
        );
        component(uid, version, requires, uid.starts_with("fixture.chain."))
    };
    resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        metadata,
        unexpected_recommendation,
    )?;
    let rows = load_instance_components(&instance)?;
    assert_eq!(rows.len(), 15);
    assert_eq!(rows[0].uid, "fixture.chain.11");
    assert_eq!(rows[11].uid, "fixture.chain.0");
    assert!(
        rows.iter()
            .all(|row| row.severity == ComponentSeverity::Good)
    );

    resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        |uid, version| {
            if uid == "net.minecraft" {
                component(uid, version, json!([]), false)
            } else {
                metadata(uid, version)
            }
        },
        unexpected_recommendation,
    )?;
    let rows = load_instance_components(&instance)?;
    assert_eq!(
        rows.iter().map(|row| row.uid.as_str()).collect::<Vec<_>>(),
        ["net.minecraft", "fixture.retained", "fixture.disabled",]
    );
    assert!(rows[0].requires.is_empty());
    Ok(())
}

#[test]
fn recommendations_follow_suggestions_and_preserve_manual_pins() -> Result<()> {
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4"},
        {"uid":"fixture.loader", "version":"1"},
    ]))?;
    let sync = |suggestion: &str| {
        resolve_instance_dependencies_with_fetch(
            &store,
            &instance,
            |uid, version| {
                let requires = match uid {
                    "net.minecraft" => json!([{"uid":"fixture.runtime", "suggests":"1.9"}]),
                    "fixture.loader" => {
                        json!([{"uid":"fixture.runtime", "suggests":suggestion}, {"uid":"fixture.other"}])
                    }
                    _ => json!([]),
                };
                component(uid, version, requires, false)
            },
            |uid, minecraft| {
                assert_eq!((uid, minecraft), ("fixture.other", "1.21.4"));
                Ok("2".to_owned())
            },
        )
    };
    sync("1.10")?;
    assert_eq!(load_instance_components(&instance)?[0].version, "1.10");
    sync("1.20")?;
    assert_eq!(load_instance_components(&instance)?[0].version, "1.20");
    store.set_component_version(&instance, "fixture.runtime", "1.11", false)?;
    sync("1.30")?;
    let rows = load_instance_components(&instance)?;
    assert_eq!(rows[0].version, "1.11");
    assert_eq!(rows[1].severity, ComponentSeverity::Yellow);
    Ok(())
}

#[test]
fn upgrades_exact_dependencies_before_reporting_stale_requirements() -> Result<()> {
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4"},
        {"uid":"fixture.loader", "version":"2"},
        {"uid":"fixture.mappings", "version":"1", "dependencyOnly":true},
    ]))?;
    resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        |uid, version| {
            let requires = match (uid, version) {
                ("fixture.loader", "2") => {
                    json!([{"uid":"fixture.mappings", "equals":"2"}, {"uid":"net.minecraft", "equals":"1.21.4"}])
                }
                ("fixture.mappings", "1") => json!([{"uid":"net.minecraft", "equals":"1.21.3"}]),
                ("fixture.mappings", "2") => json!([{"uid":"net.minecraft", "equals":"1.21.4"}]),
                _ => json!([]),
            };
            component(uid, version, requires, false)
        },
        unexpected_recommendation,
    )?;
    let rows = load_instance_components(&instance)?;
    assert_eq!(rows[2].version, "2");
    assert!(
        rows.iter()
            .all(|row| row.severity == ComponentSeverity::Good)
    );
    Ok(())
}

#[test]
fn reports_conflicts_and_cycles_without_publishing_partial_changes() -> Result<()> {
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4"},
        {"uid":"fixture.first", "version":"1"},
        {"uid":"fixture.second", "version":"1"},
        {"uid":"fixture.opt", "version":"1"},
    ]))?;
    let fixture = |uid: &str, version: &str| {
        let requires = match uid {
            "net.minecraft" => json!([{"uid":"fixture.first"}]),
            "fixture.first" => {
                json!([{"uid":"fixture.second"}, {"uid":"fixture.missing", "equals":"1"}])
            }
            "fixture.second" => {
                json!([{"uid":"fixture.first"}, {"uid":"fixture.missing", "equals":"2"}])
            }
            _ => json!([]),
        };
        let mut metadata = component(uid, version, requires, false)?;
        if uid == "fixture.opt" {
            metadata.conflicts = serde_json::from_value(json!([{"uid":"net.minecraft"}]))?;
        }
        Ok(metadata)
    };
    let error = resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        fixture,
        unexpected_recommendation,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("requires fixture.missing"),
        "{error:#}"
    );
    let rows = load_instance_components(&instance)?;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].severity, ComponentSeverity::Bad);
    assert!(
        rows[1]
            .problems
            .iter()
            .any(|problem| problem.contains("cycle"))
    );
    assert!(
        rows[2]
            .problems
            .iter()
            .any(|problem| problem.contains("conflicting versions"))
    );
    assert_eq!(rows[3].severity, ComponentSeverity::Yellow);
    assert!(
        rows[3]
            .problems
            .iter()
            .any(|problem| problem.contains("known to conflict"))
    );
    Ok(())
}

#[test]
fn retains_matching_cached_metadata_and_rejects_stale_cache() -> Result<()> {
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4", "cachedVersion":"1.21.4", "cachedRequires":[]},
        {"uid":"fixture.retained", "version":"3", "cachedVersion":"3", "cachedRequires":[]},
    ]))?;
    let unavailable = |_: &str, _: &str| bail!("Metadata service unavailable");
    assert!(!resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        unavailable,
        unexpected_recommendation
    )?);

    let mut pack = read_pack_json(&instance.path)?;
    pack["components"][0]["version"] = json!("1.21.5");
    pack["components"][0]["cachedRequires"] = json!([{"uid":"fixture.expired"}]);
    write_pack_json(&instance.path, &pack)?;
    let error = resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        unavailable,
        unexpected_recommendation,
    )
    .unwrap_err();
    assert!(error.to_string().contains("Minecraft 1.21.5"));
    assert_eq!(read_pack_json(&instance.path)?, pack);
    assert!(load_instance_components(&instance)?[0].requires.is_empty());
    Ok(())
}

#[test]
fn preserves_edits_made_during_metadata_resolution() -> Result<()> {
    let (_temp, store, instance) = profile(json!([{"uid":"net.minecraft", "version":"1.21.4"}]))?;
    let mut edited = false;
    let error = resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        |uid, version| {
            if !edited {
                store.set_component_version(&instance, "net.minecraft", "1.21.5", false)?;
                edited = true;
            }
            component(uid, version, json!([]), false)
        },
        unexpected_recommendation,
    )
    .unwrap_err();
    assert!(error.to_string().contains("changed while"));
    assert_eq!(load_instance_components(&instance)?[0].version, "1.21.5");
    Ok(())
}

#[test]
#[ignore = "resolves and reopens a Fabric profile using official Prism metadata"]
fn live_component_graph_matches_cached_graph() -> Result<()> {
    let _server = crate::build_config::EnvVarGuard::remove("PRISM_META_URL");
    let (_temp, store, instance) = profile(json!([
        {"uid":"net.minecraft", "version":"1.21.4"},
        {"uid":"net.fabricmc.fabric-loader", "version":"0.16.14"},
    ]))?;
    assert!(resolve_instance_dependencies(&store, &instance, false)?);
    let rows = load_instance_components(&instance)?;
    assert_eq!(
        rows.iter().map(|row| row.uid.as_str()).collect::<Vec<_>>(),
        [
            "org.lwjgl3",
            "net.minecraft",
            "net.fabricmc.intermediary",
            "net.fabricmc.fabric-loader",
        ]
    );
    assert!(
        rows.iter()
            .all(|row| row.severity == ComponentSeverity::Good),
        "{rows:?}"
    );
    assert!(!resolve_instance_dependencies_with_fetch(
        &store,
        &instance,
        |_, _| bail!("Offline"),
        unexpected_recommendation
    )?);
    Ok(())
}
