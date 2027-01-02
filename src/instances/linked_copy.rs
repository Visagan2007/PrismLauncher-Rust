use super::{Instance, Store, ini, is_directory, is_instance_id};
#[cfg(windows)]
use super::is_file;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum InstanceCopyMode {
    #[default]
    Copy,
    SymbolicLinks {
        recursive: bool,
        separate_saves: bool,
    },
    HardLinks {
        separate_saves: bool,
    },
    Clone,
}

#[derive(Default)]
pub(crate) struct CopyCapabilities {
    pub symbolic: bool,
    pub hard: bool,
    pub clone: bool,
    pub symbolic_permission_required: bool,
}

impl CopyCapabilities {
    pub(crate) fn detect(parent: &Path) -> Self {
        let Ok(probe) = tempfile::Builder::new()
            .prefix(".prism-rust-copy-probe-")
            .tempdir_in(parent)
        else {
            return Self::default();
        };
        let source = probe.path().join("source");
        if fs::write(&source, vec![1_u8; 128 * 1024]).is_err() {
            return Self::default();
        }
        let symbolic = create_symbolic_link(&source, &probe.path().join("symbolic-file"), false);
        let symbolic_permission_required = cfg!(windows)
            && symbolic
                .as_ref()
                .err()
                .is_some_and(|e| matches!(e.raw_os_error(), Some(5 | 1314)));
        let directory = probe.path().join("directory");
        let symbolic = symbolic.is_ok()
            && fs::create_dir(&directory).is_ok()
            && create_symbolic_link(&directory, &probe.path().join("symbolic-dir"), true).is_ok();
        Self {
            symbolic: symbolic || symbolic_permission_required,
            symbolic_permission_required,
            hard: fs::hard_link(&source, probe.path().join("hard")).is_ok(),
            clone: clone_file(&source, &probe.path().join("clone")).is_ok(),
        }
    }
}

pub(super) struct CopyPolicy {
    pub mode: InstanceCopyMode,
    pub game: PathBuf,
    source_id: String,
    profile_origin: Option<String>,
    // Only declared, existing instances may supply resolved link targets.
    origins: Vec<(String, PathBuf)>,
    source_game: Option<PathBuf>,
}

impl CopyPolicy {
    pub(super) fn new(store: &Store, instance: &Instance, mode: InstanceCopyMode) -> Result<Self> {
        let game = instance.game_dir();
        let relative = game.strip_prefix(&instance.path)?.to_owned();
        let origins = declared_game_roots(instance, |id| store.instance_path(id))?;
        let source_game = if is_directory(&game) {
            Some(game.canonicalize()?)
        } else {
            None
        };
        // Only link a component profile when the copy and its source will be
        // siblings. An external directory alias must receive an ordinary file.
        let profile_origin = if matches!(mode, InstanceCopyMode::SymbolicLinks { recursive: true, .. })
            && is_directory(&instance.path)
        {
            let profile = instance.path.join(super::PACK);
            if profile.is_symlink() {
                // A linked source can have no game directory yet, so it may
                // be absent from the list of permitted game-file origins.
                let target = checked_pack_target(&profile)?;
                Some(target.parent().and_then(Path::file_name).and_then(|s| s.to_str())
                    .context("Missing linked profile owner")?.to_owned())
            } else {
                Some(instance.id.clone())
            }
        } else {
            None
        };
        Ok(Self {
            mode,
            profile_origin,
            game: relative,
            source_id: instance.id.clone(),
            origins,
            source_game,
        })
    }

    pub(super) fn resolve(&self, path: &Path, relative: &Path) -> Result<PathBuf> {
        if relative == Path::new(super::PACK) {
            return checked_pack_target(path);
        }
        let canonical = path.canonicalize()?;
        ensure!(
            relative.starts_with(&self.game)
                && self
                    .origins
                    .iter()
                    .any(|(_, root)| if relative == self.game {
                        canonical == *root
                    } else {
                        canonical.starts_with(root)
                    }),
            "Cannot copy linked file or directory {}",
            path.display()
        );
        Ok(canonical)
    }

