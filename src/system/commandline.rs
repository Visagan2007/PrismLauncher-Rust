use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
};

use anyhow::{Result, anyhow, bail};

use crate::minecraft::LaunchTarget;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StartupAction {
    #[default]
    Run,
    Help,
    Version,
    ListVersions,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct CommandLine {
    pub(crate) action: StartupAction,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) launch: Option<LaunchIntent>,
    pub(crate) show_window: bool,
    pub(crate) show_instance: Option<String>,
    pub(crate) alive: bool,
    pub(crate) imports: Vec<OsString>,
    pub(crate) update_selection: Option<super::updater_cli::Options>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct LaunchIntent {
    pub(crate) instance_id: String,
    pub(crate) target: Option<LaunchTarget>,
    pub(crate) profile: Option<String>,
    pub(crate) offline_name: Option<String>,
}

#[derive(Clone, Copy)]
enum ValueOption {
    DataDir,
    Launch,
    Server,
    World,
    Profile,
    Offline,
    Show,
    Import,
}

impl ValueOption {
    fn name(self) -> &'static str {
        match self {
            Self::DataDir => "--dir",
            Self::Launch => "--launch",
            Self::Server => "--server",
            Self::World => "--world",
            Self::Profile => "--profile",
            Self::Offline => "--offline",
            Self::Show => "--show",
            Self::Import => "--import",
        }
    }
}

enum OptionKind {
    Value(ValueOption),
    Action(StartupAction),
    Alive,
    ShowWindow,
}

impl OptionKind {
    fn parse(name: &[u8]) -> Result<Self> {
        use OptionKind::{Action, Value};
        use ValueOption::{DataDir, Import, Launch, Offline, Profile, Server, Show, World};

        Ok(match name {
            b"d" | b"dir" | b"data-dir" => Value(DataDir),
            b"l" | b"launch" => Value(Launch),
            b"s" | b"server" => Value(Server),
            b"w" | b"world" => Value(World),
            b"a" | b"profile" => Value(Profile),
            b"o" | b"offline" => Value(Offline),
            b"show" => Value(Show),
            b"I" | b"import" => Value(Import),
            b"h" | b"help" | b"help-all" => Action(StartupAction::Help),
            #[cfg(windows)]
            b"?" => Action(StartupAction::Help),
            b"v" | b"V" | b"version" => Action(StartupAction::Version),
            b"list-versions" => Action(StartupAction::ListVersions),
            b"alive" => Self::Alive,
            b"show-window" => Self::ShowWindow,
            _ => bail!(
                "Unknown command-line option {:?}",
                String::from_utf8_lossy(name)
            ),
        })
    }
}

#[derive(Default)]
struct ParsedOptions {
    command: CommandLine,
    instance_id: Option<OsString>,
    server: Option<OsString>,
    world: Option<OsString>,
    profile: Option<OsString>,
    offline: Option<OsString>,
    show_instance: Option<OsString>,
}

impl ParsedOptions {
    fn set_value(&mut self, option: ValueOption, value: OsString) {
        match option {
            ValueOption::DataDir => {
                self.command.data_dir = (!value.is_empty()).then(|| PathBuf::from(value));
            }
            ValueOption::Launch => self.instance_id = Some(value),
            ValueOption::Server => self.server = Some(value),
            ValueOption::World => self.world = Some(value),
            ValueOption::Profile => self.profile = Some(value),
            ValueOption::Offline => self.offline = Some(value),
            ValueOption::Show => self.show_instance = Some(value),
            ValueOption::Import => self.command.imports.push(value),
        }
    }

    fn set_flag(&mut self, flag: OptionKind) {
        match flag {
            OptionKind::Action(StartupAction::Version) => {
                self.command.action = StartupAction::Version
            }
            OptionKind::Action(StartupAction::Help)
                if self.command.action != StartupAction::Version =>
            {
                self.command.action = StartupAction::Help;
            }
            OptionKind::Action(StartupAction::ListVersions)
                if self.command.action == StartupAction::Run =>
            {
                self.command.action = StartupAction::ListVersions;
            }
            OptionKind::Action(_) => {}
            OptionKind::Alive => self.command.alive = true,
            OptionKind::ShowWindow => self.command.show_window = true,
            OptionKind::Value(_) => unreachable!("value option handled separately"),
        }
    }

