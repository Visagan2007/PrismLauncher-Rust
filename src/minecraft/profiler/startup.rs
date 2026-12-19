use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
#[cfg(not(windows))]
use sysinfo::UpdateKind;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use super::Profiler;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const PROTOCOL_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(35);
const GATE_OPTION: &str = "-Dprismrust.profiler.gateToken=";
const ENTRY_CLASS: &str = "prismrust.profiler.StartupGate";

#[repr(u8)]
#[derive(Clone, Copy)]
enum Decision {
    Waiting = 0,
    Launch = 1,
    Abort = 2,
}

#[derive(Clone, Debug)]
pub(crate) struct ProfilerPrompt {
    pub message: String,
    pub pid: u32,
    decision: Arc<AtomicU8>,
}

impl PartialEq for ProfilerPrompt {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.decision, &other.decision)
    }
}

impl Eq for ProfilerPrompt {}

impl ProfilerPrompt {
    pub(crate) fn new(message: String, pid: u32) -> Self {
        Self {
            message,
            pid,
            decision: Arc::new(AtomicU8::new(Decision::Waiting as u8)),
        }
    }

    #[cfg(test)]
    pub(crate) fn launch_selected(&self) -> bool {
        self.decision.load(Ordering::Acquire) == Decision::Launch as u8
    }

    pub(crate) fn resolve(&self, launch: bool) {
        let decision = if launch {
            Decision::Launch
        } else {
            Decision::Abort
        };
        let _ = self.decision.compare_exchange(
            Decision::Waiting as u8,
            decision as u8,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }
}

/// Owns a local launch handshake and keeps the generated entry class alive
/// for the lifetime of the game. The JVM is initialized before it connects.
pub(in crate::minecraft) struct StartupGate {
    listener: Option<TcpListener>,
    token: String,
    entry_directory: Option<tempfile::TempDir>,
    #[cfg(not(windows))]
    argument: OsString,
}

impl StartupGate {
    pub(in crate::minecraft) fn prepare(
        arguments: &mut Vec<OsString>,
        main_class: Option<&str>,
        fallback_classpath: &str,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .context("Open a local JVM startup connection")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let argument = OsString::from(format!("{GATE_OPTION}{port}:{token}"));
        arguments.push(argument.clone());
        let entry_directory = if let Some(main_class) = main_class {
            let directory = tempfile::tempdir()
                .context("Create the temporary profiler entry class directory")?;
            let name = ENTRY_CLASS.replace('.', "/");
            let class_file = directory.path().join(format!("{name}.class"));
            std::fs::create_dir_all(
                class_file
                    .parent()
                    .context("Missing profiler class directory")?,
            )?;
            let bytes = crate::minecraft::legacy_applet::profiler_gate_class(
                &name, main_class, port, &token,
            )?;
            std::fs::write(class_file, bytes)
                .context("Write the Rust-generated profiler entry class")?;
            prepend_classpath(arguments, directory.path(), fallback_classpath)?;
            Some(directory)
        } else {
            None
        };
        Ok(Self {
            listener: Some(listener),
            token,
            entry_directory,
            #[cfg(not(windows))]
            argument,
        })
    }

