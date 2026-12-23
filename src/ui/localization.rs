//! Live launcher translations and regional formatting.
use std::{
    borrow::Cow,
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context as _, Result, anyhow, ensure};
use eframe::egui;
use icu_datetime::{
    DateTimeFormatter,
    fieldsets::{YMD, YMDT},
};
use icu_decimal::DecimalFormatter;
use serde::Deserialize;
use sha1::{Digest, Sha1};

pub(super) const ENGLISH: &str = "en_US";
const BASE: &str = "https://i18n.prismlauncher.org/";
const INDEX: &str = "index_v2.json";
const LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
struct RemoteLanguage {
    file: String,
    sha1: String,
    size: u64,
    translated: u64,
    fuzzy: u64,
    untranslated: u64,
}

#[derive(Deserialize)]
struct RemoteIndex {
    file_type: String,
    version: u32,
    languages: BTreeMap<String, RemoteLanguage>,
}

#[derive(Clone, Debug)]
pub(super) struct Language {
    pub id: String,
    pub name: String,
    pub completeness: Option<f64>,
    pub local: bool,
    remote: Option<RemoteLanguage>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'@'))
}

fn decode_index(bytes: &[u8]) -> Result<BTreeMap<String, RemoteLanguage>> {
    let index: RemoteIndex = serde_json::from_slice(bytes)?;
    ensure!(
        index.file_type == "MMC-TRANSLATION-INDEX" && (1..=2).contains(&index.version),
        "Unsupported translation index"
    );
    ensure!(
        index.languages.len() <= 1000,
        "Translation index is too large"
    );
    for (id, entry) in &index.languages {
        ensure!(
            valid_id(id)
                && !entry.file.is_empty()
                && entry
                    .file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                && !matches!(entry.file.as_str(), "." | "..")
                && entry.sha1.len() == 40
                && entry.sha1.bytes().all(|b| b.is_ascii_hexdigit())
                && (1..=LIMIT).contains(&entry.size),
            "Invalid translation index entry"
        );
    }
    Ok(index.languages)
}

fn read_limited(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "Translation file is too large");
    Ok(bytes)
}

fn qm_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("mmc_{id}.qm"))
}

pub(super) fn normalize_id(value: &str) -> String {
    // Earlier Rust preferences stored the language's display name.
    let id = match value.trim() {
        "" | "American English" | "English" => ENGLISH,
        "Australian English" => "en_AU",
        "British English" => "en_GB",
        "Canadian English" => "en_CA",
        "New Zealand English" => "en_NZ",
        "Cute Engwish" => "en@uwu",
        "Tongue of the High Seas" => "en@pirate",
        "Deutsch" | "German" => "de",
        "français" | "French" => "fr",
        "français canadien" => "fr_CA",
        "Afrikaans" => "af",
        "azərbaycan" => "az",
        "català" => "ca",
        "català (Valencian)" => "ca@valencia",
        "Cebuano" => "ceb",
        "Cymraeg" => "cy",
        "dansk" => "da",
        "eesti" => "et",
        "español" => "es",
        "español de España" => "es",
        "Español de Latinoamérica" => "es_UY",
        "Esperanto" => "eo",
        "euskara" => "eu",
        "Filipino" => "fil",
        "Frysk" => "fy",
        "furlan" => "fur",
        "Gaeilge" => "ga",
        "Gaelg" => "gv",
        "galego" => "gl",
        "Italiano" => "it",
        "Nederlands" => "nl",
        "Norsk bokmål" => "nb",
        "Polski" => "pl",
        "Português" => "pt_PT",
        "Português brasileiro" => "pt_BR",
        "Русский" => "ru",
        "Українська" => "uk",
        "日本語" => "ja",
        "한국어" => "ko",
        "简体中文" => "zh",
        "繁體中文" => "zh_TW",
        other => other,
    };
    if valid_id(id) {
        id.replace('-', "_")
    } else {
        ENGLISH.into()
    }
}

fn native_name(id: &str) -> String {
    // The catalog contains language IDs, and Qt's list shows autonyms.
    // Include region-specific and nonstandard language names explicitly.
    let name = match id {
        "en_US" => "American English",
        "en_AU" => "Australian English",
        "en_CA" => "Canadian English",
        "en_GB" => "British English",
        "en_NZ" => "New Zealand English",
        "en@pirate" => "Tongue of the High Seas",
        "en@uwu" => "Cute Engwish",
        "af" => "Afrikaans",
        "ar" => "العربية",
        "az" => "azərbaycan",
        "azb" => "آذربایجان دیلی",
        "be" => "беларуская",
        "bg" => "български",
        "bn" => "বাংলা",
        "ca" => "català",
        "ca@valencia" => "català (Valencian)",
        "ceb" => "Cebuano",
        "ckb" => "کوردیی ناوەندی",
        "cs" => "čeština",
        "cy" => "Cymraeg",
        "da" => "dansk",
        "de" => "Deutsch",
        "de_CH" => "Schweizer Hochdeutsch",
        "efi" => "Efik",
        "el" => "Ελληνικά",
        "eo" => "Esperanto",
        "es" => "español",
        "es_AR" => "Español de Argentina",
        "es_UY" => "Español de Latinoamérica",
        "et" => "eesti",
        "eu" => "euskara",
        "fa" => "فارسی",
        "fi" => "suomi",
        "fil" => "Filipino",
        "fr" => "français",
        "fr_CA" => "français canadien",
        "fur" => "furlan",
        "fy" => "Frysk",
        "ga" => "Gaeilge",
        "gl" => "galego",
        "grc" => "Ἀρχαία Ἑλληνική",
        "gv" => "Gaelg",
        "haw" => "ʻŌlelo Hawaiʻi",
        "he" => "עברית",
        "hi" => "हिन्दी",
        "hr" => "hrvatski",
        "hu" => "magyar",
        "hy" => "հայերեն",
        "id" => "Bahasa Indonesia",
        "is" => "íslenska",
        "it" => "Italiano",
        "ja" => "日本語",
        "jam" => "Patwa",
        "ka" => "ქართული",
        "kk" => "қазақ тілі",
        "km" => "ខ្មែរ",
        "ko" => "한국어",
        "kxm" => "ខ្មែរលើ",
        "lb" => "Lëtzebuergesch",
        "lfn" => "Lingua Franca Nova",
        "lo" => "ລາວ",
        "lt" => "lietuvių",
        "lv" => "latviešu",
        "lzh" => "文言",
        "mk" => "македонски",
        "mn" => "монгол",
        "ms" => "Bahasa Melayu",
        "mt" => "Malti",
        "nan" => "閩南語",
        "nb" => "Norsk bokmål",
        "nl" => "Nederlands",
        "nn" => "Norsk nynorsk",
        "pl" => "Polski",
        "pt_BR" => "Português brasileiro",
        "pt_PT" => "Português",
        "ro" => "română",
        "ru" => "Русский",
        "rue" => "русиньскый",
        "scn" => "sicilianu",
        "sk" => "slovenčina",
        "sl" => "slovenščina",
        "sq" => "shqip",
        "sr" => "српски",
        "sv" => "svenska",
        "szl" => "ślōnski",
        "ta" => "தமிழ்",
        "th" => "ไทย",
        "tok" => "toki pona",
        "tr" => "Türkçe",
        "tt" => "татарча",
        "udm" => "удмурт",
        "uk" => "Українська",
        "ur" => "اردو",
        "uz" => "Özbekça",
        "vec" => "vèneto",
        "vi" => "Tiếng Việt",
        "zh" => "简体中文",
        "zh_Hant_HK" => "繁體中文 (香港)",
        "zh_TW" => "繁體中文",
        _ => id,
    };
    name.to_owned()
}