    fn finish(mut self, mut positional: Vec<OsString>) -> Result<CommandLine> {
        self.command.imports.append(&mut positional);
        if self.command.action != StartupAction::Run {
            return Ok(self.command);
        }

        self.command.show_instance =
            text_value(self.show_instance, ValueOption::Show)?.and_then(nonempty);
        let instance_id = text_value(self.instance_id, ValueOption::Launch)?.and_then(nonempty);
        let server = text_value(self.server, ValueOption::Server)?.and_then(nonempty);
        let world = text_value(self.world, ValueOption::World)?.and_then(nonempty);
        let profile = text_value(self.profile, ValueOption::Profile)?.and_then(nonempty);
        let offline_name = text_value(self.offline, ValueOption::Offline)?;
        let target = server
            .map(LaunchTarget::Server)
            .or_else(|| world.map(LaunchTarget::World));

        if let Some(instance_id) = instance_id {
            self.command.launch = Some(LaunchIntent {
                instance_id,
                target,
                profile,
                offline_name,
            });
        } else if target.is_some() || profile.is_some() || offline_name.is_some() {
            bail!("--server, --world, --profile and --offline require --launch");
        }
        Ok(self.command)
    }
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn text_value(value: Option<OsString>, option: ValueOption) -> Result<Option<String>> {
    value
        .map(|value| {
            value
                .into_string()
                .map_err(|_| anyhow!("The value of {} is not valid Unicode", option.name()))
        })
        .transpose()
}

pub(super) fn attached_value(argument: &OsStr, start: usize) -> OsString {
    let encoded = argument.as_encoded_bytes();
    assert!(encoded[..start].is_ascii());
    // SAFETY: This is a suffix of an OsStr from this Rust version and target,
    // split at the start or immediately after a valid ASCII substring.
    unsafe { OsStr::from_encoded_bytes_unchecked(&encoded[start..]) }.to_owned()
}

fn option_value(
    option: ValueOption,
    argument: &OsStr,
    attachment: Option<usize>,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<OsString> {
    if let Some(start) = attachment {
        return Ok(attached_value(argument, start));
    }
    args.next()
        .ok_or_else(|| anyhow!("Missing value after {}", option.name()))
}

/// Parses arguments after the executable name without resolving paths or URLs.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<CommandLine> {
    let mut args = args.into_iter().peekable();
    if args.peek().is_some_and(|argument| argument == "--updater") {
        args.next();
        let options = super::updater_cli::Options::parse(args)?;
        anyhow::ensure!(options.is_select_ui(), "Headless updater commands cannot be forwarded to a running launcher");
        return Ok(CommandLine {
            data_dir: options.data_dir.clone(),
            update_selection: Some(options),
            show_window: true,
            ..CommandLine::default()
        });
    }
    if args.peek().is_some_and(|argument| argument == "--open-archive") {
        args.next();
        let import = args.next().filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("An archive path or URL is required"))?;
        if args.next().is_some() {
            bail!("Expected a single archive path or URL");
        }
        return Ok(CommandLine { imports: vec![import], ..CommandLine::default() });
    }
    let mut parsed = ParsedOptions::default();
    let mut positional = Vec::new();

