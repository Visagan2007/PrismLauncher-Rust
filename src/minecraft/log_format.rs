use std::{borrow::Cow, sync::LazyLock};

use roxmltree::{Document, ParsingOptions};

const MAX_EVENT_BYTES: usize = 256 * 1024;
const MAX_ELEMENT_DEPTH: usize = 32;
const EVENT: &str = "<log4j:Event";
const MESSAGE: &str = "<log4j:Message";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LogLevel {
    #[default]
    Unknown,
    Launcher,
    Trace,
    Debug,
    Info,
    Message,
    Warning,
    Error,
    Fatal,
}

impl LogLevel {
    fn from_name(value: &str) -> Self {
        if value.eq_ignore_ascii_case("LAUNCHER") {
            Self::Launcher
        } else if value.eq_ignore_ascii_case("TRACE") {
            Self::Trace
        } else if value.eq_ignore_ascii_case("DEBUG") {
            Self::Debug
        } else if value.eq_ignore_ascii_case("INFO") {
            Self::Info
        } else if value.eq_ignore_ascii_case("MESSAGE") {
            Self::Message
        } else if value.eq_ignore_ascii_case("WARN") || value.eq_ignore_ascii_case("WARNING") {
            Self::Warning
        } else if value.eq_ignore_ascii_case("ERROR") || value.eq_ignore_ascii_case("CRITICAL") {
            Self::Error
        } else if value.eq_ignore_ascii_case("FATAL") {
            Self::Fatal
        } else {
            Self::Unknown
        }
    }

