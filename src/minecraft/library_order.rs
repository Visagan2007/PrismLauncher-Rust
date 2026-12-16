use std::cmp::Ordering;
use std::collections::{HashMap, hash_map::Entry};

#[derive(Clone, Copy)]
pub(super) enum LibraryKind {
    Regular,
    Native,
}

pub(super) struct LibraryOrder<T> {
    pub(super) regular: Vec<T>,
    pub(super) native: Vec<T>,
}

#[derive(Eq, Hash, PartialEq)]
struct Identity<'a> {
    group: &'a str,
    artifact: &'a str,
    classifier: Option<&'a str>,
}

/// Merge active libraries in component order, following Prism's LaunchProfile.
/// The earliest matching entry owns the slot, even if a later release wins it.
/// Invalid coordinates remain independent for the caller's metadata validation.
pub(super) fn ordered_libraries<'a, T>(
    candidates: impl IntoIterator<Item = (&'a str, LibraryKind, T)>,
) -> LibraryOrder<T> {
    let mut ordered = LibraryOrder {
        regular: Vec::new(),
        native: Vec::new(),
    };
    let mut regular_slots = HashMap::new();
    let mut native_slots = HashMap::new();
    for (coordinate, kind, candidate) in candidates {
        let (slots, libraries) = match kind {
            LibraryKind::Regular => (&mut regular_slots, &mut ordered.regular),
            LibraryKind::Native => (&mut native_slots, &mut ordered.native),
        };
        let Some((identity, version)) = parse_coordinate(coordinate) else {
            libraries.push(candidate);
            continue;
        };
        match slots.entry(identity) {
            Entry::Vacant(slot) => {
                slot.insert((libraries.len(), version));
                libraries.push(candidate);
            }
            Entry::Occupied(mut slot) => {
                let (index, current_version) = slot.get_mut();
                if compare_versions(version, current_version).is_gt() {
                    libraries[*index] = candidate;
                    *current_version = version;
                }
            }
        }
    }
    ordered
}

fn parse_coordinate(coordinate: &str) -> Option<(Identity<'_>, &str)> {
    // GradleSpecifier accepts an extension, but matchName ignores it.
    let (coordinate, extension) = coordinate
        .split_once('@')
        .map_or((coordinate, None), |(name, extension)| {
            (name, Some(extension))
        });
    if extension.is_some_and(|extension| extension.is_empty() || extension.contains([':', '@'])) {
        return None;
    }
    let mut parts = coordinate.split(':');
    let group = parts.next()?;
    let artifact = parts.next()?;
    let version = parts.next()?;
    let classifier = parts.next();
    if group.is_empty()
        || artifact.is_empty()
        || version.is_empty()
        || classifier == Some("")
        || parts.next().is_some()
    {
        return None;
    }
    Some((
        Identity {
            group,
            artifact,
            classifier,
        },
        version,
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum SectionKind {
    Numeric,
    Text,
    PreRelease,
}

struct Section<'a> {
    kind: SectionKind,
    value: &'a [u16],
}

struct VersionSections<'a>(&'a [u16]);

impl<'a> Iterator for VersionSections<'a> {
    type Item = Section<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        const PLUS: u16 = b'+' as u16;
        const DASH: u16 = b'-' as u16;
        const SPACE: u16 = b' ' as u16;
        let first = *self.0.first()?;
        let (kind, prefix) = match first {
            PLUS => return None,
            DASH | SPACE => {
                let prerelease = self.0.get(1).is_some_and(|&next| !is_digit(next));
                (
                    if prerelease {
                        SectionKind::PreRelease
                    } else {
                        SectionKind::Text
                    },
                    1,
                )
            }
            digit if is_digit(digit) => (SectionKind::Numeric, 0),
            _ => (SectionKind::Text, 0),
        };
        let length = prefix
            + self.0[prefix..]
                .iter()
                .take_while(|&&unit| {
                    unit != PLUS
                        && (unit != DASH || kind == SectionKind::PreRelease)
                        && (is_digit(unit) == (kind == SectionKind::Numeric))
                })
                .count();
        let (value, remaining) = self.0.split_at(length);
        self.0 = remaining;
        let value = if kind == SectionKind::Numeric {
            let zeros = value
                .iter()
                .take_while(|&&unit| unit == b'0' as u16)
                .count();
            &value[zeros..]
        } else {
            value
        };
        Some(Section { kind, value })
    }
}

fn is_digit(unit: u16) -> bool {
    // QChar::isDigit uses the Unicode decimal-digit category on a UTF-16 code
    // unit. Each decimal-digit range in the BMP contains ten consecutive digits.
    const ZEROES: &[u16] = &[
        0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66,
        0x0ce6, 0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946,
        0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0,
        0xa9f0, 0xaa50, 0xabf0, 0xff10,
    ];
    if unit < 0x0080 {
        return (b'0' as u16..=b'9' as u16).contains(&unit);
    }
    let index = ZEROES.partition_point(|&zero| zero <= unit);
    index != 0 && unit - ZEROES[index - 1] < 10
}

