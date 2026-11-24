use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, Url, blocking::Client, header, redirect};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::time::Duration;

const PUBLIC_API: &str = "https://api.atlauncher.com/v1/";
const DEFAULT_DOWNLOAD_SERVER: &str = "https://download.nodecdn.net/containers/atl/";
const CONTENT_SOURCE_VARIABLE: &str = "PRISM_ATLAUNCHER_CONTENT_URL";
const MAX_METADATA_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AtlPack {
    pub id: u32,
    #[serde(default)]
    pub position: i64,
    pub name: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub description: String,
    pub versions: Vec<AtlRelease>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    system: bool,
}

impl AtlPack {
    pub(crate) fn safe_name(&self) -> String {
        self.name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) fn icon_key(&self) -> String {
        format!("atl_{}", self.safe_name().to_ascii_lowercase())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct AtlRelease {
    pub version: String,
    pub minecraft: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AtlSort {
    #[default]
    Popularity,
    Name,
    GameVersion,
}

impl AtlSort {
    pub(crate) const ALL: [Self; 3] = [Self::GameVersion, Self::Name, Self::Popularity];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Popularity => "Sort by Popularity",
            Self::Name => "Sort by Name",
            Self::GameVersion => "Sort by Game Version",
        }
    }
}

pub(crate) fn fetch_catalog() -> Result<Vec<AtlPack>> {
    let client = client()?;
    let source = AtlContentSource::from_config_or_default()?;
    let url = source.file_url("launcher/json/packsnew.json")?;
    match get_json::<Vec<AtlPack>>(&client, url, "Load ATLauncher catalog") {
        Ok(packs) => Ok(visible_catalog(packs, false)),
        Err(_) => fetch_public_catalog(&client, &Url::parse(PUBLIC_API)?),
    }
}

fn fetch_public_catalog(client: &Client, api: &Url) -> Result<Vec<AtlPack>> {
    let url = api.join("packs/full/public")?;
    let bytes = read_bytes(
        client,
        url,
        "Load ATLauncher public catalog",
        MAX_METADATA_BYTES,
    )?;
    let packs = parse_api_response::<Vec<AtlPack>>(&bytes, "Load ATLauncher public catalog")?;
    Ok(visible_catalog(packs, true))
}

fn visible_catalog(mut packs: Vec<AtlPack>, public_api: bool) -> Vec<AtlPack> {
    if public_api {
        // The public REST catalog omits the launcher's popularity position.
        for (index, pack) in packs.iter_mut().enumerate() {
            pack.position = index as i64 + 1;
        }
    }
    packs.retain(|pack| {
        !pack.system
            && pack.kind != "private"
            && !pack.versions.is_empty()
            && !pack.safe_name().is_empty()
    });
    packs
}

pub(crate) fn catalog_view<'a>(
    packs: &'a [AtlPack],
    query: &str,
    sort: AtlSort,
) -> Vec<&'a AtlPack> {
    let query = query.trim().to_lowercase();
    let mut visible: Vec<_> = packs
        .iter()
        .filter(|pack| {
            if let Some(id) = query.strip_prefix('#') {
                pack.id.to_string() == id
            } else {
                pack.name.to_lowercase().contains(&query)
            }
        })
        .collect();
    visible.sort_by(|left, right| match sort {
        AtlSort::Popularity => left.position.cmp(&right.position),
        AtlSort::Name => natural_compare(&left.name, &right.name),
        AtlSort::GameVersion => match (left.versions.first(), right.versions.first()) {
            (Some(left), Some(right)) => compare_game_versions(&right.minecraft, &left.minecraft),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    });
    visible
}

fn compare_game_versions(left: &str, right: &str) -> Ordering {
    let left = left.split('+').next().unwrap_or_default();
    let right = right.split('+').next().unwrap_or_default();
    let (left_core, left_suffix) = left.split_once(['-', ' ']).unwrap_or((left, ""));
    let (right_core, right_suffix) = right.split_once(['-', ' ']).unwrap_or((right, ""));
    natural_compare(left_core, right_core)
        .then_with(|| left_suffix.is_empty().cmp(&right_suffix.is_empty()))
        .then_with(|| natural_compare(left_suffix, right_suffix))
}

