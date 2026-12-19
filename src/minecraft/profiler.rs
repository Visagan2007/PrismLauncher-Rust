use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail, ensure};

mod startup;
pub(crate) use startup::ProfilerPrompt;
pub(super) use startup::{StartupGate, wait_in_embedded_host};

#[derive(Clone, Debug)]
pub(crate) enum Profiler {
    Generic,
    JProfilerAttach { program: PathBuf, port: u16 },
    VisualVm(PathBuf),
}

impl Profiler {
    pub(crate) fn configured(
        key: &str,
        jprofiler: &str,
        port: u16,
        visual_vm: &str,
    ) -> Result<Option<Self>> {
        Ok(Some(match key {
            "" => return Ok(None),
            "generic" => Self::Generic,
            "jprofiler" => {
                ensure!(
                    !jprofiler.trim().is_empty(),
                    "Set the JProfiler installation folder in External Tools."
                );
                let bin = PathBuf::from(jprofiler.trim()).join("bin");
                let program = bin.join(if cfg!(windows) {
                    "jpenable.exe"
                } else {
                    "jpenable"
                });
                ensure!(program.is_file(), "Could not find {}.", program.display());
                ensure!(port != 0, "Set a nonzero JProfiler port in External Tools.");
                Self::JProfilerAttach { program, port }
            }
            "jvisualvm" => {
                let executable = visual_vm.trim();
                let program = if executable.is_empty() {
                    std::env::var_os("PATH")
                        .into_iter()
                        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
                        .flat_map(|dir| {
                            ["jvisualvm", "visualvm", "visualvm.exe"]
                                .map(move |name| dir.join(name))
                        })
                        .find(|candidate| candidate.is_file())
                        .context("Set the VisualVM executable in External Tools.")?
                } else {
                    PathBuf::from(executable)
                };
                ensure!(
                    program.is_file()
                        && program.file_name().is_some_and(|name| name
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains("visualvm")),
                    "Invalid path to VisualVM: {}",
                    program.display()
                );
                Self::VisualVm(program)
            }
            _ => bail!("Unknown profiler: {key}"),
        }))
    }

    fn start(&self, pid: u32) -> Result<StartedProfiler> {
        let mut command = match self {
            Self::Generic => {
                return Ok(StartedProfiler {
                    message: format!("Started process: {pid}"),
                    process: None,
                    visualvm: false,
                });
            }
            Self::JProfilerAttach { program, port } => {
                let mut command = Command::new(program);
                command.args(["-d", &pid.to_string(), "--gui", "-p", &port.to_string()]);
                command
            }
            Self::VisualVm(program) => {
                let mut command = Command::new(program);
                command.args(["--openpid", &pid.to_string()]);
                command
            }
        };
        let process = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| {
                format!("Start profiler {}", command.get_program().to_string_lossy())
            })?;
        Ok(StartedProfiler {
            process: Some(process),
            message: match self {
                Self::JProfilerAttach { port, .. } => format!("Listening on port: {port}"),
                _ => "VisualVM started".to_owned(),
            },
            visualvm: matches!(self, Self::VisualVm(_)),
        })
    }
}

struct StartedProfiler {
    process: Option<Child>,
    message: String,
    visualvm: bool,
}

impl StartedProfiler {
    fn check_startup(&mut self) -> Result<()> {
        if let Some(process) = &mut self.process
            && let Some(status) = process.try_wait().context("Check profiler startup")?
        {
            self.process = None;
            // On Windows, the NetBeans launcher used by VisualVM returns
            // CLIHandler.Status.CONNECTED (-252) when it forwards arguments
            // to an already-running application.
            let forwarded = self.visualvm && cfg!(windows) && status.code() == Some(-252);
            ensure!(
                status.success() || forwarded,
                "The profiler exited during startup with {status}"
            );
        }
        Ok(())
    }

    fn detach(&mut self) {
        if let Some(mut process) = self.process.take() {
            std::thread::spawn(move || {
                let _ = process.wait();
            });
        }
    }
}

impl Drop for StartedProfiler {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_profiler_availability_and_exposes_the_profiled_pid() -> Result<()> {
        assert!(Profiler::configured("", "", 42042, "")?.is_none());
        let generic = Profiler::configured("generic", "", 42042, "")?.unwrap();
        assert_eq!(generic.start(17)?.message, "Started process: 17");
        assert!(Profiler::configured("jprofiler", "", 42042, "").is_err());
        let fixture = tempfile::tempdir()?;
        let visual_vm = fixture.path().join("visualvm.exe");
        std::fs::write(&visual_vm, "")?;
        assert!(matches!(
            Profiler::configured("jvisualvm", "", 42042, visual_vm.to_str().unwrap())?,
            Some(Profiler::VisualVm(path)) if path == visual_vm
        ));
        Ok(())
    }
}
