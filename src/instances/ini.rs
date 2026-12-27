use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub(crate) const CONFIG: &str = "instance.cfg";
/// Largest text/JSON file we are willing to load into memory.
pub(super) const MAX_TEXT_FILE: u64 = 32 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Ini {
    pub(super) lines: Vec<String>,
}

// Keep all sections visible to the legacy last-launch sort key. Normal
// lookups only use the last matching assignment in the general section.
fn assignment<'a>(line: &'a str, general: &mut bool) -> Option<(&'a str, &'a str)> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.starts_with('[') && line.ends_with(']') {
        *general = line == "[General]";
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

/// Read-only fields needed to list an instance. Avoid copying unrelated
/// lines such as long notes and launch commands into an editable document.
#[derive(Default)]
pub(super) struct ProfileConfig {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub uuid: Option<String>,
    pub total_time_played: i64,
    pub last_time_played: i64,
    pub last_launch_time: i64,
    pub sort_time: Option<u64>,
}

impl ProfileConfig {
    pub(super) fn read(directory: &Path) -> Result<Self> {
        let source = config_source(directory)?;
        let mut profile = Self::default();
        let mut general = true;
        for line in source.lines() {
            let Some((key, value)) = assignment(line, &mut general) else { continue };
            if key == "lastLaunchTime" && profile.sort_time.is_none() {
                // Sorting takes the first positive raw timestamp, even outside [General].
                profile.sort_time = value.parse::<u64>().ok().filter(|&time| time > 0);
            }
            if general {
                let number = || unquote_ini(value).parse().unwrap_or_default();
                match key {
                    "InstanceType" => profile.kind = Some(unquote_ini(value)),
                    "name" => profile.name = Some(unquote_ini(value)),
                    "iconKey" => profile.icon = Some(unquote_ini(value)),
                    "uuid" => profile.uuid = Some(unquote_ini(value)),
                    "totalTimePlayed" => profile.total_time_played = number(),
                    "lastTimePlayed" => profile.last_time_played = number(),
                    "lastLaunchTime" => profile.last_launch_time = number(),
                    _ => {}
                }
            }
        }
        Ok(profile)
    }
}

impl Ini {
    pub(crate) fn new(source: &str) -> Self {
        Self {
            lines: source
                .trim_start_matches('\u{feff}')
                .lines()
                .map(str::to_owned)
                .collect(),
        }
    }

    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, (self.lines.join("\n") + "\n").as_bytes())
    }


    fn index(&self, key: &str) -> Option<usize> {
        let mut general = true;
        let mut found = None;
        for (index, line) in self.lines.iter().enumerate() {
            if let Some((candidate, _)) = assignment(line, &mut general)
                && general && candidate == key
            {
                found = Some(index);
            }
        }
        found
    }

    pub(crate) fn get(&self, key: &str) -> Option<String> {
        let index = self.index(key)?;
        let (_, value) = self.lines[index].split_once('=')?;
        Some(unquote_ini(value.trim()))
    }

    pub(crate) fn general_values(&self) -> BTreeMap<&str, String> {
        let mut general = true;
        let mut values = BTreeMap::new();
        for line in &self.lines {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                general = line == "[General]";
            } else if general && !line.starts_with([';', '#'])
                && let Some((key, value)) = line.split_once('=')
            {
                values.insert(key.trim(), unquote_ini(value.trim()));
            }
        }
        values
    }

    pub(super) fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)?.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    pub(super) fn enabled(&self, key: &str) -> bool {
        self.boolean(key).unwrap_or_default()
    }

    pub(super) fn memory(&self, key: &str, alias: &str) -> Result<Option<u32>> {
        self.get(key)
            .or_else(|| self.get(alias))
            .map(|value| {
                value
                    .parse()
                    .with_context(|| format!("Invalid memory setting {key}"))
            })
            .transpose()
    }

    pub(crate) fn set(&mut self, key: &str, value: &str) {
        let line = format!("{key}={}", quote_ini(value));
        if let Some(index) = self.index(key) {
            self.lines[index] = line;
        } else if let Some(index) = self
            .lines
            .iter()
            .position(|text| text.trim() == "[General]")
        {
            self.lines.insert(index + 1, line);
        } else {
            self.lines.insert(0, line);
        }
    }

    pub(crate) fn remove(&mut self, key: &str) {
        let mut general = true;
        self.lines.retain(|line| {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.starts_with('[') && line.ends_with(']') {
                general = line == "[General]";
                true
            } else {
                !general
                    || !line
                        .split_once('=')
                        .is_some_and(|(candidate, _)| candidate.trim() == key)
            }
        });
    }
}