    pub(in crate::minecraft) fn entry_class<'a>(&self, original: &'a str) -> &'a str {
        if self.entry_directory.is_some() {
            ENTRY_CLASS
        } else {
            original
        }
    }

    pub(in crate::minecraft) fn wait_for_launch(
        &mut self,
        child: &mut Child,
        profiler: &Profiler,
        cancelled: &AtomicBool,
        mut poll_output: impl FnMut(),
        ready: impl FnOnce(ProfilerPrompt),
    ) -> Result<u32> {
        let listener = self
            .listener
            .take()
            .context("The JVM startup gate was already used")?;
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut stream = loop {
            poll_output();
            check_waiting(child, cancelled)?;
            match listener.accept() {
                Ok((stream, peer)) if peer.ip().is_loopback() => break stream,
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => {
                    return Err(error).context("Accept the Minecraft JVM startup connection");
                }
            }
            ensure!(
                Instant::now() < deadline,
                "The Minecraft JVM did not reach profiler startup"
            );
            thread::sleep(POLL);
        };
        drop(listener);
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(PROTOCOL_TIMEOUT))?;
        stream.set_write_timeout(Some(PROTOCOL_TIMEOUT))?;
        let expected = token_message(&self.token);
        let mut message = vec![0; expected.len()];
        stream
            .read_exact(&mut message)
            .context("Read the JVM startup token")?;
        ensure!(message == expected, "Invalid JVM startup token");
        #[cfg(windows)]
        let pid = find_jvm_pid(child.id(), &stream)?;
        #[cfg(not(windows))]
        let pid = find_jvm_pid(child.id(), &self.argument)?;
        let mut connection = GateConnection {
            stream,
            released: false,
        };
        let mut attached = profiler.start(pid)?;
        if attached.process.is_some() {
            let startup_check = Instant::now() + Duration::from_millis(250);
            while Instant::now() < startup_check {
                poll_output();
                check_waiting(child, cancelled)?;
                attached.check_startup()?;
                thread::sleep(POLL);
            }
        }
        let prompt = ProfilerPrompt::new(attached.message.clone(), pid);
        ready(prompt.clone());
        loop {
            poll_output();
            check_waiting(child, cancelled)?;
            attached.check_startup()?;
            match prompt.decision.load(Ordering::Acquire) {
                value if value == Decision::Launch as u8 => break,
                value if value == Decision::Abort as u8 => bail!("Profiler launch cancelled"),
                _ => thread::sleep(POLL),
            }
        }
        connection
            .stream
            .write_all(&[1])
            .context("Release the Minecraft application entry point")?;
        connection.released = true;
        attached.detach();
        Ok(pid)
    }
}

struct GateConnection {
    stream: TcpStream,
    released: bool,
}

impl Drop for GateConnection {
    fn drop(&mut self) {
        if !self.released {
            // Any error or user cancellation stops the game before main.
            let _ = self.stream.write_all(&[0]);
        }
    }
}

fn token_message(token: &str) -> Vec<u8> {
    // Match DataOutputStream.writeUTF for our fixed-size ASCII token.
    let mut message = (token.len() as u16).to_be_bytes().to_vec();
    message.extend_from_slice(token.as_bytes());
    message
}

pub(in crate::minecraft) fn wait_in_embedded_host(options: &[OsString]) -> Result<bool> {
    let Some(value) = options
        .iter()
        .rev()
        .find_map(|arg| arg.to_str()?.strip_prefix(GATE_OPTION))
    else {
        return Ok(true);
    };
    let (port, token) = value
        .split_once(':')
        .context("Invalid JVM startup gate option")?;
    let port: u16 = port.parse().context("Invalid JVM startup gate port")?;
    ensure!(
        port != 0 && token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid JVM startup gate token"
    );
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), PROTOCOL_TIMEOUT)
            .context("Connect the initialized Rust JVM host to the profiler gate")?;
    stream.set_write_timeout(Some(PROTOCOL_TIMEOUT))?;
    stream
        .write_all(&token_message(token))
        .context("Send the Rust JVM host startup token")?;
    let mut release = [0];
    stream
        .read_exact(&mut release)
        .context("Wait for profiler launch approval")?;
    ensure!(release[0] <= 1, "Invalid profiler launch approval");
    Ok(release == [1])
}

