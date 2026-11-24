use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, Response};
use reqwest::{StatusCode, Url, header, redirect};
use serde::{Deserialize, de::DeserializeOwned};
use std::io::Read;
use std::net::Ipv4Addr;
use std::time::Duration;

fn platform_api() -> String {
    crate::build_config::endpoints::technic_platform()
}
const PLATFORM_HOST: &str = "api.technicpack.net";
// The upstream launcher uses the Platform's compatibility build identifier.
const BUILD: &str = "multimc";
const MAX_METADATA: u64 = 8 * 1024 * 1024;
const MAX_ARTWORK: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TechnicPack {
    pub slug: String,
    pub name: String,
    pub logo: Option<Url>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TechnicSource {
    Standalone(Url),
    Solder(Url),
}

#[derive(Clone, Debug)]
pub(crate) struct TechnicPackDetails {
    pub slug: String,
    pub name: String,
    pub logo: Option<Url>,
    pub description: String,
    pub author: String,
    pub website: Option<Url>,
    pub minecraft_version: String,
    pub current_version: String,
    pub source: TechnicSource,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TechnicVersions {
    pub recommended: String,
    pub latest: String,
    pub builds: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct SolderBuild {
    pub minecraft_version: String,
    pub mods: Vec<SolderMod>,
}

#[derive(Debug)]
pub(crate) struct SolderMod {
    pub name: String,
    pub version: String,
    pub url: Url,
    pub md5: Option<[u8; 16]>,
    pub size: Option<u64>,
}

pub(crate) struct TechnicClient {
    client: Client,
    platform: Url,
    client_id: Option<String>,
}

impl TechnicClient {
    pub(crate) fn new() -> Result<Self> {
        let platform = Url::parse(&platform_api())?;
        let client = Client::builder()
            .redirect(redirect::Policy::custom(|request| {
                let target = request.url();
                let previous = request.previous();
                let fixed_platform = previous
                    .first()
                    .is_some_and(|url| url.host_str() == Some(PLATFORM_HOST));
                let downgrading = previous
                    .last()
                    .is_some_and(|url| url.scheme() == "https" && target.scheme() != "https");
                if previous.len() >= 5
                    || !public_transport(target)
                    || downgrading
                    || (fixed_platform
                        && (target.host_str() != Some(PLATFORM_HOST) || target.port().is_some()))
                {
                    request.stop()
                } else {
                    request.follow()
                }
            }))
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(crate::build_config::user_agent())
            .build()
            .context("Set up the Technic client")?;
        Ok(Self {
            client,
            platform,
            client_id: None,
        })
    }

    /// Optional Platform client UUID supplied in launcher settings.
    pub(crate) fn with_client_id(mut self, client_id: &str) -> Self {
        let client_id = client_id.trim();
        self.client_id = (!client_id.is_empty()).then(|| client_id.to_owned());
        self
    }

    pub(crate) fn search(&self, term: &str) -> Result<Vec<TechnicPack>> {
        let (url, direct) = search_request(&self.platform, term, self.client_id.as_deref())?;
        let response = self.get(url, "application/json", "Find Technic modpacks")?;
        if direct && response.status() == StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        let bytes = read_response(response, MAX_METADATA, "Find Technic modpacks")?;
        parse_search(&bytes, direct)
    }

    pub(crate) fn details(&self, slug: &str) -> Result<TechnicPackDetails> {
        validate_segment(slug, "pack slug")?;
        let mut url = endpoint(&self.platform, &["modpack", slug])?;
        url.query_pairs_mut().append_pair("build", BUILD);
        let pack: PlatformPack = self.json(url, "Load Technic pack details")?;
        pack.into_details(slug)
    }

    pub(crate) fn solder_versions(&self, base: &Url, slug: &str) -> Result<TechnicVersions> {
        validate_segment(slug, "pack slug")?;
        let url = solder_endpoint(base, &["modpack", slug])?;
        let versions: SolderVersionsResponse = self.json(url, "Load Technic Solder versions")?;
        versions.try_into()
    }

    pub(crate) fn solder_build(
        &self,
        base: &Url,
        slug: &str,
        version: &str,
    ) -> Result<SolderBuild> {
        validate_segment(slug, "pack slug")?;
        validate_segment(version, "build version")?;
        let url = solder_endpoint(base, &["modpack", slug, version])?;
        let raw: SolderBuildResponse = self.json(url, "Load Technic Solder build")?;
        raw.try_into()
    }

    pub(crate) fn image(&self, url: &Url) -> Result<Vec<u8>> {
        let response = self.get(url.clone(), "image/*", "Load Technic artwork")?;
        read_response(response, MAX_ARTWORK, "Load Technic artwork")
    }

    fn json<T: DeserializeOwned>(&self, url: Url, action: &str) -> Result<T> {
        let response = self.get(url, "application/json", action)?;
        let bytes = read_response(response, MAX_METADATA, action)?;
        serde_json::from_slice(&bytes).with_context(|| format!("{action}: invalid response"))
    }

    fn get(&self, url: Url, accept: &str, action: &str) -> Result<Response> {
        ensure!(public_transport(&url), "{action}: unsupported URL");
        self.client
            .get(url)
            .header(header::ACCEPT, accept)
            .send()
            .map_err(reqwest::Error::without_url)
            .with_context(|| action.to_owned())
    }
}

fn read_response(response: Response, limit: u64, action: &str) -> Result<Vec<u8>> {
    let status = response.status();
    ensure!(status.is_success(), "{action}: HTTP {}", status.as_u16());
    ensure!(
        response.content_length().is_none_or(|size| size <= limit),
        "{action}: response exceeds the size limit"
    );
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| action.to_owned())?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{action}: response exceeds the size limit"
    );
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlatformHit {
    slug: String,
    name: String,
    icon_url: Option<String>,
}

#[derive(Deserialize)]
struct PlatformResults {
    modpacks: Vec<PlatformHit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlatformPack {
    #[serde(rename = "name")]
    slug: String,
    display_name: String,
    icon: Option<Artwork>,
    logo: Option<Artwork>,
    description: Option<String>,
    user: Option<String>,
    platform_url: Option<String>,
    minecraft: Option<String>,
    version: Option<String>,
    url: Option<String>,
    solder: Option<String>,
}

impl PlatformPack {
    fn artwork(&self) -> Option<Url> {
        self.icon
            .iter()
            .chain(&self.logo)
            .filter_map(|art| art.url.as_deref())
            .find_map(display_url)
    }

    fn into_details(self, requested: &str) -> Result<TechnicPackDetails> {
        ensure!(
            self.slug == requested,
            "Technic returned a different pack than requested"
        );
        let source = if let Some(archive) = nonempty(self.url.as_deref()) {
            TechnicSource::Standalone(parse_web_url(archive, "Technic archive")?)
        } else if let Some(solder) = nonempty(self.solder.as_deref()) {
            let mut url = parse_web_url(solder, "Technic Solder API")?;
            ensure!(url.query().is_none(), "Invalid Technic Solder API base");
            if url.host_str() == Some("solder.technicpack.net") && url.scheme() == "http" {
                url.set_scheme("https")
                    .map_err(|_| anyhow::anyhow!("Invalid Technic Solder API base"))?;
            }
            TechnicSource::Solder(url)
        } else {
            bail!("Technic pack has no archive URL or Solder source");
        };
        Ok(TechnicPackDetails {
            logo: self.artwork(),
            slug: self.slug,
            name: self.display_name,
            description: self.description.unwrap_or_default(),
            author: self.user.unwrap_or_default(),
            website: self.platform_url.as_deref().and_then(display_url),
            minecraft_version: self.minecraft.unwrap_or_default(),
            current_version: self.version.unwrap_or_default(),
            source,
        })
    }
}

#[derive(Deserialize)]
struct Artwork {
    url: Option<String>,
}

fn parse_search(bytes: &[u8], direct: bool) -> Result<Vec<TechnicPack>> {
    if direct {
        let result: serde_json::Value =
            serde_json::from_slice(bytes).context("Read Technic pack")?;
        if result.get("error").is_some() {
            return Ok(Vec::new());
        }
        let pack: PlatformPack = serde_json::from_value(result).context("Read Technic pack")?;
        validate_segment(&pack.slug, "pack slug")?;
        return Ok(vec![TechnicPack {
            logo: pack.artwork(),
            slug: pack.slug,
            name: pack.display_name,
        }]);
    }
    let result: PlatformResults =
        serde_json::from_slice(bytes).context("Read Technic search results")?;
    result
        .modpacks
        .into_iter()
        .filter(|pack| pack.slug != "vanilla")
        .map(|pack| {
            validate_segment(&pack.slug, "pack slug")?;
            Ok(TechnicPack {
                slug: pack.slug,
                name: pack.name,
                logo: pack.icon_url.as_deref().and_then(display_url),
            })
        })
        .collect()
}

fn search_request(platform: &Url, term: &str, client_id: Option<&str>) -> Result<(Url, bool)> {
    let term = term.trim();
    let slug = direct_slug(term)?;
    let mut url = match slug.as_deref() {
        Some(slug) => endpoint(platform, &["modpack", slug])?,
        None if term.is_empty() => endpoint(platform, &["trending"])?,
        None => endpoint(platform, &["search"])?,
    };
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("build", BUILD);
        if slug.is_none() && !term.is_empty() {
            query.append_pair("q", term);
        }
        if let Some(client_id) = client_id {
            query.append_pair("cid", client_id);
        }
    }
    Ok((url, slug.is_some()))
}

fn direct_slug(term: &str) -> Result<Option<String>> {
    if let Some(slug) = term.strip_prefix('#') {
        validate_segment(slug, "pack slug")?;
        return Ok(Some(slug.to_owned()));
    }
    let Ok(url) = Url::parse(term) else {
        return Ok(None);
    };
    let direct_host = match url.host_str() {
        Some(PLATFORM_HOST) => ["modpack"].as_slice(),
        Some("www.technicpack.net" | "technicpack.net") => ["api", "modpack"].as_slice(),
        _ => return Ok(None),
    };
    let Some(segments) = url.path_segments() else {
        return Ok(None);
    };
    let segments: Vec<_> = segments.filter(|part| !part.is_empty()).collect();
    let Some((slug, prefix)) = segments.split_last() else {
        return Ok(None);
    };
    if prefix != direct_host {
        return Ok(None);
    }
    ensure!(
        public_transport(&url) && url.port().is_none(),
        "Invalid Technic Platform link"
    );
    validate_segment(slug, "pack slug")?;
    Ok(Some((*slug).to_owned()))
}

fn endpoint(base: &Url, parts: &[&str]) -> Result<Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Technic API base"))?
        .pop_if_empty()
        .extend(parts);
    Ok(url)
}

fn solder_endpoint(base: &Url, parts: &[&str]) -> Result<Url> {
    ensure!(
        public_transport(base) && base.query().is_none(),
        "Invalid Technic Solder API base"
    );
    endpoint(base, parts)
}

fn validate_segment(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && value != "."
            && value != ".."
            && !value.contains(['/', '\\', '%'])
            && !value.chars().any(char::is_control),
        "Invalid Technic {label}"
    );
    Ok(())
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn display_url(value: &str) -> Option<Url> {
    parse_web_url(value, "Technic link").ok()
}

fn parse_web_url(value: &str, label: &str) -> Result<Url> {
    let url = Url::parse(value.trim()).with_context(|| format!("Invalid {label} URL"))?;
    ensure!(public_transport(&url), "Unsupported {label} URL");
    Ok(url)
}

pub(crate) fn public_transport(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    public_host(url)
}

fn public_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return public_ipv4(ip);
    }
    if let Some(address) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        let Ok(ip) = address.parse::<std::net::Ipv6Addr>() else {
            return false;
        };
        return ip.to_ipv4_mapped().map_or_else(
            || {
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_unicast_link_local()
                    && !ip.is_unique_local()
                    && !ip.is_multicast()
            },
            public_ipv4,
        );
    }
    let host = host.trim_end_matches('.');
    host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local")
}

