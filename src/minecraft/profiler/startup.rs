use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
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

const HANDSHAKE: &[u8; 14] = b"JDWP-Handshake";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const PROTOCOL_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(35);
const VM_COMMAND_SET: u8 = 1;
const RESUME: u8 = 9;
const EXIT: u8 = 10;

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

/// Suspends the JVM before its application main method and owns the release signal.
pub(in crate::minecraft) struct StartupGate {
    listener: TcpListener,
    #[cfg(not(windows))]
    argument: OsString,
}

impl StartupGate {
    pub(in crate::minecraft) fn prepare(arguments: &mut Vec<OsString>) -> Result<Self> {
        ensure!(
            !arguments.iter().any(|arg| {
                let arg = arg.to_string_lossy();
                arg.starts_with("-agentlib:jdwp") || arg.starts_with("-Xrunjdwp")
            }),
            "Remove the configured JDWP argument to use the profiler startup gate"
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .context("Open a local JVM startup connection")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let argument = OsString::from(format!(
            "-agentlib:jdwp=transport=dt_socket,server=n,suspend=y,address={address}"
        ));
        arguments.push(argument.clone());
        Ok(Self {
            listener,
            #[cfg(not(windows))]
            argument,
        })
    }

    pub(in crate::minecraft) fn wait_for_launch(
        self,
        child: &mut Child,
        profiler: &Profiler,
        cancelled: &AtomicBool,
        ready: impl FnOnce(ProfilerPrompt),
    ) -> Result<u32> {
        #[cfg(not(windows))]
        let argument = self.argument;
        let listener = self.listener;
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let stream = loop {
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
        #[cfg(windows)]
        let pid = find_jvm_pid(child.id(), &stream)?;
        #[cfg(not(windows))]
        let pid = find_jvm_pid(child.id(), &argument)?;
        let mut connection = StartupConnection::handshake(stream)?;
        let mut attached = profiler.start(pid)?;
        if attached.process.is_some() {
            let startup_check = Instant::now() + Duration::from_millis(250);
            while Instant::now() < startup_check {
                check_waiting(child, cancelled)?;
                attached.check_startup()?;
                thread::sleep(POLL);
            }
        }
        let prompt = ProfilerPrompt::new(attached.message.clone(), pid);
        ready(prompt.clone());
        loop {
            check_waiting(child, cancelled)?;
            attached.check_startup()?;
            match prompt.decision.load(Ordering::Acquire) {
                value if value == Decision::Launch as u8 => break,
                value if value == Decision::Abort as u8 => bail!("Profiler launch cancelled"),
                _ => thread::sleep(POLL),
            }
        }
        connection.resume()?;
        attached.detach();
        Ok(pid)
    }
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

struct StartupConnection {
    stream: TcpStream,
    resumed: bool,
}

impl StartupConnection {
    fn handshake(mut stream: TcpStream) -> Result<Self> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(PROTOCOL_TIMEOUT))?;
        stream.set_write_timeout(Some(PROTOCOL_TIMEOUT))?;
        stream
            .write_all(HANDSHAKE)
            .context("Start the JVM startup handshake")?;
        let mut response = [0; HANDSHAKE.len()];
        stream
            .read_exact(&mut response)
            .context("Read the JVM startup handshake")?;
        ensure!(&response == HANDSHAKE, "Invalid JVM startup handshake");
        let mut connection = Self {
            stream,
            resumed: false,
        };
        let (header, payload) = connection.packet()?;
        ensure!(
            header[8..] == [0, 64, 100]
                && payload.first() == Some(&2)
                && payload.get(5) == Some(&90),
            "The JVM did not report suspension before startup"
        );
        Ok(connection)
    }

    fn packet(&mut self) -> Result<([u8; 11], Vec<u8>)> {
        let mut header = [0; 11];
        self.stream
            .read_exact(&mut header)
            .context("Read the JVM startup packet")?;
        let len = u32::from_be_bytes(header[..4].try_into().expect("four-byte length")) as usize;
        ensure!(
            (header.len()..=65_536).contains(&len),
            "Invalid JVM startup packet length"
        );
        let mut payload = vec![0; len - header.len()];
        self.stream
            .read_exact(&mut payload)
            .context("Read the JVM startup packet contents")?;
        Ok((header, payload))
    }

    fn command(&mut self, id: u32, command: u8, payload: &[u8]) -> Result<()> {
        let mut packet = Vec::with_capacity(11 + payload.len());
        packet.extend_from_slice(&((11 + payload.len()) as u32).to_be_bytes());
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(&[0, VM_COMMAND_SET, command]);
        packet.extend_from_slice(payload);
        self.stream
            .write_all(&packet)
            .context("Send the JVM startup command")
    }

    fn resume(&mut self) -> Result<()> {
        self.command(1, RESUME, &[])?;
        for _ in 0..32 {
            let (header, _) = self.packet()?;
            if header[8] == 0x80 && header[4..8] == 1u32.to_be_bytes() {
                let error = u16::from_be_bytes([header[9], header[10]]);
                ensure!(
                    error == 0,
                    "The JVM could not resume execution (JDWP error {error})"
                );
                self.resumed = true;
                return Ok(());
            }
        }
        bail!("The JVM did not acknowledge the startup release command")
    }
}

impl Drop for StartupConnection {
    fn drop(&mut self) {
        if !self.resumed {
            let _ = self.command(2, EXIT, &1i32.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    const FIXTURE_JAVA: &str = "PRISM_PROFILER_TEST_JAVA";
    const WRAPPER_ARG: &str = "PRISM_PROFILER_TEST_WRAPPER_ARGUMENT";

    #[test]
    #[ignore = "launched as a disposable wrapper by the real JVM test"]
    fn profiler_wrapper_fixture() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        let argument = std::env::var_os(WRAPPER_ARG).context("Missing wrapper fixture argument")?;
        let status = Command::new(java).arg(argument).arg("-version").status()?;
        ensure!(status.success(), "Java fixture exited with {status}");
        Ok(())
    }

    #[test]
    #[ignore = "requires PRISM_PROFILER_TEST_JAVA pointing to an installed JVM"]
    fn profiler_gate_delays_java_until_approval_and_detects_wrapper_pid() -> Result<()> {
        let java = std::env::var_os(FIXTURE_JAVA).context("Missing test JVM")?;
        for (wrapped, approve) in [(false, true), (true, true), (true, false)] {
            let mut arguments = Vec::new();
            let gate = StartupGate::prepare(&mut arguments)?;
            let mut command = if wrapped {
                let mut command = Command::new(std::env::current_exe()?);
                command
                    .args([
                        "--ignored",
                        "--exact",
                        "minecraft::profiler::startup::tests::profiler_wrapper_fixture",
                        "--nocapture",
                    ])
                    .env(FIXTURE_JAVA, &java)
                    .env(WRAPPER_ARG, &arguments[0]);
                command
            } else {
                let mut command = Command::new(&java);
                command.args(arguments).arg("-version");
                command
            };
            let mut child =
                super::super::super::launch::ChildGuard(command.stderr(Stdio::piped()).spawn()?);
            let root = child.0.id();
            let mut stderr = child.0.stderr.take().unwrap();
            let (output, receive) = mpsc::channel();
            let collector = thread::spawn(move || {
                let mut text = String::new();
                stderr.read_to_string(&mut text).unwrap();
                let _ = output.send(text);
            });
            let cancelled = AtomicBool::new(false);
            let result =
                gate.wait_for_launch(&mut child.0, &Profiler::Generic, &cancelled, |prompt| {
                    assert_eq!(prompt.pid == root, !wrapped);
                    assert!(
                        receive.recv_timeout(Duration::from_millis(180)).is_err(),
                        "Java exited before there was a Launch decision"
                    );
                    prompt.resolve(approve);
                });
            assert_eq!(result.is_ok(), approve, "{result:?}");
            if approve {
                assert!(child.0.wait()?.success());
            }
            drop(child);
            collector.join().unwrap();
            let output = receive.recv_timeout(Duration::from_secs(5))?;
            assert_eq!(output.contains("version \""), approve, "{output}");
        }
        Ok(())
    }
}