fn prepend_classpath(
    arguments: &mut Vec<OsString>,
    directory: &Path,
    fallback: &str,
) -> Result<()> {
    let prefix =
        std::env::join_paths([directory]).context("Create the profiler classpath entry")?;
    let prepend = |path: &OsStr| {
        let mut combined = prefix.clone();
        combined.push(if cfg!(windows) { ";" } else { ":" });
        combined.push(path);
        combined
    };
    // Preserve the effective classpath, including custom JVM arguments and
    // loader overrides. Java uses the last classpath option in the command.
    for index in (0..arguments.len()).rev() {
        if ["-cp", "-classpath", "--class-path"]
            .iter()
            .any(|flag| arguments[index] == *flag)
        {
            let path = arguments
                .get_mut(index + 1)
                .context("Missing Java classpath value")?;
            *path = prepend(path);
            return Ok(());
        }
        if let Some(argument) = arguments[index].to_str() {
            for option in ["--class-path=", "-Djava.class.path="] {
                if let Some(path) = argument.strip_prefix(option) {
                    let mut extended = OsString::from(option);
                    extended.push(prepend(OsStr::new(path)));
                    arguments[index] = extended;
                    return Ok(());
                }
            }
        }
    }
    arguments.extend(["-cp".into(), prepend(OsStr::new(fallback))]);
    Ok(())
}

fn check_waiting(child: &mut Child, cancelled: &AtomicBool) -> Result<()> {
    ensure!(
        !cancelled.load(Ordering::Acquire),
        "Profiler launch cancelled"
    );
    if let Some(status) = child.try_wait().context("Check the JVM before launch")? {
        bail!("The Minecraft JVM exited before the profiler released it ({status})");
    }
    Ok(())
}

fn process_tree() -> Result<System> {
    let mut system = System::new().context("Read the game process tree")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    Ok(system)
}

#[cfg(not(windows))]
fn find_jvm_pid(root: u32, argument: &OsString) -> Result<u32> {
    let root = Pid::from_u32(root);
    let mut system = process_tree()?;
    let related: Vec<_> = system
        .processes()
        .keys()
        .filter_map(|&pid| ancestor_depth(&system, pid, root).map(|depth| (depth, pid)))
        .collect();
    let pids: Vec<_> = related.iter().map(|(_, pid)| *pid).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always),
    );
    let mut matching: Vec<_> = related
        .into_iter()
        .filter(|(_, pid)| {
            system
                .process(*pid)
                .is_some_and(|process| process.cmd().iter().any(|arg| arg == argument))
        })
        .collect();
    matching.sort_unstable_by_key(|(depth, _)| std::cmp::Reverse(*depth));
    let Some(&(depth, pid)) = matching.first() else {
        bail!("Could not identify the Java process started by the launch command");
    };
    ensure!(
        matching.get(1).is_none_or(|(second, _)| *second < depth),
        "More than one Java process matched the profiler launch"
    );
    Ok(pid.as_u32())
}

