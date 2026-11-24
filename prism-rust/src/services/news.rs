use anyhow::{Context, Result};
use regex::Regex;
use std::sync::LazyLock;

pub const DEFAULT_NEWS_FEED: &str = "https://prismlauncher.org/feed/feed.xml";
pub const DEFAULT_NEWS_URL: &str = "https://prismlauncher.org/news/";

static ENTRY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<entry\b[^>]*>(.*?)</entry>").unwrap());
static ATOM_TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<title\b[^>]*>(.*?)</title>").unwrap());
static ATOM_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<link\b[^>]*\bhref=["']([^"']+)["']"#).unwrap());
static ATOM_DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<updated>(.*?)</updated>|<published>(.*?)</published>").unwrap());

static ITEM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<item\b[^>]*>(.*?)</item>").unwrap());
static RSS_TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<title\b[^>]*>(.*?)</title>").unwrap());
static RSS_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<link\b[^>]*>(.*?)</link>").unwrap());
static RSS_DATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<pubDate\b[^>]*>(.*?)</pubDate>").unwrap());

#[derive(Debug, Clone)]
pub struct NewsItem {
    pub title: String,
    pub link: String,
    pub date: String,
}

pub struct NewsService {
    feed_url: String,
    client: reqwest::blocking::Client,
}

impl Default for NewsService {
    fn default() -> Self {
        let feed = crate::build_config::endpoints::news_feed();
        Self::new(&feed)
    }
}

impl NewsService {
    pub fn new(feed_url: &str) -> Self {
        let client = reqwest::blocking::Client::builder()
            .user_agent(crate::build_config::user_agent())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            feed_url: feed_url.to_string(),
            client,
        }
    }

    /// Fetches the news feed and parses news items
    pub fn fetch_news(&self) -> Result<Vec<NewsItem>> {
        let text = self
            .client
            .get(&self.feed_url)
            .send()
            .context("Failed to fetch news feed")?
            .text()
            .context("Failed to read news feed response body")?;

        Ok(parse_feed(&text))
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
        let link = ATOM_LINK_RE
            .captures(block)
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| crate::build_config::endpoints::news_page());
        let date = ATOM_DATE_RE
            .captures(block)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str().split('T').next().unwrap_or(m.as_str()).to_string())
            .unwrap_or_default();

        if !title.is_empty() {
            items.push(NewsItem { title, link, date });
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
                .unwrap_or_else(|| crate::build_config::endpoints::news_page());
            let date = RSS_DATE_RE
                .captures(block)
                .map(|c| clean_xml(&c[1]))
                .unwrap_or_default();

            if !title.is_empty() {
                items.push(NewsItem { title, link, date });
            }
        }
    }

    items
}

fn clean_xml(raw: &str) -> String {
    let unescaped = raw
        .replace("<![CDATA[", "")
        .replace("]]>", "")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    unescaped.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_atom_feed() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <title>Prism Launcher</title>
          <entry>
            <title>Prism Launcher 11.1.1 Released</title>
            <link href="https://prismlauncher.org/news/release-11-1-1/"/>
            <updated>2026-11-10T00:00:00Z</updated>
          </entry>
        </feed>"#;

        let items = parse_feed(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Prism Launcher 11.1.1 Released");
        assert_eq!(items[0].link, "https://prismlauncher.org/news/release-11-1-1/");
        assert_eq!(items[0].date, "2026-11-10");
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
}
