use anyhow::{Context, Result, ensure};
use reqwest::{StatusCode, Url, blocking::Client, header, redirect};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::Duration;

const API: &str = "https://api.feed-the-beast.com/v1/modpacks/public/";
const MAX_METADATA_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ART_BYTES: u64 = 4 * 1024 * 1024;

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbPack {
    pub id: u32,
    pub name: String,
    pub synopsis: String,
    pub description: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub featured: bool,
    pub installs: u64,
    pub plays: u64,
    pub updated: i64,
    #[serde(default)]
    pub refreshed: i64,
    pub versions: Vec<FtbRelease>,
    pub art: Vec<FtbArt>,
    pub authors: Vec<FtbAuthor>,
    pub tags: Vec<FtbTag>,
}

impl FtbPack {
    #[allow(dead_code)]
    pub(crate) fn icon_key(&self) -> String {
        let name: String = self
            .name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        format!("ftb_{}", name.to_ascii_lowercase())
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbRelease {
    pub id: u32,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub updated: i64,
    pub specs: FtbSpecs,
    #[serde(default)]
    pub targets: Vec<FtbTarget>,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct FtbSpecs {
    pub id: i64,
    pub minimum: u64,
    pub recommended: u64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbArt {
    pub id: i64,
    pub url: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub compressed: bool,
    pub updated: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbAuthor {
    pub id: i64,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub website: Option<String>,
    pub updated: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbTag {
    pub id: i64,
    pub name: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbManifest {
    pub id: u32,
    pub parent: u32,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub installs: u64,
    pub plays: u64,
    pub updated: i64,
    #[serde(default)]
    pub refreshed: i64,
    pub specs: FtbSpecs,
    pub targets: Vec<FtbTarget>,
    pub files: Vec<FtbFile>,
    pub changelog: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbTarget {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub version: String,
    pub updated: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbFile {
    pub id: u32,
    #[serde(rename = "type")]
    pub kind: String,
    pub path: String,
    pub name: String,
    pub version: String,
    #[serde(default, deserialize_with = "nonempty_url")]
    pub url: Option<String>,
    pub sha1: String,
    pub size: Option<u64>,
    #[serde(rename = "clientonly")]
    pub client_only: bool,
    #[serde(rename = "serveronly")]
    pub server_only: bool,
    pub optional: bool,
    pub updated: i64,
    pub curseforge: Option<FtbCurseForge>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct FtbCurseForge {
    #[serde(rename = "project", deserialize_with = "id_or_decimal_string")]
    pub project_id: u32,
    #[serde(rename = "file", deserialize_with = "id_or_decimal_string")]
    pub file_id: u32,
}

fn id_or_decimal_string<'de, D: Deserializer<'de>>(input: D) -> Result<u32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u32),
        Decimal(String),
    }
    match Id::deserialize(input)? {
        Id::Number(id) => Ok(id),
        Id::Decimal(id) => id.parse().map_err(serde::de::Error::custom),
    }
}

fn nonempty_url<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(input)?.filter(|url| !url.trim().is_empty()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FtbSort {
    #[default]
    Plays,
    Installs,
    Name,
}

impl FtbSort {
    pub(crate) const ALL: [Self; 3] = [Self::Installs, Self::Name, Self::Plays];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Plays => "Sort by Plays",
            Self::Installs => "Sort by Installs",
            Self::Name => "Sort by Name",
        }
    }
}

pub(crate) fn catalog_view<'a>(
    packs: &'a [FtbPack],
    query: &str,
    sort: FtbSort,
) -> Vec<&'a FtbPack> {
    let query = query.trim().to_lowercase();
    let mut visible: Vec<_> = packs
        .iter()
        .filter(|pack| !pack.versions.is_empty() && pack.name.to_lowercase().contains(&query))
        .collect();
    visible.sort_by(|left, right| match sort {
        FtbSort::Plays => right.plays.cmp(&left.plays),
        FtbSort::Installs => right.installs.cmp(&left.installs),
        FtbSort::Name => natural_compare(&left.name, &right.name),
    });
    visible
}

fn natural_compare(mut left: &str, mut right: &str) -> Ordering {
    let original = (left, right);
    loop {
        left = left.trim_start();
        right = right.trim_start();
        let (a, b) = match (left.chars().next(), right.chars().next()) {
            (Some(a), Some(b)) => (a, b),
            (a, b) => return a.cmp(&b).then_with(|| original.0.cmp(original.1)),
        };
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let left_digits = left.bytes().take_while(u8::is_ascii_digit).count();
            let right_digits = right.bytes().take_while(u8::is_ascii_digit).count();
            let an = left[..left_digits].trim_start_matches('0');
            let bn = right[..right_digits].trim_start_matches('0');
            let order = an.len().cmp(&bn.len()).then_with(|| an.cmp(bn));
            if order != Ordering::Equal {
                return order;
            }
            left = &left[left_digits..];
            right = &right[right_digits..];
        } else {
            if a != b {
                return a.cmp(&b);
            }
            left = &left[a.len_utf8()..];
            right = &right[b.len_utf8()..];
        }
    }
}

#[allow(dead_code)]
pub(crate) fn fetch_catalog_ids() -> Result<Vec<u32>> {
    catalog_ids_from(&client()?, &Url::parse(API)?)
}

#[allow(dead_code)]
pub(crate) fn fetch_pack(pack_id: u32) -> Result<FtbPack> {
    pack_from(&client()?, &Url::parse(API)?, pack_id)
}

pub(crate) fn fetch_catalog(cancelled: &AtomicBool, on_pack: impl FnMut(FtbPack)) -> Result<()> {
    catalog_from(&client()?, &Url::parse(API)?, cancelled, on_pack)
}

fn catalog_from(
    client: &Client,
    api: &Url,
    cancelled: &AtomicBool,
    mut on_pack: impl FnMut(FtbPack),
) -> Result<()> {
    ensure!(
        !cancelled.load(AtomicOrdering::Relaxed),
        "FTB catalog request cancelled"
    );
    let mut failures = Vec::new();
    for id in catalog_ids_from(client, api)? {
        ensure!(
            !cancelled.load(AtomicOrdering::Relaxed),
            "FTB catalog request cancelled"
        );
        let result = pack_from(client, api, id);
        ensure!(
            !cancelled.load(AtomicOrdering::Relaxed),
            "FTB catalog request cancelled"
        );
        match result {
            Ok(pack) if !pack.versions.is_empty() => on_pack(pack),
            Ok(_) => {}
            Err(error) if error.is::<FtbRateLimit>() => return Err(error),
            Err(error) => failures.push(format!("{id}: {error:#}")),
        }
    }
    ensure!(
        failures.is_empty(),
        "Could not load {} FTB pack record(s) ({})",
        failures.len(),
        failures.first().map(String::as_str).unwrap_or_default()
    );
    Ok(())
}

fn catalog_ids_from(client: &Client, api: &Url) -> Result<Vec<u32>> {
    #[derive(Deserialize)]
    struct Index {
        packs: Vec<u32>,
    }
    let index: Index = get_json(client, api.join("modpack/all")?, "Load FTB modpack catalog")?;
    let mut seen = BTreeSet::new();
    Ok(index
        .packs
        .into_iter()
        .filter(|id| *id != 0 && seen.insert(*id))
        .collect())
}

fn pack_from(client: &Client, api: &Url, pack_id: u32) -> Result<FtbPack> {
    let pack: FtbPack = get_json(
        client,
        api.join(&format!("modpack/{pack_id}"))?,
        "Load FTB modpack",
    )?;
    ensure!(
        pack.id == pack_id,
        "FTB returned a different modpack than requested"
    );
    Ok(pack)
}

pub(crate) fn fetch_manifest(pack_id: u32, version_id: u32) -> Result<FtbManifest> {
    manifest_from(&client()?, &Url::parse(API)?, pack_id, version_id)
}

fn manifest_from(client: &Client, api: &Url, pack_id: u32, version_id: u32) -> Result<FtbManifest> {
    let url = api.join(&format!("modpack/{pack_id}/{version_id}"))?;
    let manifest: FtbManifest = get_json(client, url, "Load FTB version manifest")?;
    ensure!(
        manifest.parent == pack_id && manifest.id == version_id,
        "FTB returned a different modpack version than requested"
    );
    Ok(manifest)
}

pub(crate) fn pack_icon(pack: &FtbPack) -> Result<image::RgbaImage> {
    pack_icon_from(pack, |url| {
        read_bytes(&client()?, url, "Load FTB pack artwork", MAX_ART_BYTES)
    })
}

fn pack_icon_from(
    pack: &FtbPack,
    fetch: impl FnOnce(Url) -> Result<Vec<u8>>,
) -> Result<image::RgbaImage> {
    let art = pack
        .art
        .iter()
        .find(|art| art.kind == "square")
        .context("No square FTB pack artwork")?;
    let url = Url::parse(&art.url).context("Invalid FTB artwork URL")?;
    ensure!(
        is_art_url(&url),
        "FTB artwork URL is outside a supported origin"
    );
    // The upstream icon cache uses the catalog URL. Pack installation files have separate hashes.
    let bytes = fetch(url)?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP)
        ),
        "Unsupported FTB pack artwork format"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader
        .decode()
        .context("Decode FTB pack artwork")?
        .into_rgba8())
}