fn public_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

#[derive(Deserialize)]
struct SolderVersionsResponse {
    recommended: Option<String>,
    latest: Option<String>,
    builds: Vec<String>,
}

impl TryFrom<SolderVersionsResponse> for TechnicVersions {
    type Error = anyhow::Error;

    fn try_from(mut raw: SolderVersionsResponse) -> Result<Self> {
        for version in &raw.builds {
            validate_segment(version, "build version")?;
        }
        raw.builds.reverse();
        Ok(Self {
            recommended: raw.recommended.unwrap_or_default(),
            latest: raw.latest.unwrap_or_default(),
            builds: raw.builds,
        })
    }
}

#[derive(Deserialize)]
struct SolderBuildResponse {
    minecraft: Option<String>,
    mods: Vec<SolderModResponse>,
}

impl TryFrom<SolderBuildResponse> for SolderBuild {
    type Error = anyhow::Error;

    fn try_from(raw: SolderBuildResponse) -> Result<Self> {
        let mods = raw
            .mods
            .into_iter()
            .map(SolderMod::try_from)
            .collect::<Result<_>>()?;
        Ok(Self {
            minecraft_version: raw.minecraft.unwrap_or_default(),
            mods,
        })
    }
}

#[derive(Deserialize)]
struct SolderModResponse {
    name: String,
    version: Option<String>,
    url: String,
    md5: Option<String>,
    filesize: Option<u64>,
}