fn system_locale() -> String {
    sys_locale::get_locale()
        .map(|locale| normalize_id(&locale))
        .unwrap_or_else(|| ENGLISH.into())
}

fn system_region() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buffer = [0_u16; 85];
        let length = unsafe { GetUserDefaultLocaleName(&mut buffer) };
        if length > 1 {
            return normalize_id(&String::from_utf16_lossy(&buffer[..length as usize - 1]));
        }
    }
    #[cfg(target_os = "linux")]
    for name in ["LC_ALL", "LC_NUMERIC", "LANG"] {
        if let Ok(value) = std::env::var(name) {
            let value = value.split('.').next().unwrap_or_default();
            if valid_id(value) && !matches!(value, "C" | "POSIX") {
                return normalize_id(value);
            }
        }
    }
    system_locale()
}

fn preferred_language(languages: &[Language], locale: &str) -> String {
    let mut candidates = vec![normalize_id(locale)];
    if locale.starts_with("zh_Hant") || locale == "zh_HK" {
        candidates.push(
            if locale.ends_with("HK") {
                "zh_Hant_HK"
            } else {
                "zh_TW"
            }
            .into(),
        );
    }
    if let Some((language, _)) = locale.split_once('_') {
        candidates.push(language.to_owned());
    }
    candidates
        .into_iter()
        .find_map(|candidate| {
            languages
                .iter()
                .find(|lang| lang.id.eq_ignore_ascii_case(&candidate))
                .map(|lang| lang.id.clone())
        })
        .unwrap_or_else(|| ENGLISH.into())
}

fn local_languages(dir: &Path, system: &str) -> (Vec<Language>, bool) {
    let remote = read_limited(&dir.join(INDEX))
        .and_then(|bytes| decode_index(&bytes));
    let valid_index = remote.is_ok();
    let mut languages = BTreeMap::new();
    for (id, entry) in remote.unwrap_or_default() {
        let total = entry
            .translated
            .saturating_add(entry.fuzzy)
            .saturating_add(entry.untranslated);
        languages.insert(
            id.clone(),
            Language {
                name: native_name(&id),
                id: id.clone(),
                completeness: Some(if total == 0 {
                    100.0
                } else {
                    100.0 * entry.translated as f64 / total as f64
                }),
                local: qm_path(dir, &id).is_file(),
                remote: Some(entry),
            },
        );
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for path in entries.flatten().map(|item| item.path()) {
            let Some(name) = path.file_stem().and_then(|part| part.to_str()) else {
                continue;
            };
            let id = match path.extension().and_then(|part| part.to_str()) {
                Some("po") => name,
                Some("qm") => {
                    let Some(id) = name.strip_prefix("mmc_") else {
                        continue;
                    };
                    id
                }
                _ => continue,
            };
            if valid_id(id) && path.is_file() {
                languages
                    .entry(id.into())
                    .or_insert_with(|| Language {
                        id: id.into(),
                        name: native_name(id),
                        completeness: None,
                        local: true,
                        remote: None,
                    })
                    .local = true;
            }
        }
    }
    languages.insert(
        ENGLISH.into(),
        Language {
            id: ENGLISH.into(),
            name: native_name(ENGLISH),
            completeness: Some(100.0),
            local: true,
            remote: None,
        },
    );
    let mut languages: Vec<_> = languages.into_values().collect();
    let system_language = system.split('_').next().unwrap_or(system);
    languages.sort_by_key(|lang| {
        (
            lang.id != system && lang.id != system_language,
            lang.name.to_lowercase(),
            lang.id.clone(),
        )
    });
    (languages, valid_index)
}

#[derive(Clone, Default, Debug)]
struct Translation {
    entries: HashMap<String, Vec<String>>,
    contextual: HashMap<(String, String), Vec<String>>,
    numerus: Vec<u8>,
    po_plural: Option<PluralFormula>,
}

fn strip_mnemonics(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
            } else if chars.peek().is_some_and(|next| next.is_alphabetic()) {
                let entity: String = chars.clone().take(12).collect();
                if !entity.split_once(';').is_some_and(|(name, _)| {
                    matches!(name, "amp" | "lt" | "gt" | "quot" | "apos" | "nbsp")
                }) {
                    continue;
                }
            }
        }
        result.push(ch);
    }
    result.replace("…", "...")
}

fn key(source: &str) -> String {
    strip_mnemonics(source).trim().to_owned()
}

impl Translation {
    fn insert(&mut self, context: &str, source: &str, values: Vec<String>) {
        if source.is_empty() || values.iter().all(String::is_empty) {
            return;
        }
        let key = key(source);
        if !context.is_empty() {
            self.contextual
                .insert((context.into(), key.clone()), values.clone());
        }
        self.entries.entry(key).or_insert(values);
    }

