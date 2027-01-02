use anyhow::{Context, Result, ensure};
use reqwest::{StatusCode, Url, blocking::Client, redirect};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::Duration;

fn api_endpoint() -> String {
    crate::build_config::endpoints::ftb_api()
}
const MAX_METADATA_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ART_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbPack {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub synopsis: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub installs: u64,
    #[serde(default)]
    pub plays: u64,
    #[serde(default)]
    pub versions: Vec<FtbRelease>,
    #[serde(default)]
    pub art: Vec<FtbArt>,
}

impl FtbPack {
    // FTBPackManifest.cpp removes punctuation and spaces in place when generating safeName.
    pub(crate) fn display_name(&self) -> String {
        let compact: String = self.name.chars().filter(char::is_ascii_alphanumeric).collect();
        if compact.is_empty() { self.name.clone() } else { compact }
    }

    #[cfg(test)]
    pub(crate) fn icon_key(&self) -> String {
        format!("ftb_{}", self.display_name().to_ascii_lowercase())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbRelease {
    pub id: u32,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbArt {
    pub url: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbManifest {
    pub id: u32,
    pub parent: u32,
    pub name: String,
    #[serde(default)]
    pub targets: Vec<FtbTarget>,
    #[serde(default)]
    pub files: Vec<FtbFile>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbTarget {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FtbFile {
    pub path: String,
    pub name: String,
    #[serde(default, deserialize_with = "nonempty_url")]
    pub url: Option<String>,
    #[serde(default)]
    pub sha1: String,
    pub size: Option<u64>,
    #[serde(rename = "serveronly", default)]
    pub server_only: bool,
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
        .filter(|pack| !pack.versions.is_empty() && (pack.name.to_lowercase().contains(&query)
            || pack.display_name().to_ascii_lowercase().contains(&query)))
        .collect();
    visible.sort_by(|left, right| match sort {
        FtbSort::Plays => right.plays.cmp(&left.plays),
        FtbSort::Installs => right.installs.cmp(&left.installs),
        FtbSort::Name => super::natural_compare(&left.display_name(), &right.display_name()),
    });
    visible
}

#[cfg(test)]
pub(crate) fn fetch_catalog_ids() -> Result<Vec<u32>> {
    catalog_ids_from(&client()?, &Url::parse(&api_endpoint())?)
}

#[cfg(test)]
pub(crate) fn fetch_pack(pack_id: u32) -> Result<FtbPack> {
    pack_from(&client()?, &Url::parse(&api_endpoint())?, pack_id)
}

pub(crate) fn fetch_catalog(cancelled: &AtomicBool, on_pack: impl FnMut(FtbPack)) -> Result<()> {
    catalog_from(&client()?, &Url::parse(&api_endpoint())?, cancelled, on_pack)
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
    read_cached(client, api.join(&format!("modpack/{pack_id}"))?, "Load FTB modpack", MAX_METADATA_BYTES,
        crate::system::http_cache::CATALOG_MODE, |bytes| {
            let pack: FtbPack = serde_json::from_slice(bytes)?;
            ensure!(pack.id == pack_id, "FTB returned a different modpack than requested");
            Ok(pack)
        })
}

pub(crate) fn fetch_manifest(pack_id: u32, version_id: u32) -> Result<FtbManifest> {
    manifest_from(&client()?, &Url::parse(&api_endpoint())?, pack_id, version_id)
}

fn manifest_from(client: &Client, api: &Url, pack_id: u32, version_id: u32) -> Result<FtbManifest> {
    let url = api.join(&format!("modpack/{pack_id}/{version_id}"))?;
    read_cached(client, url, "Load FTB version manifest", MAX_METADATA_BYTES,
        crate::system::http_cache::CATALOG_MODE, |bytes| {
            let manifest: FtbManifest = serde_json::from_slice(bytes)?;
            ensure!(manifest.parent == pack_id && manifest.id == version_id,
                "FTB returned a different modpack version than requested");
            Ok(manifest)
        })
}

pub(crate) fn pack_icon(pack: &FtbPack) -> Result<image::RgbaImage> {
    read_cached(&client()?, pack_art_url(pack)?, "Load FTB pack artwork", MAX_ART_BYTES,
        crate::system::http_cache::ARTWORK_MODE, decode_ftb_icon)
}

#[cfg(test)]
fn pack_icon_from(
    pack: &FtbPack,
    fetch: impl FnOnce(Url) -> Result<Vec<u8>>,
) -> Result<image::RgbaImage> {
    decode_ftb_icon(&fetch(pack_art_url(pack)?)?)
}

fn pack_art_url(pack: &FtbPack) -> Result<Url> {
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
    Ok(url)
}

fn decode_ftb_icon(bytes: &[u8]) -> Result<image::RgbaImage> {
    super::decode_icon(
        bytes,
        &[
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
        ],
        "FTB pack artwork",
    )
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

static FTB_CLIENT: crate::system::http::DynamicClientCache =
    crate::system::http::DynamicClientCache::new();

fn client() -> Result<Client> {
    let client = FTB_CLIENT.get_or_init(|| {
        crate::system::http::client_builder(
            crate::system::http::configured_timeout().max(Duration::from_secs(30)),
        )?
        .https_only(true)
        .redirect(redirect::Policy::none())
        .referer(false)
        .build()
        .context("Set up the FTB client")
    })?;
    Ok((*client).clone())
}

fn get_json<T: DeserializeOwned>(client: &Client, url: Url, action: &str) -> Result<T> {
    read_cached(client, url, action, MAX_METADATA_BYTES, crate::system::http_cache::CATALOG_MODE,
        |bytes| serde_json::from_slice(bytes).with_context(|| format!("Read response for {action}")))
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

fn read_cached<T>(
    client: &Client,
    url: Url,
    action: &str,
    limit: u64,
    mode: crate::system::http_cache::CacheMode,
    decode: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    use crate::system::http_cache::{self, Family};
    http_cache::request(Family::Ftb, client.get(url), limit, mode, None, |response| {
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(FtbRateLimit { action: action.to_owned(), retry_after: super::parse_retry_after(response.headers()) }.into());
        }
        ensure!(status.is_success(), "{action} failed (HTTP {status})");
        Ok(())
    }, decode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Cursor, Write};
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
        let client = crate::system::http::direct_test_client(Duration::from_secs(5));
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
        assert_eq!(ids("Pack10", FtbSort::Name), [3]);
        let stone: FtbPack = serde_json::from_value(pack(100, "FTB StoneBlock 3", 1, 1))?;
        assert_eq!(stone.display_name(), "FTBStoneBlock3");
        assert_eq!(stone.name, "FTB StoneBlock 3");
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
        assert!(manifest.files[1].url.is_none());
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