    pub(super) fn entry_mode(&self, relative: &Path) -> InstanceCopyMode {
        if relative == Path::new(super::PACK)
            && (self.profile_origin.is_some() || matches!(self.mode, InstanceCopyMode::HardLinks { .. }))
        {
            return self.mode;
        }
        let Ok(game_relative) = relative.strip_prefix(&self.game) else {
            return if self.mode == InstanceCopyMode::Clone {
                self.mode
            } else {
                InstanceCopyMode::Copy
            };
        };
        if game_relative.as_os_str().is_empty()
            || game_relative
                .as_os_str()
                .eq_ignore_ascii_case("allowed_symlinks.txt")
        {
            return InstanceCopyMode::Copy;
        }
        let saves = game_relative
            .components()
            .next()
            .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("saves"));
        if saves
            && matches!(
                self.mode,
                InstanceCopyMode::SymbolicLinks {
                    separate_saves: true,
                    ..
                } | InstanceCopyMode::HardLinks {
                    separate_saves: true
                }
            )
        {
            return InstanceCopyMode::Copy;
        }
        self.mode
    }

    pub(super) fn finish(
        &self,
        destination: &Path,
        config: &mut ini::Ini,
        symbolic: bool,
    ) -> Result<()> {
        config.remove("linkedInstances");
        if !symbolic {
            return Ok(());
        }
        let mut ids = vec![self.source_id.clone()];
        if destination.join(super::PACK).is_symlink() {
            ids.extend(self.profile_origin.iter().cloned());
        }
        ids.extend(self.origins.iter().map(|(id, _)| id.clone()));
        ids.sort();
        ids.dedup();
        config.set("linkedInstances", &serde_json::to_string(&ids)?);
        // A profile-only copy has no game files or game folder to allowlist.
        if self.source_game.is_none() && self.origins.is_empty() {
            return Ok(());
        }
        let allowlist = destination.join(&self.game).join("allowed_symlinks.txt");
        let mut paths = ini::read_optional(&allowlist)?.unwrap_or_default();
        for root in self
            .source_game
            .iter()
            .chain(self.origins.iter().map(|(_, root)| root))
        {
            let root = super::components::strip_windows_verbatim(root.clone());
            let root = root
                .to_str()
                .context("Linked game folder is not valid UTF-8")?;
            ensure!(!root.contains(['\n', '\r']), "Invalid linked game folder");
            if !paths.lines().any(|line| line == root) {
                if !paths.is_empty() && !paths.ends_with('\n') {
                    paths.push('\n');
                }
                paths.push_str(root);
                paths.push('\n');
            }
        }
        ini::write_atomic(&allowlist, paths.as_bytes())
    }
}

// Only the component manifest of a declared sibling instance can serve
// as a profile link. Keep the ordinary INI and patch readers link-free.
fn checked_pack_target(path: &Path) -> Result<PathBuf> {
    let directory = path.parent().context("Missing instance directory")?;
    let root = directory.parent().context("Missing instance root")?.canonicalize()?;
    let target = path.canonicalize()?;
    let source = target.parent().context("Missing source directory")?;
    let id = source.file_name().and_then(|s| s.to_str()).context("Invalid linked profile name")?;
    ensure!(
        target.file_name().is_some_and(|name| name == super::PACK)
            && source.parent() == Some(root.as_path())
            && source != directory.canonicalize()?
            && super::is_instance_id(id)
            && super::is_file(&source.join(super::CONFIG))
            && super::is_file(&target)
            && linked_ids(&ini::read_config(directory)?)?.iter().any(|linked| linked == id),
        "Invalid linked instance component profile at {}", path.display()
    );
    Ok(target)
}

pub(super) fn read_profile_stamp(path: &Path) -> Option<fs::Metadata> {
    fs::symlink_metadata(checked_pack_target(path).ok()?).ok()
}

pub(super) fn read_profile(path: &Path) -> Result<Option<String>> {
    match ini::read_optional(path) {
        Err(_) if path.is_symlink() => ini::read_optional(&checked_pack_target(path)?),
        result => result,
    }
}

