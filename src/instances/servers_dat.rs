//! Reader and writer for Minecraft's uncompressed binary NBT `servers.dat`.

use std::{
    borrow::Cow,
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use tempfile::NamedTempFile;

const TAG_END: u8 = 0;
const TAG_BYTE: u8 = 1;
const TAG_SHORT: u8 = 2;
const TAG_INT: u8 = 3;
const TAG_LONG: u8 = 4;
const TAG_FLOAT: u8 = 5;
const TAG_DOUBLE: u8 = 6;
const TAG_BYTE_ARRAY: u8 = 7;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;
const TAG_INT_ARRAY: u8 = 11;
const TAG_LONG_ARRAY: u8 = 12;
const MAX_DEPTH: usize = 64;

/// Server resource pack prompt mode stored as optional `acceptTextures` byte tag in `servers.dat`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AcceptTextures {
    #[default]
    Ask,
    Always,
    Never,
}

impl AcceptTextures {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask to download",
            Self::Always => "Always download",
            Self::Never => "Never download",
        }
    }
}

/// One server entry in `servers.dat`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerEntry {
    pub name: String,
    pub ip: String,
    pub icon: Option<String>,
    pub accept_textures: AcceptTextures,
    /// Preserved raw NBT tag bytes inside the compound for fields we don't edit (e.g. `hidden`).
    extra_tags: Vec<u8>,
}

impl ServerEntry {
    /// Constructs a new editable server entry with default resource pack prompt settings.
    pub fn new(name: impl Into<String>, ip: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ip: ip.into(),
            icon: None,
            accept_textures: AcceptTextures::Ask,
            extra_tags: Vec::new(),
        }
    }
}

/// Parsed contents of `.minecraft/servers.dat`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServersFile {
    pub servers: Vec<ServerEntry>,
    extra_root_tags: Vec<u8>,
}

/// Loads `servers.dat` from `path`. Missing files return an empty list.
pub fn load_servers_dat(path: &Path) -> Result<ServersFile> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(ServersFile::default()),
        Err(err) => return Err(err).with_context(|| format!("Read {}", path.display())),
    };
    if bytes.is_empty() {
        return Ok(ServersFile::default());
    }
    parse_servers_nbt(&bytes).with_context(|| format!("Parse {}", path.display()))
}

/// Atomically writes `ServersFile` back to `path` using uncompressed BE NBT.
#[cfg(test)]
pub fn save_servers_dat(path: &Path, file: &ServersFile) -> Result<()> {
    write_servers_dat(path, file, None).map(|_| ())
}

/// Writes the edited list if the current file still matches the loaded list.
pub fn write_servers_dat(
    path: &Path,
    file: &ServersFile,
    baseline: Option<&ServersFile>,
) -> Result<bool> {
    let parent = path
        .parent()
        .context("servers.dat path has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("Create {}", parent.display()))?;
    let bytes = encode_servers_nbt(file)?;
    let mut temp = NamedTempFile::new_in(parent).context("Create temporary servers.dat")?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    if let Some(baseline) = baseline
        && load_servers_dat(path)? != *baseline
    {
        return Ok(false);
    }
    temp.persist(path)
        .map_err(|err| err.error)
        .with_context(|| format!("Save {}", path.display()))?;
    Ok(true)
}

/// Decodes a server entry's base64 PNG favicon payload (with or without newlines).
pub fn decode_server_icon(raw_base64: &str) -> Option<Vec<u8>> {
    decode_base64_relaxed(raw_base64)
}

fn parse_servers_nbt(bytes: &[u8]) -> Result<ServersFile> {
    let mut reader = NbtReader { buf: bytes };
    let root_tag = reader.u8()?;
    ensure!(root_tag == TAG_COMPOUND, "Expected root NBT compound");
    let _root_name = reader.string()?;

    let mut file = ServersFile::default();
    let mut seen_servers = false;
    while let Some((tag, name, raw_entry)) = reader.next_named_tag()? {
        if name == "servers" && !seen_servers {
            seen_servers = true;
            ensure!(tag == TAG_LIST, "Expected 'servers' to be an NBT list");
            let elem_type = reader.u8()?;
            let count = reader.i32_len()?;
            if elem_type == TAG_COMPOUND && count > 0 {
                for _ in 0..count {
                    file.servers.push(parse_server_compound(&mut reader)?);
                }
            } else if elem_type != TAG_END && count > 0 {
                for _ in 0..count {
                    reader.skip_payload(elem_type, 1)?;
                }
            }
        } else {
            reader.skip_payload(tag, 1)?;
            let size = raw_entry.len() - reader.buf.len();
            file.extra_root_tags.extend_from_slice(&raw_entry[..size]);
        }
    }
    Ok(file)
}

fn parse_server_compound(reader: &mut NbtReader<'_>) -> Result<ServerEntry> {
    let mut entry = ServerEntry::default();
    while let Some((tag, name, raw_entry)) = reader.next_named_tag()? {
        match (name.as_ref(), tag) {
            ("name", TAG_STRING) => entry.name = reader.string()?.into_owned(),
            ("ip", TAG_STRING) => entry.ip = reader.string()?.into_owned(),
            ("icon", TAG_STRING) => {
                let s = reader.string()?;
                if !s.is_empty() {
                    entry.icon = Some(s.into_owned());
                }
            }
            ("acceptTextures", TAG_BYTE) => {
                entry.accept_textures = match reader.u8()? {
                    1 => AcceptTextures::Always,
                    _ => AcceptTextures::Never,
                };
            }
            _ => {
                reader.skip_payload(tag, 2)?;
                let size = raw_entry.len() - reader.buf.len();
                entry.extra_tags.extend_from_slice(&raw_entry[..size]);
            }
        }
    }
    Ok(entry)
}

fn encode_servers_nbt(file: &ServersFile) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(512);
    out.push(TAG_COMPOUND);
    write_string_bytes(&mut out, "")?;

    out.push(TAG_LIST);
    write_string_bytes(&mut out, "servers")?;
    out.push(TAG_COMPOUND);
    let count = i32::try_from(file.servers.len()).context("Too many servers")?;
    out.extend_from_slice(&count.to_be_bytes());

    for server in &file.servers {
        out.push(TAG_STRING);
        write_string_bytes(&mut out, "name")?;
        write_string_bytes(&mut out, &server.name)?;

        out.push(TAG_STRING);
        write_string_bytes(&mut out, "ip")?;
        write_string_bytes(&mut out, &server.ip)?;

        if let Some(icon) = &server.icon {
            out.push(TAG_STRING);
            write_string_bytes(&mut out, "icon")?;
            write_string_bytes(&mut out, icon)?;
        }
        match server.accept_textures {
            AcceptTextures::Ask => {}
            AcceptTextures::Always => {
                out.push(TAG_BYTE);
                write_string_bytes(&mut out, "acceptTextures")?;
                out.push(1);
            }
            AcceptTextures::Never => {
                out.push(TAG_BYTE);
                write_string_bytes(&mut out, "acceptTextures")?;
                out.push(0);
            }
        }
        out.extend_from_slice(&server.extra_tags);
        out.push(TAG_END);
    }

    out.extend_from_slice(&file.extra_root_tags);
    out.push(TAG_END);
    Ok(out)
}