    fn lookup(&self, context: Option<&str>, source: &str, count: Option<u64>) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let key = key(source);
        let values = context
            .and_then(|context| self.contextual.get(&(context.into(), key.clone())))
            .or_else(|| self.entries.get(&key))?;
        let index = count.map_or(0, |count| {
            if let Some(formula) = &self.po_plural {
                formula.evaluate(count).unwrap_or(0)
            } else if self.numerus.is_empty() {
                // A PO without explicit numerus bytecode commonly uses this rule.
                // Single-form languages always use their sole translation.
                usize::from(count != 1 && values.len() > 1)
            } else {
                plural_index(&self.numerus, count).unwrap_or(0)
            }
        });
        let value = values.get(index).or_else(|| values.last())?;
        if value.is_empty() {
            return None;
        }
        Some(strip_mnemonics(value))
    }
}

fn take_byte(bytes: &mut &[u8]) -> Result<u8> {
    let (&first, remaining) = bytes.split_first().context("Truncated QM file")?;
    *bytes = remaining;
    Ok(first)
}

fn take_field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8]> {
    let length = u32::from_be_bytes(
        bytes
            .get(..4)
            .context("Truncated QM field length")?
            .try_into()?,
    );
    *bytes = &bytes[4..];
    if length == u32::MAX {
        return Ok(&[]);
    }
    let length = length as usize;
    let field = bytes.get(..length).context("Truncated QM field")?;
    *bytes = &bytes[length..];
    Ok(field)
}

fn utf16_be(bytes: &[u8]) -> Result<String> {
    ensure!(bytes.len() % 2 == 0, "Invalid UTF-16 in QM file");
    Ok(String::from_utf16(
        &bytes
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>(),
    )?)
}

fn decode_qm(bytes: &[u8], _id: &str) -> Result<Translation> {
    const MAGIC: [u8; 16] = [
        0x3c, 0xb8, 0x64, 0x18, 0xca, 0xef, 0x9c, 0x95, 0xcd, 0x21, 0x1c, 0xbf, 0x60, 0xa1, 0xbd,
        0xdd,
    ];
    let mut bytes = bytes.strip_prefix(&MAGIC).context("Invalid QM magic")?;
    let mut result = Translation::default();
    while !bytes.is_empty() {
        let tag = take_byte(&mut bytes)?;
        let mut field = take_field(&mut bytes)?;
        if tag == 0x88 {
            result.numerus = field.to_vec();
        }
        if tag != 0x69 {
            continue;
        }
        let mut source = String::new();
        let mut context = String::new();
        let mut translations = Vec::new();
        while !field.is_empty() {
            let tag = take_byte(&mut field)?;
            if tag == 1 {
                result.insert(&context, &source, std::mem::take(&mut translations));
                source.clear();
                context.clear();
                continue;
            }
            let value = take_field(&mut field)?;
            match tag {
                2 => source = utf16_be(value)?,
                3 => translations.push(utf16_be(value)?),
                4 => context = utf16_be(value)?,
                6 => source = std::str::from_utf8(value)?.into(),
                7 => context = std::str::from_utf8(value)?.into(),
                8 => {} // Disambiguation comment.
                _ => return Err(anyhow!("Unsupported QM message field {tag}")),
            }
        }
        ensure!(
            source.is_empty() && translations.is_empty(),
            "Incomplete QM message"
        );
    }
    ensure!(!result.entries.is_empty(), "Empty QM translation");
    Ok(result)
}

// Qt's numerus bytecode is a sequence of OR/AND conditions for each form.
fn plural_index(mut code: &[u8], n: u64) -> Option<usize> {
    let mut index = 0;
    while !code.is_empty() {
        let mut any = false;
        let mut all = true;
        loop {
            let op = take_byte(&mut code).ok()?;
            let mut value = n;
            if op & 0x10 != 0 {
                value %= 10;
            } else if op & 0x20 != 0 {
                value %= 100;
            } else if op & 0x40 != 0 {
                while value >= 1000 {
                    value /= 1000;
                }
            }
            let right = u64::from(take_byte(&mut code).ok()?);
            let matched = match op & 7 {
                1 => value == right,
                2 => value < right,
                3 => value <= right,
                4 => {
                    let upper = u64::from(take_byte(&mut code).ok()?);
                    value >= right && value <= upper
                }
                _ => return None,
            };
            all &= if op & 8 != 0 { !matched } else { matched };
            match code.first().copied() {
                Some(0xfd) => {
                    code = &code[1..];
                }
                Some(0xfe) => {
                    code = &code[1..];
                    any |= all;
                    all = true;
                }
                Some(0xff) => {
                    code = &code[1..];
                    break;
                }
                None => break,
                _ => return None,
            }
        }
        if any || all {
            return Some(index);
        }
        index += 1;
    }
    Some(index)
}

#[derive(Clone, Debug)]
struct PluralFormula {
    forms: usize,
    expression: PluralExpression,
}