fn declared_game_roots(
    instance: &Instance,
    instance_path: impl Fn(&str) -> Option<PathBuf>,
) -> Result<Vec<(String, PathBuf)>> {
    let mut origins = Vec::new();
    let mut pending = linked_ids(&ini::read_config(&instance.path)?)?;
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = pending.pop() {
        if id == instance.id || !seen.insert(id.clone()) {
            continue;
        }
        ensure!(is_instance_id(&id), "Invalid linked instance ID");
        let Some(path) = instance_path(&id) else {
            continue;
        };
        pending.extend(linked_ids(&ini::read_config(&path)?)?);
        let mut root = path.join("minecraft");
        if !root.exists() {
            root = path.join(".minecraft");
        }
        if fs::symlink_metadata(&root)
            .is_ok_and(|meta| meta.is_dir() && super::archive::plain_copy_entry(&meta))
        {
            origins.push((id, root.canonicalize()?));
        }
    }
    Ok(origins)
}

pub(super) fn validate_linked_game_root(instance: &Instance, path: &Path) -> Result<()> {
    let store_root = instance.path.parent().context("Missing instance store")?;
    let roots = if instance.instance_roots.is_empty() {
        vec![store_root.to_owned()]
    } else {
        instance.instance_roots.to_vec()
    };
    let canonical = path.canonicalize()?;
    ensure!(
        declared_game_roots(instance, |id| roots
            .iter()
            .map(|root| root.join(id))
            .find(|path| Store::valid_instance_path(path, &roots)))?
        .iter()
        .any(|(_, root)| *root == canonical),
        "Invalid game folder {}",
        path.display()
    );
    Ok(())
}

fn linked_ids(config: &ini::Ini) -> Result<Vec<String>> {
    config
        .get("linkedInstances")
        .map_or(Ok(Vec::new()), |value| {
            serde_json::from_str(&value).context("Invalid linked instance list")
        })
}

impl Store {
    pub(crate) fn linked_dependents(&self, id: &str) -> Result<Vec<String>> {
        let mut links = Vec::new();
        for instance in self.list_with_group_visibility()?.instances {
            match ini::read_config(&instance.path).and_then(|config| linked_ids(&config)) {
                Ok(ids) => links.push((instance, ids)),
                Err(error) => log::warn!(
                    "Could not read linked instance references for {}: {error:#}",
                    instance.name
                ),
            }
        }
        let mut affected = std::collections::HashSet::from([id.to_owned()]);
        loop {
            let previous = affected.len();
            for (instance, ids) in &links {
                if ids.iter().any(|linked| affected.contains(linked)) {
                    affected.insert(instance.id.clone());
                }
            }
            if previous == affected.len() {
                break;
            }
        }
        Ok(links
            .into_iter()
            .filter(|(instance, _)| instance.id != id && affected.contains(&instance.id))
            .map(|(instance, _)| instance.name)
            .collect())
    }
}

