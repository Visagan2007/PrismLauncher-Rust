//! Non-interactive launcher updater, sharing the GUI's release and installation engine.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::{
    build_config::{APP_DISPLAY_NAME, APP_VERSION},
    instances::default_root,
    services::updater::{self, AvailableUpdate},
};

use super::{
    commandline::attached_value,
    local_peer,
    self_update::{PendingUpdateResult, UpdateInstall, UpdaterState},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Action {
    #[default]
    Install,
    List,
    Check,
    SelectUi,
    Help,
    Version,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Options {
    action: Action,
    pub(crate) data_dir: Option<PathBuf>,
    installed_version: Option<Version>,
    install_version: Option<Version>,
    repository: Option<String>,
    prerelease: bool,
    force: bool,
    allow_downgrade: bool,
    no_restart: bool,
    debug: bool,
}

impl Options {
    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut options = Self::default();
        let mut args = args.into_iter().peekable();
        while let Some(argument) = args.next() {
            let encoded = argument.as_encoded_bytes();
            let (name, attachment) = if let Some(long) = encoded.strip_prefix(b"--") {
                match long.iter().position(|&byte| byte == b'=') {
                    Some(equals) => (&long[..equals], Some(equals + 3)),
                    None => (long, None),
                }
            } else if encoded.starts_with(b"-") && encoded.len() >= 2 {
                let attachment =
                    (encoded.len() > 2).then(|| if encoded[2] == b'=' { 3 } else { 2 });
                (&encoded[1..2], attachment)
            } else {
                bail!("Unexpected updater argument {argument:?}");
            };
            let mut value = || -> Result<OsString> {
                let value = match attachment {
                    Some(start) => attached_value(&argument, start),
                    None => {
                        ensure!(
                            args.peek()
                                .is_some_and(|next| !next.as_encoded_bytes().starts_with(b"-")),
                            "Missing value after {argument:?}"
                        );
                        args.next().expect("checked next argument")
                    }
                };
                ensure!(!value.is_empty(), "Empty value after {argument:?}");
                Ok(value)
            };
            let mut string_value = || {
                value()?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Invalid Unicode value for {argument:?}"))
            };
            match name {
                b"d" | b"dir" => options.data_dir = Some(value()?.into()),
                b"V" | b"prism-version" => {
                    options.installed_version = Some(version(&string_value()?)?)
                }
                b"I" | b"install-version" => {
                    options.install_version = Some(version(&string_value()?)?)
                }
                b"U" | b"update-url" => options.repository = Some(string_value()?),
                _ => {
                    ensure!(
                        attachment.is_none(),
                        "Unexpected value after updater option {argument:?}"
                    );
                    match name {
                        b"l" | b"list" => options.set_action(Action::List)?,
                        b"c" | b"check-only" => options.set_action(Action::Check)?,
                        b"S" | b"select-ui" => options.set_action(Action::SelectUi)?,
                        b"h" | b"help" => options.set_action(Action::Help)?,
                        b"v" | b"version" => options.set_action(Action::Version)?,
                        b"p" | b"pre-release" => options.prerelease = true,
                        b"F" | b"force" => options.force = true,
                        b"D" | b"allow-downgrade" => options.allow_downgrade = true,
                        b"no-restart" => options.no_restart = true,
                        b"debug" => options.debug = true,
                        _ => bail!("Unknown updater option {argument:?}"),
                    }
                }
            }
        }
        if options.action == Action::SelectUi {
            ensure!(
                options.install_version.is_none() && !options.no_restart && !options.debug,
                "--select-ui cannot be combined with --install-version, --no-restart or --debug"
            );
        }
        if options.action == Action::List {
            ensure!(
                options.install_version.is_none(),
                "--list cannot be combined with --install-version"
            );
        }
        Ok(options)
    }

    fn set_action(&mut self, action: Action) -> Result<()> {
        ensure!(
            self.action == Action::Install || self.action == action,
            "Conflicting updater actions"
        );
        self.action = action;
        Ok(())
    }

    pub(crate) fn is_select_ui(&self) -> bool {
        self.action == Action::SelectUi
    }

    fn current_version(&self) -> Version {
        self.installed_version
            .clone()
            .unwrap_or_else(|| version(APP_VERSION).expect("Cargo package version is SemVer"))
    }

    fn catalog(&self, cancelled: &AtomicBool) -> Result<Vec<AvailableUpdate>> {
        updater::release_catalog(self.repository.as_deref(), self.prerelease, cancelled)
    }

    fn can_install(&self, release: &AvailableUpdate, current: &Version) -> bool {
        use std::cmp::Ordering::*;
        match release.version.cmp_precedence(current) {
            Greater => true,
            Equal => self.force || self.install_version.is_some(),
            Less => self.allow_downgrade,
        }
    }

    fn select(&self, releases: Vec<AvailableUpdate>) -> Result<Option<AvailableUpdate>> {
        let current = self.current_version();
        if let Some(target) = &self.install_version {
            let release = releases
                .into_iter()
                .find(|release| release.version == *target)
                .with_context(|| format!("No compatible release for version {target}"))?;
            ensure!(
                self.can_install(&release, &current),
                "Use --allow-downgrade to install an older release"
            );
            return Ok(Some(release));
        }
        Ok(releases
            .into_iter()
            .next()
            .filter(|release| self.can_install(release, &current)))
    }

    /// Explicit GUI invocation uses the same filter, repository and release channel.
    pub(crate) fn picker(&self, cancelled: &AtomicBool) -> Result<Option<AvailableUpdate>> {
        let current = self.current_version();
        let mut releases = self
            .catalog(cancelled)?
            .into_iter()
            .filter(|release| self.can_install(release, &current));
        Ok(releases.next().map(|mut release| {
            release.choices = releases.collect();
            release
        }))
    }

    pub(crate) fn run(self) -> Result<i32> {
        if self.action == Action::Help {
            crate::print_stdout(|out| writeln!(out, "{HELP}"))?;
            return Ok(0);
        }
        if self.action == Action::Version {
            crate::print_stdout(|out| writeln!(out, "{APP_DISPLAY_NAME} updater {APP_VERSION}"))?;
            return Ok(0);
        }
        ensure!(
            !self.is_select_ui(),
            "The release picker must run in the launcher UI"
        );
        let cancelled = AtomicBool::new(false);
        let releases = self.catalog(&cancelled)?;
        if self.action == Action::List {
            crate::print_stdout(|out| {
                for release in releases {
                    writeln!(
                        out,
                        "{} Version: {} ({})",
                        release.name,
                        release.tag,
                        release.asset_name()
                    )?;
                }
                Ok(())
            })?;
            return Ok(0);
        }
        let Some(release) = self.select(releases)? else {
            if self.action != Action::Check {
                crate::print_stdout(|out| writeln!(out, "No compatible update available."))?;
            }
            return Ok(0);
        };
        crate::print_stdout(|out| {
            writeln!(
                out,
                "Name: {}\nVersion: {}\nTimeStamp: {}\n{}",
                release.name, release.tag, release.timestamp, release.body
            )
        })?;
        if self.action == Action::Check {
            return Ok(100);
        }
        self.install(release, &cancelled)?;
        Ok(0)
    }

    fn install(&self, release: AvailableUpdate, cancelled: &AtomicBool) -> Result<()> {
        let exe = std::env::current_exe()?.canonicalize()?;
        ensure_executable_idle(&exe)?;
        let root = self.data_dir.clone().unwrap_or_else(default_root);
        let _profile_lock = local_peer::lock_for_update(&root)?;
        let root = root.canonicalize()?;
        let mut state = UpdaterState::load(&root)?;
        let mut install = UpdateInstall::preflight(release.artifact)?;
        let target_version = release.version.to_string();
        if self.debug {
            eprintln!(
                "Downloading {} for {:?}",
                release.asset_name(),
                release.artifact
            );
        }
        install.stage_update(&target_version, |file| {
            release.download_with_progress(file, None, cancelled, |_, _| {})
        })?;
        ensure_executable_idle(&exe)?;
        install.swap()?;
        let previous_result = state.pending_result.replace(PendingUpdateResult {
            from_version: APP_VERSION.into(),
            to_version: target_version.clone(),
            old_exe_path: install.backup_path().to_path_buf(),
            succeeded: true,
            error: None,
        });
        let result = (|| -> Result<()> {
            state.save(&root).context("Save pending launcher update")?;
            if !self.no_restart {
                // The new process waits for the profile lock until this function exits.
                install.relaunch(&root)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            if let Err(recovery) = install.rollback() {
                return Err(error).context(format!("Update rollback failed: {recovery:#}"));
            }
            state.pending_result = previous_result;
            if let Err(recovery) = state.save(&root) {
                return Err(error).context(format!("Restore updater state failed: {recovery:#}"));
            }
            return Err(error);
        }
        if self.debug {
            eprintln!("Installed launcher {target_version}");
        }
        Ok(())
    }
}

fn version(value: &str) -> Result<Version> {
    updater::parse_version(value).with_context(|| format!("Invalid launcher version {value:?}"))
}

fn ensure_executable_idle(exe: &Path) -> Result<()> {
    let mut system = System::new().context("Inspect running launcher processes")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_exe(UpdateKind::Always),
    );
    let own_pid = Pid::from_u32(std::process::id());
    let running = system.processes().iter().any(|(pid, process)| {
        *pid != own_pid
            && process
                .exe()
                .is_some_and(|path| path.canonicalize().is_ok_and(|path| path == exe))
    });
    ensure!(
        !running,
        "Close other processes running this launcher executable before installing an update"
    );
    Ok(())
}

const HELP: &str = "Usage: PrismLauncher-Rust --updater [OPTIONS]

-d, --dir DIRECTORY       Use this launcher data directory
-V, --prism-version VER   Override the installed version for comparison
-I, --install-version VER Install the specified compatible release
-U, --update-url URL      Use a different GitHub release repository
-c, --check-only          Check without installing (100 if available, 0 otherwise)
-l, --list                List compatible releases
-p, --pre-release         Include prereleases
-F, --force               Allow reinstalling the current release
-D, --allow-downgrade     Allow installing an older release
-S, --select-ui           Open the graphical release picker
    --no-restart          Install without starting the launcher
    --debug               Print installation diagnostics to stderr
-v, --version             Display updater version
-h, --help                Display help";

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options> {
        Options::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_cli_options_and_rejects_missing_or_conflicting_values() -> Result<()> {
        let options = parse(&[
            "-d",
            "test profile",
            "--prism-version=1.2",
            "-I1.3.1",
            "-U",
            "https://github.com/example/project",
            "-p",
            "-c",
        ])?;
        assert_eq!(options.action, Action::Check);
        assert_eq!(options.data_dir, Some(PathBuf::from("test profile")));
        assert_eq!(options.installed_version, Some(Version::new(1, 2, 0)));
        assert_eq!(options.install_version, Some(Version::new(1, 3, 1)));
        assert!(options.prerelease);
        for args in [
            vec!["-d"],
            vec!["-V", "--list"],
            vec!["--list", "--check-only"],
            vec!["--force=true"],
            vec!["--select-ui", "--no-restart"],
            vec!["--install-version=wrong"],
            vec!["--unknown"],
            vec!["--list", "-I1.2"],
        ] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
        Ok(())
    }

    #[test]
    fn exact_release_selection_and_reinstall_respect_version_policy() -> Result<()> {
        let mut release = updater::test_update();
        release.version = Version::new(2, 0, 0);
        let mut older = release.clone();
        older.version = Version::new(1, 0, 0);
        let options = parse(&["-V2.0"])?;
        assert!(options.select(vec![release.clone()])?.is_none());
        assert!(
            parse(&["-V2.0", "--force"])?
                .select(vec![release.clone()])?
                .is_some()
        );
        assert!(
            parse(&["-V2.0", "-I2.0"])?
                .select(vec![release.clone()])?
                .is_some()
        );
        assert!(
            parse(&["-V3.0", "-I2.0"])?
                .select(vec![release.clone()])
                .is_err()
        );
        assert!(
            parse(&["-V3.0", "-D", "-I2.0"])?
                .select(vec![release.clone()])?
                .is_some()
        );
        assert!(parse(&["-I9.0"])?.select(vec![release]).is_err());
        let mut current = older.clone();
        current.version = Version::new(2, 0, 0);
        assert!(
            parse(&["-V2.0", "-D"])?
                .select(vec![current, older])?
                .is_none()
        );
        Ok(())
    }
}