fn is_art_url(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some(
                "cdn.feed-the-beast.com"
                    | "files.feed-the-beast.com"
                    | "dist.modpacks.ch"
                    | "media.forgecdn.net"
                    | "mediafilez.forgecdn.net"
            )
        )
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .referer(false)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!(
            "PrismRust/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/Darkreader404/PrismLauncher-Rust)"
        ))
        .build()
        .context("Set up the FTB client")
}

fn get_json<T: DeserializeOwned>(client: &Client, url: Url, action: &str) -> Result<T> {
    let bytes = read_bytes(client, url, action, MAX_METADATA_BYTES)?;
    serde_json::from_slice(&bytes).with_context(|| format!("Read response for {action}"))
}

#[derive(Debug)]
struct FtbRateLimit {
    action: String,
    retry_after: Option<u64>,
}

impl fmt::Display for FtbRateLimit {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} was rate limited (HTTP 429).", self.action)?;
        if let Some(seconds) = self.retry_after {
            write!(out, " Retry after {seconds} seconds.")?;
        }
        Ok(())
    }
}

impl std::error::Error for FtbRateLimit {}

fn read_bytes(client: &Client, url: Url, action: &str, limit: u64) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .map_err(reqwest::Error::without_url)
        .with_context(|| action.to_owned())?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
        return Err(FtbRateLimit {
            action: action.to_owned(),
            retry_after,
        }
        .into());
    }
    ensure!(status.is_success(), "{action} failed (HTTP {status})");
    ensure!(
        response.content_length().is_none_or(|size| size <= limit),
        "FTB response exceeds the size limit"
    );
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Could not read the FTB response"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "FTB response exceeds the size limit"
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

    fn mock_api(
        responses: Vec<(&'static str, &'static str, Value)>,
    ) -> (Client, Url, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!(
            "http://{}/v1/modpacks/public/",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let worker = thread::spawn(move || {
            responses.into_iter().map(|(status, headers, body)| {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = BufReader::new(&mut stream).lines();
            let first = request.next().unwrap().unwrap();
            for line in request {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let body = body.to_string();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()).unwrap();
            first
        }).collect()
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        (client, base, worker)
    }

    fn pack(id: u32, name: &str, plays: u64, installs: u64) -> Value {
        json!({
            "id":id,"name":name,"synopsis":"","description":"","type":"modpack",
            "featured":false,"installs":installs,"plays":plays,"updated":1,"art":[],"authors":[],"tags":[],
            "versions":[{"id":10,"name":"1.0","type":"release","updated":1,"specs":{"id":-1,"minimum":4096,"recommended":8192}}]
        })
    }

    #[test]
    fn square_artwork_decodes_when_catalog_size_and_hash_are_stale() -> Result<()> {
        let mut metadata = pack(1, "Fixture", 1, 1);
        metadata["art"] = json!([{
            "id": -1,
            "url": "https://cdn.feed-the-beast.com/fixture/icon.png",
            "type": "square",
            "width": 1,
            "height": 1,
            "compressed": false,
            "sha1": "0".repeat(40),
            "size": 1,
            "updated": 0,
        }]);
        let pack = serde_json::from_value(metadata)?;
        let pixel = image::Rgba([10, 20, 30, 255]);
        let expected = image::RgbaImage::from_pixel(1, 1, pixel);
        let mut png = Cursor::new(Vec::new());
        expected.write_to(&mut png, image::ImageFormat::Png)?;
        let decoded = pack_icon_from(&pack, |url| {
            assert_eq!(
                url.as_str(),
                "https://cdn.feed-the-beast.com/fixture/icon.png"
            );
            Ok(png.into_inner())
        })?;
        assert_eq!(decoded, expected);
        Ok(())
    }

    #[test]
    fn catalog_streams_usable_packs_and_continues_after_failed_details() -> Result<()> {
        let (client, base, requests) = mock_api(vec![
            ("200 OK", "", json!({"packs":[3,3,2,1,0]})),
            ("200 OK", "", pack(3, "Pack 10", 11, 6)),
            ("404 Not Found", "", json!({})),
            ("200 OK", "", pack(1, "Pack 2", 5, 10)),
        ]);
        let cancel = AtomicBool::new(false);
        let mut packs = Vec::new();
        let result = catalog_from(&client, &base, &cancel, |pack| packs.push(pack));
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("2: Load FTB modpack failed (HTTP 404")
        );
        let ids = |term, sort| {
            catalog_view(&packs, term, sort)
                .into_iter()
                .map(|pack| pack.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(" PACK ", FtbSort::Plays), [3, 1]);
        assert_eq!(ids("pack", FtbSort::Installs), [1, 3]);
        assert_eq!(ids("", FtbSort::Name), [1, 3]);
        assert_eq!(ids("ack 10", FtbSort::Name), [3]);
        assert_eq!(packs[0].versions[0].id, 10);
        assert_eq!(packs[0].icon_key(), "ftb_pack10");
        assert_eq!(
            requests
                .join()
                .unwrap()
                .iter()
                .map(|request| request.split_whitespace().nth(1).unwrap())
                .collect::<Vec<_>>(),
            [
                "/v1/modpacks/public/modpack/all",
                "/v1/modpacks/public/modpack/3",
                "/v1/modpacks/public/modpack/2",
                "/v1/modpacks/public/modpack/1"
            ]
        );
        cancel.store(true, AtomicOrdering::Relaxed);
        assert!(
            catalog_from(&client, &base, &cancel, |_| {})
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        Ok(())
    }

    #[test]
    fn catalog_stops_fetching_after_provider_rate_limit() -> Result<()> {
        let (client, base, requests) = mock_api(vec![
            ("200 OK", "", json!({"packs":[3,2,1]})),
            ("429 Too Many Requests", "Retry-After: 10\r\n", json!({})),
        ]);
        let error = catalog_from(&client, &base, &AtomicBool::new(false), |_| {}).unwrap_err();
        assert!(error.is::<FtbRateLimit>());
        assert_eq!(requests.join().unwrap().len(), 2);
        Ok(())
    }

    #[test]
    fn resolves_typed_manifest_and_rejects_mismatched_version() -> Result<()> {
        let fixture = json!({
            "id":10,"parent":1,"name":"1.0","type":"release","installs":2,"plays":3,"updated":4,
            "specs":{"id":0,"minimum":4096,"recommended":8192},"changelog":"A release",
            "targets":[{"id":-1,"type":"game","name":"minecraft","version":"1.21.1","updated":0},
                       {"id":-1,"type":"modloader","name":"neoforge","version":"21.1.265","updated":0}],
            "files":[{"id":2658847263u32,"type":"config","path":"./config","name":"empty.txt","version":"","url":"https://files.feed-the-beast.com/fixture",
                     "sha1":"da39a3ee5e6b4b0d3255bfef95601890afd80709","size":0,"serveronly":false,"clientonly":false,"optional":false,"updated":0},
                    {"id":2,"type":"mod","path":"./mods","name":"example.jar","version":"1.0","url":"",
                     "sha1":"0".repeat(40),"size":12,"serveronly":false,"clientonly":true,"optional":true,"updated":1,"curseforge":{"project":"100","file":200}}]
        });
        let (client, base, requests) = mock_api(vec![
            ("200 OK", "", fixture.clone()),
            ("200 OK", "", fixture),
            ("429 Too Many Requests", "Retry-After: 10\r\n", json!({})),
        ]);
        let manifest = manifest_from(&client, &base, 1, 10)?;
        assert_eq!(manifest.targets[1].version, "21.1.265");
        assert_eq!(manifest.files[0].size, Some(0));
        assert_eq!(manifest.files[0].id, 2658847263);
        assert!(manifest.files[1].url.is_none());
        assert!(manifest.files[1].client_only && manifest.files[1].optional);
        assert_eq!(manifest.files[1].curseforge.unwrap().file_id, 200);
        assert!(
            manifest_from(&client, &base, 1, 11)
                .unwrap_err()
                .to_string()
                .contains("different modpack version")
        );
        assert!(
            manifest_from(&client, &base, 1, 10)
                .unwrap_err()
                .to_string()
                .contains("Retry after 10 seconds")
        );
        assert_eq!(
            requests.join().unwrap()[0],
            "GET /v1/modpacks/public/modpack/1/10 HTTP/1.1"
        );
        Ok(())
    }

    #[test]
    #[ignore = "contacts FTB's authorized public catalog and pack metadata endpoints"]
    fn live_public_ftb_metadata() -> Result<()> {
        let ids = fetch_catalog_ids()?;
        assert!(ids.contains(&125));
        let pack = fetch_pack(125)?;
        let latest = pack
            .versions
            .last()
            .context("FTB Evolution has no published release")?;
        let manifest = fetch_manifest(pack.id, latest.id)?;
        assert!(!manifest.files.is_empty());
        assert!(
            manifest
                .targets
                .iter()
                .any(|target| target.kind == "game" && target.name == "minecraft")
        );
        let icon = pack_icon(&pack)?;
        assert!(icon.width() > 0 && icon.height() > 0);
        Ok(())
    }
}
