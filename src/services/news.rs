use anyhow::{Context, Result};
use regex::Regex;
use reqwest::Url;
use std::sync::LazyLock;

use crate::build_config::{APP_DISPLAY_NAME, PROJECT_REPOSITORY};

const NEWS_FEED_LIMIT: u64 = 4 * 1024 * 1024;

static ENTRY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<entry\b[^>]*>(.*?)</entry>").unwrap());
static ATOM_TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<title\b[^>]*>(.*?)</title>").unwrap());
static ATOM_LINK_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<link\b([^>]*)>").unwrap());
static ATTR_HREF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
static ATTR_REL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\brel\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
static ITEM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<item\b[^>]*>(.*?)</item>").unwrap());
static RSS_TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<title\b[^>]*>(.*?)</title>").unwrap());
static RSS_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<link\b[^>]*>(.*?)</link>").unwrap());
static ARTICLE_CONTENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<(content:encoded|content|summary|description)(?:\s[^>]*)?>(.*?)</(?:content:encoded|content|summary|description)>").unwrap()
});

#[derive(Debug, Clone)]
pub struct NewsItem {
    pub title: String,
    pub link: String,
    pub content: String,
}

pub struct NewsService {
    feed_url: String,
}

impl Default for NewsService {
    fn default() -> Self {
        let feed = crate::build_config::endpoints::news_feed();
        Self::new(&feed)
    }
}

impl NewsService {
    pub fn new(feed_url: &str) -> Self {
        Self {
            feed_url: feed_url.to_string(),
        }
    }

    /// Fetches the news feed and parses news items
    pub fn fetch_news(&self) -> Result<Vec<NewsItem>> {
        use crate::system::http_cache::{self, Family, CacheMode};
        http_cache::request(
            Family::Feed, crate::system::http::api_client()?.get(&self.feed_url), NEWS_FEED_LIMIT,
            CacheMode::Reuse(std::time::Duration::from_secs(900)), None,
            |response| http_cache::success(response).context("News feed server returned an error"),
            |bytes| {
                let text = std::str::from_utf8(bytes).context("Read news feed text")?;
                // An empty feed is valid, but an HTML error page must not become a fresh cache entry.
                let document = roxmltree::Document::parse(text).context("Read news feed XML")?;
                anyhow::ensure!(matches!(document.root_element().tag_name().name(), "feed" | "rss" | "RDF"), "Unexpected news feed document");
                Ok(parse_feed(text))
            },
        ).context("Failed to fetch news feed")
    }
}

/// Parses both Atom `<entry>` and RSS `<item>` feeds using robust regex
pub fn parse_feed(xml: &str) -> Vec<NewsItem> {
    let mut items = Vec::new();

    // Try Atom format (<entry>...</entry>)
    for cap in ENTRY_RE.captures_iter(xml) {
        let block = &cap[1];
        let title = ATOM_TITLE_RE
            .captures(block)
            .map(|c| clean_xml(&c[1]))
            .unwrap_or_default();
        let link = extract_atom_link(block)
            .unwrap_or_else(crate::build_config::endpoints::news_page);
        if !title.is_empty() {
            let title = release_headline(title, &link);
            items.push(NewsItem { title, link, content: article_content(block) });
        }
    }

    // If Atom produced no items, try standard RSS (<item>...</item>)
    if items.is_empty() {
        for cap in ITEM_RE.captures_iter(xml) {
            let block = &cap[1];
            let title = RSS_TITLE_RE
                .captures(block)
                .map(|c| clean_xml(&c[1]))
                .unwrap_or_default();
            let link = RSS_LINK_RE
                .captures(block)
                .map(|c| clean_xml(&c[1]))
                .filter(|url| is_http_or_https(url))
                .unwrap_or_else(crate::build_config::endpoints::news_page);
            if !title.is_empty() {
                items.push(NewsItem { title, link, content: article_content(block) });
            }
        }
    }

    items
}