fn natural_compare(mut left: &str, mut right: &str) -> Ordering {
    let names = (left, right);
    loop {
        left = left.trim_start();
        right = right.trim_start();
        let (left_char, right_char) = match (left.chars().next(), right.chars().next()) {
            (Some(left_char), Some(right_char)) => (left_char, right_char),
            (left, right) => return left.cmp(&right).then_with(|| names.0.cmp(names.1)),
        };
        if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
            let left_digits = left.bytes().take_while(u8::is_ascii_digit).count();
            let right_digits = right.bytes().take_while(u8::is_ascii_digit).count();
            let left_number = left[..left_digits].trim_start_matches('0');
            let right_number = right[..right_digits].trim_start_matches('0');
            let order = left_number
                .len()
                .cmp(&right_number.len())
                .then_with(|| left_number.cmp(right_number));
            if order != Ordering::Equal {
                return order;
            }
            left = &left[left_digits..];
            right = &right[right_digits..];
        } else {
            let order = left_char.cmp(&right_char);
            if order != Ordering::Equal {
                return order;
            }
            left = &left[left_char.len_utf8()..];
            right = &right[right_char.len_utf8()..];
        }
    }
}

#[derive(Clone)]
pub(crate) struct AtlContentSource {
    base: Url,
}

impl AtlContentSource {
    pub(crate) fn default_source() -> Result<Self> {
        Self::new(DEFAULT_DOWNLOAD_SERVER)
    }

    pub(crate) fn from_config_or_default() -> Result<Self> {
        if let Some(source) = Self::from_config()? {
            Ok(source)
        } else {
            Self::default_source()
        }
    }

    pub(crate) fn from_config() -> Result<Option<Self>> {
        match std::env::var(CONTENT_SOURCE_VARIABLE) {
            Ok(value) if !value.trim().is_empty() => Self::new(value.trim()).map(Some),
            Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                bail!("Invalid ATLauncher content source URL")
            }
        }
    }

    fn new(value: &str) -> Result<Self> {
        let mut base = Url::parse(value).context("Invalid ATLauncher content source URL")?;
        ensure!(
            is_web_url(&base) && (base.scheme() == "https" || is_loopback(&base)),
            "Use an HTTPS ATLauncher content source or a loopback fixture server"
        );
        ensure!(
            base.query().is_none() && base.fragment().is_none(),
            "ATLauncher content source cannot contain a query or fragment"
        );
        if !base.path().ends_with('/') {
            base.path_segments_mut()
                .map_err(|_| anyhow::anyhow!("Invalid ATLauncher content source path"))?
                .push("");
        }
        Ok(Self { base })
    }

    pub(crate) fn file_url(&self, path: &str) -> Result<Url> {
        ensure!(
            !path.is_empty()
                && !path.starts_with('/')
                && !path.contains(['\\', '?', '#'])
                && !path.chars().any(char::is_control),
            "Invalid ATLauncher server file path"
        );
        let normalized = path.to_ascii_lowercase();
        ensure!(
            !normalized.contains("%2f")
                && !normalized.contains("%5c")
                && !path.split('/').any(|segment| matches!(segment, "." | "..")),
            "Invalid ATLauncher server file path"
        );
        let url = self
            .base
            .join(path)
            .context("Invalid ATLauncher server file URL")?;
        ensure!(
            self.contains(&url),
            "ATLauncher server file is outside the configured content source"
        );
        Ok(url)
    }

    pub(crate) fn config_archive_url(&self, pack: &AtlPack, release: &AtlRelease) -> Result<Url> {
        self.version_file(pack, release, "Configs.zip")
    }

    pub(crate) fn direct_url(&self, input: &str) -> Result<Url> {
        let url = Url::parse(input).context("Invalid ATLauncher direct file URL")?;
        ensure!(
            self.allows_download_url(&url),
            "ATLauncher direct file URL is outside the permitted content sources"
        );
        Ok(url)
    }

    pub(crate) fn allows_download_url(&self, url: &Url) -> bool {
        if !is_web_url(url) {
            return false;
        }
        if self.contains(url) {
            return true;
        }
        let host = url.host_str().unwrap_or_default().trim_end_matches('.');
        url.scheme() == "https"
            && !is_loopback(url)
            && host != "download.nodecdn.net"
            && host != "atlauncher.com"
            && !host.ends_with(".atlauncher.com")
    }

    fn contains(&self, url: &Url) -> bool {
        is_web_url(url)
            && self.base.origin() == url.origin()
            && url.path().starts_with(self.base.path())
    }

    fn version_file(&self, pack: &AtlPack, release: &AtlRelease, filename: &str) -> Result<Url> {
        ensure!(
            pack.versions.contains(release),
            "The selected release does not belong to this ATLauncher pack"
        );
        let name = pack.safe_name();
        ensure!(!name.is_empty(), "Invalid ATLauncher pack name");
        let version = release.version.trim();
        ensure!(
            !version.is_empty()
                && !matches!(version, "." | "..")
                && !version.contains(['/', '\\'])
                && !version.chars().any(char::is_control),
            "Invalid ATLauncher pack release"
        );
        let mut url = self.file_url("packs/")?;
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid ATLauncher pack content path"))?
            .pop_if_empty()
            .extend([name.as_str(), "versions", version, filename]);
        Ok(url)
    }
}

fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}

fn required_source() -> Result<AtlContentSource> {
    AtlContentSource::from_config_or_default()
}

pub(crate) fn fetch_manifest(pack: &AtlPack, release: &AtlRelease) -> Result<AtlManifest> {
    let source = required_source()?;
    let url = source.version_file(pack, release, "Configs.json")?;
    let bytes = read_bytes(
        &client()?,
        url,
        "Load ATLauncher pack manifest",
        MAX_METADATA_BYTES,
    )?;
    parse_manifest(&bytes, release)
}

pub(crate) fn pack_icon(pack: &AtlPack) -> Result<image::RgbaImage> {
    let source = AtlContentSource::from_config_or_default()?;
    let name = pack.safe_name().to_ascii_lowercase();
    ensure!(!name.is_empty(), "Invalid ATLauncher pack name");
    let url = source.file_url(&format!("launcher/images/{name}.png"))?;
    let bytes = read_bytes(
        &client()?,
        url,
        "Load ATLauncher pack artwork",
        MAX_ICON_BYTES,
    )?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        reader.format() == Some(image::ImageFormat::Png),
        "Unsupported ATLauncher artwork format"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader
        .decode()
        .context("Decode ATLauncher pack artwork")?
        .into_rgba8())
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AtlManifest {
    pub version: String,
    pub minecraft: String,
    #[serde(default)]
    pub no_configs: bool,
    #[serde(default, deserialize_with = "parse_loader")]
    pub loader: Option<AtlLoader>,
    #[serde(default)]
    pub libraries: Vec<AtlLibrary>,
    #[serde(default)]
    pub mods: Vec<AtlMod>,
    pub configs: Option<AtlConfigs>,
    #[serde(default)]
    pub messages: AtlMessages,
    #[serde(default)]
    pub keeps: AtlPaths,
    #[serde(default)]
    pub deletes: AtlPaths,
    pub main_class: Option<AtlMainClass>,
    pub extra_arguments: Option<AtlArguments>,
    #[serde(default)]
    pub colours: BTreeMap<String, String>,
    #[serde(default)]
    pub warnings: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub(crate) struct AtlLoader {
    pub kind: String,
    pub version: String,
    pub choose: bool,
    pub latest: bool,
    pub recommended: bool,
}

fn parse_loader<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<AtlLoader>, D::Error> {
    #[derive(Deserialize)]
    struct RawLoader {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        choose: bool,
        metadata: LoaderMetadata,
    }
    #[derive(Deserialize)]
    struct LoaderMetadata {
        #[serde(default, deserialize_with = "optional_string")]
        version: String,
        #[serde(default, deserialize_with = "optional_string")]
        loader: String,
        #[serde(default)]
        latest: bool,
        #[serde(default)]
        recommended: bool,
    }
    let Some(raw) = Option::<RawLoader>::deserialize(input)? else {
        return Ok(None);
    };
    let version = match raw.kind.as_str() {
        "" => return Ok(None),
        "forge" | "neoforge" => raw.metadata.version,
        "fabric" => raw.metadata.loader,
        _ => return Err(serde::de::Error::custom("unknown ATLauncher mod loader")),
    };
    Ok(Some(AtlLoader {
        kind: raw.kind,
        version,
        choose: raw.choose,
        latest: raw.metadata.latest,
        recommended: raw.metadata.recommended,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AtlDownload {
    Server,
    Browser,
    Direct,
    #[serde(other)]
    Unknown,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlLibrary {
    pub url: String,
    pub file: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub server: String,
    pub md5: String,
    pub download: AtlDownload,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AtlMod {
    pub name: String,
    pub version: String,
    pub url: String,
    pub file: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub md5: String,
    pub download: AtlDownload,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub extract_to: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub extract_folder: String,
    #[serde(default)]
    pub decomp_type: String,
    #[serde(default)]
    pub decomp_file: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub description: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub library: bool,
    #[serde(default, deserialize_with = "optional_string")]
    pub group: String,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default, deserialize_with = "optional_string")]
    pub colour: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub warning: String,
    #[serde(default)]
    pub client: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlConfigs {
    pub filesize: u64,
    pub sha1: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct AtlMessages {
    #[serde(default, deserialize_with = "optional_string")]
    pub install: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub update: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct AtlPaths {
    #[serde(default)]
    pub files: Vec<AtlPath>,
    #[serde(default)]
    pub folders: Vec<AtlPath>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlPath {
    pub base: String,
    pub target: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AtlMainClass {
    #[serde(default, deserialize_with = "optional_string")]
    pub main_class: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub depends: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlArguments {
    #[serde(default, deserialize_with = "optional_string")]
    pub arguments: String,
    #[serde(default, deserialize_with = "optional_string")]
    pub depends: String,
}

fn optional_string<'de, D: Deserializer<'de>>(input: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(input)?.unwrap_or_default())
}

fn parse_manifest(bytes: &[u8], release: &AtlRelease) -> Result<AtlManifest> {
    let mut manifest: AtlManifest =
        serde_json::from_slice(bytes).context("Could not understand ATLauncher pack manifest")?;
    ensure!(
        manifest.version == release.version && manifest.minecraft == release.minecraft,
        "ATLauncher manifest describes a different release than selected"
    );
    for entry in &mut manifest.mods {
        if entry.name == "Minecraft Forge" && entry.kind == "jar" {
            entry.kind = "forge".into();
        } else if entry.kind == "depandency" {
            entry.kind = "dependency".into();
        }
        entry.extract_folder = entry.extract_folder.replace("%s%", "/");
        ensure!(
            entry.decomp_type.is_empty() || !entry.decomp_file.is_empty(),
            "ATLauncher manifest contains an incomplete decompression entry"
        );
    }
    Ok(manifest)
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlShareCode {
    pub pack: String,
    pub version: String,
    #[serde(deserialize_with = "parse_share_choices")]
    pub mods: Vec<AtlShareChoice>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AtlShareChoice {
    pub selected: bool,
    pub name: String,
}

fn parse_share_choices<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Vec<AtlShareChoice>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Choices {
        Grouped { optional: Vec<AtlShareChoice> },
        Flat(Vec<AtlShareChoice>),
    }
    Ok(match Choices::deserialize(input)? {
        Choices::Grouped { optional } | Choices::Flat(optional) => optional,
    })
}

impl AtlShareCode {
    pub(crate) fn selected_mods(
        &self,
        pack: &AtlPack,
        release: &AtlRelease,
    ) -> Result<BTreeSet<String>> {
        ensure!(
            (self.pack.eq_ignore_ascii_case(&pack.name)
                || self.pack.eq_ignore_ascii_case(&pack.safe_name()))
                && self.version == release.version,
            "This ATLauncher share code belongs to a different pack or version"
        );
        let mut selected = BTreeSet::new();
        for entry in &self.mods {
            if entry.selected {
                selected.insert(entry.name.clone());
            } else {
                selected.remove(&entry.name);
            }
        }
        Ok(selected)
    }
}

pub(crate) fn fetch_share_code(code: &str) -> Result<AtlShareCode> {
    fetch_share_at(&client()?, &Url::parse(PUBLIC_API)?, code)
}

fn fetch_share_at(client: &Client, api: &Url, code: &str) -> Result<AtlShareCode> {
    let code = code.trim();
    ensure!(
        code.len() == 8 && code.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "Enter an eight-character ATLauncher share code"
    );
    let url = api.join(&format!("share-codes/{code}"))?;
    let bytes = read_bytes(
        client,
        url,
        "Look up ATLauncher share code",
        MAX_METADATA_BYTES,
    )?;
    parse_api_response(&bytes, "Look up ATLauncher share code")
}

#[derive(Deserialize)]
struct ApiResponse<T> {
    error: bool,
    code: u16,
    data: Option<T>,
}

fn parse_api_response<T: DeserializeOwned>(bytes: &[u8], action: &str) -> Result<T> {
    let response: ApiResponse<T> =
        serde_json::from_slice(bytes).with_context(|| format!("Read response for {action}"))?;
    ensure!(
        !response.error,
        "{action} failed (ATLauncher API code {})",
        response.code
    );
    response
        .data
        .with_context(|| format!("ATLauncher returned no data for {action}"))
}

fn client() -> Result<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .redirect(redirect::Policy::none())
        .referer(false)
        .user_agent(concat!(
            "PrismRust/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/Darkreader404/PrismLauncher-Rust)"
        ))
        .build()
        .context("Set up the ATLauncher client")
}

fn get_json<T: DeserializeOwned>(client: &Client, url: Url, action: &str) -> Result<T> {
    let bytes = read_bytes(client, url, action, MAX_METADATA_BYTES)?;
    serde_json::from_slice(&bytes).with_context(|| format!("Read response for {action}"))
}

fn read_bytes(client: &Client, url: Url, action: &str, limit: u64) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .map_err(reqwest::Error::without_url)
        .with_context(|| action.to_owned())?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS
        && let Some(seconds) = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
    {
        bail!("{action} was rate limited. Retry after {seconds} seconds.");
    }
    ensure!(status.is_success(), "{action} failed (HTTP {status})");
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= limit),
        "ATLauncher response exceeds the size limit"
    );
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Could not read the ATLauncher response"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "ATLauncher response exceeds the size limit"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    fn catalog_pack(id: u32, name: &str, position: i64, minecraft: &str) -> Value {
        json!({
            "id": id, "name": name, "position": position, "type": "public",
            "description": "A test pack",
            "versions": [{"version":"1.0","minecraft":minecraft}]
        })
    }

    fn mock_api(
        responses: Vec<(&'static str, &'static str, Value)>,
    ) -> (Client, Url, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/v1/", listener.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            responses.into_iter().map(|(status, headers, body)| {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut lines = BufReader::new(&mut stream).lines();
            let request = lines.next().unwrap().unwrap();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let body = body.to_string();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()).unwrap();
            request
        }).collect()
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        (client, base, worker)
    }

    #[test]
    fn catalog_views_match_reference_filters_and_ordering() -> Result<()> {
        let mut private = catalog_pack(5, "Unlisted", 0, "1.21.0");
        private["type"] = json!("private");
        let mut system = catalog_pack(4, "System", 0, "1.21.0");
        system["system"] = json!(true);
        let mut unpublished = catalog_pack(6, "Unpublished", 0, "1.21.0");
        unpublished["versions"] = json!([]);
        let packs = visible_catalog(
            serde_json::from_value(json!([
                catalog_pack(3, "Pack 10", 2, "1.20.1"),
                catalog_pack(1, "Pack 2", 3, "1.19.9"),
                catalog_pack(2, "Pack 20", 1, "1.20.1-pre2"),
                system,
                private,
                unpublished
            ]))?,
            false,
        );
        let ids = |term, sort| {
            catalog_view(&packs, term, sort)
                .into_iter()
                .map(|pack| pack.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("", AtlSort::Popularity), [2, 3, 1]);
        assert_eq!(ids(" pack ", AtlSort::Name), [1, 3, 2]);
        assert_eq!(ids("", AtlSort::GameVersion), [3, 2, 1]);
        assert_eq!(ids("#3", AtlSort::Popularity), [3]);
        assert!(ids("#03", AtlSort::Popularity).is_empty());
        assert!(ids("unpublished", AtlSort::Popularity).is_empty());
        assert_eq!(packs[0].safe_name(), "Pack10");
        assert_eq!(packs[0].icon_key(), "atl_pack10");
        Ok(())
    }

    #[test]
    fn public_api_retains_catalog_order_and_checks_share_codes() -> Result<()> {
        let (client, base, requests) = mock_api(vec![
            (
                "200 OK",
                "",
                json!({"error":false,"code":200,"data":[
                    {"id":7,"name":"Example Pack","type":"public","versions":[{"version":"1.0","minecraft":"1.21"}]},
                    {"id":1,"name":"First Alphabetically","type":"public","versions":[{"version":"1.0","minecraft":"1.21"}]}
                ]}),
            ),
            (
                "200 OK",
                "",
                json!({"error":false,"code":200,"data":{"pack":"ExamplePack","version":"1.0","mods":{"optional":[
                    {"name":"Optional A","selected":true},
                    {"name":"Optional B","selected":true},
                    {"name":"Optional B","selected":false}
                ]}}}),
            ),
            (
                "200 OK",
                "",
                json!({"error":true,"code":403,"data":null,"message":"private response"}),
            ),
            (
                "429 Too Many Requests",
                "Retry-After: 18\r\n",
                json!({"error":true,"code":429,"data":null}),
            ),
        ]);
        let packs = fetch_public_catalog(&client, &base)?;
        assert_eq!(catalog_view(&packs, "", AtlSort::Popularity)[0].id, 7);
        let choice = fetch_share_at(&client, &base, " Fixture1 ")?;
        assert_eq!(
            choice.selected_mods(&packs[0], &packs[0].versions[0])?,
            BTreeSet::from(["Optional A".to_owned()])
        );
        assert!(
            choice
                .selected_mods(&packs[1], &packs[1].versions[0])
                .is_err()
        );
        assert!(
            choice
                .selected_mods(
                    &packs[0],
                    &AtlRelease {
                        version: "1.1".into(),
                        minecraft: "1.21".into()
                    }
                )
                .is_err()
        );
        let error = fetch_share_at(&client, &base, "Fixture2").unwrap_err();
        assert!(error.to_string().contains("403"));
        assert!(!error.to_string().contains("private response"));
        let rate_limited = fetch_share_at(&client, &base, "Fixture3").unwrap_err();
        assert!(rate_limited.to_string().contains("Retry after 18 seconds"));
        assert!(fetch_share_at(&client, &base, "../wrong").is_err());

        let observed = requests.join().unwrap();
        assert_eq!(observed[0], "GET /v1/packs/full/public HTTP/1.1");
        assert_eq!(observed[1], "GET /v1/share-codes/Fixture1 HTTP/1.1");
        assert_eq!(observed.len(), 4);
        Ok(())
    }

    #[test]
    fn manifest_preserves_install_data_and_release_identity() -> Result<()> {
        let release = AtlRelease {
            version: "1.2".into(),
            minecraft: "1.21.1".into(),
        };
        let fixture = json!({
            "version":"1.2", "minecraft":"1.21.1",
            "loader":{"type":"fabric","choose":true,"metadata":{"loader":"0.16.5","recommended":true}},
            "configs":{"filesize":100,"sha1":"0".repeat(40)},
            "messages":{"install":"A notice","update":"Update notice"},
            "keeps":{"files":[{"base":"root","target":"options.txt"}]},
            "deletes":{"folders":[{"base":"mods","target":"old"}]},
            "mainClass":{"mainClass":"example.Main","depends":"Dependency"},
            "extraArguments":{"arguments":"--test","depends":"Dependency"},
            "colours":{"highlight":"#331100"},
            "warnings":{"demo":"A warning"},
            "libraries":[{"url":"libraries/core.jar","file":"core.jar","md5":"0".repeat(32),"download":"server"}],
            "mods":[
                {"name":"Minecraft Forge","version":"x","file":"forge.jar","url":"mods/forge.jar","type":"jar","download":"server","client":true},
                {"name":"Dependency","version":"1","file":"library.zip","url":"https://example.test/a","type":"depandency","download":"browser",
                 "optional":true,"recommended":true,"selected":true,"hidden":true,"library":true,"client":true,"group":"group",
                 "extractTo":"mods","extractFolder":"folder%s%child","decompType":"mods","decompFile":"internal.jar","depends":["Minecraft Forge"],
                 "colour":"highlight","warning":"demo","description":"Test dependency"}
            ]
        });
        let manifest = parse_manifest(&serde_json::to_vec(&fixture)?, &release)?;
        assert_eq!(manifest.version, release.version);
        let loader = manifest.loader.unwrap();
        assert_eq!(loader.kind, "fabric");
        assert_eq!(loader.version, "0.16.5");
        assert!(loader.choose && loader.recommended && !loader.latest);
        assert_eq!(manifest.configs.unwrap().filesize, 100);
        assert_eq!(manifest.messages.install, "A notice");
        assert_eq!(manifest.keeps.files[0].target, "options.txt");
        assert_eq!(manifest.deletes.folders[0].target, "old");
        assert_eq!(manifest.main_class.unwrap().main_class, "example.Main");
        assert_eq!(manifest.extra_arguments.unwrap().arguments, "--test");
        assert_eq!(manifest.libraries[0].download, AtlDownload::Server);
        assert_eq!(manifest.mods[0].kind, "forge");
        assert_eq!(manifest.mods[1].kind, "dependency");
        assert_eq!(manifest.mods[1].download, AtlDownload::Browser);
        assert_eq!(manifest.mods[1].extract_folder, "folder/child");
        assert_eq!(manifest.mods[1].depends, ["Minecraft Forge"]);
        assert!(manifest.mods[1].optional && manifest.mods[1].recommended);
        assert!(
            parse_manifest(
                &serde_json::to_vec(&fixture)?,
                &AtlRelease {
                    version: "1.1".into(),
                    ..release.clone()
                }
            )
            .is_err()
        );
        let mut invalid = fixture;
        invalid["loader"]["type"] = json!("unknown");
        assert!(parse_manifest(&serde_json::to_vec(&invalid)?, &release).is_err());
        Ok(())
    }

    #[test]
    fn content_source_requires_explicit_permission_and_preserves_path_scope() -> Result<()> {
        let source = AtlContentSource::new("https://fixtures.example/atl")?;
        let mut pack: AtlPack = serde_json::from_value(catalog_pack(7, "Example Pack", 1, "1.21"))?;
        pack.versions[0].version = "1.2 + test".into();
        let release = &pack.versions[0];
        assert_eq!(
            source.config_archive_url(&pack, release)?.as_str(),
            "https://fixtures.example/atl/packs/ExamplePack/versions/1.2%20+%20test/Configs.zip"
        );
        assert_eq!(
            source.file_url("mods/My%20Mod.jar")?.as_str(),
            "https://fixtures.example/atl/mods/My%20Mod.jar"
        );
        for path in [
            "../escape",
            "%2e%2e/outside",
            "/absolute",
            "//other.example/file",
            "https://other.example/file",
            "mods/%2Fpath",
        ] {
            assert!(source.file_url(path).is_err(), "{path}");
        }
        assert!(
            source
                .direct_url("https://cdn.modrinth.com/file.jar")
                .is_ok()
        );
        assert!(
            source
                .direct_url("https://download.nodecdn.net/containers/atl/file.jar")
                .is_err()
        );
        assert!(
            source
                .direct_url("https://cdn.atlauncher.com/file.jar")
                .is_err()
        );
        let authorized =
            AtlContentSource::new("https://download.nodecdn.net/containers/atl/fixtures/")?;
        assert!(
            authorized
                .direct_url("https://download.nodecdn.net/containers/atl/fixtures/mods/file.jar")
                .is_ok()
        );
        assert!(
            authorized
                .direct_url("https://download.nodecdn.net/containers/atl/other/file.jar")
                .is_err()
        );
        assert!(AtlContentSource::new("https://user:credential@example.test/").is_err());
        assert!(AtlContentSource::new("http://example.test/").is_err());
        assert!(AtlContentSource::new("http://127.0.0.1:8000/fixtures/").is_ok());
        assert!(
            source
                .direct_url("http://127.0.0.1:8000/fixtures/file.jar")
                .is_err()
        );
        Ok(())
    }

    #[test]
    #[ignore = "contacts ATLauncher's documented public catalog endpoint"]
    fn live_public_catalog() -> Result<()> {
        let packs = fetch_public_catalog(&client()?, &Url::parse(PUBLIC_API)?)?;
        assert!(!packs.is_empty());
        assert!(
            packs
                .iter()
                .all(|pack| !pack.versions.is_empty() && !pack.system)
        );
        Ok(())
    }

    #[test]
    #[ignore = "contacts ATLauncher live catalog and downloads pack artwork"]
    fn test_live_fetch_catalog() {
        let packs = fetch_catalog().unwrap();
        assert!(!packs.is_empty());
        let view = catalog_view(&packs, "", AtlSort::Popularity);
        assert_eq!(view[0].name, "All The Forge 10");
        assert!(pack_icon(view[0]).is_ok());
    }
}