#[cfg(windows)]
fn find_jvm_pid(root: u32, stream: &TcpStream) -> Result<u32> {
    use std::net::SocketAddr;
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, TCP_TABLE_OWNER_PID_CONNECTIONS,
    };
    use windows::Win32::Networking::WinSock::AF_INET;

    let (SocketAddr::V4(peer), SocketAddr::V4(local)) = (stream.peer_addr()?, stream.local_addr()?)
    else {
        bail!("Expected an IPv4 loopback connection from the JVM");
    };
    let mut size = 0;
    let family = AF_INET.0 as u32;
    // The returned table consists of one DWORD count followed by rows of six DWORDs.
    let status = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            false,
            family,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    ensure!(
        status == ERROR_INSUFFICIENT_BUFFER.0,
        "Could not read the TCP connection table ({status})"
    );
    for _ in 0..4 {
        let mut words = vec![0u32; (size as usize).div_ceil(4)];
        let status = unsafe {
            GetExtendedTcpTable(
                Some(words.as_mut_ptr().cast()),
                &mut size,
                false,
                family,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        ensure!(
            status == 0,
            "Could not read the TCP connection table ({status})"
        );
        let (count, data) = words.split_first().context("Empty TCP connection table")?;
        let (peer_ip, local_ip) = (
            u32::from_ne_bytes(peer.ip().octets()),
            u32::from_ne_bytes(local.ip().octets()),
        );
        let pid = data
            .chunks_exact(6)
            .take(*count as usize)
            .find_map(|row| {
                (row[0] == MIB_TCP_STATE_ESTAB.0 as u32
                    && row[1] == peer_ip
                    && u16::from_be(row[2] as u16) == peer.port()
                    && row[3] == local_ip
                    && u16::from_be(row[4] as u16) == local.port())
                .then_some(row[5])
            })
            .context("Could not identify the process connected to the JVM startup socket")?;
        let system = process_tree()?;
        ensure!(
            ancestor_depth(&system, Pid::from_u32(pid), Pid::from_u32(root)).is_some(),
            "The JVM startup connection did not come from the launch process"
        );
        return Ok(pid);
    }
    bail!("The TCP connection table changed before the JVM could be identified")
}

fn ancestor_depth(system: &System, mut pid: Pid, root: Pid) -> Option<usize> {
    for depth in 0..64 {
        if pid == root {
            return Some(depth);
        }
        let child = system.process(pid)?;
        pid = child.parent()?;
        if system.process(pid)?.start_time() > child.start_time() {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    const FIXTURE_JAVA: &str = "PRISM_PROFILER_TEST_JAVA";
    const WRAPPER_ARG: &str = "PRISM_PROFILER_TEST_WRAPPER_ARGUMENT";
    const WRAPPER_CLASSPATH: &str = "PRISM_PROFILER_TEST_WRAPPER_CLASSPATH";
    const WRAPPER_VERBOSE: &str = "PRISM_PROFILER_TEST_WRAPPER_VERBOSE";
    const MAIN_CLASS: &str = "ProfilerMain";
    const MAIN_MARKER: &str = "Profiler fixture main reached";

    #[test]
    fn profiler_gate_preserves_the_effective_classpath_and_removes_its_temporary_class()
    -> Result<()> {
        let mut arguments = vec![
            "-cp".into(),
            "ignored".into(),
            "--class-path=actual".into(),
            "-Xmx512m".into(),
        ];
        let gate = StartupGate::prepare(&mut arguments, Some(MAIN_CLASS), ".")?;
        let directory = gate
            .entry_directory
            .as_ref()
            .context("Missing profiler class directory")?
            .path()
            .to_owned();
        let class = directory.join("prismrust/profiler/StartupGate.class");
        assert!(class.is_file());
        assert_eq!(arguments[1], "ignored");
        let effective = arguments[2]
            .to_str()
            .context("Invalid classpath")?
            .strip_prefix("--class-path=")
            .context("Missing classpath option")?;
        assert_eq!(
            std::env::split_paths(effective).collect::<Vec<_>>(),
            [directory.clone(), std::path::PathBuf::from("actual")]
        );
        assert_eq!(arguments[3], "-Xmx512m");
        assert_eq!(gate.entry_class(MAIN_CLASS), ENTRY_CLASS);
        drop(gate);
        assert!(!directory.exists());

        let directory = tempfile::tempdir()?;
        let mut arguments = vec!["-Xmx512m".into()];
        prepend_classpath(&mut arguments, directory.path(), "fallback")?;
        assert_eq!(arguments[1], "-cp");
        assert_eq!(
            std::env::split_paths(&arguments[2]).collect::<Vec<_>>(),
            [
                directory.path().to_owned(),
                std::path::PathBuf::from("fallback")
            ]
        );
        Ok(())
    }

    fn main_fixture() -> Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        std::fs::write(
            root.path().join(format!("{MAIN_CLASS}.class")),
            crate::minecraft::legacy_applet::test_main_class(MAIN_CLASS),
        )?;
        Ok(root)
    }

    fn check_attach_ready(java: &Path, pid: u32) -> Result<()> {
        let jcmd = java.with_file_name(if cfg!(windows) { "jcmd.exe" } else { "jcmd" });
        if !jcmd.is_file() {
            return Ok(()); // The managed Java 8 JRE has no JDK tools.
        }
        let mut process = super::super::super::launch::ChildGuard(
            Command::new(jcmd)
                .args([pid.to_string(), "VM.version".into()])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = process.0.try_wait()? {
                let mut output = String::new();
                process
                    .0
                    .stdout
                    .take()
                    .context("Missing jcmd stdout")?
                    .read_to_string(&mut output)?;
                ensure!(
                    status.success()
                        && output.contains(&format!("{pid}:"))
                        && output.contains("JDK"),
                    "jcmd did not attach to the suspended JVM: {status}: {output}"
                );
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "jcmd could not attach before the application started"
            );
            thread::sleep(POLL);
        }
    }

    #[test]
    #[ignore = "launched as a disposable wrapper by the real JVM test"]
    fn profiler_wrapper_fixture() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        let argument = std::env::var_os(WRAPPER_ARG).context("Missing wrapper fixture argument")?;
        let classpath =
            std::env::var_os(WRAPPER_CLASSPATH).context("Missing wrapper fixture classpath")?;
        if std::env::var_os(WRAPPER_VERBOSE).is_some() {
            // More than the launch output channel can buffer before Java starts.
            for index in 0..1_024 {
                println!("Profiler wrapper output {index}");
            }
        }
        let status = Command::new(java)
            .arg(argument)
            .arg("-cp")
            .arg(classpath)
            .args([ENTRY_CLASS, MAIN_MARKER])
            .status()?;
        ensure!(status.success(), "Java fixture exited with {status}");
        Ok(())
    }

    #[test]
    #[ignore = "requires PRISM_PROFILER_TEST_JAVA pointing to an installed JVM"]
    fn profiler_gate_delays_java_until_approval_and_detects_wrapper_pid() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        verify_java_launcher_gate(Path::new(&java))
    }

    fn verify_java_launcher_gate(java: &Path) -> Result<()> {
        let fixture = main_fixture()?;
        for (wrapped, approve) in [(false, true), (true, true), (true, false)] {
            let mut arguments = vec!["-cp".into(), fixture.path().as_os_str().to_owned()];
            let gate = StartupGate::prepare(&mut arguments, Some(MAIN_CLASS), ".")?;
            let command = if wrapped {
                let mut command = Command::new(std::env::current_exe()?);
                command
                    .args([
                        "--ignored",
                        "--exact",
                        "minecraft::profiler::startup::tests::profiler_wrapper_fixture",
                        "--nocapture",
                    ])
                    .env(FIXTURE_JAVA, java)
                    .env(WRAPPER_ARG, &arguments[2])
                    .env(WRAPPER_CLASSPATH, &arguments[1]);
                command
            } else {
                let mut command = Command::new(java);
                command
                    .args(arguments)
                    .args([gate.entry_class(MAIN_CLASS), MAIN_MARKER]);
                command
            };
            verify_fixture_launch(command, gate, java, !wrapped, approve)?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires an installed JVM and a built Rust launcher executable"]
    fn profiler_gate_waits_for_the_embedded_rust_host() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        verify_embedded_host_gate(Path::new(&java))
    }

    fn verify_embedded_host_gate(java: &Path) -> Result<()> {
        ensure!(
            std::env::var_os("PRISM_TEST_LEGACY_APPLET_HOST").is_some(),
            "Missing built Rust launcher"
        );
        let fixture = main_fixture()?;
        for approve in [true, false] {
            let mut arguments = vec!["-cp".into(), fixture.path().as_os_str().to_owned()];
            let gate = StartupGate::prepare(&mut arguments, None, ".")?;
            let (program, arguments) = crate::minecraft::legacy_applet::host_command(
                java,
                arguments,
                vec![MAIN_CLASS.into(), MAIN_MARKER.into()],
                false,
            )?;
            let mut command = Command::new(program);
            command.args(arguments);
            verify_fixture_launch(command, gate, java, true, approve)?;
        }
        Ok(())
    }

    fn verify_fixture_launch(
        mut command: Command,
        mut gate: StartupGate,
        java: &Path,
        direct: bool,
        approve: bool,
    ) -> Result<()> {
        let mut child =
            super::super::super::launch::ChildGuard(command.stdout(Stdio::piped()).spawn()?);
        let root = child.0.id();
        let stdout = child
            .0
            .stdout
            .take()
            .context("Missing JVM fixture output")?;
        let (output, receive) = mpsc::channel();
        let collector = thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|line| line.ok()) {
                if line.contains(MAIN_MARKER) {
                    let _ = output.send(());
                }
            }
        });
        let mut prompted = false;
        let result = gate.wait_for_launch(
            &mut child.0,
            &Profiler::Generic,
            &AtomicBool::new(false),
            || {},
            |prompt| {
                prompted = true;
                assert_eq!(prompt.pid == root, direct);
                check_attach_ready(java, prompt.pid)
                    .expect("JVM monitoring must be available before the application starts");
                assert!(
                    matches!(
                        receive.recv_timeout(Duration::from_millis(180)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ),
                    "The application main method ran or the JVM exited before the Launch decision"
                );
                prompt.resolve(approve);
            },
        );
        assert!(
            prompted,
            "The application did not reach the profiler prompt: {result:?}"
        );
        if approve {
            result?;
            assert!(child.0.wait()?.success());
        } else {
            assert_eq!(result.unwrap_err().to_string(), "Profiler launch cancelled");
        }
        drop(child);
        collector.join().unwrap();
        assert_eq!(receive.try_recv().is_ok(), approve);
        Ok(())
    }

    #[test]
    #[ignore = "downloads the managed Java 8 runtime and requires a built Rust launcher executable"]
    fn profiler_gate_works_with_managed_java_8() -> Result<()> {
        let managed = tempfile::tempdir()?;
        let runtime = crate::java::managed::install_for_launch(
            managed.path(),
            8,
            Some("jre-legacy"),
            &AtomicBool::new(false),
            4,
            |_| {},
        )?;
        assert_eq!(runtime.major_version, 8);
        verify_java_launcher_gate(&runtime.path)?;
        verify_embedded_host_gate(&runtime.path)
    }

    #[test]
    #[ignore = "requires PRISM_PROFILER_TEST_JAVA pointing to an installed JVM"]
    fn profiler_gate_drains_output_before_the_application_entry() -> Result<()> {
        use crate::minecraft::launch::{GameProcessState, run_game};

        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        let fixture = main_fixture()?;
        let mut arguments = vec!["-cp".into(), fixture.path().as_os_str().to_owned()];
        let gate = StartupGate::prepare(&mut arguments, Some(MAIN_CLASS), ".")?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args([
                "--ignored",
                "--exact",
                "minecraft::profiler::startup::tests::profiler_wrapper_fixture",
                "--nocapture",
            ])
            .env(FIXTURE_JAVA, java)
            .env(WRAPPER_ARG, &arguments[2])
            .env(WRAPPER_CLASSPATH, &arguments[1])
            .env(WRAPPER_VERBOSE, "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let log = tempfile::tempfile()?;
        let output = std::cell::RefCell::new(Vec::new());
        let prompted = std::cell::Cell::new(false);
        run_game(
            command,
            log,
            &AtomicBool::new(false),
            &|line| output.borrow_mut().push(line),
            &|state| {
                if let GameProcessState::ProfilerReady(prompt) = state {
                    assert!(
                        !output
                            .borrow()
                            .iter()
                            .any(|line| line.contains(MAIN_MARKER))
                    );
                    prompted.set(true);
                    prompt.resolve(true);
                }
            },
            Some((&Profiler::Generic, gate)),
        )?;
        assert!(prompted.get());
        let output = output.into_inner();
        assert_eq!(
            output
                .iter()
                .filter(|line| line.contains("Profiler wrapper output "))
                .count(),
            1_024
        );
        assert!(output.iter().any(|line| line.contains(MAIN_MARKER)));
        Ok(())
    }

    #[test]
    #[ignore = "requires the native VisualVM application and an operator to verify the attached JVM"]
    fn visualvm_attaches_to_the_initialized_jvm_before_launch() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        let visualvm = std::env::var("PRISM_PROFILER_TEST_VISUALVM")?;
        let profiler = Profiler::configured("jvisualvm", "", 42042, &visualvm)?
            .context("VisualVM is not configured")?;
        verify_native_profiler_attach(Path::new(&java), &profiler, "VisualVM started")
    }

    #[test]
    #[ignore = "requires the official JProfiler agent archive and verification of the agent listening port"]
    fn jprofiler_agent_attaches_to_the_initialized_jvm_before_launch() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        let agent = std::env::var("PRISM_PROFILER_TEST_JPROFILER")?;
        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = reservation.local_addr()?.port();
        let profiler = Profiler::configured("jprofiler", &agent, port, "")?
            .context("JProfiler is not configured")?;
        drop(reservation);
        verify_native_profiler_attach(
            Path::new(&java),
            &profiler,
            &format!("Listening on port: {port}"),
        )
    }

    fn verify_native_profiler_attach(
        java: &Path,
        profiler: &Profiler,
        message: &str,
    ) -> Result<()> {
        let approval = std::path::PathBuf::from(
            std::env::var_os("PRISM_PROFILER_TEST_APPROVAL")
                .context("Missing temporary approval marker path")?,
        );
        ensure!(!approval.exists(), "The approval marker already exists");
        let fixture = main_fixture()?;
        let mut arguments = vec!["-cp".into(), fixture.path().as_os_str().to_owned()];
        let mut gate = StartupGate::prepare(&mut arguments, Some(MAIN_CLASS), ".")?;
        let mut child = super::super::super::launch::ChildGuard(
            Command::new(java)
                .args(arguments)
                .args([gate.entry_class(MAIN_CLASS), MAIN_MARKER])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let pid = child.0.id();
        let stdout = child
            .0
            .stdout
            .take()
            .context("Missing JVM fixture output")?;
        let mut stderr = child.0.stderr.take().context("Missing JVM diagnostics")?;
        let diagnostics = thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text)?;
            Ok::<_, io::Error>(text)
        });
        let (output, receive) = mpsc::channel();
        let collector = thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|line| line.ok()) {
                if line.contains(MAIN_MARKER) {
                    let _ = output.send(());
                }
            }
        });
        let cancelled = AtomicBool::new(false);
        gate.wait_for_launch(
            &mut child.0,
            profiler,
            &cancelled,
            || {},
            |prompt| {
                assert_eq!(prompt.pid, pid);
                assert_eq!(prompt.message, message);
                check_attach_ready(java, pid).expect("The JVM must accept monitoring requests");
                println!("Verify the profiler is attached to initialized JVM PID {pid}. {message}");
                let deadline = Instant::now() + Duration::from_secs(120);
                while !approval.is_file() && Instant::now() < deadline {
                    assert!(
                        matches!(
                            receive.recv_timeout(POLL),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ),
                        "The application ran or the JVM exited before approval"
                    );
                }
                assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
                prompt.resolve(
                    std::fs::read_to_string(&approval).is_ok_and(|text| text.trim() == "verified"),
                );
            },
        )?;
        assert!(child.0.wait()?.success());
        collector.join().unwrap();
        assert!(receive.try_recv().is_ok());
        let diagnostics = diagnostics.join().unwrap()?;
        if matches!(profiler, Profiler::JProfilerAttach { .. }) {
            ensure!(
                !diagnostics.contains("Could not get suspend capability")
                    && !diagnostics.contains("Could not suspend threads")
                    && !diagnostics.contains("Could not resume threads"),
                "JProfiler could not acquire its JVM capabilities: {diagnostics}"
            );
            println!("{diagnostics}");
        }
        Ok(())
    }
}