fn article_content(entry: &str) -> String {
    let mut bodies = ARTICLE_CONTENT_RE.captures_iter(entry).filter_map(|capture| {
        let content = clean_xml(&capture[2]);
        (!content.is_empty()).then_some((capture[1].starts_with("content"), content))
    });
    let Some(first) = bodies.next() else { return String::new() };
    if first.0 { return first.1; }
    bodies
        .find(|(full, _)| *full)
        .map(|(_, body)| body)
        .unwrap_or(first.1)
}

fn release_headline(title: String, link: &str) -> String {
    let version = title.strip_prefix(['v', 'V']).unwrap_or(&title);
    let is_project_release = link
        .strip_prefix(PROJECT_REPOSITORY)
        .is_some_and(|path| path.starts_with("/releases/tag/"));
    if is_project_release && semver::Version::parse(version).is_ok() {
        format!("{APP_DISPLAY_NAME} {version} is available")
    } else {
        title
    }
}

fn extract_atom_link(block: &str) -> Option<String> {
    let mut no_rel = None;
    let mut fallback = None;
    for tag in ATOM_LINK_TAG_RE.captures_iter(block) {
        let attrs = &tag[1];
        let Some(href_cap) = ATTR_HREF_RE.captures(attrs) else {
            continue;
        };
        let raw_href = href_cap.get(1).or_else(|| href_cap.get(2))?.as_str();
        let href = clean_xml(raw_href);
        if !is_http_or_https(&href) {
            continue;
        }
        let rel = ATTR_REL_RE
            .captures(attrs)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| clean_xml(m.as_str()));
        match rel.as_deref().map(str::trim) {
            Some(rel) if rel.eq_ignore_ascii_case("alternate") => return Some(href),
            None | Some("") if no_rel.is_none() => no_rel = Some(href),
            Some(_) if fallback.is_none() => fallback = Some(href),
            _ => {}
        }
    }
    no_rel.or(fallback)
}