fn write_string_bytes(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let encoded = cesu8::to_java_cesu8(s);
    let len = u16::try_from(encoded.len()).context("Server entry exceeds the maximum NBT string length")?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&encoded);
    Ok(())
}

struct NbtReader<'a> {
    buf: &'a [u8],
}

type NamedTag<'a> = (u8, Cow<'a, str>, &'a [u8]);

impl<'a> NbtReader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .buf
            .split_at_checked(len)
            .context("Truncated servers.dat NBT")?;
        self.buf = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b: [u8; 2] = self.take(2)?.try_into()?;
        Ok(u16::from_be_bytes(b))
    }

    fn i32_len(&mut self) -> Result<usize> {
        let b: [u8; 4] = self.take(4)?.try_into()?;
        usize::try_from(i32::from_be_bytes(b)).context("Negative NBT list/array length")
    }

    fn string(&mut self) -> Result<Cow<'a, str>> {
        let len = usize::from(self.u16()?);
        let raw = self.take(len)?;
        // Accept standard UTF-8 from older launcher files alongside Minecraft's modified UTF-8.
        cesu8::from_java_cesu8(raw).context("Invalid NBT string encoding in servers.dat")
    }

    fn next_named_tag(&mut self) -> Result<Option<NamedTag<'a>>> {
        let start = self.buf;
        let tag = self.u8()?;
        if tag == TAG_END {
            return Ok(None);
        }
        let name = self.string()?;
        Ok(Some((tag, name, start)))
    }

    fn skip_payload(&mut self, tag: u8, depth: usize) -> Result<()> {
        ensure!(depth < MAX_DEPTH, "NBT nested too deeply in servers.dat");
        match tag {
            TAG_BYTE => {
                self.take(1)?;
            }
            TAG_SHORT => {
                self.take(2)?;
            }
            TAG_INT | TAG_FLOAT => {
                self.take(4)?;
            }
            TAG_LONG | TAG_DOUBLE => {
                self.take(8)?;
            }
            TAG_STRING => {
                let len = usize::from(self.u16()?);
                self.take(len)?;
            }
            TAG_BYTE_ARRAY => {
                let len = self.i32_len()?;
                self.take(len)?;
            }
            TAG_INT_ARRAY => {
                let len = self.i32_len()?.checked_mul(4).context("NBT int array overflow")?;
                self.take(len)?;
            }
            TAG_LONG_ARRAY => {
                let len = self.i32_len()?.checked_mul(8).context("NBT long array overflow")?;
                self.take(len)?;
            }
            TAG_LIST => {
                let elem = self.u8()?;
                let count = self.i32_len()?;
                if elem != TAG_END && count > 0 {
                    for _ in 0..count {
                        self.skip_payload(elem, depth + 1)?;
                    }
                }
            }
            TAG_COMPOUND => {
                while let Some((child_tag, _, _)) = self.next_named_tag()? {
                    self.skip_payload(child_tag, depth + 1)?;
                }
            }
            other => bail!("Unexpected NBT tag {other} in servers.dat"),
        }
        Ok(())
    }
}