pub(super) fn create_symbolic_link(
    source: &Path,
    destination: &Path,
    directory: bool,
) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if directory {
            std::os::windows::fs::symlink_dir(source, destination)
        } else {
            std::os::windows::fs::symlink_file(source, destination)
        }
    }
    #[cfg(unix)]
    {
        let _ = directory;
        std::os::unix::fs::symlink(source, destination)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct SymbolicLink {
    pub source: PathBuf,
    pub relative: PathBuf,
    pub directory: bool,
}

pub(super) fn create_symbolic_links(
    staging: &Path,
    links: &[SymbolicLink],
    check_cancelled: &impl Fn() -> Result<()>,
    mut advanced: impl FnMut(),
) -> Result<()> {
    for (index, link) in links.iter().enumerate() {
        check_cancelled()?;
        match create_symbolic_link(&link.source, &staging.join(&link.relative), link.directory) {
            Ok(()) => advanced(),
            Err(error) => {
                #[cfg(windows)]
                if matches!(error.raw_os_error(), Some(5 | 1314)) {
                    elevation::create_elevated(staging, &links[index..])?;
                    for _ in &links[index..] {
                        advanced();
                    }
                    return check_cancelled();
                }
                let _ = index;
                return Err(error)
                    .with_context(|| format!("Create symbolic link to {}", link.source.display()));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) use elevation::run_internal_link_helper;

#[cfg(windows)]
mod elevation {
    use super::*;
    use std::{ffi::OsString, io::Write, os::windows::ffi::OsStrExt, path::Component};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            UI::{
                Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_HIDE,
            },
        },
        core::{PCWSTR, w},
    };

    const FLAG: &str = "--internal-create-instance-links";

    pub(super) fn create_elevated(staging: &Path, links: &[SymbolicLink]) -> Result<()> {
        let mut manifest = tempfile::NamedTempFile::new_in(staging)?;
        serde_json::to_writer(&mut manifest, links)?;
        manifest.flush()?;
        let executable = std::env::current_exe()?;
        let exe: Vec<u16> = executable
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut argument = OsString::from(format!("{FLAG} \""));
        argument.push(manifest.path());
        argument.push("\"");
        let arguments: Vec<u16> = argument.encode_wide().chain(Some(0)).collect();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(arguments.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }
            .context("Administrator permission is required to create symbolic links")?;
        ensure!(
            !info.hProcess.is_invalid(),
            "Could not start the symbolic link helper"
        );
        let waited = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
        let mut exit = 1;
        let status = unsafe { GetExitCodeProcess(info.hProcess, &mut exit) };
        let _ = unsafe { CloseHandle(info.hProcess) };
        ensure!(
            waited == WAIT_OBJECT_0,
            "Could not wait for the symbolic link helper"
        );
        status?;
        ensure!(exit == 0, "The elevated symbolic link operation failed");
        for link in links {
            ensure!(
                staging.join(&link.relative).canonicalize()? == link.source.canonicalize()?,
                "The elevated symbolic link helper returned an unexpected link"
            );
        }
        Ok(())
    }

    pub(crate) fn run_internal_link_helper(argv: &[OsString]) -> Option<Result<()>> {
        if argv.first().is_none_or(|arg| arg != FLAG) {
            return None;
        }
        Some((|| {
            ensure!(argv.len() == 2, "Invalid symbolic link helper arguments");
            let manifest = Path::new(&argv[1]);
            let staging = manifest
                .parent()
                .context("Missing copy staging directory")?;
            ensure!(
                staging
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".prism-rust-stage-")),
                "Symbolic links must be created in a copy staging directory"
            );
            ensure!(
                staging.canonicalize()? == staging,
                "Invalid copy staging directory"
            );
            let store = staging.parent().context("Missing instance store")?;
            ensure!(
                is_directory(store) && is_directory(staging),
                "Invalid copy staging directory"
            );
            let links: Vec<SymbolicLink> = serde_json::from_str(
                &ini::read_optional(manifest)?.context("Missing symbolic link manifest")?,
            )?;
            // This process may only create new links under the temporary instance game directory.
            // It cannot write to an existing destination or accept an arbitrary target path.
            for link in &links {
                let mut components = link.relative.components();
                ensure!(
                    matches!(components.next(), Some(Component::Normal(name))
                    if name == "minecraft" || name == ".minecraft"),
                    "Invalid symbolic link destination"
                );
                ensure!(
                    components.clone().next().is_some()
                        && components.all(|c| matches!(c, Component::Normal(_))),
                    "Invalid symbolic link destination"
                );
                let target = link.source.canonicalize()?;
                ensure!(
                    target.ancestors().skip(1).any(|game| {
                        game.file_name()
                            .is_some_and(|name| name == "minecraft" || name == ".minecraft")
                            && game.parent().is_some_and(|instance| {
                                instance
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .is_some_and(is_instance_id)
                                    && is_directory(instance)
                                    && is_file(&instance.join(ini::CONFIG))
                            })
                    }),
                    "Invalid symbolic link target"
                );
                let metadata = fs::symlink_metadata(&target)?;
                ensure!(
                    super::super::archive::plain_copy_entry(&metadata)
                        && if link.directory {
                            metadata.is_dir()
                        } else {
                            metadata.is_file()
                        },
                    "Invalid symbolic link target type"
                );
                let destination = staging.join(&link.relative);
                let parent = destination
                    .parent()
                    .context("Missing symbolic link parent")?;
                ensure!(
                    parent.canonicalize()? == parent && is_directory(parent),
                    "Invalid symbolic link parent"
                );
                ensure!(
                    destination
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    "Symbolic link destination already exists"
                );
                create_symbolic_link(&target, &destination, link.directory)?;
            }
            Ok(())
        })())
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(super) fn clone_file(_source: &Path, _destination: &Path) -> Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into())
}

