use anyhow::{Context, Result, bail, ensure};

const MAX_DEPTH: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Tag {
    End = 0,
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
    ByteArray,
    String,
    List,
    Compound,
    IntArray,
    LongArray,
}

impl Tag {
    const TYPES: [Self; 13] = [
        Self::End,
        Self::Byte,
        Self::Short,
        Self::Int,
        Self::Long,
        Self::Float,
        Self::Double,
        Self::ByteArray,
        Self::String,
        Self::List,
        Self::Compound,
        Self::IntArray,
        Self::LongArray,
    ];

    fn primitive_width(self) -> Option<usize> {
        match self {
            Self::Byte => Some(1),
            Self::Short => Some(2),
            Self::Int | Self::Float => Some(4),
            Self::Long | Self::Double => Some(8),
            _ => None,
        }
    }
}

pub(super) struct LevelData {
    pub(super) name: Option<String>,
    pub(super) last_played: Option<i64>,
    pub(super) game_type: Option<i32>,
    pub(super) seed: i64,
    pub(super) hardcore: bool,
    pub(super) cheats: bool,
}

pub(super) fn read_level_data(bytes: &[u8]) -> Result<LevelData> {
    read_root_compound(bytes, "Data", Reader::level_data)
}

pub(super) fn read_world_gen_seed(bytes: &[u8]) -> Result<Option<i64>> {
    read_root_compound(bytes, "data", |reader| reader.seed(2))
}

fn read_root_compound<'a, T>(
    bytes: &'a [u8],
    field: &str,
    read: impl Fn(&mut Reader<'a>) -> Result<T>,
) -> Result<T> {
    let mut reader = Reader(bytes);
    ensure!(
        reader.tag()? == Tag::Compound && reader.string()?.is_empty(),
        "Expected an unnamed root NBT compound"
    );

    let mut data = None;
    while let Some((tag, name)) = reader.named_tag()? {
        if name == field.as_bytes() && data.is_none() {
            ensure!(tag == Tag::Compound, "Expected an NBT {field} compound");
            data = Some(read(&mut reader)?);
        } else {
            reader.skip(tag, 1)?;
        }
    }
    data.with_context(|| format!("Missing NBT {field} compound"))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn level_data(&mut self) -> Result<LevelData> {
        let field_names: [&[u8]; 7] = [
            b"LevelName",
            b"LastPlayed",
            b"GameType",
            b"hardcore",
            b"allowCommands",
            b"WorldGenSettings",
            b"RandomSeed",
        ];
        let mut fields = [None; 7];
        while let Some((tag, name)) = self.named_tag()? {
            let before = self.0;
            self.skip(tag, 2)?;
            if let Some(index) = field_names.iter().position(|field| *field == name) {
                // libnbt++ retains the first value for a duplicate compound key.
                fields[index].get_or_insert((tag, &before[..before.len() - self.0.len()]));
            }
        }
        let [
            name,
            last_played,
            game_type,
            hardcore,
            cheats,
            world_gen,
            legacy_seed,
        ] = fields;
        let name = typed(name, Tag::String)
            .map(|mut reader| {
                reader
                    .string()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            })
            .transpose()?;
        let last_played = typed(last_played, Tag::Long)
            .map(|mut reader| reader.bytes().map(i64::from_be_bytes))
            .transpose()?;
        let game_type = typed(game_type, Tag::Int)
            .map(|mut reader| reader.bytes().map(i32::from_be_bytes))
            .transpose()?;
        let modern_seed = typed(world_gen, Tag::Compound)
            .map(|mut reader| reader.seed(3))
            .transpose()?
            .flatten();
        let legacy_seed = typed(legacy_seed, Tag::Long)
            .map(|mut reader| reader.bytes().map(i64::from_be_bytes))
            .transpose()?;

        Ok(LevelData {
            name,
            last_played,
            game_type,
            seed: modern_seed.or(legacy_seed).unwrap_or_default(),
            hardcore: byte_flag(hardcore)?,
            cheats: byte_flag(cheats)?,
        })
    }

    fn seed(&mut self, depth: usize) -> Result<Option<i64>> {
        let mut found = false;
        let mut seed = None;
        while let Some((tag, name)) = self.named_tag()? {
            if !found && name == b"seed" {
                found = true;
                if tag == Tag::Long {
                    seed = Some(i64::from_be_bytes(self.bytes()?));
                    continue;
                }
            }
            self.skip(tag, depth)?;
        }
        Ok(seed)
    }

    fn tag(&mut self) -> Result<Tag> {
        let [id] = self.bytes()?;
        Tag::TYPES
            .get(usize::from(id))
            .copied()
            .with_context(|| format!("Invalid NBT tag type {id}"))
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let length = usize::from(u16::from_be_bytes(self.bytes()?));
        self.take(length)
    }

    fn named_tag(&mut self) -> Result<Option<(Tag, &'a [u8])>> {
        let tag = self.tag()?;
        if tag == Tag::End {
            return Ok(None);
        }
        Ok(Some((tag, self.string()?)))
    }

    fn skip(&mut self, tag: Tag, depth: usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "NBT is nested too deeply");
        if let Some(width) = tag.primitive_width() {
            self.take(width)?;
            return Ok(());
        }

        match tag {
            Tag::String => {
                self.string()?;
            }
            Tag::Compound => {
                while let Some((child, _)) = self.named_tag()? {
                    self.skip(child, depth + 1)?;
                }
            }
            Tag::List => {
                let element = self.tag()?;
                let count = self.count()?;
                // The upstream NBT reader treats an End-typed list as empty.
                if element != Tag::End && count > 0 {
                    if let Some(width) = element.primitive_width() {
                        ensure!(depth < MAX_DEPTH, "NBT is nested too deeply");
                        self.skip_array(count, width)?;
                    } else {
                        ensure!(count <= self.0.len(), "Truncated NBT list");
                        for _ in 0..count {
                            self.skip(element, depth + 1)?;
                        }
                    }
                }
            }
            Tag::ByteArray | Tag::IntArray | Tag::LongArray => {
                let width = match tag {
                    Tag::ByteArray => 1,
                    Tag::IntArray => 4,
                    _ => 8,
                };
                let count = self.count()?;
                self.skip_array(count, width)?;
            }
            _ => bail!("Unexpected NBT tag {tag:?}"),
        }
        Ok(())
    }

    fn count(&mut self) -> Result<usize> {
        usize::try_from(i32::from_be_bytes(self.bytes()?)).context("Negative NBT collection length")
    }

    fn skip_array(&mut self, count: usize, width: usize) -> Result<()> {
        let length = count.checked_mul(width).context("NBT array is too large")?;
        self.take(length)?;
        Ok(())
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into()?)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (prefix, rest) = self
            .0
            .split_at_checked(length)
            .context("Truncated NBT tag")?;
        self.0 = rest;
        Ok(prefix)
    }
}