fn decode_base64_relaxed(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0_usize;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            pad += 1;
            vals.push(0);
            continue;
        }
        if pad > 0 {
            return None;
        }
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(val);
    }
    let (chunks, remainder) = vals.as_chunks::<4>();
    if !remainder.is_empty() || pad > 2 {
        return None;
    }
    let total_chunks = chunks.len();
    let mut out = Vec::with_capacity(total_chunks * 3);
    for (idx, &[a, b, c, d]) in chunks.iter().enumerate() {
        let word = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push(((word >> 16) & 0xFF) as u8);
        let is_last = idx + 1 == total_chunks;
        if !(is_last && pad >= 2) {
            out.push(((word >> 8) & 0xFF) as u8);
        }
        if !(is_last && pad >= 1) {
            out.push((word & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_servers_dat_with_all_texture_modes_and_extras() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("servers.dat");
        assert!(load_servers_dat(&path)?.servers.is_empty());

        let mut extra = Vec::new();
        extra.push(TAG_BYTE);
        write_string_bytes(&mut extra, "hidden")?;
        extra.push(1);

        let file = ServersFile {
            servers: vec![
                ServerEntry {
                    name: "Hypixel".into(),
                    ip: "mc.hypixel.net".into(),
                    icon: Some("AAAA".into()),
                    accept_textures: AcceptTextures::Always,
                    extra_tags: extra,
                },
                ServerEntry {
                    name: "Local".into(),
                    ip: "127.0.0.1:25565".into(),
                    icon: None,
                    accept_textures: AcceptTextures::Never,
                    extra_tags: Vec::new(),
                },
                ServerEntry {
                    name: "Prompt".into(),
                    ip: "play.example.org".into(),
                    icon: None,
                    accept_textures: AcceptTextures::Ask,
                    extra_tags: Vec::new(),
                },
            ],
            extra_root_tags: Vec::new(),
        };

        save_servers_dat(&path, &file)?;
        let reloaded = load_servers_dat(&path)?;
        assert_eq!(reloaded, file);
        Ok(())
    }

    #[test]
    fn preserves_nested_extension_metadata_and_unicode() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("servers.dat");
        let mut display = vec![TAG_COMPOUND];
        write_string_bytes(&mut display, "display")?;
        display.push(TAG_STRING);
        write_string_bytes(&mut display, "alias")?;
        write_string_bytes(&mut display, "München 世界 🎮")?;
        display.push(TAG_END);
        let mut entry = ServerEntry::new("Café 🎮\0Réseau", "localhost");
        entry.extra_tags = display.clone();
        let servers = ServersFile {
            servers: vec![entry],
            extra_root_tags: display,
        };

        save_servers_dat(&path, &servers)?;
        assert_eq!(load_servers_dat(&path)?, servers);
        Ok(())
    }

    #[test]
    fn reads_minecraft_modified_utf8_and_older_standard_utf8() -> Result<()> {
        // Java's DataOutput.writeUTF writes U+1F3AE as two encoded UTF-16 surrogates.
        let modified = [0, 9, b'A', 0xed, 0xa0, 0xbc, 0xed, 0xbe, 0xae, 0xc0, 0x80];
        let legacy = [0, 6, b'A', 0xf0, 0x9f, 0x8e, 0xae, 0];
        for input in [modified.as_slice(), legacy.as_slice()] {
            assert_eq!(NbtReader { buf: input }.string()?, "A🎮\0");
        }
        let mut out = Vec::new();
        write_string_bytes(&mut out, "A🎮\0")?;
        assert_eq!(out, modified);
        assert!(NbtReader { buf: &[0, 1, 0xff] }.string().is_err());
        Ok(())
    }

    #[test]
    fn oversized_names_leave_the_previous_servers_file_intact() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("servers.dat");
        let mut servers = ServersFile {
            servers: vec![ServerEntry::new("Café", "localhost")],
            ..ServersFile::default()
        };
        save_servers_dat(&path, &servers)?;
        let original = fs::read(&path)?;

        for oversized in ["é".repeat(32_768), "🎮".repeat(10_923)] {
            servers.servers[0].name = oversized;
            assert!(save_servers_dat(&path, &servers).is_err());
            assert_eq!(fs::read(&path)?, original);
        }
        Ok(())
    }

    #[test]
    fn decodes_base64_server_icons_with_newlines() {
        assert_eq!(decode_server_icon("SGVs\r\nbG8="), Some(b"Hello".to_vec()));
        assert_eq!(decode_server_icon("YWI="), Some(b"ab".to_vec()));
        assert_eq!(decode_server_icon("YQ=="), Some(b"a".to_vec()));
        assert_eq!(decode_server_icon("!!!"), None);
    }
}