#[cfg(target_os = "linux")]
pub(super) fn clone_file(source: &Path, destination: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    let source = fs::File::open(source)?;
    let target = fs::File::options()
        .write(true)
        .create_new(true)
        .open(destination)?;
    if unsafe { libc::ioctl(target.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    fs::set_permissions(destination, source.metadata()?.permissions())?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn clone_file(source: &Path, destination: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(source.as_os_str().as_bytes())?;
    let target = CString::new(destination.as_os_str().as_bytes())?;
    if unsafe { libc::clonefile(source.as_ptr(), target.as_ptr(), 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn clone_file(source: &Path, destination: &Path) -> Result<()> {
    use std::{
        io::{self, Seek, SeekFrom},
        os::windows::{fs::MetadataExt, io::AsRawHandle},
    };
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE,
        System::{IO::DeviceIoControl, Ioctl::*},
    };
    let mut source = fs::File::open(source)?;
    let mut target = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(destination)?;
    let source_handle = HANDLE(source.as_raw_handle());
    let target_handle = HANDLE(target.as_raw_handle());
    let mut information = FSCTL_GET_INTEGRITY_INFORMATION_BUFFER::default();
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            source_handle,
            FSCTL_GET_INTEGRITY_INFORMATION,
            None,
            0,
            Some((&mut information as *mut FSCTL_GET_INTEGRITY_INFORMATION_BUFFER).cast()),
            size_of::<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>() as u32,
            Some(&mut returned),
            None,
        )?;
    }
    let cluster = u64::from(information.ClusterSizeInBytes);
    ensure!(cluster > 0, "Cannot determine clone cluster size");
    let integrity = FSCTL_SET_INTEGRITY_INFORMATION_BUFFER {
        ChecksumAlgorithm: information.ChecksumAlgorithm,
        Reserved: 0,
        Flags: information.Flags,
    };
    unsafe {
        DeviceIoControl(
            target_handle,
            FSCTL_SET_INTEGRITY_INFORMATION,
            Some((&integrity as *const FSCTL_SET_INTEGRITY_INFORMATION_BUFFER).cast()),
            size_of::<FSCTL_SET_INTEGRITY_INFORMATION_BUFFER>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )?;
    }
    let metadata = source.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE.0 != 0 {
        unsafe {
            DeviceIoControl(
                target_handle,
                FSCTL_SET_SPARSE,
                None,
                0,
                None,
                0,
                Some(&mut returned),
                None,
            )?;
        }
    }
    let length = metadata.len();
    target.set_len(length)?;
    let aligned = length / cluster * cluster;
    let chunk = (1024 * 1024 * 1024 / cluster).max(1) * cluster;
    let mut offset = 0;
    while offset < aligned {
        let bytes = (aligned - offset).min(chunk);
        let extents = DUPLICATE_EXTENTS_DATA {
            FileHandle: source_handle,
            SourceFileOffset: offset.try_into()?,
            TargetFileOffset: offset.try_into()?,
            ByteCount: bytes.try_into()?,
        };
        unsafe {
            DeviceIoControl(
                target_handle,
                FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                Some((&extents as *const DUPLICATE_EXTENTS_DATA).cast()),
                size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )?;
        }
        offset += bytes;
    }
    if aligned < length {
        source.seek(SeekFrom::Start(aligned))?;
        target.seek(SeekFrom::Start(aligned))?;
        io::copy(&mut source, &mut target)?;
    }
    Ok(())
}
