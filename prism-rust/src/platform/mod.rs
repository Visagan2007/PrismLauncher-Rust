pub mod atlauncher;
pub mod curseforge;
pub mod ftb;
pub mod ftb_legacy;
pub mod mod_meta;
pub mod modrinth;
pub mod technic;

use std::cmp::Ordering;
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use reqwest::{Url, header};

const MAX_ICON_DIMENSION: u32 = 1024;
const MAX_ICON_ALLOC_BYTES: u64 = 16 * 1024 * 1024;

/// Decodes pack artwork bytes using a strict format allowlist and image memory limits.
pub(crate) fn decode_icon(bytes: &[u8], allowed: &[ImageFormat], label: &str) -> Result<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        reader
            .format()
            .is_some_and(|format| allowed.contains(&format)),
        "Unsupported {label} format"
    );
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ICON_DIMENSION);
    limits.max_image_height = Some(MAX_ICON_DIMENSION);
    limits.max_alloc = Some(MAX_ICON_ALLOC_BYTES);
    reader.limits(limits);
    Ok(reader
        .decode()
        .with_context(|| format!("Decode {label}"))?
        .into_rgba8())
}

/// Natural numeric and case-insensitive ASCII string comparison for modpack catalogs.
pub(crate) fn natural_compare(mut left: &str, mut right: &str) -> Ordering {
    let names = (left, right);
    loop {
        left = left.trim_start();
        right = right.trim_start();
        let (left_char, right_char) = match (left.chars().next(), right.chars().next()) {
            (Some(left_char), Some(right_char)) => (left_char, right_char),
            (left_char, right_char) => {
                return left_char
                    .cmp(&right_char)
                    .then_with(|| names.0.cmp(names.1));
            }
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
            let order = left_char
                .to_ascii_lowercase()
                .cmp(&right_char.to_ascii_lowercase());
            if order != Ordering::Equal {
                return order;
            }
            left = &left[left_char.len_utf8()..];
            right = &right[right_char.len_utf8()..];
        }
    }
}

/// Compares Minecraft game version strings using upstream-style suffix precedence.
pub(crate) fn compare_game_versions(left: &str, right: &str) -> Ordering {
    let left = left.split('+').next().unwrap_or_default();
    let right = right.split('+').next().unwrap_or_default();
    let (left_core, left_suffix) = left.split_once(['-', ' ']).unwrap_or((left, ""));
    let (right_core, right_suffix) = right.split_once(['-', ' ']).unwrap_or((right, ""));
    natural_compare(left_core, right_core)
        .then_with(|| left_suffix.is_empty().cmp(&right_suffix.is_empty()))
        .then_with(|| natural_compare(left_suffix, right_suffix))
}

/// Parses an integer-second `Retry-After` HTTP header value.
pub(crate) fn parse_retry_after(headers: &header::HeaderMap) -> Option<u64> {
    headers
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.trim().parse::<u64>().ok())
}

/// Returns true only for globally routable public IPv4 addresses.
pub(crate) fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_this_network = a == 0;
    let is_benchmark = a == 198 && (18..=19).contains(&b);
    let is_doc_or_reserved = (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 240;
    !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !is_cgnat
        && !is_this_network
        && !is_benchmark
        && !is_doc_or_reserved
}

/// Returns true only for globally routable public IPv4 or IPv6 addresses.
pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ipv4(mapped);
            }
            is_public_ipv6(v6)
        }
    }
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let link_local = (segments[0] & 0xffc0) == 0xfe80;
    let doc = segments[0] == 0x2001 && segments[1] == 0x0db8;
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !unique_local && !link_local && !doc
}

/// Returns true if the URL's host is a valid external domain or public IP address.
pub(crate) fn is_public_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.');
    if host.eq_ignore_ascii_case("localhost") {
        return false;
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    let lower = host.to_ascii_lowercase();
    lower.contains('.') && !lower.ends_with(".localhost") && !lower.ends_with(".local")
}

/// Checks whether a filename or path component collides with a reserved Windows device name.
pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            let mut chars = suffix.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ip_and_host_block_internal_and_mapped_addresses() {
        for blocked in [
            "http://localhost/x",
            "https://localhost./x",
            "https://foo.localhost/x",
            "https://service.local/x",
            "https://10.0.0.1/x",
            "https://100.64.0.1/x",
            "https://169.254.169.254/latest/meta-data",
            "https://192.168.1.50/x",
            "https://0.1.2.3/x",
            "https://[::1]/x",
            "https://[::ffff:127.0.0.1]/x",
            "https://[fc00::1]/x",
            "https://[fe80::1]/x",
        ] {
            let url = Url::parse(blocked).unwrap();
            assert!(!is_public_host(&url), "expected {blocked} to be blocked");
        }
        for allowed in ["https://cdn.modrinth.com/a", "https://1.1.1.1/dns-query"] {
            let url = Url::parse(allowed).unwrap();
            assert!(is_public_host(&url), "expected {allowed} to be allowed");
        }
    }

    #[test]
    fn natural_compare_sorts_case_insensitively_with_numbers() {
        let mut names = ["alpha 10", "Alpha 2", "beta 1", "ALPHA 1"];
        names.sort_by(|a, b| natural_compare(a, b));
        assert_eq!(names, ["ALPHA 1", "Alpha 2", "alpha 10", "beta 1"]);
    }

    #[test]
    fn detects_windows_reserved_device_names() {
        for reserved in ["CON", "nul.txt", "conin$.jar", "CLOCK$", "COM1.zip", "LPT³", "COM²"] {
            assert!(is_windows_reserved_name(reserved), "{reserved}");
        }
        for normal in ["sodium.jar", "comfort.jar", "clock.jar"] {
            assert!(!is_windows_reserved_name(normal), "{normal}");
        }
    }
}
