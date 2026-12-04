use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::models::{LaunchSettings, ResolvedLaunchTarget, Session};

#[cfg(test)]
mod test_runtime;

pub(super) const MAIN_CLASS: &str = "prismrust.legacy.LegacyApplet";
const APPLET_JAR: &[u8] = include_bytes!("legacy_java/legacy-applet.jar");

pub(super) fn stage(directory: &Path) -> Result<PathBuf> {
    let path = directory.join("legacy-applet.jar");
    fs::write(&path, APPLET_JAR).context("Stage the legacy applet launcher")?;
    Ok(path)
}

pub(super) fn arguments(
    title: &str,
    settings: &LaunchSettings,
    session: &Session,
    target: Option<&ResolvedLaunchTarget<'_>>,
    fallback: Vec<String>,
) -> Vec<String> {
    let (host, port) = match target {
        Some(ResolvedLaunchTarget::Server { address, port }) if !settings.demo => {
            (address.as_ref().to_owned(), port.to_string())
        }
        _ => (String::new(), String::new()),
    };
    let (width, height) = if settings.window_maximized {
        (854, 480)
    } else {
        settings
            .window_size
            .unwrap_or_else(crate::system::display::default_window_size)
    };
    [
        title.to_owned(),
        session.username.clone(),
        "-".into(),
        width.to_string(),
        height.to_string(),
        settings.window_maximized.to_string(),
        host,
        port,
        settings.demo.to_string(),
    ]
    .into_iter()
    .chain(fallback)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn embedded_applet_entries_use_java_8_bytecode() -> Result<()> {
        let mut jar = zip::ZipArchive::new(std::io::Cursor::new(APPLET_JAR))?;
        for name in [
            "net/minecraft/Launcher.class",
            "prismrust/legacy/LegacyApplet.class",
        ] {
            let mut header = [0; 8];
            jar.by_name(name)?.read_exact(&mut header)?;
            assert_eq!(header, [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52]);
        }
        Ok(())
    }

    #[test]
    fn passes_applet_options_and_fallback_args_as_individual_values() {
        let mut settings = LaunchSettings {
            java: String::new(),
            min_mb: 128,
            max_mb: 512,
            jvm_args: String::new(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            target: None,
            commands: Default::default(),
            environment: Default::default(),
            demo: false,
            window_size: Some((960, 540)),
            window_maximized: false,
            ..Default::default()
        };
        let player = Session {
            username: "LocalPlayer".into(),
            uuid: "123456781234423482341234567890ab".into(),
            skin: None,
            ..Default::default()
        };
        let args = ["LocalPlayer", "-", "--gameDir", "One Game"];
        let target = ResolvedLaunchTarget::Server {
            address: "::1".into(),
            port: 25566,
        };
        let actual = arguments(
            "App Window",
            &settings,
            &player,
            Some(&target),
            args.map(String::from).to_vec(),
        );
        assert_eq!(
            actual,
            [
                "App Window",
                "LocalPlayer",
                "-",
                "960",
                "540",
                "false",
                "::1",
                "25566",
                "false"
            ]
            .into_iter()
            .chain(args)
            .collect::<Vec<_>>()
        );

        settings.window_size = None;
        let (expected_w, expected_h) = crate::system::display::default_window_size();
        assert_eq!(
            arguments("App Window", &settings, &player, None, Vec::new()),
            [
                "App Window".to_owned(),
                "LocalPlayer".to_owned(),
                "-".to_owned(),
                expected_w.to_string(),
                expected_h.to_string(),
                "false".to_owned(),
                String::new(),
                String::new(),
                "false".to_owned(),
            ]
        );

        settings.demo = true;
        settings.window_maximized = true;
        let actual = arguments("App Window", &settings, &player, Some(&target), Vec::new());
        assert_eq!(
            actual,
            [
                "App Window",
                "LocalPlayer",
                "-",
                "854",
                "480",
                "true",
                "",
                "",
                "true"
            ]
        );
    }
}