fn unquote_ini(value: &str) -> String {
    let value = value
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(value);
    let value = value.strip_prefix("@@").map_or(value, |_| &value[1..]);
    if !value.contains('\\') {
        return value.to_owned();
    }
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            unescaped.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => unescaped.push('\n'),
            Some('r') => unescaped.push('\r'),
            Some('t') => unescaped.push('\t'),
            Some(escaped) => unescaped.push(escaped),
            None => unescaped.push('\\'),
        }
    }
    unescaped
}

pub(super) fn quote_ini(value: &str) -> String {
    let mut escaped = String::new();
    if value.starts_with('@') {
        escaped.push('@');
    }
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    if value.trim() != value || value.contains(['"', ',', ';', '=']) {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

pub(super) fn write_config_value(directory: &Path, key: &str, value: &str) -> Result<()> {
    let path = directory.join(CONFIG);
    let mut ini = read_config(directory)?;
    ini.set(key, value);
    write_atomic(&path, (ini.lines.join("\n") + "\n").as_bytes())
}

fn config_source(directory: &Path) -> Result<String> {
    read_optional(&directory.join(CONFIG))?
        .with_context(|| format!("Missing {CONFIG} in {}", directory.display()))
}

pub(super) fn read_config(directory: &Path) -> Result<Ini> {
    Ok(Ini::new(&config_source(directory)?))
}

pub(super) fn read_notes(directory: &Path) -> Result<String> {
    let source = config_source(directory)?;
    let mut general = true;
    let mut notes = "";
    for line in source.lines() {
        if let Some(("notes", value)) = assignment(line, &mut general) && general {
            notes = value;
        }
    }
    Ok(unquote_ini(notes))
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<String>> {
    let length = match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "Expected a regular file at {}",
                path.display()
            );
            ensure!(
                meta.len() <= MAX_TEXT_FILE,
                "{} is too large to read ({} bytes)",
                path.display(),
                meta.len()
            );
            meta.len()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Bound the read itself as well, in case the file grows after the check.
    let mut text = String::with_capacity(length as usize);
    File::open(path)
        .and_then(|file| file.take(MAX_TEXT_FILE + 1).read_to_string(&mut text))
        .with_context(|| format!("Read {}", path.display()))?;
    ensure!(
        text.len() as u64 <= MAX_TEXT_FILE,
        "{} is too large to read",
        path.display()
    );
    Ok(Some(text))
}

pub(crate) fn read_launcher_config(root: &Path) -> Result<Option<Ini>> {
    for name in ["prismlauncher.cfg", "polymc.cfg", "multimc.cfg"] {
        if let Some(contents) = read_optional(&root.join(name))? {
            return Ok(Some(Ini::new(&contents)));
        }
    }
    Ok(None)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("No parent directory")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    // `NamedTempFile` is created private (0600); keep the mode of the file we replace.
    #[cfg(unix)]
    if let Ok(existing) = fs::metadata(path) {
        let _ = temp.as_file().set_permissions(existing.permissions());
    }
    temp.persist(path)
        .with_context(|| format!("Write {}", path.display()))?;
    Ok(())
}