impl TryFrom<SolderModResponse> for SolderMod {
    type Error = anyhow::Error;

    fn try_from(raw: SolderModResponse) -> Result<Self> {
        ensure!(
            !raw.name.trim().is_empty(),
            "Technic Solder mod has no name"
        );
        Ok(Self {
            name: raw.name,
            version: raw.version.unwrap_or_default(),
            url: parse_web_url(&raw.url, "Technic Solder file")?,
            md5: nonempty(raw.md5.as_deref()).map(parse_md5).transpose()?,
            size: raw.filesize.filter(|size| *size > 0),
        })
    }
}

fn parse_md5(value: &str) -> Result<[u8; 16]> {
    ensure!(
        value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid MD5 in Technic Solder manifest"
    );
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_trending_text_and_direct_platform_requests() -> Result<()> {
        let platform = Url::parse(&platform_api())?;
        let (trending, direct) = search_request(&platform, " ", None)?;
        assert!(!direct);
        assert_eq!(
            trending.as_str(),
            "https://api.technicpack.net/trending?build=multimc"
        );

        let (search, direct) = search_request(&platform, "Hexxit & Friends", Some("id + a"))?;
        assert!(!direct);
        assert_eq!(
            search.as_str(),
            "https://api.technicpack.net/search?build=multimc&q=Hexxit+%26+Friends&cid=id+%2B+a"
        );

        for input in [
            "#hexxit",
            "http://api.technicpack.net/modpack/hexxit",
            "https://www.technicpack.net/api/modpack/hexxit?build=other",
        ] {
            let (detail, direct) = search_request(&platform, input, None)?;
            assert!(direct);
            assert_eq!(
                detail.as_str(),
                "https://api.technicpack.net/modpack/hexxit?build=multimc"
            );
        }
        assert!(search_request(&platform, "#invalid/pack", None).is_err());
        assert!(
            search_request(
                &platform,
                "https://creds@api.technicpack.net/modpack/hexxit",
                None
            )
            .is_err()
        );
        assert!(!search_request(&platform, "https://other.example/modpack/hexxit", None)?.1);
        Ok(())
    }

    #[test]
    fn reads_list_and_direct_search_metadata() -> Result<()> {
        let listed = parse_search(
            br#"{"modpacks":[
              {"slug":"vanilla","name":"Vanilla","iconUrl":null},
              {"slug":"hexxit","name":"Hexxit","iconUrl":"https://assets.example/hexxit.png"},
              {"slug":"quest-pack","name":"Quest Pack","iconUrl":null}
            ]}"#,
            false,
        )?;
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].slug, "hexxit");
        assert!(listed[0].logo.is_some());
        assert!(listed[1].logo.is_none());
        let direct = parse_search(
            br#"{"name":"hexxit","displayName":"Hexxit","icon":{"url":"https://assets.example/hexxit.png"}}"#,
            true,
        )?;
        assert_eq!(direct, listed[..1]);
        assert!(parse_search(br#"{"error":"Modpack does not exist"}"#, true)?.is_empty());
        assert!(parse_search(br#"{"modpacks":null}"#, false).is_err());
        Ok(())
    }

    #[test]
    fn distinguishes_solder_and_standalone_sources() -> Result<()> {
        let solder: PlatformPack = serde_json::from_str(
            r#"{
                "name":"hexxit",
                "displayName":"Hexxit",
                "user":"Technic",
                "description":"A pack",
                "platformUrl":"https://www.technicpack.net/modpack/hexxit",
                "minecraft":"1.4.7",
                "version":"1.0",
                "url":null,
                "solder":"http://solder.technicpack.net/api/"
            }"#,
        )?;
        let solder = solder.into_details("hexxit")?;
        assert_eq!(solder.current_version, "1.0");
        assert_eq!(solder.minecraft_version, "1.4.7");
        assert_eq!(solder.author, "Technic");
        assert!(solder.website.is_some());
        let TechnicSource::Solder(base) = solder.source else {
            panic!("Expected a Solder source")
        };
        let build = solder_endpoint(&base, &["modpack", "hexxit", "2.0 beta"])?;
        assert_eq!(
            build.as_str(),
            "https://solder.technicpack.net/api/modpack/hexxit/2.0%20beta"
        );

        let standalone: PlatformPack = serde_json::from_str(
            r#"{"name":"pack","displayName":"Pack","url":"https://packs.example/pack.zip","solder":"https://legacy.example/api"}"#,
        )?;
        assert!(matches!(
            standalone.into_details("pack")?.source,
            TechnicSource::Standalone(url) if url.as_str() == "https://packs.example/pack.zip"
        ));
        let wrong: PlatformPack = serde_json::from_str(
            r#"{"name":"different","displayName":"Pack","url":"https://packs.example/pack.zip"}"#,
        )?;
        assert!(wrong.into_details("pack").is_err());
        Ok(())
    }

    #[test]
    fn reads_solder_versions_and_build_files_in_provider_order() -> Result<()> {
        let versions: SolderVersionsResponse = serde_json::from_str(
            r#"{"recommended":"release","latest":"beta-2","builds":["alpha","release","beta-2"]}"#,
        )?;
        let versions: TechnicVersions = versions.try_into()?;
        assert_eq!(versions.builds, ["beta-2", "release", "alpha"]);
        assert_eq!(versions.recommended, "release");

        let build: SolderBuild = serde_json::from_str::<SolderBuildResponse>(
            r#"{"minecraft":"1.5.2","mods":[
                {"name":"core","url":"https://files.example/core.zip","version":"v1","filesize":12,"md5":"0123456789abcdeffedcba9876543210"},
                {"name":"other","url":"https://files.example/other.zip","md5":""}
            ]}"#,
        )?
        .try_into()?;
        assert_eq!(build.minecraft_version, "1.5.2");
        assert_eq!(build.mods[0].name, "core");
        assert_eq!(build.mods[0].version, "v1");
        assert_eq!(build.mods[0].size, Some(12));
        assert_eq!(
            build.mods[0].md5,
            Some([
                1, 35, 69, 103, 137, 171, 205, 239, 254, 220, 186, 152, 118, 84, 50, 16
            ])
        );
        assert_eq!(build.mods[1].name, "other");
        assert_eq!(build.mods[1].md5, None);
        assert!(parse_md5("invalid").is_err());
        Ok(())
    }

    #[test]
    fn rejects_unsupported_metadata_and_content_links() {
        for rejected in [
            "file:///c:/content.zip",
            "http://localhost:8000/packages",
            "http://127.0.0.1/packages",
            "http://169.254.169.254/packages",
            "http://[::ffff:192.168.1.2]/packages",
            "https://user:secret@mods.example/content.zip",
        ] {
            assert!(parse_web_url(rejected, "test link").is_err(), "{rejected}");
        }
    }

    #[test]
    #[ignore = "contacts only the public Technic Platform and Technic Solder metadata endpoints"]
    fn live_public_technic_metadata() -> Result<()> {
        let client = TechnicClient::new()?;
        assert!(!client.search("")?.is_empty());
        assert!(
            client
                .search("hexxit")?
                .iter()
                .any(|pack| pack.slug == "hexxit")
        );
        let direct = client.search("#hexxit")?;
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].slug, "hexxit");
        let details = client.details(&direct[0].slug)?;
        let TechnicSource::Solder(base) = details.source else {
            bail!("Hexxit no longer advertises a Solder source")
        };
        ensure!(
            base.scheme() == "https" && base.host_str() == Some("solder.technicpack.net"),
            "Hexxit no longer advertises the official public Solder service"
        );
        let versions = client.solder_versions(&base, &details.slug)?;
        assert!(versions.builds.contains(&versions.recommended));
        let build = client.solder_build(&base, &details.slug, &versions.recommended)?;
        assert!(!build.minecraft_version.is_empty());
        assert!(!build.mods.is_empty());
        assert!(build.mods.iter().any(|entry| entry.md5.is_some()));
        Ok(())
    }
}
