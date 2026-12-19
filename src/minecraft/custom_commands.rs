use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    path::Path,
    process::{Command, Stdio},
    sync::{LazyLock, atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::OUTPUT_DRAIN_GRACE;
use super::assets_libs::check_cancelled;
use super::launch::{ChildGuard, read_game_output};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct LaunchCommands {
    pub(crate) pre_load: String,
    pub(crate) pre_launch: String,
    pub(crate) wrapper: String,
    pub(crate) post_exit: String,
}

#[derive(Clone, Copy)]
pub(super) enum CommandPhase {
    PreLoad,
    PreLaunch,
    PostExit,
}

impl CommandPhase {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::PreLoad => "Pre-Load",
            Self::PreLaunch => "Pre-Launch",
            Self::PostExit => "Post-Launch",
        }
    }
}

pub(super) struct CommandContext<'a> {
    pub(super) instance_name: &'a str,
    pub(super) instance_id: &'a str,
    pub(super) instance_dir: &'a Path,
    pub(super) game_dir: &'a Path,
    pub(super) java: &'a Path,
    pub(super) java_arguments: &'a [String],
    pub(super) environment: &'a BTreeMap<String, String>,
}

type Environment = BTreeMap<OsString, OsString>;

impl CommandContext<'_> {
    fn process_environment(&self) -> Environment {
        let mut environment = clean_environment(env::vars_os());
        for (key, value) in [
            ("INST_NAME", self.instance_name.into()),
            ("INST_ID", self.instance_id.into()),
            ("INST_DIR", self.instance_dir.as_os_str().to_owned()),
            ("INST_MC_DIR", self.game_dir.as_os_str().to_owned()),
            ("INST_JAVA", self.java.as_os_str().to_owned()),
            ("INST_JAVA_ARGS", self.java_arguments.join(" ").into()),
            ("NO_COLOR", "1".into()),
        ] {
            environment.insert(key.into(), value);
        }
        if cfg!(target_os = "macos")
            && let Some(overlay) = environment.get(OsStr::new("STEAM_DYLD_INSERT_LIBRARIES"))
            && !overlay.is_empty()
        {
            environment.insert("DYLD_INSERT_LIBRARIES".into(), overlay.clone());
        }
        for (key, value) in self.environment {
            environment.insert(environment_key(OsStr::new(key)), value.into());
        }
        environment
    }

    pub(super) fn prepare_game(
        &self,
        wrapper: &str,
        arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Command> {
        self.prepare_game_with_program(self.java, wrapper, arguments)
    }

    pub(super) fn prepare_game_with_program(
        &self,
        program: &Path,
        wrapper: &str,
        arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Command> {
        let environment = self.process_environment();
        let mut command = if wrapper.trim().is_empty() {
            self.direct_command(program, &environment)?
        } else {
            let mut command = self
                .prepare_command(wrapper, &environment)
                .context("Prepare wrapper command")?;
            command.arg(program);
            command
        };
        command.args(arguments);
        Ok(command)
    }

    pub(super) fn run(
        &self,
        phase: CommandPhase,
        command: &str,
        cancelled: &AtomicBool,
        mut on_line: impl FnMut(String),
    ) -> Result<()> {
        if command.trim().is_empty() {
            return Ok(());
        }
        let phase = phase.label();
        check_cancelled(cancelled)?;
        let environment = self.process_environment();
        let mut command = self
            .prepare_command(command, &environment)
            .with_context(|| format!("Prepare {phase} command"))?;
        on_line(format!("Running {phase} command"));
        check_cancelled(cancelled)?;
        let mut child = ChildGuard(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .with_context(|| format!("Start {phase} command"))?,
        );
        let stdout = child
            .0
            .stdout
            .take()
            .context("Read custom command output")?;
        let stderr = child
            .0
            .stderr
            .take()
            .context("Read custom command errors")?;
        let (sender, receiver) = mpsc::sync_channel(64);
        let err_sender = sender.clone();
        thread::spawn(move || read_game_output(stdout, |line| sender.send(line).is_ok()));
        thread::spawn(move || read_game_output(stderr, |line| err_sender.send(line).is_ok()));
        const POLL: Duration = Duration::from_millis(50);
        let mut disconnected = false;
        let mut exited_at = None;
        let mut last_poll = Instant::now();
        let status = loop {
            check_cancelled(cancelled)?;
            if disconnected {
                thread::sleep(POLL);
            } else {
                match receiver.recv_timeout(POLL) {
                    Ok(line) => on_line(String::from_utf8_lossy(&line).into_owned()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                }
            }
            if disconnected || last_poll.elapsed() >= POLL {
                last_poll = Instant::now();
                if let Some(status) = child
                    .0
                    .try_wait()
                    .with_context(|| format!("Check {phase} command"))?
                {
                    let exited = *exited_at.get_or_insert_with(Instant::now);
                    if disconnected || exited.elapsed() >= OUTPUT_DRAIN_GRACE {
                        break status;
                    }
                }
            }
        };
        ensure!(status.success(), "{phase} command failed with {status}");
        on_line(format!("{phase} command ran successfully"));
        Ok(())
    }

    fn prepare_command(&self, input: &str, environment: &Environment) -> Result<Command> {
        let mut arguments = command_arguments(input, environment);
        let program = arguments.next().context("Command is empty")?;
        let mut command = self.direct_command(Path::new(&program), environment)?;
        command.args(arguments);
        Ok(command)
    }

    fn direct_command(&self, program: &Path, environment: &Environment) -> Result<Command> {
        // Rust implicitly dispatches Windows batch files through cmd.exe.
        // An explicitly selected interpreter is the way to run such scripts.
        if cfg!(windows) {
            let name = program.as_os_str().to_string_lossy();
            let name = name.trim_end_matches([' ', '.']).to_ascii_lowercase();
            ensure!(
                !name.ends_with(".bat") && !name.ends_with(".cmd"),
                "Select an explicit command interpreter to run a Windows batch file"
            );
        }
        let mut command = if program.is_relative()
            && program
                .parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty())
        {
            Command::new(self.game_dir.join(program))
        } else {
            Command::new(program)
        };
        command
            .current_dir(self.game_dir)
            .env_clear()
            .envs(environment);
        Ok(command)
    }
}

/// Apply substitution after splitting, using the same environment as the child.
pub(crate) fn command_arguments<'a>(
    input: &str,
    environment: &'a BTreeMap<OsString, OsString>,
) -> impl Iterator<Item = OsString> + 'a {
    split_args(input)
        .into_iter()
        .map(|argument| expand_variables(&argument, environment))
}

