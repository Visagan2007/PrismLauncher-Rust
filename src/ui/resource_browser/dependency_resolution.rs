use super::*;

const MAX_ROUNDS: usize = 20;
const DEPENDENCY_OVERRIDES: [(ProviderTab, &str, &str); 4] = [
    (ProviderTab::CurseForge, "306612", "634179"),
    (ProviderTab::CurseForge, "308769", "720410"),
    (ProviderTab::Modrinth, "P7dR8mSH", "qvIfYCYJ"),
    (ProviderTab::Modrinth, "Ha28R6CL", "lwVhp9o5"),
];

#[derive(Clone, Default)]
pub(super) struct InstalledDependencies {
    pub(super) versions: HashMap<(ProviderTab, String), String>,
    pub(super) files: HashSet<String>,
}

pub(super) fn comparable_filename(name: &str) -> String {
    let name = name.strip_suffix(".disabled").unwrap_or(name);
    name.split(|character: char| {
        character.is_whitespace() || matches!(character, '-' | '+' | '.' | '_')
    })
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Requirement {
    provider: ProviderTab,
    project: Option<String>,
    version: Option<String>,
}

impl Requirement {
    fn new(
        provider: ProviderTab,
        dependency: &UnifiedDependency,
        loaders: &[String],
    ) -> Option<Self> {
        let mut project = dependency.project_id.clone().filter(|id| !id.is_empty());
        let mut version = dependency.version_id.clone().filter(|id| !id.is_empty());
        if let Some(original) = project.as_deref()
            && let Some(replacement) = replacement_project(provider, original, loaders)
        {
            project = Some(replacement.into());
            version = None;
        }
        (project.is_some() || version.is_some()).then_some(Self {
            provider,
            project,
            version,
        })
    }

    fn label(&self) -> &str {
        self.project
            .as_deref()
            .or(self.version.as_deref())
            .unwrap_or("unknown")
    }

    fn targets(&self, download: &SelectedDownload) -> bool {
        self.provider == download.provider
            && self.project.as_ref().map_or_else(
                || self.version.as_ref() == Some(&download.version.id),
                |project| project == &download.project.id || project == &download.project.slug,
            )
    }

    fn embedded_in(&self, download: &SelectedDownload) -> bool {
        self.provider == download.provider
            && download.version.dependencies.iter().any(|entry| {
                entry.dep_type == "embedded"
                    && self
                        .project
                        .as_ref()
                        .is_none_or(|project| Some(project) == entry.project_id.as_ref())
                    && self
                        .version
                        .as_ref()
                        .is_none_or(|version| Some(version) == entry.version_id.as_ref())
            })
    }
}

fn replacement_project(
    provider: ProviderTab,
    project: &str,
    loaders: &[String],
) -> Option<&'static str> {
    let quilt = loaders.iter().any(|loader| loader == "quilt");
    let fabric = loaders.iter().any(|loader| loader == "fabric");
    DEPENDENCY_OVERRIDES
        .iter()
        .find_map(|(source, for_fabric, for_quilt)| {
            if *source != provider {
                return None;
            }
            if quilt && project == *for_fabric {
                return Some(*for_quilt);
            }
            (!quilt && fabric && project == *for_quilt).then_some(*for_fabric)
        })
}