enum Utf16Buffer {
    Stack([u16; 64], usize),
    Heap(Vec<u16>),
}

impl Utf16Buffer {
    fn from_str(text: &str) -> Self {
        let mut stack = [0_u16; 64];
        let mut count = 0;
        let mut iter = text.encode_utf16();
        while let Some(unit) = iter.next() {
            if count < stack.len() {
                stack[count] = unit;
                count += 1;
            } else {
                let mut heap = Vec::with_capacity(stack.len() + 16);
                heap.extend_from_slice(&stack);
                heap.push(unit);
                heap.extend(iter);
                return Self::Heap(heap);
            }
        }
        Self::Stack(stack, count)
    }

    fn as_slice(&self) -> &[u16] {
        match self {
            Self::Stack(buf, len) => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}

/// Compare using the same FlexVer variant as Prism's Version class.
pub(super) fn compare_versions(left: &str, right: &str) -> Ordering {
    let left_buf = Utf16Buffer::from_str(left);
    let right_buf = Utf16Buffer::from_str(right);
    let mut left = VersionSections(left_buf.as_slice());
    let mut right = VersionSections(right_buf.as_slice());
    loop {
        let ordering = match (left.next(), right.next()) {
            (Some(left), Some(right)) => {
                if left.kind == SectionKind::Numeric && right.kind == SectionKind::Numeric {
                    left.value
                        .len()
                        .cmp(&right.value.len())
                        .then_with(|| left.value.cmp(right.value))
                } else {
                    left.value.cmp(right.value)
                }
            }
            (Some(left), None) if left.kind == SectionKind::PreRelease => return Ordering::Less,
            (None, Some(right)) if right.kind == SectionKind::PreRelease => {
                return Ordering::Greater;
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        };
        if !ordering.is_eq() {
            return ordering;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LibraryKind::{Native, Regular};

    #[test]
    fn compares_prism_version_sections() {
        for (lower, higher) in [
            ("2", "10"),
            ("1.02", "1.2.0"),
            ("1.9", "1.10"),
            ("1.20 Pre-Release 1", "1.20-pre1"),
            ("1.20-pre1", "1.20"),
            ("1.20", "1.20-2"),
            ("1.20-rc2", "1.20-rc10"),
            ("-a!", "-a-"),
            ("1.0.0_01", "1.0.1"),
            ("14w16a", "18w40b"),
            ("1.99999999999999999999999", "1.100000000000000000000000"),
            ("1.٢", "1.١٠"),
            ("1.𝟘", "1.\u{e000}"),
        ] {
            assert_eq!(
                compare_versions(lower, higher),
                Ordering::Less,
                "{lower} vs {higher}"
            );
            assert_eq!(
                compare_versions(higher, lower),
                Ordering::Greater,
                "{higher} vs {lower}"
            );
        }
        for (left, right) in [
            ("1.0.01", "1.0.1+installer"),
            ("", "+metadata"),
            ("0", "000"),
        ] {
            assert_eq!(
                compare_versions(left, right),
                Ordering::Equal,
                "{left} vs {right}"
            );
        }
    }

    #[test]
    fn highest_version_keeps_the_first_slot_and_kind() {
        let result = ordered_libraries([
            ("group:artifact:1.2", Regular, "base"),
            ("group:separate:1", Regular, "stays second"),
            ("group:artifact:1.9", Native, "base native"),
            ("group:artifact:1.2:windows", Regular, "classifier"),
            ("Group:artifact:1.3", Regular, "case-sensitive group"),
            ("group:artifact:1.10@jar", Regular, "higher"),
            ("group:separate:01+build", Regular, "equivalent version"),
            ("group:artifact:2-rc1", Regular, "newer branch"),
            ("group:artifact:1.99", Regular, "older branch"),
            ("group:artifact:3:linux", Native, "second native"),
            ("group:artifact:2", Native, "higher native"),
            (
                "group:artifact:3:windows@jar.pack.xz",
                Regular,
                "higher classifier",
            ),
            ("loader:extension:0.11", Regular, "loader only"),
        ]);
        assert_eq!(
            result.regular,
            [
                "newer branch",
                "stays second",
                "higher classifier",
                "case-sensitive group",
                "loader only"
            ]
        );
        assert_eq!(result.native, ["higher native", "second native"]);
    }

    #[test]
    fn invalid_coordinates_cannot_shadow_valid_libraries() {
        for invalid in [
            "",
            "a:b",
            "a:b:",
            "a:b:c:",
            "a:b:c:d:e",
            "a:b:c@",
            "a:b:c@jar:extra",
            "a:b:c@jar@zip",
        ] {
            assert!(parse_coordinate(invalid).is_none(), "accepted {invalid}");
        }
        let result = ordered_libraries([
            ("group:lib:1", Regular, "valid"),
            ("group:lib:", Regular, "invalid"),
            ("group:lib:", Regular, "another invalid"),
        ]);
        assert_eq!(result.regular, ["valid", "invalid", "another invalid"]);
    }
}