pub(crate) fn quote_argument(argument: &str) -> String {
    format!(r#""{}""#, argument.replace('\\', r"\\").replace('"', r#"\""#))
}

#[cfg(test)]
#[test]
fn quoted_world_tool_paths_round_trip() {
    for path in [r"C:\Program Files\NBT Tool\tool.exe", r#"/home/Test Files/Tool "special""#, r"C:\Portable\"] {
        let command = format!("{} ${{WORLD_PATH}}", quote_argument(path));
        assert_eq!(split_args(&command), [path, "${WORLD_PATH}"]);
    }
}

/// Tokenize like Prism's Commandline::splitArgs. In a quoted token, backslashes
/// only escape other backslashes and that token's matching quote.
pub(crate) fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut input = input.chars().peekable();
    while let Some(character) = input.next() {
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            } else if character == '\\' {
                current.push(
                    input
                        .next_if(|&next| next == delimiter || next == '\\')
                        .unwrap_or(character),
                );
            } else {
                current.push(character);
            }
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
        } else if character.is_whitespace() {
            if !current.is_empty() {
                args.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn expand_variables(input: &str, environment: &Environment) -> OsString {
    let mut expanded = OsString::new();
    let mut remaining = input;
    while let Some(index) = remaining.find('$') {
        expanded.push(&remaining[..index]);
        remaining = &remaining[index..];
        let rest = &remaining[1..];
        let Some(first) = rest.chars().next() else {
            break;
        };
        let (key, end, unbraced) = if first == '{' {
            let Some(end) = rest.find('}') else { break };
            (&rest[1..end], end + 2, false)
        } else if is_variable_name_character(first) {
            let end = rest
                .find(|character| !is_variable_name_character(character))
                .unwrap_or(rest.len());
            (&rest[..end], end + 1, true)
        } else {
            let end = 1 + first.len_utf8();
            expanded.push(&remaining[..end]);
            remaining = &remaining[end..];
            continue;
        };
        if let Some(value) = environment
            .get(&environment_key(OsStr::new(key)))
            .filter(|value| !value.is_empty())
        {
            expanded.push(value);
            remaining = &remaining[end..];
        } else {
            // Prism consumes the terminating character when an unbraced
            // reference was unknown, and does not reconsider it as a new '$'.
            let delimiter = unbraced
                .then(|| remaining[end..].chars().next())
                .flatten()
                .map_or(0, char::len_utf8);
            expanded.push(&remaining[..end + delimiter]);
            remaining = &remaining[end + delimiter..];
        }
    }
    expanded.push(remaining);
    expanded
}

fn is_variable_name_character(character: char) -> bool {
    if character.is_ascii() {
        return character == '_' || character.is_ascii_alphanumeric();
    }
    // The upstream QString scanner sees UTF-16 code units individually.
    static LETTER_OR_NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").unwrap());
    character.len_utf16() == 1 && LETTER_OR_NUMBER.is_match(character.encode_utf8(&mut [0; 4]))
}

pub(super) fn clean_environment(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> BTreeMap<OsString, OsString> {
    use crate::java_detector::AMBIENT_JAVA_ENVIRONMENT_VARIABLES;
    let raw: Environment = variables
        .into_iter()
        .map(|(key, value)| (environment_key(&key), value))
        .collect();
    let stripped = |key: &str| {
        ["QT_PLUGIN_PATH", "QT_FONTPATH"].contains(&key)
            || cfg!(any(
                target_os = "linux",
                target_os = "freebsd",
                target_os = "openbsd"
            )) && ["LD_LIBRARY_PATH", "LD_PRELOAD"].contains(&key)
    };
    let mut environment = Environment::new();
    for (key, value) in &raw {
        let mut value = value.clone();
        if let Some(name) = key.to_str() {
            if AMBIENT_JAVA_ENVIRONMENT_VARIABLES.contains(&name) || name.starts_with("LAUNCHER_") {
                continue;
            }
            if stripped(name)
                && let Some(original) = value.to_str()
            {
                let remove = raw
                    .get(OsStr::new(&format!("LAUNCHER_{name}")))
                    .and_then(|remove| remove.to_str())
                    .unwrap_or_default();
                value = strip_variable_entries(original, remove).into();
            }
            if cfg!(any(
                target_os = "linux",
                target_os = "freebsd",
                target_os = "openbsd"
            )) && name == "XMODIFIERS"
                && let Some(original) = value.to_str()
            {
                value = original.replace("@im=ibus", "").into();
            }
        }
        environment.insert(key.clone(), value);
    }
    if cfg!(target_os = "linux") {
        environment.entry("LD_LIBRARY_PATH".into()).or_default();
    }
    environment
}

fn strip_variable_entries(target: &str, remove: &str) -> String {
    if remove.is_empty() {
        return target.to_owned();
    }
    let separator = if cfg!(windows) { ";" } else { ":" };
    let mut entries: Vec<_> = target.split(separator).collect();
    for unwanted in remove.split(separator) {
        if let Some(index) = entries.iter().position(|entry| *entry == unwanted) {
            entries.remove(index);
        }
    }
    entries.join(separator)
}

fn environment_key(key: &OsStr) -> OsString {
    if cfg!(windows) {
        key.to_ascii_uppercase()
    } else {
        key.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_prism_arguments_without_shell_expansion() {
        for (input, expected) in [
            ("a b c", vec!["a", "b", "c"]),
            (r#"a "b c" d"#, vec!["a", "b c", "d"]),
            (
                r"-Dorg.lwjgl.glfw.libname=C:\Users\user\glfw3.dll",
                vec![r"-Dorg.lwjgl.glfw.libname=C:\Users\user\glfw3.dll"],
            ),
            (
                r#"-Dorg.lwjgl.glfw.libname="C:\Users\test user\glfw3.dll""#,
                vec![r"-Dorg.lwjgl.glfw.libname=C:\Users\test user\glfw3.dll"],
            ),
            (
                r#""-Dorg.lwjgl.glfw.libname=C:\Users\test user\glfw3.dll""#,
                vec![r"-Dorg.lwjgl.glfw.libname=C:\Users\test user\glfw3.dll"],
            ),
            (
                r"-Dfoo='C:\Users\test user\glfw3.dll'",
                vec![r"-Dfoo=C:\Users\test user\glfw3.dll"],
            ),
            (r#"-Dfoo="say \"hi\" now""#, vec![r#"-Dfoo=say "hi" now"#]),
            (
                r#"-Dfoo="C:\\path\\file.dll""#,
                vec![r"-Dfoo=C:\path\file.dll"],
            ),
            (r#""" x'' 'unfinished quote"#, vec!["x", "unfinished quote"]),
            (
                r#"a \\; $(tool) | & * %PATH%"#,
                vec!["a", r"\\;", "$(tool)", "|", "&", "*", "%PATH%"],
            ),
        ] {
            assert_eq!(split_args(input), expected, "{input}");
        }
    }

    #[test]
    fn substitutes_once_after_tokenization_and_preserves_unknowns() {
        let environment = Environment::from([
            ("NAMED".into(), "value with spaces".into()),
            ("SECOND".into(), "$NAMED".into()),
            ("EMPTY".into(), "".into()),
        ]);
        for (input, expected) in [
            ("$NAMED", "value with spaces"),
            ("${NAMED}/file", "value with spaces/file"),
            ("$NAMED$SECOND", "value with spaces$NAMED"),
            ("$UNKNOWN$NAMED", "$UNKNOWN$NAMED"),
            ("${UNKNOWN}$NAMED", "${UNKNOWN}value with spaces"),
            (
                "$EMPTY $UNKNOWN $$NAMED ${NAMED",
                "$EMPTY $UNKNOWN $$NAMED ${NAMED",
            ),
        ] {
            assert_eq!(
                expand_variables(input, &environment),
                OsStr::new(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn cleans_inherited_environment_before_instance_overrides() {
        let separator = if cfg!(windows) { ';' } else { ':' };
        let fixture = [
            ("JAVA_TOOL_OPTIONS", "removed".into()),
            ("CLASSPATH", "removed".into()),
            ("LAUNCHER_EXTRA", "removed".into()),
            (
                "QT_PLUGIN_PATH",
                format!("one{separator}launcher{separator}launcher{separator}two"),
            ),
            ("LAUNCHER_QT_PLUGIN_PATH", "launcher".into()),
            ("XMODIFIERS", "@im=ibus@im=other".into()),
            ("PRISM_RUST_CUSTOM", "keep".into()),
        ];
        let cleaned = clean_environment(fixture.map(|(key, value)| (key.into(), value.into())));
        for key in [
            "JAVA_TOOL_OPTIONS",
            "CLASSPATH",
            "LAUNCHER_EXTRA",
            "LAUNCHER_QT_PLUGIN_PATH",
        ] {
            assert!(!cleaned.contains_key(OsStr::new(key)));
        }
        assert_eq!(
            cleaned[OsStr::new("QT_PLUGIN_PATH")],
            OsStr::new(&format!("one{separator}launcher{separator}two"))
        );
        let modifiers = if cfg!(any(
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd"
        )) {
            "@im=other"
        } else {
            "@im=ibus@im=other"
        };
        assert_eq!(cleaned[OsStr::new("XMODIFIERS")], OsStr::new(modifiers));
        assert_eq!(cleaned[OsStr::new("PRISM_RUST_CUSTOM")], OsStr::new("keep"));
    }

    fn command_context<'a>(
        working_dir: &'a Path,
        java: &'a Path,
        java_arguments: &'a [String],
        environment: &'a BTreeMap<String, String>,
    ) -> CommandContext<'a> {
        CommandContext {
            instance_name: "Fixture with spaces",
            instance_id: "fixture-id",
            instance_dir: working_dir,
            game_dir: working_dir,
            java,
            java_arguments,
            environment,
        }
    }

    #[test]
    fn wrapper_keeps_program_and_java_argv_separate() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let java = directory.path().join("Java executable.exe");
        let java_arguments = ["-Dpath=with spaces".into()];
        let environment = BTreeMap::from([
            ("CASE".into(), "custom env".into()),
            ("NO_COLOR".into(), "custom".into()),
        ]);
        let context = command_context(directory.path(), &java, &java_arguments, &environment);
        let wrapped = context.prepare_game(
            "wrapper '$INST_NAME' $CASE",
            ["--gameDir", "path with spaces", "|", "$(literal)"],
        )?;
        assert_eq!(wrapped.get_program(), OsStr::new("wrapper"));
        assert_eq!(wrapped.get_current_dir(), Some(directory.path()));
        assert_eq!(
            wrapped.get_args().collect::<Vec<_>>(),
            [
                OsStr::new("Fixture with spaces"),
                OsStr::new("custom env"),
                java.as_os_str(),
                OsStr::new("--gameDir"),
                OsStr::new("path with spaces"),
                OsStr::new("|"),
                OsStr::new("$(literal)"),
            ]
        );
        let environment: BTreeMap<_, _> = wrapped.get_envs().collect();
        assert_eq!(
            environment[OsStr::new("INST_JAVA_ARGS")],
            Some(OsStr::new("-Dpath=with spaces"))
        );
        assert_eq!(
            environment[OsStr::new("NO_COLOR")],
            Some(OsStr::new("custom"))
        );
        assert_eq!(environment[OsStr::new("INST_JAVA")], Some(java.as_os_str()));
        assert!(context.prepare_game("''", ["-version"]).is_err());
        assert_eq!(
            context.prepare_game(" ", ["-version"])?.get_program(),
            java.as_os_str()
        );
        if cfg!(windows) {
            assert!(
                context
                    .prepare_game("'wrapper.CmD. '", ["-version"])
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "Executed by the custom hook test using a local fixture environment"]
    fn hook_child_fixture() -> Result<()> {
        use std::io::Write;

        match env::var("PRISM_RUST_HOOK_FIXTURE").as_deref() {
            Ok("complete") => {
                assert_eq!(env::var("INST_NAME")?, "Fixture with spaces");
                assert_eq!(env::var("INST_ID")?, "fixture-id");
                assert_eq!(
                    env::current_dir()?.canonicalize()?,
                    Path::new(&env::var_os("INST_MC_DIR").unwrap()).canonicalize()?
                );
                println!("hook fixture stdout");
                eprintln!("hook fixture stderr");
            }
            Ok("cancel") => {
                println!("hook fixture ready");
                std::io::stdout().flush()?;
                thread::sleep(Duration::from_secs(15));
            }
            Ok("fail") => anyhow::bail!("fixture exit error"),
            _ => {}
        }
        Ok(())
    }

    #[test]
    fn hooks_stream_output_propagate_failure_and_cancel() -> Result<()> {
        use std::sync::atomic::Ordering;

        let directory = tempfile::tempdir()?;
        let executable = env::current_exe()?;
        let test_module = module_path!().split_once("::").unwrap().1;
        let input = format!(
            "$PRISM_RUST_HOOK_PROGRAM --ignored --exact {test_module}::hook_child_fixture --nocapture"
        );
        for (mode, phase) in [
            ("complete", CommandPhase::PreLoad),
            ("fail", CommandPhase::PostExit),
            ("cancel", CommandPhase::PreLaunch),
        ] {
            let environment = BTreeMap::from([
                ("PRISM_RUST_HOOK_FIXTURE".into(), mode.into()),
                (
                    "PRISM_RUST_HOOK_PROGRAM".into(),
                    executable.to_string_lossy().into_owned(),
                ),
            ]);
            let context = command_context(directory.path(), &executable, &[], &environment);
            let cancelled = AtomicBool::new(false);
            let mut lines = Vec::new();
            let started = Instant::now();
            let result = context.run(phase, &input, &cancelled, |line| {
                if line.contains("hook fixture ready") {
                    cancelled.store(true, Ordering::Relaxed);
                }
                lines.push(line);
            });
            match mode {
                "complete" => {
                    result?;
                    assert!(
                        lines
                            .iter()
                            .any(|line| line.contains("hook fixture stdout"))
                    );
                    assert!(
                        lines
                            .iter()
                            .any(|line| line.contains("hook fixture stderr"))
                    );
                }
                "fail" => assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("Post-Launch command failed")
                ),
                "cancel" => {
                    assert_eq!(result.unwrap_err().to_string(), "Launch was canceled");
                    assert!(started.elapsed() < Duration::from_secs(10));
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    }

    #[test]
    fn whitespace_only_command_is_noop_and_empty_remove_preserves_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = Path::new("nonexistent-java");
        let env = BTreeMap::new();
        let context = command_context(dir.path(), exe, &[], &env);
        context.run(
            CommandPhase::PreLoad,
            "  \t \n ",
            &AtomicBool::new(false),
            |_| panic!("whitespace command should not log or execute"),
        )?;

        let sep = if cfg!(windows) { ';' } else { ':' };
        let val = format!("one{sep}{sep}two");
        assert_eq!(strip_variable_entries(&val, ""), val);
        Ok(())
    }
}
