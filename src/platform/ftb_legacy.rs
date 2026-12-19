use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    redirect,
};
use std::collections::BTreeSet;
use std::fs::{self, File};
#[cfg(test)]
use std::io::Read;
use std::io::{self, Seek, Write};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering as AtomicOrdering},
};
use std::time::Duration;

use crate::system::http;
use crate::system::progress::{TaskProgress, truncate_url_human_friendly};

fn cdn_base() -> String {
    crate::build_config::endpoints::ftb_legacy_cdn()
}
const PRIVATE_CODES_FILE: &str = "private_packs.txt";
const MAX_CATALOG_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ART_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LegacyFtbKind {
    #[default]
    Public,
    ThirdParty,
    Private,
}

impl LegacyFtbKind {
    pub(crate) const ALL: [Self; 3] = [Self::Public, Self::ThirdParty, Self::Private];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Public => "Public",
            Self::ThirdParty => "3rd Party",
            Self::Private => "Private",
        }
    }
}

#[derive(Clone)]
pub(crate) struct LegacyFtbPack {
    pub name: String,
    pub description: String,
    pub author: String,
    pub minecraft: String,
    pub logo: String,
    pub directory: String,
    pub archive: String,
    pub mods: Vec<String>,
    pub versions: Vec<String>,
    pub kind: LegacyFtbKind,
    pub private_code: Option<String>,
    pub broken: bool,
}

impl LegacyFtbPack {
    #[cfg(test)]
    pub(crate) fn icon_key(&self) -> String {
        if !valid_segment(&self.logo) {
            return "ftb_logo".into();
        }
        let stem = self
            .logo
            .rsplit_once('.')
            .map_or(self.logo.as_str(), |(stem, _)| stem);
        if stem.is_empty() {
            "ftb_logo".into()
        } else if stem.to_ascii_lowercase().starts_with("ftb") {
            stem.to_owned()
        } else {
            format!("ftb_{stem}")
        }
    }
}

pub(crate) struct LegacyFtbLists {
    pub public: Vec<LegacyFtbPack>,
    pub third_party: Vec<LegacyFtbPack>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LegacyFtbSort {
    #[default]
    GameVersion,
    Name,
}

impl LegacyFtbSort {
    pub(crate) const ALL: [Self; 2] = [Self::GameVersion, Self::Name];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::GameVersion => "Sort by Game Version",
            Self::Name => "Sort by Name",
        }
    }
}

pub(crate) fn catalog_view<'a>(
    packs: &'a [LegacyFtbPack],
    kind: LegacyFtbKind,
    query: &str,
    sort: LegacyFtbSort,
) -> Vec<&'a LegacyFtbPack> {
    let query = query.trim();
    let name_query = query.to_lowercase();
    let mut result: Vec<_> = packs
        .iter()
        .filter(|pack| {
            if pack.kind != kind {
                return false;
            }
            if let Some(code) = query.strip_prefix('#') {
                pack.private_code.as_deref() == Some(code)
            } else {
                pack.name.to_lowercase().contains(&name_query)
            }
        })
        .collect();
    result.sort_by(|a, b| match sort {
        LegacyFtbSort::GameVersion => super::compare_game_versions(&b.minecraft, &a.minecraft),
        LegacyFtbSort::Name => super::natural_compare(&a.name, &b.name),
    });
    result
}

pub(crate) fn fetch_lists() -> Result<LegacyFtbLists> {
    let base = Url::parse(&cdn_base())?;
    fetch_lists_from(&client(&base)?, &base)
}

fn fetch_lists_from(client: &Client, base: &Url) -> Result<LegacyFtbLists> {
    let public = cached_response(
        client,
        base.join("static/modpacks.xml")?,
        "Load FTB Legacy public packs",
        MAX_CATALOG_BYTES,
        crate::system::http_cache::CATALOG_MODE,
        |bytes| parse_list(bytes, LegacyFtbKind::Public, None),
    );
    let third_party = cached_response(
        client,
        base.join("static/thirdparty.xml")?,
        "Load FTB Legacy third party packs",
        MAX_CATALOG_BYTES,
        crate::system::http_cache::CATALOG_MODE,
        |bytes| parse_list(bytes, LegacyFtbKind::ThirdParty, None),
    );
    Ok(LegacyFtbLists {
        public: public.context("Could not load the FTB Legacy public catalog")?,
        third_party: third_party.context("Could not load the FTB Legacy third party catalog")?,
    })
}