    pub(crate) fn guess(line: &str, previous: Self) -> Self {
        if line.starts_with("Warning: ") || line.starts_with("The pinned Java ")
            || (line.starts_with("Launch failed: ") && line.to_ascii_lowercase().contains("java"))
        {
            return Self::Warning;
        }
        if line.starts_with(crate::build_config::APP_DISPLAY_NAME) && line.contains(" version: ")
            || line.starts_with("Launched instance in ")
            || line.starts_with("Launch failed: ")
            || line.starts_with("Launching Minecraft ")
            || line.starts_with("Reading Minecraft ")
            || line.starts_with("Java is version ")
            || matches!(line, "Minecraft folder is:" | "Java path is:" | "Java Arguments:" | "Minecraft arguments:")
            || line.starts_with("Clipboard copy at: ")
            || line.starts_with("Log upload triggered at: ")
            || line.starts_with("Log uploaded to: ")
        {
            return Self::Launcher;
        }
        if line.starts_with("Log upload failed: ") || line == "Log upload canceled" {
            return Self::Error;
        }
        if let Some((timestamp, header)) = line.strip_prefix('[').and_then(|s| s.split_once("] ["))
            && !timestamp.is_empty()
            && !timestamp.contains(']')
            && let Some((thread, rest)) = header.split_once('/')
            && !thread.is_empty()
            && let Some((level, _)) = rest.split_once(']')
            && !level.is_empty()
        {
            return Self::from_name(level);
        }
        if ["[INFO]", "[CONFIG]", "[FINE]", "[FINER]", "[FINEST]"]
            .iter()
            .any(|marker| line.contains(marker))
        {
            Self::Info
        } else if ["[ERROR]", "[SEVERE]", "[STDERR]"]
            .iter()
            .any(|marker| line.contains(marker))
        {
            Self::Error
        } else if line.contains("[WARN]") || line.contains("[WARNING]") {
            Self::Warning
        } else if line.contains("[DEBUG]") {
            Self::Debug
        } else if line.contains("Exception: ")
            || line.contains("Throwable: ")
            || line.starts_with("Caused by: ")
            || line.starts_with("Exception in thread")
        {
            Self::Error
        } else if line.contains("[FATAL]") || line.contains("overwriting existing") {
            Self::Fatal
        } else if line.starts_with(['\t', ' ']) {
            previous
        } else {
            Self::Unknown
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct LogRecord {
    pub(super) logger: String,
    pub(super) level: LogLevel,
    pub(super) level_text: String,
    pub(super) timestamp_ms: Option<i64>,
    pub(super) thread: String,
    pub(super) message: String,
}

impl LogRecord {
    pub(super) fn formatted(&self, clock: &str) -> String {
        format!(
            "[{clock}] [{}/{}] [{}]: {}",
            self.thread, self.level_text, self.logger, self.message
        )
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum LogItem {
    PlainText(String),
    Record(LogRecord),
}

/// Incrementally decodes one process stream. Lines arrive without terminators.
#[derive(Default)]
pub(super) struct LogParser {
    pending: Option<Pending>,
}

struct Pending {
    raw: String,
    framer: Framer,
}

impl LogParser {
    pub(super) fn push_line(&mut self, line: &str) -> Vec<LogItem> {
        let mut items = Vec::new();
        let (source, mut partially_framed) = match self.pending.take() {
            Some(mut pending)
                if pending
                    .raw
                    .len()
                    .saturating_add(1)
                    .saturating_add(line.len())
                    <= MAX_EVENT_BYTES =>
            {
                pending.raw.push('\n');
                pending.raw.push_str(line);
                (Cow::Owned(pending.raw), Some(pending.framer))
            }
            Some(pending) => {
                items.push(LogItem::PlainText(pending.raw));
                (Cow::Borrowed(line), None)
            }
            None => (Cow::Borrowed(line), None),
        };
        if source.is_empty() || source.len() > MAX_EVENT_BYTES {
            items.push(LogItem::PlainText(source.into_owned()));
            return items;
        }

        let mut offset = 0;
        while offset < source.len() {
            let mut framer = if let Some(framer) = partially_framed.take() {
                framer
            } else {
                let data = &source[offset..];
                let Some(start) = data
                    .match_indices('<')
                    .map(|(start, _)| start)
                    .find(|&start| starts_element(&data[start..], EVENT))
                else {
                    items.push(LogItem::PlainText(data.to_owned()));
                    break;
                };
                let prefix = &data[..start];
                let event_offset = if prefix.trim().is_empty() {
                    start
                } else {
                    items.push(LogItem::PlainText(prefix.to_owned()));
                    offset += start;
                    0
                };
                Framer::new(event_offset)
            };
            let data = &source[offset..];
            match framer.scan(data) {
                Frame::Complete(end) => {
                    let raw = &data[..end];
                    items.push(
                        parse_event(raw)
                            .map_or_else(|| LogItem::PlainText(raw.to_owned()), LogItem::Record),
                    );
                    offset += end;
                }
                Frame::Restart(next) => {
                    items.push(LogItem::PlainText(data[..next].to_owned()));
                    offset += next;
                }
                Frame::Pending => {
                    let raw = if offset == 0 {
                        source.into_owned()
                    } else {
                        data.to_owned()
                    };
                    self.pending = Some(Pending { raw, framer });
                    break;
                }
            }
        }
        items
    }

    pub(super) fn finish(&mut self) -> Option<LogItem> {
        self.pending
            .take()
            .map(|pending| LogItem::PlainText(pending.raw))
    }
}

fn starts_element(data: &str, name: &str) -> bool {
    data.get(..name.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
        && data[name.len()..]
            .chars()
            .next()
            .is_none_or(|next| next.is_whitespace() || matches!(next, '>' | '/'))
}

enum Frame {
    Complete(usize),
    Restart(usize),
    Pending,
}

enum Scan {
    Text,
    Tag { start: usize, quote: Option<u8> },
    Special(&'static str),
}

struct Framer {
    cursor: usize,
    depth: usize,
    mode: Scan,
}

impl Framer {
    fn new(start: usize) -> Self {
        Self {
            cursor: start + 1,
            depth: 0,
            mode: Scan::Tag { start, quote: None },
        }
    }

    fn scan(&mut self, data: &str) -> Frame {
        let bytes = data.as_bytes();
        while self.cursor < bytes.len() {
            match &mut self.mode {
                Scan::Text => {
                    let Some(next) = bytes[self.cursor..].iter().position(|&byte| byte == b'<')
                    else {
                        self.cursor = bytes.len();
                        return Frame::Pending;
                    };
                    self.cursor += next;
                    let tail = &data[self.cursor..];
                    let start = self.cursor;
                    if starts_element(tail, EVENT) {
                        return Frame::Restart(start);
                    }
                    if let Some((prefix, end)) =
                        [("<![CDATA[", "]]>"), ("<!--", "-->"), ("<?", "?>")]
                            .into_iter()
                            .find(|(prefix, _)| tail.starts_with(prefix))
                    {
                        self.cursor += prefix.len();
                        self.mode = Scan::Special(end);
                    } else if tail.starts_with("<!") {
                        // An event cannot contain a declaration or DTD.
                        return Frame::Restart(start);
                    } else {
                        self.cursor += 1;
                        self.mode = Scan::Tag { start, quote: None };
                    }
                }
                Scan::Special(end) => {
                    if let Some(next) = bytes[self.cursor..]
                        .windows(end.len())
                        .position(|part| part == end.as_bytes())
                    {
                        self.cursor += next + end.len();
                        self.mode = Scan::Text;
                    } else {
                        self.cursor = self.cursor.max(bytes.len().saturating_sub(end.len() - 1));
                        return Frame::Pending;
                    }
                }
                Scan::Tag { start, quote } => {
                    let byte = bytes[self.cursor];
                    self.cursor += 1;
                    match (byte, *quote) {
                        (b'<', _) => return Frame::Restart(self.cursor - 1),
                        (delimiter, Some(open)) if delimiter == open => *quote = None,
                        (b'\'' | b'"', None) => *quote = Some(byte),
                        (b'>', None) => {
                            let closing = bytes.get(*start + 1) == Some(&b'/');
                            let self_closing = bytes[self.cursor - 2] == b'/';
                            if closing {
                                self.depth = self.depth.saturating_sub(1);
                            } else if !self_closing {
                                self.depth += 1;
                            }
                            if self.depth == 0 || self.depth > MAX_ELEMENT_DEPTH {
                                return Frame::Complete(self.cursor);
                            }
                            self.mode = Scan::Text;
                        }
                        _ => {}
                    }
                }
            }
        }
        Frame::Pending
    }
}

fn parse_event(raw: &str) -> Option<LogRecord> {
    // Log4j's output omits a namespace declaration. The synthetic wrapper
    // supplies the prefix, including ASCII case variants accepted by Prism.
    static OPEN: LazyLock<String> = LazyLock::new(|| {
        let mut open = String::from("<events");
        for flags in 0..16 {
            let mut prefix = *b"log4j";
            for (bit, index) in [0, 1, 2, 4].into_iter().enumerate() {
                if flags & (1 << bit) != 0 {
                    prefix[index].make_ascii_uppercase();
                }
            }
            open.push_str(&format!(
                " xmlns:{}=\"urn:prism-rust:log4j\"",
                std::str::from_utf8(&prefix).unwrap()
            ));
        }
        open.push('>');
        open
    });
    let xml = format!("{}{}</events>", *OPEN, raw);
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 8192,
    };
    let document = Document::parse_with_options(&xml, options).ok()?;
    let event = document.root_element().first_element_child()?;
    let is_message = |node: roxmltree::Node<'_, '_>| {
        node.is_element() && starts_element(&xml[node.range().start..], MESSAGE)
    };
    let contents = event
        .descendants()
        .filter(|&node| is_message(node))
        .rfind(|node| !node.ancestors().skip(1).any(is_message))?;
    let mut record = LogRecord {
        logger: String::new(),
        level: LogLevel::Info,
        level_text: String::new(),
        timestamp_ms: None,
        thread: String::new(),
        message: contents
            .descendants()
            .filter(|node| node.is_text())
            .filter_map(|node| node.text())
            .collect(),
    };
    for attribute in event.attributes() {
        let value = attribute.value().trim();
        match attribute.name() {
            "logger" => record.logger = value.to_owned(),
            "timestamp" => record.timestamp_ms = Some(value.parse().ok()?),
            "level" => {
                record.level_text = value.to_owned();
                record.level = LogLevel::from_name(value);
            }
            "thread" => record.thread = value.to_owned(),
            _ => {}
        }
    }
    (!record.logger.is_empty()).then_some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"<log4j:Event logger="fixture" timestamp="1745005150587" level="INFO" thread="Render thread"><log4j:Message>Ready</log4j:Message></log4j:Event>"#;

    #[test]
    fn parses_fragments_in_a_single_stream_and_preserves_message_data() {
        let mut parser = LogParser::default();
        assert!(parser.push_line("  <log4j:Event").is_empty());
        assert!(parser.push_line(r#"    logger=" example &amp; logger " timestamp="1745005148589" level="warn" thread=" Render > thread " >"#).is_empty());
        assert!(parser.push_line(r#"    <LOG4J:MESSAGE><![CDATA[Path C:\Users\local\mods; literal </log4j:Event>"#).is_empty());
        assert!(
            parser
                .push_line(r#"<log4j:Event logger="fake">]]> &lt;Alex&gt;</LOG4J:MESSAGE>"#)
                .is_empty()
        );
        let items = parser.push_line("  </log4j:Event>");
        let [LogItem::Record(record)] = items.as_slice() else {
            panic!("{items:?}")
        };
        assert_eq!(record.logger, "example & logger");
        assert_eq!(record.thread, "Render > thread");
        assert_eq!(record.level, LogLevel::Warning);
        assert_eq!(record.timestamp_ms, Some(1745005148589));
        assert_eq!(
            record.message,
            r#"Path C:\Users\local\mods; literal </log4j:Event>
<log4j:Event logger="fake"> <Alex>"#
        );
        assert!(
            record
                .formatted("18:19:08")
                .starts_with("[18:19:08] [Render > thread/warn] [example & logger]: ")
        );
        assert_eq!(parser.finish(), None);
    }

    #[test]
    fn plain_text_and_adjacent_records_keep_order() {
        let mut parser = LogParser::default();
        for text in [
            "[INFO] happy >w<",
            "generics are <log",
            "<",
            "<html>",
            "<log4j:eventually",
            "",
            "  \t",
        ] {
            assert_eq!(parser.push_line(text), [LogItem::PlainText(text.into())]);
        }
        let items = parser.push_line(&format!("prefix {VALID}{VALID} suffix"));
        let [
            LogItem::PlainText(prefix),
            LogItem::Record(first),
            LogItem::Record(second),
            LogItem::PlainText(suffix),
        ] = items.as_slice()
        else {
            panic!("{items:?}")
        };
        assert_eq!(prefix, "prefix ");
        assert_eq!(suffix, " suffix");
        assert_eq!(first, second);
        assert_eq!(first.timestamp_ms, Some(1745005150587));
    }

    #[test]
    fn malformed_incomplete_and_oversize_data_remain_plain() {
        let mut parser = LogParser::default();
        let open = r#"  <log4j:Event logger="unfinished">"#;
        let body = "    <log4j:Message>Content";
        assert!(parser.push_line(open).is_empty());
        assert!(parser.push_line(body).is_empty());
        assert_eq!(
            parser.finish(),
            Some(LogItem::PlainText(format!("{open}\n{body}")))
        );
        assert_eq!(parser.finish(), None);

        let malformed = r#"<log4j:Event logger=""><log4j:Message>x</log4j:Message></log4j:Event>"#;
        let undeclared = r#"<log4j:Event logger="fixture"><log4j:Message>&external;</log4j:Message></log4j:Event>"#;
        let declaration = r#"<log4j:Event logger="fixture"><!DOCTYPE Event [<!ENTITY external SYSTEM "file:///fixture-only">]></log4j:Event>"#;
        for text in [malformed, undeclared, declaration] {
            let items = parser.push_line(&format!("{text}{VALID}"));
            let mut recovered = String::new();
            for item in &items[..items.len() - 1] {
                let LogItem::PlainText(text) = item else {
                    panic!("{items:?}")
                };
                recovered.push_str(text);
            }
            assert_eq!(recovered, text);
            assert!(matches!(items.last(), Some(LogItem::Record(_))));
        }

        assert!(parser.push_line(open).is_empty());
        let oversized = "x".repeat(MAX_EVENT_BYTES);
        assert_eq!(
            parser.push_line(&oversized),
            [
                LogItem::PlainText(open.into()),
                LogItem::PlainText(oversized)
            ]
        );
        assert!(matches!(
            parser.push_line(VALID).as_slice(),
            [LogItem::Record(_)]
        ));
    }

    #[test]
    fn guesses_prism_plain_text_severity() {
        for text in [
            "[21:16:07] [Server thread/WARN]: short timestamp",
            "[23Jul2026 18:12:07.877] [main/WARN] [Sodium-Workarounds/]: date and millis timestamp",
            "legacy [WARNING] Exception: still a warning",
        ] {
            assert_eq!(LogLevel::guess(text, LogLevel::Unknown), LogLevel::Warning);
        }
        assert_eq!(
            LogLevel::guess("Caused by: missing module", LogLevel::Info),
            LogLevel::Error
        );
        assert_eq!(
            LogLevel::guess("    at fixture.Class()", LogLevel::Error),
            LogLevel::Error
        );
        assert_eq!(
            LogLevel::guess("message", LogLevel::Error),
            LogLevel::Unknown
        );
    }

    #[test]
    fn launcher_banner_and_java_diagnostics_use_console_theme_levels() {
        let banner = format!("{} version: 0.9.0", crate::build_config::APP_DISPLAY_NAME);
        for line in [banner.as_str(), "Launched instance in offline mode", "Minecraft folder is:", "Clipboard copy at: 10:00"] {
            assert_eq!(LogLevel::guess(line, LogLevel::Unknown), LogLevel::Launcher);
        }
        assert_eq!(LogLevel::guess("Launch failed: Open Java executable javaw.exe", LogLevel::Unknown), LogLevel::Warning);
        assert_eq!(LogLevel::guess("Warning: Configured system path does not exist", LogLevel::Unknown), LogLevel::Warning);
    }

    #[test]
    fn parses_log_level_names_case_insensitively() {
        for (name, expected) in [
            ("launcher", LogLevel::Launcher),
            ("TrAcE", LogLevel::Trace),
            ("debug", LogLevel::Debug),
            ("Info", LogLevel::Info),
            ("MeSsAgE", LogLevel::Message),
            ("warn", LogLevel::Warning),
            ("WaRnInG", LogLevel::Warning),
            ("error", LogLevel::Error),
            ("CrItIcAl", LogLevel::Error),
            ("fatal", LogLevel::Fatal),
            ("custom", LogLevel::Unknown),
        ] {
            assert_eq!(LogLevel::from_name(name), expected, "{name}");
        }
    }
}
