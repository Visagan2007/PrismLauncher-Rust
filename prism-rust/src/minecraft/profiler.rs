use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};

#[derive(Debug)]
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

    pub(super) fn start(&self, pid: u32) -> Result<String> {
        let mut command = match self {
            Self::Generic => return Ok(format!("Started process: {pid}")),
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
        let mut process = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| {
                format!("Start profiler {}", command.get_program().to_string_lossy())
            })?;
        std::thread::spawn(move || {
            let _ = process.wait();
        });
        Ok(match self {
            Self::JProfilerAttach { port, .. } => format!("Listening on port: {port}"),
            _ => "VisualVM started".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_profiler_availability_and_exposes_the_profiled_pid() -> Result<()> {
        assert!(Profiler::configured("", "", 42042, "")?.is_none());
        let generic = Profiler::configured("generic", "", 42042, "")?.unwrap();
        assert_eq!(generic.start(17)?, "Started process: 17");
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
