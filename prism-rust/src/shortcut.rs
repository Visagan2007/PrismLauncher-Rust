use std::path::Path;

use anyhow::Result;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use anyhow::{Context, ensure};

pub fn extension() -> &'static str {
    match std::env::consts::OS {
        "macos" => "command",
        "linux" => "desktop",
        _ => "lnk",
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn create(path: &Path, root: &Path, id: &str) -> Result<()> {
    use std::fs::Permissions;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    ensure!(!id.is_empty(), "Choose an instance to create a shortcut");
    let executable = std::env::current_exe().context("Find the running Prism Rust application")?;
    let root = root
        .canonicalize()
        .context("Open the launcher data folder")?;
    #[cfg(target_os = "macos")]
    let contents = shell_script(&executable, &root, id)?;
    #[cfg(target_os = "linux")]
    let contents = desktop_file(&executable, &root, id)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("Open shortcut folder {}", parent.display()))?;
    file.write_all(contents.as_ref())
        .context("Write instance shortcut")?;
    file.as_file()
        .set_permissions(Permissions::from_mode(0o700))?;
    file.persist_noclobber(path)
        .with_context(|| format!("Save shortcut {}", path.display()))?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn create(_path: &Path, _root: &Path, _id: &str) -> Result<()> {
    anyhow::bail!("Instance shortcut creation is available on macOS and Linux")
}

#[cfg(target_os = "macos")]
fn shell_script(executable: &Path, root: &Path, id: &str) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;

    let mut result = b"#!/bin/sh\nexec ".to_vec();
    result.extend(shlex::bytes::try_join([
        executable.as_os_str().as_bytes(),
        b"--data-dir",
        root.as_os_str().as_bytes(),
        b"--launch",
        id.as_bytes(),
    ])?);
    result.push(b'\n');
    Ok(result)
}

#[cfg(any(target_os = "linux", test))]
fn desktop_file(executable: &Path, root: &Path, id: &str) -> Result<String> {
    use anyhow::{Context, ensure};

    let executable = executable
        .to_str()
        .context("The application path must be valid UTF-8 for a desktop shortcut")?;
    let root = root
        .to_str()
        .context("The data folder path must be valid UTF-8 for a desktop shortcut")?;
    ensure!(
        !executable.contains('='),
        "The application path cannot contain '=' in a desktop shortcut"
    );
    let args = [executable, "--data-dir", root, "--launch", id];
    ensure!(
        args.iter()
            .flat_map(|arg| arg.chars())
            .all(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t')),
        "A shortcut argument contains an unsupported control character"
    );
    let command = args.map(desktop_arg).join(" ");
    let name = desktop_value(id);
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Prism Rust - {name}\nExec={command}\nTerminal=false\n"
    ))
}

#[cfg(any(target_os = "linux", test))]
fn desktop_arg(value: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in value.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if ch == '%' {
            quoted.push('%');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    desktop_value(&quoted)
}

#[cfg(any(target_os = "linux", test))]
fn desktop_value(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            ch => result.push(ch),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn saves_executable_shortcuts_without_clobbering() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(format!("play.{}", extension()));
        create(&path, folder.path(), "Cozy World").unwrap();
        let original = fs::read(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o700,
            0o700
        );
        assert!(create(&path, folder.path(), "New World").is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quotes_shell_paths_and_instance_names_as_individual_arguments() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let executable = folder.path().join("print arguments");
        fs::write(&executable, b"#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let root = Path::new("/Games/Mine & Saves/Worlds");
        let id = "My 'World' $20";
        let script = shell_script(&executable, root, id).unwrap();
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(String::from_utf8(script).unwrap())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("--data-dir\n{}\n--launch\n{id}\n", root.display())
        );
    }

    #[test]
    fn escapes_exec_metacharacters_and_desktop_entry_line_breaks() {
        let contents = desktop_file(
            Path::new("/opt/Prism Rust"),
            Path::new("/tmp/data"),
            "say \"hi\" \\ $HOME %F\nworld",
        )
        .unwrap();
        assert!(contents.contains(r#"Name=Prism Rust - say "hi" \\ $HOME %F\nworld"#));
        assert!(contents.contains(r#"Exec="/opt/Prism Rust" "--data-dir" "/tmp/data" "--launch" "say \\"hi\\" \\\\ \\$HOME %%F\nworld""#));
        assert_eq!(contents.lines().count(), 5);
    }
}
