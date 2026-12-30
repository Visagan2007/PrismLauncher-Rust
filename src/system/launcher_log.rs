use std::{
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use log::{Level, LevelFilter, Log, Metadata, Record};

pub(crate) const LOG_GENERATIONS: usize = 5;
const TARGET_PREFIX: &str = "launcher::";

pub(crate) fn log_path(root: &Path, generation: usize) -> PathBuf {
    root.join("logs")
        .join(format!("PrismLauncher-{generation}.log"))
}

struct Rule {
    category: String,
    level: Level,
    enabled: bool,
}

fn parse_rules(text: &str) -> Vec<Rule> {
    let mut in_rules = false;
    let mut rules = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_rules = line.eq_ignore_ascii_case("[Rules]");
            continue;
        }
        if !in_rules || line.starts_with(['#', ';']) {
            continue;
        }
        let Some((target, value)) = line.split_once('=') else {
            continue;
        };
        let Some((category, level)) = target.trim().rsplit_once('.') else {
            continue;
        };
        let level = match level {
            "critical" => Level::Error,
            "warning" => Level::Warn,
            name => match name.parse() {
                Ok(level) => level,
                Err(_) => continue,
            },
        };
        if let Ok(enabled) = value.trim().parse() {
            rules.push(Rule {
                category: category.into(),
                level,
                enabled,
            });
        }
    }
    rules
}

fn category_matches(rule: &str, category: &str) -> bool {
    match rule.split_once('*') {
        Some((start, end)) => category
            .strip_prefix(start)
            .is_some_and(|rest| rest.ends_with(end)),
        None => rule == category,
    }
}

struct LauncherLogger {
    file: Mutex<File>,
    rules: Vec<Rule>,
}

impl LauncherLogger {
    fn log_to(&self, record: &Record<'_>, mut console: impl Write, ansi: bool) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let category = record.target().strip_prefix(TARGET_PREFIX).unwrap_or(record.target());
        let message = record.args().to_string().replace(['\r', '\n'], " ");
        let level = record.level();
        let now = jiff::ZonedDateTime::now();
        let timestamp = now.strftime("%Y-%m-%d %H:%M:%S%.3f");
        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "{timestamp} [{level}] [{category}] {message}");
        }
        if ansi {
            let color = match level {
                Level::Error => 31,
                Level::Warn => 33,
                Level::Info => 34,
                Level::Debug | Level::Trace => 32,
            };
            let _ = writeln!(console, "{timestamp} \x1b[1;{color}m[{level}]\x1b[0m [{category}] {message}");
        } else {
            let _ = writeln!(console, "{timestamp} [{level}] [{category}] {message}");
        }
    }
}

impl Log for LauncherLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let Some(category) = metadata.target().strip_prefix(TARGET_PREFIX) else {
            return false;
        };
        let level = metadata.level();
        self.rules
            .iter()
            .rev()
            .find(|rule| rule.level == level && category_matches(&rule.category, category))
            .map_or(level <= Level::Info, |rule| rule.enabled)
    }

    fn log(&self, record: &Record<'_>) {
        let mut stderr = io::stderr();
        let ansi = stderr.is_terminal();
        self.log_to(record, &mut stderr, ansi);
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}

fn open_rotated_log(root: &Path) -> io::Result<File> {
    fs::create_dir_all(root.join("logs"))?;
    for generation in (1..LOG_GENERATIONS).rev() {
        match fs::rename(log_path(root, generation - 1), log_path(root, generation)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(log_path(root, 0))
}

pub(crate) fn init(root: &Path) -> anyhow::Result<()> {
    let rules = fs::read_to_string(root.join("qtlogging.ini"))
        .map(|text| parse_rules(&text))
        .unwrap_or_default();
    log::set_boxed_logger(Box::new(LauncherLogger {
        file: Mutex::new(open_rotated_log(root)?),
        rules,
    }))?;
    log::set_max_level(LevelFilter::Trace);
    Ok(())
}

pub(crate) fn job_result<T>(job: &str, result: &anyhow::Result<T>) {
    match result {
        Ok(_) => log::info!(target: "launcher::jobs", "{job} finished"),
        Err(error) => {
            // Network and authentication errors may contain private URLs or credentials.
            let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
            log::warn!(target: "launcher::jobs", "{job} failed");
            if let Some(kind) = kind {
                log::debug!(target: "launcher::jobs", "{job} IO error kind: {kind:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_log_mirrors_filtered_messages_and_keeps_ansi_out_of_files() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let logger = LauncherLogger {
            file: Mutex::new(open_rotated_log(root.path())?),
            rules: parse_rules("[Rules]\njobs.info=false"),
        };
        let mut console = Vec::new();
        let write = |console: &mut Vec<u8>, level, ansi| {
            logger.log_to(
                &Record::builder()
                    .target("launcher::jobs")
                    .level(level)
                    .args(format_args!("Job\nfinished"))
                    .build(),
                console,
                ansi,
            );
        };
        write(&mut console, Level::Info, false);
        assert!(console.is_empty());
        write(&mut console, Level::Warn, false);
        let path = log_path(root.path(), 0);
        assert_eq!(fs::read(&path)?, console);
        assert!(std::str::from_utf8(&console)?.ends_with("[WARN] [jobs] Job finished\n"));
        console.clear();
        write(&mut console, Level::Error, true);
        assert!(std::str::from_utf8(&console)?.contains("\x1b[1;31m[ERROR]\x1b[0m"));
        assert!(!fs::read_to_string(path)?.contains('\x1b'));
        Ok(())
    }

    #[test]
    fn launcher_log_retains_the_last_five_startups() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        for start in 0..8 {
            writeln!(open_rotated_log(root.path())?, "Session {start}")?;
        }
        for generation in 0..LOG_GENERATIONS {
            assert_eq!(
                fs::read_to_string(log_path(root.path(), generation))?.trim(),
                format!("Session {}", 7 - generation)
            );
        }
        assert_eq!(
            fs::read_dir(root.path().join("logs"))?.count(),
            LOG_GENERATIONS
        );
        Ok(())
    }

    #[test]
    fn launcher_log_filters_categories_and_excludes_external_targets() -> anyhow::Result<()> {
        let logger = LauncherLogger {
            file: Mutex::new(tempfile::tempfile()?),
            rules: parse_rules(
                "[Other]\njobs.info=false\n[Rules]\n*.debug=true\nlaunch.debug=false\njobs.warning=false",
            ),
        };
        let enabled = |target, level| {
            logger.enabled(&Metadata::builder().target(target).level(level).build())
        };
        assert!(enabled("launcher::jobs", Level::Info));
        assert!(enabled("launcher::jobs", Level::Debug));
        assert!(!enabled("launcher::launch", Level::Debug));
        assert!(!enabled("launcher::jobs", Level::Warn));
        assert!(!enabled("reqwest", Level::Warn));
        Ok(())
    }
}