fn is_http_or_https(link: &str) -> bool {
    Url::parse(link)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

fn clean_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        if let Some(after_cdata) = rest.strip_prefix("<![CDATA[") {
            if let Some(end) = after_cdata.find("]]>") {
                out.push_str(&after_cdata[..end]);
                rest = &after_cdata[end + 3..];
            } else {
                rest = after_cdata;
            }
            continue;
        }
        if let Some(after_end) = rest.strip_prefix("]]>") {
            rest = after_end;
            continue;
        }
        if rest.starts_with('&') {
            if let Some((decoded, consumed)) = decode_entity(rest) {
                out.push(decoded);
                rest = &rest[consumed..];
            } else {
                out.push('&');
                rest = &rest[1..];
            }
            continue;
        }
        let next = rest.find(['&', '<', ']']).filter(|&idx| idx > 0);
        match next {
            Some(idx) => {
                out.push_str(&rest[..idx]);
                rest = &rest[idx..];
            }
            None => {
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    out.trim().to_string()
}

fn decode_entity(input: &str) -> Option<(char, usize)> {
    let after_amp = input.strip_prefix('&')?;
    let search_len = after_amp.len().min(16);
    let semi = after_amp.as_bytes()[..search_len]
        .iter()
        .position(|&byte| byte == b';')?;
    let entity = &after_amp[..semi];
    let ch = match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            (code != 0).then(|| char::from_u32(code)).flatten()?
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            (code != 0).then(|| char::from_u32(code)).flatten()?
        }
        _ => return None,
    };
    Some((ch, semi + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_retains_full_article_bodies_for_each_entry() {
        let items = parse_feed(r#"<feed>
            <entry><title>First</title><summary>Short</summary>
            <content type="html">&lt;p&gt;Full article &amp;amp; details&lt;/p&gt;</content></entry>
            <entry><title>Second</title><summary><![CDATA[Another article]]></summary></entry>
        </feed>"#);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].content, "<p>Full article &amp; details</p>");
        assert_eq!(items[1].content, "Another article");
    }

    #[test]
    fn parses_github_release_feed() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <title>Release notes from PrismLauncher-Rust</title>
          <entry>
            <link rel="alternate" type="text/html" href="https://github.com/Visagan2007/PrismLauncher-Rust/releases/tag/v0.5.1"/>
            <title>v0.5.1</title>
            <content type="html">&lt;p&gt;Release notes&lt;/p&gt;</content>
          </entry>
        </feed>"#;

        let items = parse_feed(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Prism Launcher (Rust) 0.5.1 is available");
        assert_eq!(
            items[0].link,
            "https://github.com/Visagan2007/PrismLauncher-Rust/releases/tag/v0.5.1"
        );
    }

    #[test]
    fn release_headline_preserves_custom_titles_and_other_projects() {
        let release_url = format!("{PROJECT_REPOSITORY}/releases/tag/v0.5.1");
        assert_eq!(
            release_headline("Maintenance release".into(), &release_url),
            "Maintenance release"
        );
        assert_eq!(
            release_headline(
                "v1.0.0".into(),
                "https://github.com/other/project/releases/tag/v1.0.0"
            ),
            "v1.0.0"
        );
    }

    #[test]
    fn parses_rss_feed() {
        let xml = r#"<rss version="2.0">
          <channel>
            <item>
              <title><![CDATA[Test Release]]></title>
              <link>https://prismlauncher.org/news/test</link>
              <pubDate>Mon, 01 Nov 2026 00:00:00 GMT</pubDate>
            </item>
          </channel>
        </rss>"#;

        let items = parse_feed(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Test Release");
        assert_eq!(items[0].link, "https://prismlauncher.org/news/test");
    }

    #[test]
    fn clean_xml_single_pass_prevents_double_unescaping_and_decodes_numeric_entities() {
        assert_eq!(
            clean_xml("  &amp;lt;script&amp;gt; &#39;hi&#39; &#x27;hex&#x27; &#x2019; &unknown;  "),
            "&lt;script&gt; 'hi' 'hex' \u{2019} &unknown;"
        );
        assert_eq!(clean_xml("<![CDATA[Literal & <tag>]]>"), "Literal & <tag>");
    }

    #[test]
    fn clean_xml_preserves_unicode_after_an_unknown_entity() {
        let title = "Release &unrecognizedX🙂 notes";
        assert_eq!(clean_xml(title), title);
    }

    #[test]
    fn parses_atom_feed_prefers_alternate_link_cleans_entities_and_validates_http() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <title>Alternate Preferred</title>
            <link rel="enclosure" href="https://example.com/file.zip"/>
            <link rel="self" href="https://example.com/api/1"/>
            <link rel="alternate" type="text/html" href="https://prismlauncher.org/news/post/?a=1&amp;b=2"/>
            <updated>2026-11-10T00:00:00Z</updated>
          </entry>
          <entry>
            <title>Missing Rel Beats Self</title>
            <link rel="self" href="https://example.com/api/2"/>
            <link href="https://prismlauncher.org/news/plain/"/>
            <updated>2026-11-11T00:00:00Z</updated>
          </entry>
          <entry>
            <title>Unsafe Link Rejected</title>
            <link rel="alternate" href="javascript:alert(1)"/>
            <updated>2026-11-12T00:00:00Z</updated>
          </entry>
        </feed>"#;

        let items = parse_feed(xml);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].link, "https://prismlauncher.org/news/post/?a=1&b=2");
        assert_eq!(items[1].link, "https://prismlauncher.org/news/plain/");
        assert_eq!(items[2].link, crate::build_config::endpoints::news_page());

        let rss = r#"<rss><channel><item><title>Bad RSS</title><link>ftp://example.com/x</link></item></channel></rss>"#;
        let rss_items = parse_feed(rss);
        assert_eq!(rss_items[0].link, crate::build_config::endpoints::news_page());
    }

    #[test]
    fn fetch_news_returns_error_on_http_4xx() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/feed.xml", listener.local_addr()?);
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                line.clear();
            }
            write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
            )
            .unwrap();
        });

        let err = NewsService::new(&url).fetch_news().unwrap_err();
        worker.join().unwrap();
        assert!(format!("{err:#}").contains("404"), "unexpected error: {err:#}");
        Ok(())
    }
}
