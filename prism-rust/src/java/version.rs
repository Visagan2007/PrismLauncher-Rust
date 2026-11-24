use regex::Regex;
use std::{cmp::Ordering, sync::LazyLock};

static LEGACY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"1\.(?<major>[0-9]+)(\.(?<minor>[0-9]+))?(_(?<security>[0-9]+)?)?(-(?<prerelease>[a-zA-Z0-9]+))?")
        .expect("valid legacy Java version pattern")
});
static MODERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<major>[0-9]+)(\.(?<minor>[0-9]+))?(\.(?<security>[0-9]+))?(-(?<prerelease>[a-zA-Z0-9]+))?")
        .expect("valid modern Java version pattern")
});

#[derive(Clone, Debug)]
pub(crate) struct JavaVersion {
    text: String,
    numbers: Option<[u32; 3]>,
    prerelease: Option<String>,
}

impl JavaVersion {
    pub(crate) fn parse(text: &str) -> Self {
        let pattern = if text.starts_with("1.") {
            &*LEGACY
        } else {
            &*MODERN
        };
        let captures = pattern.captures(text);
        let numbers = captures.as_ref().map(|capture| {
            ["major", "minor", "security"].map(|name| {
                capture
                    .name(name)
                    .and_then(|part| part.as_str().parse::<i32>().ok())
                    .unwrap_or_default() as u32
            })
        });
        let prerelease = captures
            .and_then(|capture| capture.name("prerelease"))
            .map(|part| part.as_str().to_owned());
        Self {
            text: text.to_owned(),
            numbers,
            prerelease,
        }
    }

    pub(crate) fn major(&self) -> u32 {
        self.numbers.map_or(0, |numbers| numbers[0])
    }

    pub(crate) fn is_parseable(&self) -> bool {
        self.numbers.is_some()
    }

    #[cfg(test)]
    fn requires_perm_gen(&self) -> bool {
        !self.is_parseable() || self.major() < 8
    }

    pub(crate) fn compare(&self, other: &Self) -> Ordering {
        match (self.numbers, other.numbers) {
            (Some(left), Some(right)) => {
                left.cmp(&right)
                    .then_with(|| match (&self.prerelease, &other.prerelease) {
                        (Some(left), Some(right)) => natural_compare(left, right),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        (None, None) => Ordering::Equal,
                    })
            }
            _ => natural_compare(&self.text, &other.text),
        }
    }
}

fn natural_compare(mut left: &str, mut right: &str) -> Ordering {
    let original = (left, right);
    loop {
        left = left.trim_start();
        right = right.trim_start();
        let (Some(a), Some(b)) = (left.chars().next(), right.chars().next()) else {
            return left
                .is_empty()
                .cmp(&right.is_empty())
                .reverse()
                .then_with(|| original.0.cmp(original.1));
        };
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
            let a_end = digits(left);
            let b_end = digits(right);
            let a_number = left[..a_end].trim_start_matches('0');
            let b_number = right[..b_end].trim_start_matches('0');
            let order = a_number
                .len()
                .cmp(&b_number.len())
                .then_with(|| a_number.cmp(b_number));
            if order != Ordering::Equal {
                return order;
            }
            left = &left[a_end..];
            right = &right[b_end..];
        } else {
            let order = a.cmp(&b);
            if order != Ordering::Equal {
                return order;
            }
            left = &left[a.len_utf8()..];
            right = &right[b.len_utf8()..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::{Equal, Greater, Less};

    #[test]
    fn parses_upstream_version_formats_and_keeps_the_original_text() {
        for (text, numbers, prerelease) in [
            ("1.6.0_33", [6, 0, 33], None),
            ("1.9.0_1-ea", [9, 0, 1], Some("ea")),
            ("9", [9, 0, 0], None),
            ("9.1", [9, 1, 0], None),
            ("9.0.1", [9, 0, 1], None),
            ("9-ea", [9, 0, 0], Some("ea")),
            ("9.0.1-ea", [9, 0, 1], Some("ea")),
            ("21.0.5+11-LTS", [21, 0, 5], None),
            ("21.0.5.1", [21, 0, 5], None),
            ("jdk-21", [21, 0, 0], None),
            ("2147483648", [0, 0, 0], None),
        ] {
            let parsed = JavaVersion::parse(text);
            assert_eq!(parsed.text, text);
            assert_eq!(parsed.numbers, Some(numbers), "{text}");
            assert_eq!(parsed.prerelease.as_deref(), prerelease, "{text}");
        }
        assert!(!JavaVersion::parse("Unknown").is_parseable());
    }

    #[test]
    fn orders_versions_like_the_upstream_fixtures() {
        for (left, right, order) in [
            ("1.6.0_33", "6.0.33", Equal),
            ("1.5.0_33", "1.6.0_33", Less),
            ("9", "9.0.1", Less),
            ("9.0.1", "9", Greater),
            ("9.1", "9.0.1", Greater),
            ("9.0.1", "9.1", Less),
            ("9.1", "9", Greater),
            ("9", "9.1", Less),
            ("9", "9.0", Equal),
            ("9", "9.0.0", Equal),
            ("9.0", "9.0.0", Equal),
            ("9-ea", "9", Less),
            ("9", "9.0.1-ea", Less),
            ("9.0.1-ea", "9", Greater),
            ("9-1", "9-1", Equal),
            ("9-1", "9-2", Less),
            ("9-5", "9-20", Less),
            ("9-rc1", "9-rc2", Less),
            ("9-rc5", "9-rc20", Less),
            ("9-rc", "9-rc2", Less),
            ("9-ea", "9-rc", Less),
            ("9-rc02", "9-rc2", Less),
            ("Unknown", "Unknown", Equal),
        ] {
            assert_eq!(
                JavaVersion::parse(left).compare(&JavaVersion::parse(right)),
                order,
                "{left} vs {right}"
            );
        }
    }

    #[test]
    fn identifies_legacy_perm_gen_versions_like_upstream() {
        for (text, perm_gen) in [
            ("1.6.0_33", true),
            ("1.7.0_60", true),
            ("1.8.0_22", false),
            ("9-ea", false),
            ("9.2.4", false),
            ("Unknown", true),
        ] {
            let parsed = JavaVersion::parse(text);
            assert_eq!(parsed.requires_perm_gen(), perm_gen, "{text}");
        }
    }
}