    while let Some(argument) = args.next() {
        let encoded = argument.as_encoded_bytes();
        if encoded == b"--" {
            positional.extend(args);
            break;
        }

        if let Some(long) = encoded.strip_prefix(b"--") {
            let (name, attachment) = match long.iter().position(|&byte| byte == b'=') {
                Some(equals) => (&long[..equals], Some(3 + equals)),
                None => (long, None),
            };
            match OptionKind::parse(name)? {
                OptionKind::Value(option) => {
                    let value = option_value(option, &argument, attachment, &mut args)?;
                    parsed.set_value(option, value);
                }
                _ if attachment.is_some() => {
                    bail!("Unexpected value after --{}", String::from_utf8_lossy(name));
                }
                flag => parsed.set_flag(flag),
            }
        } else if encoded.starts_with(b"-") && encoded.len() > 1 {
            for index in 1..encoded.len() {
                let name = &encoded[index..=index];
                let suffix = &encoded[index + 1..];
                match OptionKind::parse(name)? {
                    OptionKind::Value(option) => {
                        let attachment = (!suffix.is_empty())
                            .then(|| index + if suffix.starts_with(b"=") { 2 } else { 1 });
                        let value = option_value(option, &argument, attachment, &mut args)?;
                        parsed.set_value(option, value);
                        break;
                    }
                    _ if suffix.starts_with(b"=") => {
                        bail!("Unexpected value after -{}", String::from_utf8_lossy(name));
                    }
                    flag => parsed.set_flag(flag),
                }
            }
        } else {
            positional.push(argument);
        }
    }

    parsed.finish(positional)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args<const N: usize>(args: [&str; N]) -> Result<CommandLine> {
        parse(args.map(OsString::from))
    }

    #[test]
    fn shell_associations_accept_exactly_one_archive() -> Result<()> {
        let parsed = parse_args(["--open-archive", "C:\\My Packs\\Adventure.mrpack"])?;
        assert_eq!(parsed.imports, [OsString::from("C:\\My Packs\\Adventure.mrpack")]);
        assert_eq!(parsed.action, StartupAction::Run);
        assert!(parse_args(["--open-archive", "modrinth://modpack/fixture", "--launch", "instance"]).is_err());
        assert!(parse_args(["--open-archive"]).is_err());
        assert!(parse_args(["--open-archive", ""]).is_err());
        Ok(())
    }

    #[test]
    fn default_opens_launcher() {
        assert_eq!(parse_args([]).unwrap(), CommandLine::default());
    }

    #[test]
    fn only_explicit_updater_picker_can_enter_gui_startup() -> Result<()> {
        let command = parse_args(["--updater", "--select-ui", "--dir", "fixture", "--pre-release", "--allow-downgrade"])?;
        assert!(command.show_window);
        assert_eq!(command.data_dir, Some(PathBuf::from("fixture")));
        assert!(command.update_selection.unwrap().is_select_ui());
        assert!(parse_args(["--updater", "--check-only"]).is_err());
        assert!(parse_args(["--updater", "--list"]).is_err());
        Ok(())
    }

    #[test]
    fn accepts_upstream_and_rust_aliases_with_last_value_winning() {
        let parsed = parse_args([
            "--data-dir",
            "dir-one",
            "-ddir-two",
            "--launch=first",
            "-l=second",
            "--server",
            "[::1]:25565",
            "-w",
            "World",
            "-aAccount",
            "--profile=Selected Account",
            "--offline=",
            "--alive",
            "--show-window",
            "--show",
            "third",
        ])
        .unwrap();

        assert_eq!(parsed.data_dir, Some(PathBuf::from("dir-two")));
        assert_eq!(
            parsed.launch,
            Some(LaunchIntent {
                instance_id: "second".into(),
                target: Some(LaunchTarget::Server("[::1]:25565".into())),
                profile: Some("Selected Account".into()),
                offline_name: Some(String::new()),
            }),
        );
        assert!(parsed.alive);
        assert!(parsed.show_window);
        assert_eq!(parsed.show_instance.as_deref(), Some("third"));
    }