fn load(
    requirement: &Requirement,
    kind: ResourceKind,
    filters: &PackFilters,
    flame: Option<&CurseForgeClient>,
    cancelled: &AtomicBool,
) -> Result<(UnifiedProject, UnifiedVersion)> {
    ensure!(
        !cancelled.load(Ordering::Relaxed),
        "Dependency lookup cancelled"
    );
    let provider = requirement.provider;
    let mut project_id = requirement.project.clone();
    let version = match (provider, requirement.version.as_deref()) {
        (ProviderTab::Modrinth, Some(id)) => {
            let pinned = modrinth::pack_version_cancellable(id, cancelled)?;
            ensure!(
                project_id
                    .as_ref()
                    .is_none_or(|project| project == &pinned.project_id),
                "Dependency version {id} belongs to a different project"
            );
            if let Some(replacement) =
                replacement_project(provider, &pinned.project_id, &filters.loaders)
            {
                project_id = Some(replacement.into());
                None
            } else {
                project_id = Some(pinned.project_id.clone());
                Some(UnifiedVersion::from_modrinth(pinned))
            }
        }
        _ => None,
    };
    let project_id = project_id.context("Dependency without a project ID")?;
    let result = if let Some(pinned) = version {
        ensure!(
            filters.minecraft_versions.is_empty()
                || filters
                    .minecraft_versions
                    .iter()
                    .any(|game| { pinned.game_versions.contains(&modrinth_game_version(game)) }),
            "Required version {} does not support this Minecraft version",
            pinned.id
        );
        ensure!(
            filters.loaders.is_empty()
                || pinned.loaders.is_empty()
                || pinned
                    .loaders
                    .iter()
                    .any(|loader| filters.loaders.contains(loader)),
            "Required version {} does not support the instance mod loader",
            pinned.id
        );
        let project = modrinth::pack_details_cancellable(&project_id, Some(cancelled))?;
        Ok((
            UnifiedProject::from_modrinth(project, kind.modrinth_project_type()),
            pinned,
        ))
    } else if provider == ProviderTab::CurseForge
        && let Some(file) = &requirement.version
    {
        let client = flame.context("CurseForge API key is not configured")?;
        let (project, file) = client.linked_version(project_id.parse()?, file.parse()?)?;
        ensure!(
            project.class_id == Some(kind.curseforge_class_id()),
            "Dependency belongs to a different resource category"
        );
        Ok((
            UnifiedProject::from_curseforge(project),
            UnifiedVersion::from_curseforge(file),
        ))
    } else {
        super::load_resource_dependency(provider, &project_id, kind, filters, flame, cancelled)
    };
    if result.is_err()
        && !cancelled.load(Ordering::Relaxed)
        && filters.loaders.iter().any(|loader| loader == "quilt")
        && let Some((_, fabric, _)) = DEPENDENCY_OVERRIDES
            .iter()
            .find(|(source, _, quilt)| *source == provider && *quilt == project_id)
    {
        let filters = PackFilters {
            loaders: vec!["fabric".into()],
            ..filters.clone()
        };
        return super::load_resource_dependency(provider, fabric, kind, &filters, flame, cancelled);
    }
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve(
    base: &[SelectedDownload],
    mc_version: &str,
    loaders: &[String],
    installed_ids: &HashSet<String>,
    installed: &InstalledDependencies,
    flame: Option<&CurseForgeClient>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> (Vec<ReviewItem>, Vec<String>) {
    let Some(first) = base.first() else {
        return (Vec::new(), Vec::new());
    };
    let is_cancelled =
        || cancelled.load(Ordering::Relaxed) || progress.is_some_and(|p| p.is_cancelled());
    let filters = PackFilters {
        loaders: loaders.to_vec(),
        minecraft_versions: (!mc_version.is_empty())
            .then(|| mc_version.to_owned())
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let mut rows: Vec<ReviewItem> = base
        .iter()
        .cloned()
        .map(|download| ReviewItem {
            download,
            required_by: Vec::new(),
            maybe_installed: false,
            expanded: true,
        })
        .collect();
    let mut visited = HashSet::new();
    let mut warnings = BTreeSet::new();
    let mut start = 0;
    for round in 0..=MAX_ROUNDS {
        if is_cancelled() {
            return (Vec::new(), Vec::new());
        }
        let mut pending = BTreeMap::<Requirement, BTreeSet<String>>::new();
        let mut parents: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
        for row in &rows[start..] {
            let source = &row.download;
            for edge in &source.version.dependencies {
                if edge.dep_type != "required" {
                    continue;
                }
                let Some(requirement) = Requirement::new(source.provider, edge, loaders) else {
                    warnings.insert(format!(
                        "{} has a required dependency with no project or version ID",
                        source.project.title
                    ));
                    continue;
                };
                if rows
                    .iter()
                    .any(|row| requirement.embedded_in(&row.download))
                {
                    continue;
                }
                if let Some((idx, existing)) = rows
                    .iter()
                    .enumerate()
                    .find(|(_, row)| requirement.targets(&row.download))
                {
                    if requirement
                        .version
                        .as_ref()
                        .is_some_and(|version| version != &existing.download.version.id)
                    {
                        warnings.insert(format!(
                            "{} requires {} version {}, but {} is selected",
                            source.project.title,
                            requirement.label(),
                            requirement.version.as_deref().unwrap_or_default(),
                            existing.download.version.id
                        ));
                    } else if idx >= base.len() && source.project.id != existing.download.project.id
                    {
                        parents
                            .entry(idx)
                            .or_default()
                            .insert(source.project.title.clone());
                    }
                    continue;
                }
                if let Some(installed_version) = requirement.project.as_ref().and_then(|project| {
                    installed
                        .versions
                        .get(&(requirement.provider, project.clone()))
                }) {
                    if requirement
                        .version
                        .as_ref()
                        .is_some_and(|version| version != installed_version)
                    {
                        warnings.insert(format!(
                            "{} requires {} version {}, but {} is installed",
                            source.project.title,
                            requirement.label(),
                            requirement.version.as_deref().unwrap_or_default(),
                            installed_version
                        ));
                    }
                    continue;
                }
                if requirement.project.is_none()
                    && installed.versions.iter().any(|((provider, _), version)| {
                        *provider == requirement.provider
                            && requirement.version.as_ref() == Some(version)
                    })
                    || installed.versions.is_empty()
                        && requirement.version.is_none()
                        && requirement
                            .project
                            .as_ref()
                            .is_some_and(|id| installed_ids.contains(id))
                {
                    continue;
                }
                if !visited.contains(&requirement) {
                    pending
                        .entry(requirement)
                        .or_default()
                        .insert(source.project.title.clone());
                }
            }
        }
        for (idx, names) in parents {
            rows[idx].required_by.extend(names);
            rows[idx].required_by.sort_unstable();
            rows[idx].required_by.dedup();
        }
        if pending.is_empty() {
            break;
        }
        if round == MAX_ROUNDS {
            warnings.insert(
                "Some required dependencies exceeded the maximum supported dependency depth."
                    .into(),
            );
            break;
        }
        let pinned: Vec<_> = pending
            .keys()
            .filter(|request| request.project.is_some() && request.version.is_some())
            .cloned()
            .collect();
        for request in pinned {
            let unpinned = Requirement {
                version: None,
                ..request.clone()
            };
            if let Some(names) = pending.remove(&unpinned) {
                pending.get_mut(&request).unwrap().extend(names);
                visited.insert(unpinned);
            }
        }
        visited.extend(pending.keys().cloned());
        start = rows.len();

        let mut ordered: Vec<_> = pending.into_iter().collect();
        ordered.sort_by_key(|(requirement, _)| requirement.version.is_none());
        let slots: Vec<_> = ordered.iter().map(|_| Mutex::new(None)).collect();
        let jobs: Vec<_> = ordered.iter().zip(&slots).collect();
        let total = jobs.len();
        if let Some(progress) = progress {
            progress.set_abortable(true, true);
            progress.set_status("Checking for dependencies...");
            progress.set_progress(0, Some(total as u64));
        }
        let _ = http::run_download_job(
            &jobs,
            DownloadJobOptions {
                job_name: "Checking for dependencies...",
                workers: http::configured_concurrent_downloads(),
                max_tries: 0,
                ask_retry: false,
            },
            progress,
            cancelled,
            |&((requirement, _), _)| {
                (total > 1 && requirement.provider == ProviderTab::Modrinth)
                    .then(|| {
                        reqwest::Url::parse(&format!(
                            "{}/project/{}",
                            modrinth::api_base(),
                            requirement.label()
                        ))
                        .ok()
                    })
                    .flatten()
            },
            |&((requirement, _), slot), step, worker_cancel| {
                if is_cancelled() || worker_cancel.load(Ordering::Relaxed) {
                    return Err(TransferError::cancelled(None));
                }
                step.set_status(format!("Checking dependency {}...", requirement.label()));
                match load(requirement, first.kind, &filters, flame, worker_cancel) {
                    Ok(result) => {
                        *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(Ok(result));
                        Ok(())
                    }
                    Err(_) if is_cancelled() || worker_cancel.load(Ordering::Relaxed) => {
                        Err(TransferError::cancelled(None))
                    }
                    Err(error) => {
                        *slot.lock().unwrap_or_else(|error| error.into_inner()) =
                            Some(Err(format!("{error:#}")));
                        Err(TransferError::from_anyhow(None, error))
                    }
                }
            },
        );
        for ((requirement, names), slot) in ordered.into_iter().zip(slots) {
            let Some(result) = slot.into_inner().unwrap_or_else(|error| error.into_inner()) else {
                if !is_cancelled() {
                    warnings.insert(format!(
                        "{} dependency {} could not be checked",
                        requirement.provider.label(),
                        requirement.label()
                    ));
                }
                continue;
            };
            let (project, version) = match result {
                Ok(result) => result,
                Err(error) => {
                    let names = names.into_iter().collect::<Vec<_>>().join(", ");
                    warnings.insert(format!(
                        "{} dependency {} (required by {names}): {error}",
                        requirement.provider.label(),
                        requirement.label()
                    ));
                    continue;
                }
            };
            if let Some((idx, existing)) = rows.iter_mut().enumerate().find(|(_, row)| {
                row.download.provider == requirement.provider
                    && row.download.project.id == project.id
            }) {
                if requirement.version.is_some() && existing.download.version.id != version.id {
                    warnings.insert(format!(
                        "{} requires version {}, but {} is selected",
                        project.title, version.id, existing.download.version.id
                    ));
                } else if idx >= base.len() {
                    existing.required_by.extend(names);
                    existing.required_by.sort_unstable();
                    existing.required_by.dedup();
                }
                continue;
            }
            if let Some(installed_version) = installed
                .versions
                .get(&(requirement.provider, project.id.clone()))
            {
                if requirement.version.is_some() && installed_version != &version.id {
                    warnings.insert(format!(
                        "{} requires version {}, but {} is installed",
                        project.title, version.id, installed_version
                    ));
                }
                continue;
            }
            let comparable = comparable_filename(&version.filename);
            if !comparable.is_empty()
                && rows
                    .iter()
                    .any(|row| comparable_filename(&row.download.version.filename) == comparable)
            {
                continue;
            }
            let maybe_installed = installed_ids.contains(&project.slug)
                || installed.versions.is_empty() && installed_ids.contains(&project.id)
                || installed.files.contains(&comparable);
            rows.push(ReviewItem {
                download: SelectedDownload {
                    provider: requirement.provider,
                    project,
                    version,
                    target_folder: first.target_folder.clone(),
                    kind: first.kind,
                    enabled: !maybe_installed,
                },
                required_by: names.into_iter().collect(),
                maybe_installed,
                expanded: true,
            });
        }
    }
    if is_cancelled() {
        return (Vec::new(), Vec::new());
    }
    (
        build_review_items(base, rows.split_off(base.len())),
        warnings.into_iter().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_fabric_and_quilt_dependencies_within_each_provider() {
        for (provider, fabric, quilt) in DEPENDENCY_OVERRIDES {
            for (loader, original, replacement) in
                [("quilt", fabric, quilt), ("fabric", quilt, fabric)]
            {
                let requirement = Requirement::new(
                    provider,
                    &UnifiedDependency {
                        project_id: Some(original.into()),
                        version_id: Some("original-version".into()),
                        dep_type: "required".into(),
                    },
                    &[loader.into()],
                )
                .unwrap();
                assert_eq!(requirement.project.as_deref(), Some(replacement));
                assert_eq!(requirement.version, None);
            }
        }
    }
}