#[derive(Clone, Debug)]
enum PluralExpression {
    Count,
    Literal(i128),
    Unary(&'static str, Box<Self>),
    Binary(&'static str, Box<Self>, Box<Self>),
    Conditional(Box<Self>, Box<Self>, Box<Self>),
}

impl PluralFormula {
    fn from_header(header: &str) -> Option<Self> {
        let forms = header
            .lines()
            .find_map(|line| line.strip_prefix("Plural-Forms:"))?;
        let fields: HashMap<_, _> = forms
            .split(';')
            .filter_map(|field| field.trim().split_once('='))
            .map(|(key, value)| (key.trim(), value.trim()))
            .collect();
        let count: usize = fields.get("nplurals")?.parse().ok()?;
        let mut input = *fields.get("plural")?;
        if !(1..=16).contains(&count) || input.len() > 512 {
            return None;
        }
        let expression = PluralExpression::parse(&mut input, 0, 0)?;
        input.trim().is_empty().then_some(Self {
            forms: count,
            expression,
        })
    }

    fn evaluate(&self, count: u64) -> Option<usize> {
        let index = usize::try_from(self.expression.eval(i128::from(count))?).ok()?;
        (index < self.forms).then_some(index)
    }
}

impl PluralExpression {
    fn consume(input: &mut &str, token: &str) -> bool {
        if let Some(rest) = input.trim_start().strip_prefix(token) {
            *input = rest;
            true
        } else {
            false
        }
    }

    fn parse(input: &mut &str, precedence: u8, depth: u8) -> Option<Self> {
        if depth >= 64 {
            return None;
        }
        let mut left = if Self::consume(input, "(") {
            let expression = Self::parse(input, 0, depth + 1)?;
            if !Self::consume(input, ")") {
                return None;
            }
            expression
        } else if Self::consume(input, "!") {
            Self::Unary("!", Box::new(Self::parse(input, 7, depth + 1)?))
        } else if Self::consume(input, "-") {
            Self::Unary("-", Box::new(Self::parse(input, 7, depth + 1)?))
        } else if Self::consume(input, "n") {
            Self::Count
        } else {
            *input = input.trim_start();
            let digits = input.bytes().take_while(u8::is_ascii_digit).count();
            let value = input[..digits].parse().ok()?;
            *input = &input[digits..];
            Self::Literal(value)
        };
        const OPERATORS: &[(&str, u8)] = &[
            ("||", 1),
            ("&&", 2),
            ("==", 3),
            ("!=", 3),
            ("<=", 4),
            (">=", 4),
            ("<", 4),
            (">", 4),
            ("+", 5),
            ("-", 5),
            ("*", 6),
            ("/", 6),
            ("%", 6),
        ];
        loop {
            if precedence == 0 && Self::consume(input, "?") {
                let yes = Self::parse(input, 0, depth + 1)?;
                if !Self::consume(input, ":") {
                    return None;
                }
                let no = Self::parse(input, 0, depth + 1)?;
                left = Self::Conditional(Box::new(left), Box::new(yes), Box::new(no));
                continue;
            }
            let Some(&(operator, rank)) = OPERATORS
                .iter()
                .find(|(operator, _)| input.trim_start().starts_with(operator))
            else {
                break;
            };
            if rank < precedence {
                break;
            }
            Self::consume(input, operator);
            let right = Self::parse(input, rank + 1, depth + 1)?;
            left = Self::Binary(operator, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn eval(&self, count: i128) -> Option<i128> {
        match self {
            Self::Count => Some(count),
            Self::Literal(value) => Some(*value),
            Self::Unary("!", value) => Some(i128::from(value.eval(count)? == 0)),
            Self::Unary("-", value) => value.eval(count)?.checked_neg(),
            Self::Unary(_, _) => None,
            Self::Conditional(condition, yes, no) => {
                if condition.eval(count)? != 0 {
                    yes.eval(count)
                } else {
                    no.eval(count)
                }
            }
            Self::Binary(operator, left, right) => {
                let left = left.eval(count)?;
                if *operator == "&&" && left == 0 {
                    return Some(0);
                }
                if *operator == "||" && left != 0 {
                    return Some(1);
                }
                let right = right.eval(count)?;
                match *operator {
                    "&&" | "||" => Some(i128::from(right != 0)),
                    "==" => Some(i128::from(left == right)),
                    "!=" => Some(i128::from(left != right)),
                    "<" => Some(i128::from(left < right)),
                    ">" => Some(i128::from(left > right)),
                    "<=" => Some(i128::from(left <= right)),
                    ">=" => Some(i128::from(left >= right)),
                    "+" => left.checked_add(right),
                    "-" => left.checked_sub(right),
                    "*" => left.checked_mul(right),
                    "/" => left.checked_div(right),
                    "%" => left.checked_rem(right),
                    _ => None,
                }
            }
        }
    }
}

#[derive(Default)]
struct PoEntry {
    context: String,
    source: String,
    values: Vec<String>,
    fuzzy: bool,
}

fn decode_po(bytes: &[u8], _id: &str) -> Result<Translation> {
    enum Field {
        Context,
        Source,
        PluralSource,
        Value(usize),
    }
    let text = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
    let mut result = Translation::default();
    let mut entry = PoEntry::default();
    let mut current = None;
    let flush = |translation: &mut Translation, entry: &mut PoEntry| {
        if entry.source.is_empty()
            && let Some(header) = entry.values.first()
        {
            translation.po_plural = PluralFormula::from_header(header);
        } else if !entry.fuzzy {
            let context = entry.context.split('|').next().unwrap_or_default();
            translation.insert(context, &entry.source, std::mem::take(&mut entry.values));
        }
        *entry = PoEntry::default();
    };
    for line in text.lines().chain(std::iter::once("")) {
        let line = line.trim();
        if line.is_empty() {
            flush(&mut result, &mut entry);
            current = None;
            continue;
        }
        if line.starts_with('#') {
            if !entry.values.is_empty() {
                flush(&mut result, &mut entry);
            }
            if line.starts_with("#,") && line[2..].split(',').any(|flag| flag.trim() == "fuzzy") {
                entry.fuzzy = true;
            }
            continue;
        }
        let literal = if line.starts_with('"') {
            line
        } else {
            let (directive, literal) = line
                .split_once(char::is_whitespace)
                .context("Invalid PO directive")?;
            if matches!(directive, "msgid" | "msgctxt") && !entry.values.is_empty() {
                flush(&mut result, &mut entry);
            }
            current = Some(match directive {
                "msgctxt" => Field::Context,
                "msgid" => Field::Source,
                "msgid_plural" => Field::PluralSource,
                "msgstr" => Field::Value(0),
                _ if directive.starts_with("msgstr[") => {
                    let index: usize = directive
                        .trim_start_matches("msgstr[")
                        .trim_end_matches(']')
                        .parse()?;
                    ensure!(index < 16, "Too many PO plural forms");
                    Field::Value(index)
                }
                _ => return Err(anyhow!("Unsupported PO directive")),
            });
            literal.trim()
        };
        let value: String = serde_json::from_str(literal).context("Invalid PO string")?;
        match current
            .as_ref()
            .context("PO continuation without a directive")?
        {
            Field::Context => entry.context.push_str(&value),
            Field::Source => entry.source.push_str(&value),
            Field::PluralSource => {}
            Field::Value(index) => {
                entry
                    .values
                    .resize(entry.values.len().max(index + 1), String::new());
                entry.values[*index].push_str(&value);
            }
        }
    }
    ensure!(!result.entries.is_empty(), "Empty PO translation");
    Ok(result)
}

fn load_translation(dir: &Path, id: &str) -> Result<Translation> {
    if id == ENGLISH {
        return Ok(Translation::default());
    }
    ensure!(valid_id(id), "Invalid translation language ID");
    let po = dir.join(format!("{id}.po"));
    if po.is_file() {
        return decode_po(&read_limited(&po)?, id);
    }
    decode_qm(&read_limited(&qm_path(dir, id))?, id)
}

fn download(dir: &Path, language: &str, refresh_index: bool) -> Result<()> {
    use crate::system::{
        http,
        http_cache::{self, CacheMode},
    };
    ensure!(valid_id(language), "Invalid translation language ID");
    let client = http::client_builder(Duration::from_secs(30))?.build()?;
    let base = reqwest::Url::parse(BASE)?;
    if refresh_index {
        http_cache::get(
            &client,
            &base.join(INDEX)?,
            &dir.join(INDEX),
            LIMIT,
            CacheMode::Revalidate,
            None,
            decode_index,
        )?;
    }
    if language == ENGLISH || dir.join(format!("{language}.po")).is_file() {
        return Ok(());
    }
    let entries = decode_index(&read_limited(&dir.join(INDEX))?)?;
    let Some(entry) = entries.get(language) else {
        return Ok(());
    };
    http_cache::get(
        &client,
        &base.join(&entry.file)?,
        &qm_path(dir, language),
        LIMIT,
        CacheMode::Immutable,
        None,
        |bytes| {
            ensure!(
                bytes.len() as u64 == entry.size
                    && format!("{:x}", Sha1::digest(bytes)).eq_ignore_ascii_case(&entry.sha1),
                "Translation checksum mismatch"
            );
            decode_qm(bytes, language)?;
            Ok(())
        },
    )?;
    Ok(())
}

#[derive(Default)]
pub(super) struct LanguageManager {
    pub languages: Vec<Language>,
    pub loading: bool,
    pub error: Option<String>,
    dir: PathBuf,
    system: String,
    region: String,
    auto_select: bool,
    initial_selection_required: bool,
    refresh_requested: bool,
    attempted: Option<String>,
    loaded: String,
    translation: Arc<Translation>,
    files: Vec<(PathBuf, Option<SystemTime>, u64)>,
    next_scan: Option<Instant>,
    worker: Option<mpsc::Receiver<Result<()>>>,
}

impl LanguageManager {
    pub fn initialize(&mut self, root: &Path, language: &mut String, automatic: bool) {
        self.dir = root.join("translations");
        self.region = system_region();
        // QLocale::system().name() uses the Windows regional locale to choose
        // the initial language, just as the upstream translations model does.
        self.system = if cfg!(windows) {
            self.region.clone()
        } else {
            system_locale()
        };
        self.auto_select = automatic;
        self.initial_selection_required = language.trim().is_empty();
        *language = normalize_id(language);
        // Record what was present before loading so the first sync skips
        // unchanged files while still detecting concurrent edits.
        self.files = self.file_stamp(language);
        let valid_index = self.reload_catalog(language);
        self.refresh_requested = automatic || language != ENGLISH || !valid_index;
        self.load_selected(language);
    }

    pub fn refresh(&mut self) {
        self.refresh_requested = true;
        self.attempted = None;
        self.error = None;
    }

    fn reload_catalog(&mut self, language: &mut String) -> bool {
        let (languages, valid_index) = local_languages(&self.dir, &self.system);
        self.languages = languages;
        if self.auto_select && valid_index {
            *language = preferred_language(&self.languages, &self.system);
            self.auto_select = false;
        } else if let Some(entry) = self.languages.iter().find(|entry| entry.id.eq_ignore_ascii_case(language)) {
            language.clone_from(&entry.id);
        } else if valid_index {
            *language = preferred_language(&self.languages, language);
        }
        valid_index
    }

    pub fn take_initial_selection_required(&mut self) -> bool {
        std::mem::take(&mut self.initial_selection_required)
    }

    #[cfg(test)]
    pub fn take_refresh_request(&mut self) -> bool {
        std::mem::take(&mut self.refresh_requested)
    }

    pub fn select(&mut self, language: &mut String, id: &str) {
        self.auto_select = false;
        *language = id.to_owned();
        self.attempted = None;
        self.error = None;
        self.load_selected(language);
    }

    fn load_selected(&mut self, language: &str) {
        self.loaded = language.into();
        self.translation = Arc::new(load_translation(&self.dir, language).unwrap_or_default());
    }

    fn file_stamp(&self, language: &str) -> Vec<(PathBuf, Option<SystemTime>, u64)> {
        [
            self.dir.clone(),
            self.dir.join(INDEX),
            qm_path(&self.dir, language),
            self.dir.join(format!("{language}.po")),
        ]
        .into_iter()
        .map(|path| {
            let metadata = path.metadata().ok();
            (
                path,
                metadata.as_ref().and_then(|meta| meta.modified().ok()),
                metadata.map_or(0, |meta| meta.len()),
            )
        })
        .collect()
    }

    pub fn sync(&mut self, ctx: &egui::Context, language: &mut String, allow_network: bool) {
        if let Some(worker) = &self.worker {
            match worker.try_recv() {
                Ok(result) => {
                    self.error = result.err().map(|error| format!("{error:#}"));
                    self.worker = None;
                    self.loading = false;
                    self.reload_catalog(language);
                    self.load_selected(language);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.loading = false;
                    self.error = Some("Translation download stopped".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.loaded != *language {
            self.load_selected(language);
            self.attempted = None;
        }
        if self.next_scan.is_none_or(|next| Instant::now() >= next) {
            self.next_scan = Some(Instant::now() + Duration::from_secs(2));
            let stamp = self.file_stamp(language);
            if self.files != stamp {
                self.files = stamp;
                if !self.reload_catalog(language) {
                    self.refresh_requested = true;
                }
                self.load_selected(language);
            }
        }
        if allow_network {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        let should_fetch = language != ENGLISH
            && self.attempted.as_deref() != Some(language)
            && self
                .languages
                .iter()
                .any(|entry| entry.id == *language && entry.remote.is_some());
        if allow_network && self.worker.is_none() && (self.refresh_requested || should_fetch) {
            let refresh_index = self.refresh_requested || !self.dir.join(INDEX).exists();
            self.refresh_requested = false;
            self.attempted = Some(language.clone());
            self.loading = true;
            let (sender, receiver) = mpsc::channel();
            let dir = self.dir.clone();
            let id = language.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = download(&dir, &id, refresh_index);
                let _ = sender.send(result);
                ctx.request_repaint();
            });
            self.worker = Some(receiver);
        }
    }

    pub fn activate(&self, language: &str, use_system_locale: bool) -> LocaleGuard {
        let region = if use_system_locale {
            &self.region
        } else {
            language
        };
        let locale = LocaleState {
            translation: self.translation.clone(),
            region: region.into(),
        };
        LocaleGuard(ACTIVE.with(|active| active.replace(Some(locale))))
    }
}

struct LocaleState {
    translation: Arc<Translation>,
    region: String,
}

thread_local! { static ACTIVE: RefCell<Option<LocaleState>> = const { RefCell::new(None) }; }

pub(super) struct LocaleGuard(Option<LocaleState>);
impl Drop for LocaleGuard {
    fn drop(&mut self) {
        ACTIVE.with(|active| {
            active.replace(self.0.take());
        });
    }
}

pub(in crate::ui) fn tr(source: &str) -> Cow<'_, str> {
    ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .and_then(|locale| locale.translation.lookup(None, source, None))
            .map_or(Cow::Borrowed(source), Cow::Owned)
    })
}

pub(in crate::ui) fn tr_args(source: &str, arguments: &[&str]) -> String {
    let text = tr(source);
    substitute(&text, arguments, None)
}

fn substitute(text: &str, arguments: &[&str], count: Option<u64>) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some((prefix, after)) = rest.split_once('%') {
        result.push_str(prefix);
        if let Some(after) = after.strip_prefix('n')
            && let Some(count) = count
        {
            result.push_str(&number(&count.to_string()));
            rest = after;
            continue;
        }
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && let Ok(index) = after[..digits].parse::<usize>()
            && let Some(argument) = index.checked_sub(1).and_then(|index| arguments.get(index))
        {
            result.push_str(argument);
            rest = &after[digits..];
        } else {
            result.push('%');
            rest = after;
        }
    }
    result.push_str(rest);
    result
}

pub(in crate::ui) fn tr_plural(source: &str, count: u64) -> String {
    let text = ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .and_then(|locale| locale.translation.lookup(None, source, Some(count)))
    });
    substitute(text.as_deref().unwrap_or(source), &[], Some(count))
}

struct RegionalFormatters {
    region: String,
    locale: Option<icu_locale::Locale>,
    number: OnceCell<Option<DecimalFormatter>>,
    date: OnceCell<Option<DateTimeFormatter<YMD>>>,
    datetime: OnceCell<Option<DateTimeFormatter<YMDT>>>,
}

thread_local! {
    static FORMATTERS: RefCell<Option<RegionalFormatters>> = const { RefCell::new(None) };
}

fn with_regional_formatters<T>(f: impl FnOnce(&RegionalFormatters) -> Option<T>) -> Option<T> {
    ACTIVE.with(|active| {
        let active = active.borrow();
        let region = &active.as_ref()?.region;
        FORMATTERS.with(|cached| {
            let mut cached = cached.borrow_mut();
            if cached.as_ref().is_none_or(|formatters| &formatters.region != region) {
                *cached = Some(RegionalFormatters {
                    region: region.clone(),
                    locale: region.split('@').next()?.replace('_', "-").parse().ok(),
                    number: OnceCell::new(),
                    date: OnceCell::new(),
                    datetime: OnceCell::new(),
                });
            }
            f(cached.as_ref()?)
        })
    })
}

pub(in crate::ui) fn number(value: &str) -> String {
    use icu_decimal::input::Decimal;
    let Ok(decimal) = value.parse::<Decimal>() else {
        return value.into();
    };
    with_regional_formatters(|cached| {
        let formatter = cached.number.get_or_init(|| {
            DecimalFormatter::try_new(cached.locale.clone()?.into(), Default::default()).ok()
        }).as_ref()?;
        Some(formatter.format(&decimal).to_string())
    }).unwrap_or_else(|| value.into())
}

pub(in crate::ui) fn date(year: i32, month: u8, day: u8) -> Option<String> {
    use icu_datetime::input::Date;
    let date = Date::try_new_iso(year, month, day).ok()?;
    with_regional_formatters(|cached| {
        let formatter = cached.date.get_or_init(|| {
            DateTimeFormatter::try_new(cached.locale.clone()?.into(), YMD::short()).ok()
        }).as_ref()?;
        Some(formatter.format(&date).to_string())
    })
}

pub(in crate::ui) fn datetime(millis: i64) -> Option<String> {
    use icu_datetime::input::{Date, DateTime, Time};
    let value = jiff::Timestamp::from_millisecond(millis).ok()?
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    let datetime = DateTime {
        date: Date::try_new_iso(i32::from(value.year()), value.month() as u8, value.day() as u8).ok()?,
        time: Time::try_new(
            value.hour() as u8,
            value.minute() as u8,
            value.second() as u8,
            0,
        )
        .ok()?,
    };
    with_regional_formatters(|cached| {
        let formatter = cached.datetime.get_or_init(|| {
            DateTimeFormatter::try_new(cached.locale.clone()?.into(), YMD::short().with_time_hm()).ok()
        }).as_ref()?;
        Some(formatter.format(&datetime).to_string())
    })
}

pub(in crate::ui) fn statusbar(
    instance: &crate::instances::Instance,
    show_time: bool,
    hours_only: bool,
) -> String {
    if with_regional_formatters(|cached| cached.locale.as_ref().map(|_| ())).is_none() {
        return instance.statusbar_description(show_time, hours_only);
    }
    let mut description = tr_args("Minecraft %1", &[&instance.version]);
    if show_time {
        if instance.last_time_played > 0 && instance.last_launch_time > 0 {
            let date = datetime(instance.last_launch_time)
                .unwrap_or_else(|| crate::instances::format_epoch_date(instance.last_launch_time));
            description.push_str(&tr_args(
                ", last played on %1 for %2",
                &[&date, &duration(instance.last_time_played, hours_only)],
            ));
        }
        if instance.total_time_played > 0 {
            description.push_str(&tr_args(
                ", total played for %1",
                &[&duration(instance.total_time_played, hours_only)],
            ));
        }
    }
    description
}

pub(in crate::ui) fn duration(seconds: i64, hours_only: bool) -> String {
    let seconds = seconds.max(0);
    let minutes = (seconds / 60) % 60;
    let hours = seconds / 3600;
    let (days, hours) = if hours_only {
        (0, hours)
    } else {
        (hours / 24, hours % 24)
    };
    let localized = |value: i64| number(&value.to_string());
    if days == 0 && hours == 0 {
        tr_args(
            "%1min %2s",
            &[&localized(minutes), &localized(seconds % 60)],
        )
    } else if days == 0 {
        tr_args("%1h %2min", &[&localized(hours), &localized(minutes)])
    } else {
        tr_args(
            "%1d %2h %3min",
            &[&localized(days), &localized(hours), &localized(minutes)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(output: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
        output.push(tag);
        output.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        output.extend_from_slice(bytes);
    }

    fn qm_fixture() -> Vec<u8> {
        let mut file = vec![
            0x3c, 0xb8, 0x64, 0x18, 0xca, 0xef, 0x9c, 0x95, 0xcd, 0x21, 0x1c, 0xbf, 0x60, 0xa1,
            0xbd, 0xdd,
        ];
        let mut messages = Vec::new();
        for (source, translations) in [
            ("&Launch", &["&Starten"][..]),
            (
                "%n items selected",
                &["%n Element ausgewählt", "%n Elemente ausgewählt"][..],
            ),
            ("%1h %2min", &["%1 Std. %2 Min."][..]),
        ] {
            for translation in translations {
                let utf16: Vec<_> = translation
                    .encode_utf16()
                    .flat_map(u16::to_be_bytes)
                    .collect();
                field(&mut messages, 3, &utf16);
            }
            field(&mut messages, 8, b"");
            field(&mut messages, 6, source.as_bytes());
            field(&mut messages, 7, b"MainWindow");
            messages.push(1);
        }
        field(&mut file, 0x69, &messages);
        field(&mut file, 0x88, &[1, 1]);
        file
    }

    #[test]
    fn parses_qm_and_handles_qt_numerus_rules() -> Result<()> {
        let bytes = qm_fixture();
        let translation = decode_qm(&bytes, "de")?;
        assert_eq!(
            translation.lookup(None, "Launch", None).as_deref(),
            Some("Starten")
        );
        assert_eq!(
            translation
                .lookup(Some("MainWindow"), "%n items selected", Some(1))
                .as_deref(),
            Some("%n Element ausgewählt")
        );
        assert_eq!(
            translation
                .lookup(None, "%n items selected", Some(3))
                .as_deref(),
            Some("%n Elemente ausgewählt")
        );
        assert!(decode_qm(&bytes[..bytes.len() - 1], "de").is_err());
        let russian = [
            0x11, 1, 0xfd, 0x29, 11, 0xff, 0x14, 2, 4, 0xfd, 0x2c, 10, 19,
        ];
        for (n, form) in [(1, 0), (21, 0), (2, 1), (24, 1), (11, 2), (14, 2), (25, 2)] {
            assert_eq!(plural_index(&russian, n), Some(form));
        }
        Ok(())
    }

    #[test]
    fn local_override_and_regional_standards_change_live() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path().join("translations");
        fs::create_dir_all(&dir)?;
        fs::write(qm_path(&dir, "de"), qm_fixture())?;
        let mut manager = LanguageManager::default();
        let mut selected = "Deutsch".into();
        let ctx = egui::Context::default();
        manager.initialize(profile.path(), &mut selected, false);
        let initial_translation = manager.translation.clone();
        manager.sync(&ctx, &mut selected, false);
        assert!(Arc::ptr_eq(&initial_translation, &manager.translation));
        manager.system = "en_US".into();
        manager.region = "en_US".into();
        assert_eq!(selected, "de");
        {
            let _locale = manager.activate(&selected, true);
            assert_eq!(tr("Launch"), "Starten");
            assert_eq!(number("1234.5"), "1,234.5");
            assert_eq!(tr_plural("%n items selected", 3), "3 Elemente ausgewählt");
            assert_eq!(duration(3600, true), "1 Std. 0 Min.");
        }
        {
            let _locale = manager.activate(&selected, false);
            assert_eq!(number("1234.5"), "1.234,5");
            assert_eq!(tr("Launch"), "Starten");
            assert!(date(2026, 12, 18).unwrap().starts_with("18."));
        }
        fs::write(
            dir.join("de.po"),
            r#"
msgid ""
msgstr "Plural-Forms: nplurals=2; plural=(n != 1);\n"

msgctxt "MainWindow"
msgid "Launch"
msgstr "Spiel starten"

msgid "%n items selected"
msgid_plural "%n items selected"
msgstr[0] "%n Auswahl"
msgstr[1] "%n Auswahlen"

#, fuzzy
msgid "Refresh"
msgstr "Unfertig"
"#,
        )?;
        manager.next_scan = None;
        manager.sync(&ctx, &mut selected, false);
        {
            let _locale = manager.activate(&selected, true);
            assert_eq!(tr("Launch"), "Spiel starten");
            assert_eq!(tr("Refresh"), "Refresh");
            assert_eq!(tr_plural("%n items selected", 1), "1 Auswahl");
            assert_eq!(tr_plural("%n items selected", 2), "2 Auswahlen");
        }
        manager.select(&mut selected, ENGLISH);
        let _locale = manager.activate(&selected, true);
        assert_eq!(tr("Launch"), "Launch");
        Ok(())
    }

    #[test]
    fn regional_formatters_match_uncached_output_across_nested_locale_scopes() {
        use icu_decimal::input::Decimal;
        use icu_datetime::input::Date;
        let manager = LanguageManager::default();
        let outer = manager.activate("en_US", false);
        for region in ["de_DE", "ar_EG", "ja_JP", "en_US@calendar=gregorian"] {
            let _inner = manager.activate(region, false);
            let locale: icu_locale::Locale = region.split('@').next().unwrap().replace('_', "-").parse().unwrap();
            let decimal = DecimalFormatter::try_new(locale.clone().into(), Default::default()).unwrap();
            let dates = DateTimeFormatter::try_new(locale.clone().into(), YMD::short()).unwrap();
            let date_times = DateTimeFormatter::try_new(locale.into(), YMD::short().with_time_hm()).unwrap();
            for value in ["1234.5", "-1234.50", "0", "123456789.012"] {
                let expected = decimal.format(&value.parse::<Decimal>().unwrap()).to_string();
                assert_eq!(number(value), expected);
                assert_eq!(number(value), expected);
            }
            assert_eq!(number("invalid"), "invalid");
            let day = Date::try_new_iso(2026, 12, 18).unwrap();
            assert_eq!(date(2026, 12, 18), Some(dates.format(&day).to_string()));
            assert_eq!(date(2026, 2, 31), None);
            let millis = 1_700_000_000_000;
            let zoned = jiff::Timestamp::from_millisecond(millis).unwrap().to_zoned_datetime(jiff::tz::TimeZone::system());
            let date_time = icu_datetime::input::DateTime {
                date: Date::try_new_iso(i32::from(zoned.year()), zoned.month() as u8, zoned.day() as u8).unwrap(),
                time: icu_datetime::input::Time::try_new(zoned.hour() as u8, zoned.minute() as u8, zoned.second() as u8, 0).unwrap(),
            };
            assert_eq!(datetime(millis), Some(date_times.format(&date_time).to_string()));
        }
        assert_eq!(number("1234.5"), "1,234.5");
        {
            let _invalid = manager.activate("!invalid", false);
            assert_eq!(number("1234.5"), "1234.5");
            assert_eq!(date(2026, 12, 18), None);
            assert_eq!(datetime(1_700_000_000_000), None);
        }
        assert_eq!(number("1234.5"), "1,234.5");
        drop(outer);
        assert_eq!(number("1234.5"), "1234.5");
    }

    #[test]
    #[ignore = "manual formatter performance comparison"]
    fn regional_formatter_reuse_benchmark() {
        use icu_datetime::input::Date;
        use icu_decimal::input::Decimal;
        use std::hint::black_box;

        let manager = LanguageManager::default();
        let _locale = manager.activate("de_DE", false);
        let mut uncached = Vec::new();
        let mut cached = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..2000 {
                let locale = "de_DE".replace('_', "-").parse::<icu_locale::Locale>().unwrap();
                let number_formatter = DecimalFormatter::try_new(locale.into(), Default::default()).unwrap();
                black_box(number_formatter.format(&"1234.50".parse::<Decimal>().unwrap()).to_string());
                let locale = "de_DE".replace('_', "-").parse::<icu_locale::Locale>().unwrap();
                let date_formatter = DateTimeFormatter::try_new(locale.into(), YMD::short()).unwrap();
                black_box(date_formatter.format(&Date::try_new_iso(2026, 12, 18).unwrap()).to_string());
            }
            uncached.push(start.elapsed());
            let start = Instant::now();
            for _ in 0..2000 {
                black_box(number("1234.50"));
                black_box(date(2026, 12, 18));
            }
            cached.push(start.elapsed());
        }
        uncached.sort_unstable();
        cached.sort_unstable();
        println!("Uncached median {:?}, cached median {:?}", uncached[2], cached[2]);
    }

    #[test]
    fn po_plural_formula_supports_nested_conditions_and_short_circuit() {
        let formula = PluralFormula::from_header("Plural-Forms: nplurals=3; plural=n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2;").unwrap();
        for (n, form) in [(1, 0), (21, 0), (2, 1), (24, 1), (11, 2), (14, 2), (25, 2)] {
            assert_eq!(formula.evaluate(n), Some(form));
        }
        let guarded =
            PluralFormula::from_header("Plural-Forms: nplurals=2; plural=n==0 || 10/n>1;").unwrap();
        assert_eq!(guarded.evaluate(0), Some(1));
        assert!(PluralFormula::from_header("Plural-Forms: nplurals=99; plural=n;").is_none());
    }

    #[test]
    fn valid_catalog_canonicalizes_language_and_falls_back_without_losing_preferences_on_corruption() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("translations");
        fs::create_dir(&dir)?;
        let entry = serde_json::json!({
            "file": "fixture.qm", "sha1": "0000000000000000000000000000000000000000",
            "size": 1000, "translated": 97, "untranslated": 2, "fuzzy": 1
        });
        let index = serde_json::json!({
            "file_type": "MMC-TRANSLATION-INDEX", "version": 2,
            "languages": { "de": entry.clone(), "en_GB": entry }
        });
        let mut manager = LanguageManager::default();
        let mut selected = "DE_de".to_owned();
        fs::write(dir.join(INDEX), b"invalid index")?;
        manager.initialize(root.path(), &mut selected, false);
        assert_eq!(selected, "DE_de");
        assert!(manager.take_refresh_request());
        fs::write(dir.join(INDEX), serde_json::to_vec(&index)?)?;
        assert!(manager.reload_catalog(&mut selected));
        assert_eq!(selected, "de");
        selected = "en_gb".into();
        manager.reload_catalog(&mut selected);
        assert_eq!(selected, "en_GB");
        selected = "unknown".into();
        manager.reload_catalog(&mut selected);
        assert_eq!(selected, ENGLISH);
        assert_eq!(preferred_language(&manager.languages, "en_gb"), "en_GB");
        Ok(())
    }

    #[test]
    #[ignore = "contacts Prism's public translation service"]
    fn live_translation_catalog_and_qm_download() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path().join("translations");
        download(&dir, "de", true)?;
        let (languages, valid_index) = local_languages(&dir, "de_DE");
        assert!(valid_index);
        assert!(languages.len() > 50);
        assert!(languages.iter().any(|lang| lang.id == "de" && lang.local));
        let translation = load_translation(&dir, "de")?;
        let launch = translation
            .lookup(None, "Launch", None)
            .context("Missing German Launch translation")?;
        assert_ne!(launch, "Launch");
        assert!(
            translation
                .lookup(None, "%n items selected", Some(2))
                .is_some()
        );
        println!("{} catalog languages; Launch = {launch}", languages.len());
        Ok(())
    }
}