    #[test]
    fn clears_overwritten_scalar_values_and_keeps_offline_presence() {
        let parsed = parse_args([
            "--launch",
            "Instance",
            "--server",
            "localhost",
            "-s=",
            "--world=Local World",
            "-a",
            "Account",
            "--profile=",
            "-d",
            "data",
            "--dir=",
            "--show",
            "id",
            "--show=",
            "-o",
            "",
        ])
        .unwrap();

        assert_eq!(parsed.data_dir, None);
        assert_eq!(parsed.show_instance, None);
        assert_eq!(
            parsed.launch,
            Some(LaunchIntent {
                instance_id: "Instance".into(),
                target: Some(LaunchTarget::World("Local World".into())),
                profile: None,
                offline_name: Some(String::new()),
            }),
        );
        assert!(
            parse_args(["--launch=", "--profile="])
                .unwrap()
                .launch
                .is_none()
        );

        let offline_player =
            parse_args(["--launch", "MyInst", "-o", "Player"]).unwrap();
        assert_eq!(
            offline_player.launch.as_ref().and_then(|l| l.offline_name.as_deref()),
            Some("Player")
        );
        let offline_long =
            parse_args(["--launch=MyInst", "--offline=Alex"]).unwrap();
        assert_eq!(
            offline_long.launch.as_ref().and_then(|l| l.offline_name.as_deref()),
            Some("Alex")
        );
    }

    #[test]
    fn orders_explicit_imports_before_positionals() {
        let parsed = parse_args([
            "first.zip",
            "-I",
            "explicit-one.zip",
            "--import=explicit-two.zip",
            "second.zip",
            "-I=explicit-three.zip",
            "-Iexplicit-four.zip",
            "-",
            "--",
            "--launch",
            "third.zip",
        ])
        .unwrap();

        assert_eq!(
            parsed.imports,
            [
                "explicit-one.zip",
                "explicit-two.zip",
                "explicit-three.zip",
                "explicit-four.zip",
                "first.zip",
                "second.zip",
                "-",
                "--launch",
                "third.zip",
            ]
            .map(OsString::from),
        );
    }

    #[test]
    fn required_value_consumes_the_next_argument_even_with_a_dash() {
        let parsed = parse_args(["--launch", "-instance", "-I", "--", "pack.zip"]).unwrap();
        assert_eq!(parsed.launch.unwrap().instance_id, "-instance");
        assert_eq!(parsed.imports, ["--", "pack.zip"].map(OsString::from));
    }

    #[test]
    fn processes_terminal_actions_after_syntax_and_before_launch_validation() {
        assert_eq!(parse_args(["-hv"]).unwrap().action, StartupAction::Version);
        assert_eq!(parse_args(["-V"]).unwrap().action, StartupAction::Version);
        assert_eq!(
            parse_args(["--server", "localhost", "--help-all"])
                .unwrap()
                .action,
            StartupAction::Help,
        );
        assert_eq!(
            parse_args(["--list-versions", "--dir=versions"])
                .unwrap()
                .action,
            StartupAction::ListVersions,
        );
        assert!(parse_args(["--help", "--import"]).is_err());
        assert!(parse_args(["--version", "--alive=yes"]).is_err());
    }

    #[test]
    fn rejects_invalid_option_syntax_and_launch_combinations() {
        for option in ["--dir", "--launch", "--show", "--import", "--offline", "-s"] {
            assert!(
                parse_args([option])
                    .unwrap_err()
                    .to_string()
                    .contains("Missing value")
            );
        }
        for option in ["--server", "--world", "--profile", "--offline"] {
            assert!(
                parse_args([option, "value"])
                    .unwrap_err()
                    .to_string()
                    .contains("require --launch")
            );
        }
        assert!(parse_args(["--offline="]).is_err());
        assert!(parse_args(["--unexpected=attached"]).is_err());
        assert!(parse_args(["-hv=ignored"]).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn preserves_native_path_values_without_unicode_conversion() {
        #[cfg(unix)]
        let raw = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(b"resource-\xff.zip".to_vec())
        };
        #[cfg(windows)]
        let raw = {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[b'r' as u16, 0xd800, b'z' as u16])
        };
        assert!(raw.to_str().is_none());

        let mut attached = OsString::from("--import=");
        attached.push(&raw);
        let parsed = parse([OsString::from("-d"), raw.clone(), attached, raw.clone()]).unwrap();
        assert_eq!(parsed.data_dir, Some(PathBuf::from(&raw)));
        assert_eq!(parsed.imports, [raw.clone(), raw]);
    }
}