pub(crate) fn fetch_private(code: &str) -> Result<Vec<LegacyFtbPack>> {
    let base = Url::parse(&cdn_base())?;
    fetch_private_from(&client(&base)?, &base, code)
}

fn fetch_private_from(client: &Client, base: &Url, code: &str) -> Result<Vec<LegacyFtbPack>> {
    let code = pack_code(code)?;
    let url = path_from(base, &["static", &format!("{code}.xml")])?;
    let packs = cached_response(
        client,
        url,
        "Look up FTB Legacy private pack",
        MAX_CATALOG_BYTES,
        crate::system::http_cache::CacheMode::Bypass,
        |bytes| parse_list(bytes, LegacyFtbKind::Private, Some(code)),
    )?;
    ensure!(
        !packs.is_empty(),
        "The private code did not return an FTB Legacy pack"
    );
    Ok(packs)
}

fn parse_list(
    bytes: &[u8],
    kind: LegacyFtbKind,
    private_code: Option<&str>,
) -> Result<Vec<LegacyFtbPack>> {
    let xml = std::str::from_utf8(bytes).context("FTB Legacy pack catalog is not UTF-8")?;
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|error| anyhow::anyhow!("Invalid FTB Legacy pack XML at {}", error.pos()))?;
    let elements: Vec<_> = doc
        .descendants()
        .filter(|node| node.has_tag_name("modpack"))
        .collect();
    ensure!(
        !elements.is_empty() || doc.root_element().has_tag_name("modpacks"),
        "FTB Legacy catalog contains no pack list"
    );
    Ok(elements
        .into_iter()
        .map(|node| {
            let field = |name| node.attribute(name).unwrap_or_default();
            let current_version = field("version").to_owned();
            let mut versions: Vec<String> = field("oldVersions")
                .split(';')
                .filter(|version| !version.is_empty())
                .map(str::to_owned)
                .collect();
            if !current_version.is_empty() && !versions.contains(&current_version) {
                versions.push(current_version);
            }
            LegacyFtbPack {
                name: field("name").to_owned(),
                description: field("description").to_owned(),
                author: field("author").to_owned(),
                minecraft: field("mcVersion").to_owned(),
                logo: field("logo").to_owned(),
                directory: field("dir").to_owned(),
                archive: field("url").to_owned(),
                broken: versions.is_empty(),
                versions,
                mods: field("mods")
                    .split(';')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
                kind,
                private_code: private_code.map(str::to_owned),
            }
        })
        .collect())
}

pub(crate) fn read_private_codes(root: &Path) -> Result<BTreeSet<String>> {
    match fs::read_to_string(root.join(PRIVATE_CODES_FILE)) {
        Ok(data) => Ok(data
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error).context("Read FTB Legacy saved private pack codes"),
    }
}