fn typed(field: Option<(Tag, &[u8])>, expected: Tag) -> Option<Reader<'_>> {
    field
        .filter(|(tag, _)| *tag == expected)
        .map(|(_, payload)| Reader(payload))
}

fn byte_flag(field: Option<(Tag, &[u8])>) -> Result<bool> {
    match typed(field, Tag::Byte) {
        Some(mut reader) => {
            let [value] = reader.bytes()?;
            Ok(value != 0)
        }
        None => Ok(false),
    }
}

/// Rewrites `Data.LevelName` inside uncompressed `level.dat` NBT while preserving all other tags verbatim.
pub(super) fn rewrite_level_name(bytes: &[u8], new_name: &str) -> Result<Vec<u8>> {
    ensure!(
        new_name.len() <= usize::from(u16::MAX),
        "World name exceeds maximum NBT string length"
    );
    let mut reader = Reader(bytes);
    ensure!(
        reader.tag()? == Tag::Compound && reader.string()?.is_empty(),
        "Expected an unnamed root NBT compound"
    );

    let mut data_bounds = None;
    while let Some((tag, name)) = reader.named_tag()? {
        if name == b"Data" && data_bounds.is_none() {
            ensure!(tag == Tag::Compound, "Expected an NBT Data compound");
            let data_start = bytes.len() - reader.0.len();
            reader.skip(Tag::Compound, 1)?;
            let data_end = bytes.len() - reader.0.len();
            data_bounds = Some((data_start, data_end));
        } else {
            reader.skip(tag, 1)?;
        }
    }
    let (data_start, data_end) = data_bounds.context("Missing NBT Data compound")?;

    let mut out = Vec::with_capacity(bytes.len() + new_name.len() + 16);
    out.extend_from_slice(&bytes[..data_start]);

    // Walk direct children inside `Data` (between data_start and trailing Tag::End at data_end - 1).
    let mut inner = Reader(&bytes[data_start..data_end]);
    let mut wrote_name = false;
    while let Some((tag, name)) = inner.named_tag()? {
        let entry_start = data_start + (&bytes[data_start..data_end].len() - inner.0.len())
            - (1 + 2 + name.len());
        inner.skip(tag, 2)?;
        let entry_end = data_start + (&bytes[data_start..data_end].len() - inner.0.len());
        if name == b"LevelName" {
            if !wrote_name {
                write_string_tag(&mut out, "LevelName", new_name);
                wrote_name = true;
            }
        } else {
            out.extend_from_slice(&bytes[entry_start..entry_end]);
        }
    }
    if !wrote_name {
        write_string_tag(&mut out, "LevelName", new_name);
    }
    out.push(Tag::End as u8);
    out.extend_from_slice(&bytes[data_end..]);
    Ok(out)
}

fn write_string_tag(buf: &mut Vec<u8>, key: &str, value: &str) {
    buf.push(Tag::String as u8);
    buf.extend_from_slice(&(key.len() as u16).to_be_bytes());
    buf.extend_from_slice(key.as_bytes());
    buf.extend_from_slice(&(value.len() as u16).to_be_bytes());
    buf.extend_from_slice(value.as_bytes());
}