pub(crate) fn write_private_codes(root: &Path, codes: &BTreeSet<String>) -> Result<()> {
    let mut temporary =
        tempfile::NamedTempFile::new_in(root).context("Stage FTB Legacy private pack codes")?;
    let codes = codes
        .iter()
        .map(|code| pack_code(code))
        .collect::<Result<Vec<_>>>()?;
    temporary.write_all(codes.join("\n").as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(root.join(PRIVATE_CODES_FILE))
        .context("Save FTB Legacy private pack codes")?;
    Ok(())
}

fn pack_code(value: &str) -> Result<&str> {
    let code = value.trim();
    ensure!(
        valid_segment(code),
        "Enter a valid FTB Legacy private pack code"
    );
    Ok(code)
}

fn valid_segment(value: &str) -> bool {
    !value.trim().is_empty()
        && !matches!(value, "." | "..")
        && !value.contains(['/', '\\', ':', '?', '#'])
        && !value.chars().any(char::is_control)
}

fn path_from(base: &Url, segments: &[&str]) -> Result<Url> {
    ensure!(
        segments.iter().all(|segment| valid_segment(segment)),
        "Invalid FTB Legacy content path"
    );
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid FTB Legacy source URL"))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

#[cfg(test)]
pub(crate) fn archive_url(pack: &LegacyFtbPack, version: &str) -> Result<Url> {
    archive_from(&Url::parse(&cdn_base())?, pack, version)
}

fn archive_from(base: &Url, pack: &LegacyFtbPack, version: &str) -> Result<Url> {
    ensure!(
        !pack.broken
            && pack.versions.iter().any(|listed| listed == version)
            && valid_segment(version),
        "Choose a published FTB Legacy release"
    );
    let prefix = if pack.kind == LegacyFtbKind::Private {
        ensure!(
            pack.private_code.is_some(),
            "The selected FTB Legacy private pack has no code"
        );
        "privatepacks"
    } else {
        "modpacks"
    };
    path_from(
        base,
        &[
            prefix,
            &pack.directory,
            &version.replace('.', "_"),
            &pack.archive,
        ],
    )
}

struct LegacyFtbProgressWriter<W, F> {
    inner: W,
    written: u64,
    total: u64,
    on_progress: F,
}

impl<W: Write, F: FnMut(u64, u64)> Write for LegacyFtbProgressWriter<W, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(buf)?;
        self.written = self.written.saturating_add(count as u64);
        (self.on_progress)(self.written, self.total);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn download_archive_with_progress(
    pack: &LegacyFtbPack,
    version: &str,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    on_progress: impl FnMut(u64, u64),
) -> Result<File> {
    let base = Url::parse(&cdn_base())?;
    let url = archive_from(&base, pack, version)?;
    download_from_with_progress(&client(&base)?, url, cancelled, progress, on_progress)
}

#[cfg(test)]
fn download_from(
    client: &Client,
    url: Url,
    cancelled: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<File> {
    download_from_with_progress(client, url, cancelled, None, on_progress)
}

fn download_from_with_progress(
    client: &Client,
    url: Url,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<File> {
    let check_cancelled = || {
        ensure!(
            !cancelled.load(AtomicOrdering::Relaxed)
                && !progress.is_some_and(|p| p.is_cancelled()),
            "FTB Legacy archive download cancelled"
        );
        Ok(())
    };
    check_cancelled()?;
    let step = progress.map(|p| {
        p.set_status_if_empty("Downloading modpack...");
        p.begin_step(format!(
            "Requesting {}",
            truncate_url_human_friendly(&url, 80, false)
        ))
    });
    let result = (|| -> Result<File> {
        let response = send(
            client,
            url,
            "Download FTB Legacy archive",
            None,
        )?;
        const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
        let expected_size = response.content_length();
        ensure!(
            expected_size.is_none_or(|expected| expected <= MAX_ARCHIVE_BYTES),
            "FTB Legacy archive exceeds the {MAX_ARCHIVE_BYTES}-byte size limit"
        );
        let mut file = tempfile::tempfile().context("Stage FTB Legacy archive")?;
        on_progress(0, expected_size.unwrap_or(0));
        let mut writer = LegacyFtbProgressWriter {
            inner: http::buffered_download_writer(&mut file, expected_size),
            written: 0,
            total: expected_size.unwrap_or(0),
            on_progress,
        };
        let size = http::stream_to_writer(
            response,
            &mut writer,
            MAX_ARCHIVE_BYTES,
            expected_size,
            None,
            Some(cancelled),
            step.as_ref(),
        )?;
        check_cancelled()?;
        ensure!(size > 0, "FTB Legacy archive download is incomplete");
        writer.flush().context("Write FTB Legacy archive")?;
        drop(writer);
        file.rewind()?;
        Ok(file)
    })();
    match (step, &result) {
        (Some(step), Ok(_)) => step.finish_ok(),
        (Some(step), Err(_)) => step.finish_err(),
        (None, _) => {}
    }
    result
}

pub(crate) fn pack_icon(pack: &LegacyFtbPack) -> Result<image::RgbaImage> {
    let base = Url::parse(&cdn_base())?;
    let url = path_from(&base, &["static", &pack.logo])?;
    cached_response(
        &client(&base)?,
        url,
        "Load FTB Legacy artwork",
        MAX_ART_BYTES,
        if pack.kind == LegacyFtbKind::Private { crate::system::http_cache::CacheMode::Bypass }
            else { crate::system::http_cache::ARTWORK_MODE },
        |bytes| super::decode_icon(
        bytes,
        &[
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
        ],
        "FTB Legacy artwork"),
    )
}

type LegacyClientSlot = Option<(u64, Url, Client)>;
static LEGACY_CLIENT: Mutex<LegacyClientSlot> = Mutex::new(None);

fn client(base: &Url) -> Result<Client> {
    let generation = crate::system::http::config_generation();
    let mut guard = LEGACY_CLIENT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some((cached_gen, cached_base, cached)) = guard.as_ref()
        && *cached_gen == generation
        && cached_base == base
    {
        return Ok(cached.clone());
    }
    let scope = base.clone();
    let built = http::download_client_builder()?
    .referer(false)
    .redirect(redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() < 5 && allows_redirect(&scope, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error(
                "FTB Legacy redirect left its download source or exceeded the redirect limit",
            )
        }
    }))
    .build()
    .context("Set up the FTB Legacy client")?;
    *guard = Some((generation, base.clone(), built.clone()));
    Ok(built)
}

fn allows_redirect(base: &Url, url: &Url) -> bool {
    base.origin() == url.origin()
        && url.path().starts_with(base.path())
        && url.username().is_empty()
        && url.password().is_none()
}

fn send(client: &Client, url: Url, action: &str, deadline: Option<Duration>) -> Result<Response> {
    let mut request = client.get(url);
    if let Some(deadline) = deadline {
        request = request.timeout(deadline);
    }
    let response = request
        .send()
        .map_err(reqwest::Error::without_url)
        .with_context(|| action.to_owned())?;
    check_status(&response, action)?;
    Ok(response)
}

fn check_status(response: &Response, action: &str) -> Result<()> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS
        && let Some(seconds) = super::parse_retry_after(response.headers())
    {
        bail!("{action} was rate limited. Retry after {seconds} seconds.");
    }
    ensure!(
        status.is_success() && status != StatusCode::PARTIAL_CONTENT,
        "{action} failed (HTTP {status})"
    );
    Ok(())
}

fn cached_response<T>(client: &Client, url: Url, action: &str, limit: u64,
    mode: crate::system::http_cache::CacheMode, decode: impl Fn(&[u8]) -> Result<T>,
) -> Result<T> {
    use crate::system::http_cache::{self, Family};
    http_cache::request(Family::Ftb, client.get(url).timeout(Duration::from_secs(30)), limit, mode, None,
        |response| check_status(response, action), decode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    const PUBLIC: &str = r#"<modpacks>
        <modpack name="Pack 20" version="2.0" mcVersion="1.7.2" oldVersions="1.0;;2.0"
                 description="Config &amp; content" mods="Mod A;Mod B" author="Fixture" logo="pack.png"
                 dir="Pack20" url="pack.zip"/>
        <modpack name="Pack 3" version="1.2.3" mcVersion="1.7.10" dir="Pack3" url="file name.zip"/>
        <modpack name="Pack 4" mcVersion="1.7.3"/>
        </modpacks>"#;
    const THIRD_PARTY: &str = r#"<modpacks>
        <modpack name="Third-party pack" version="1.0" mcVersion="1.6.4" dir="Third" url="third.zip"/>
        </modpacks>"#;
    const PRIVATE: &str = r#"<modpack name="Private fixture" version="1.0" mcVersion="1.7.10" dir="Fixture" url="private.zip"/>"#;

    fn mock_responses(
        responses: Vec<(&'static str, &'static str, &'static str)>,
    ) -> (Url, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/FTB2/", listener.local_addr().unwrap())).unwrap();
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
            if headers.contains("Content-Length:") {
                write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n{body}").unwrap();
            } else {
                write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len()).unwrap();
            }
            request
        }).collect()
        });
        (base, worker)
    }

    #[test]
    fn decodes_pack_xml_versions_and_visible_sorting() -> Result<()> {
        let mut packs = parse_list(PUBLIC.as_bytes(), LegacyFtbKind::Public, None)?;
        assert_eq!(packs[0].versions, ["1.0", "2.0"]);
        assert_eq!(packs[0].description, "Config & content");
        assert_eq!(packs[0].mods, ["Mod A", "Mod B"]);
        assert_eq!(packs[0].author, "Fixture");
        assert_eq!(packs[0].icon_key(), "ftb_pack");
        assert_eq!(packs[1].versions, ["1.2.3"]);
        assert!(packs[2].broken);
        packs.extend(parse_list(
            PRIVATE.as_bytes(),
            LegacyFtbKind::Private,
            Some("PrivateFixture"),
        )?);
        let names = |kind, query, sort| {
            catalog_view(&packs, kind, query, sort)
                .into_iter()
                .map(|pack| pack.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(LegacyFtbKind::Public, " PACK ", LegacyFtbSort::Name),
            ["Pack 3", "Pack 4", "Pack 20"]
        );
        assert_eq!(
            names(LegacyFtbKind::Public, "", LegacyFtbSort::GameVersion),
            ["Pack 3", "Pack 4", "Pack 20"]
        );
        assert_eq!(
            names(
                LegacyFtbKind::Private,
                "#PrivateFixture",
                LegacyFtbSort::GameVersion
            ),
            ["Private fixture"]
        );
        assert!(
            names(
                LegacyFtbKind::Private,
                "#privatefixture",
                LegacyFtbSort::GameVersion
            )
            .is_empty()
        );
        assert!(parse_list(b"<html/>", LegacyFtbKind::Public, None).is_err());
        assert!(parse_list(b"<modpack name=\"unclosed\">", LegacyFtbKind::Public, None).is_err());
        assert!(parse_list(b"<modpacks/>", LegacyFtbKind::Public, None)?.is_empty());
        Ok(())
    }

    #[test]
    fn uses_reference_endpoints_and_keeps_private_codes_out_of_errors() -> Result<()> {
        let (base, requests) = mock_responses(vec![
            ("200 OK", "", PUBLIC),
            ("200 OK", "", THIRD_PARTY),
            ("200 OK", "", PRIVATE),
            ("404 Not Found", "", "No such FixtureMissing"),
        ]);
        let client = client(&base)?;
        let lists = fetch_lists_from(&client, &base)?;
        assert_eq!(lists.public.len(), 3);
        assert_eq!(lists.third_party[0].kind, LegacyFtbKind::ThirdParty);
        let private = fetch_private_from(&client, &base, " Fixture+Code ")?;
        assert_eq!(private[0].private_code.as_deref(), Some("Fixture+Code"));
        let error = fetch_private_from(&client, &base, "FixtureMissing")
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("HTTP 404"));
        assert!(!format!("{error:#}").contains("FixtureMissing"));
        assert!(fetch_private_from(&client, &base, "../malicious").is_err());
        assert_eq!(
            requests.join().unwrap(),
            [
                "GET /FTB2/static/modpacks.xml HTTP/1.1",
                "GET /FTB2/static/thirdparty.xml HTTP/1.1",
                "GET /FTB2/static/Fixture+Code.xml HTTP/1.1",
                "GET /FTB2/static/FixtureMissing.xml HTTP/1.1",
            ]
        );
        Ok(())
    }

    #[test]
    fn private_codes_persist_without_losing_the_old_file_on_invalid_update() -> Result<()> {
        let temp = tempfile::tempdir()?;
        assert!(read_private_codes(temp.path())?.is_empty());
        fs::write(
            temp.path().join(PRIVATE_CODES_FILE),
            b"FixtureCode\r\nOtherFixture\r\nFixtureCode\r\n\r\n",
        )?;
        let mut codes = read_private_codes(temp.path())?;
        assert_eq!(codes.len(), 2);
        codes.remove("OtherFixture");
        codes.insert("NewCode".into());
        write_private_codes(temp.path(), &codes)?;
        assert_eq!(read_private_codes(temp.path())?, codes);
        let mut invalid = codes.clone();
        invalid.insert("Bad\nCode".into());
        assert!(write_private_codes(temp.path(), &invalid).is_err());
        assert_eq!(read_private_codes(temp.path())?, codes);
        Ok(())
    }

    #[test]
    fn selects_published_versions_and_correct_archive_routes() -> Result<()> {
        let public = parse_list(PUBLIC.as_bytes(), LegacyFtbKind::Public, None)?;
        assert_eq!(
            archive_url(&public[1], "1.2.3")?.as_str(),
            "https://dist.creeper.host/FTB2/modpacks/Pack3/1_2_3/file%20name.zip"
        );
        assert!(archive_url(&public[1], "latest").is_err());
        assert!(archive_url(&public[2], "").is_err());
        let mut private = parse_list(
            PRIVATE.as_bytes(),
            LegacyFtbKind::Private,
            Some("FixtureCode"),
        )?;
        assert_eq!(
            archive_url(&private[0], "1.0")?.path(),
            "/FTB2/privatepacks/Fixture/1_0/private.zip"
        );
        private[0].archive = "../other.zip".into();
        assert!(archive_url(&private[0], "1.0").is_err());
        Ok(())
    }

    #[test]
    fn archives_stream_and_reject_out_of_scope_redirects_and_truncation() -> Result<()> {
        let (base, requests) = mock_responses(vec![
            ("302 Found", "Location: /FTB2/modpacks/final.zip\r\n", ""),
            ("200 OK", "", "fixture archive"),
            ("302 Found", "Location: /out-of-scope/archive.zip\r\n", ""),
            ("200 OK", "Content-Length: 30\r\n", "truncated"),
        ]);
        let client = client(&base)?;
        let initial = base.join("modpacks/archive.zip")?;
        let cancel = AtomicBool::new(false);
        let mut calls = Vec::new();
        let mut file = download_from(&client, initial.clone(), &cancel, |size, total| {
            calls.push((size, total))
        })?;
        let mut octets = Vec::new();
        file.read_to_end(&mut octets)?;
        assert_eq!(octets, b"fixture archive");
        assert_eq!(calls.first(), Some(&(0, 15)));
        assert_eq!(calls.last(), Some(&(15, 15)));
        assert!(download_from(&client, initial.clone(), &cancel, |_, _| {}).is_err());
        assert!(download_from(&client, initial.clone(), &cancel, |_, _| {}).is_err());
        cancel.store(true, AtomicOrdering::Relaxed);
        assert!(
            download_from(&client, initial, &cancel, |_, _| {})
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
        assert_eq!(requests.join().unwrap().len(), 4);
        Ok(())
    }

    #[test]
    fn download_from_with_progress_interrupts_mid_stream_on_task_progress_abort() -> Result<()> {
        use crate::system::progress::TaskStepState;
        use std::io::BufRead;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = Url::parse(&format!("http://{}/FTB2/", listener.local_addr()?))?;
        let (abort_tx, abort_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let part1 = vec![b'a'; 2048];
            let total = part1.len() + 2048;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.write_all(&part1).unwrap();
            stream.flush().unwrap();
            let _ = abort_rx.recv_timeout(Duration::from_secs(5));
            let _ = stream.write_all(&[b'b'; 2048]);
            let _ = stream.flush();
        });

        let client = client(&base)?;
        let url = base.join("modpacks/archive.zip")?;
        let independent_cancel = AtomicBool::new(false);
        let progress = TaskProgress::noop();
        let mut abort_tx = Some(abort_tx);
        let err = download_from_with_progress(
            &client,
            url,
            &independent_cancel,
            Some(&progress),
            |written, _| {
                if written > 0 {
                    progress.abort();
                    if let Some(tx) = abort_tx.take() {
                        let _ = tx.send(());
                    }
                }
            },
        )
        .unwrap_err();
        server.join().unwrap();

        assert!(!independent_cancel.load(AtomicOrdering::Relaxed));
        assert!(progress.is_cancelled());
        assert!(err.to_string().contains("cancelled"));
        let snap = progress.snapshot();
        assert_eq!(snap.steps.len(), 1);
        assert_eq!(snap.steps[0].state, TaskStepState::Failed);
        Ok(())
    }

    #[test]
    #[ignore = "contacts the provider's public FTB Legacy CDN catalogs"]
    fn live_public_ftb_legacy_catalogs() -> Result<()> {
        let lists = fetch_lists()?;
        assert!(
            lists
                .public
                .iter()
                .any(|pack| pack.name.contains("Direwolf20") && !pack.versions.is_empty())
        );
        assert!(!lists.third_party.is_empty());
        Ok(())
    }
}
