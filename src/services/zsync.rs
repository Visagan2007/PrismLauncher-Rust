//! Reconstruct an AppImage using zsync control records and verified HTTP ranges.
//! The release SHA-256, rather than the format's truncated block hashes, is
//! authoritative for the finished artifact.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha224, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};

#[derive(Clone, Copy)]
enum StrongHash {
    Md4,
    Md5,
    Sha224,
    Sha256,
}

pub(super) struct Descriptor<'a> {
    pub length: u64,
    block_size: usize,
    weak_size: usize,
    strong_size: usize,
    algorithm: StrongHash,
    checksums: &'a [u8],
}

impl<'a> Descriptor<'a> {
    pub(super) fn parse(bytes: &'a [u8], filename: &str, expected_length: u64) -> Result<Self> {
        let (header_end, separator) = bytes
            .windows(2)
            .position(|pair| pair == b"\n\n")
            .map(|end| (end, 2))
            .or_else(|| {
                bytes
                    .windows(4)
                    .position(|bytes| bytes == b"\r\n\r\n")
                    .map(|end| (end, 4))
            })
            .context("Missing zsync header separator")?;
        ensure!(header_end <= 64 * 1024, "Oversized zsync header");
        let header = std::str::from_utf8(&bytes[..header_end])?;
        let fields: HashMap<_, _> = header
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim(), value.trim()))
            .collect();
        ensure!(
            fields.contains_key("zsync") && fields.get("Filename").copied() == Some(filename),
            "Zsync descriptor does not match the selected artifact"
        );
        let length: u64 = fields
            .get("Length")
            .context("Missing zsync length")?
            .parse()?;
        ensure!(
            length == expected_length && length > 0 && length <= 256 * 1024 * 1024,
            "Invalid zsync target length"
        );
        let block_size: usize = fields
            .get("Blocksize")
            .context("Missing zsync block size")?
            .parse()?;
        ensure!(
            block_size.is_power_of_two() && (512..=1024 * 1024).contains(&block_size),
            "Unsupported zsync block size"
        );
        let algorithm = match fields
            .get("Strong-Hash-Algorithm")
            .copied()
            .unwrap_or("MD4")
            .to_ascii_uppercase()
            .as_str()
        {
            "MD4" => StrongHash::Md4,
            "MD5" => StrongHash::Md5,
            "SHA-224" | "SHA224" => StrongHash::Sha224,
            "SHA-256" | "SHA256" => StrongHash::Sha256,
            _ => return Err(anyhow::anyhow!("Unsupported zsync strong hash")),
        };
        let full_size = match algorithm {
            StrongHash::Md4 | StrongHash::Md5 => 16,
            StrongHash::Sha224 => 28,
            StrongHash::Sha256 => 32,
        };
        let (weak_size, strong_size) = if let Some(lengths) = fields.get("Hash-Lengths") {
            let values: Vec<usize> = lengths
                .split(',')
                .map(|value| value.trim().parse())
                .collect::<std::result::Result<_, _>>()?;
            ensure!(
                values.len() == 3 && matches!(values[0], 1 | 2),
                "Invalid zsync checksum lengths"
            );
            (values[1], values[2])
        } else {
            (4, full_size)
        };
        ensure!(
            (2..=4).contains(&weak_size) && (1..=full_size).contains(&strong_size),
            "Invalid zsync hash sizes"
        );
        let checksums = &bytes[header_end + separator..];
        let blocks = usize::try_from(length.div_ceil(block_size as u64))?;
        ensure!(
            checksums.len()
                == blocks
                    .checked_mul(weak_size + strong_size)
                    .context("Zsync table overflow")?,
            "Truncated or oversized zsync block table"
        );
        Ok(Self {
            length,
            block_size,
            weak_size,
            strong_size,
            algorithm,
            checksums,
        })
    }

    fn strong(&self, block: &[u8]) -> Vec<u8> {
        let digest = match self.algorithm {
            StrongHash::Md4 => md4::Md4::digest(block).to_vec(),
            StrongHash::Md5 => md5::Md5::digest(block).to_vec(),
            StrongHash::Sha224 => Sha224::digest(block).to_vec(),
            StrongHash::Sha256 => Sha256::digest(block).to_vec(),
        };
        digest[..self.strong_size].to_vec()
    }

    fn weak(block: &[u8]) -> [u8; 4] {
        let mut a = 0_u16;
        let mut b = 0_u16;
        for &byte in block {
            a = a.wrapping_add(u16::from(byte));
            b = b.wrapping_add(a);
        }
        let [a_high, a_low] = a.to_be_bytes();
        let [b_high, b_low] = b.to_be_bytes();
        [a_high, a_low, b_high, b_low]
    }

    fn record_keys(&self, block: &[u8]) -> [Vec<u8>; 2] {
        let weak = Self::weak(block);
        let strong = self.strong(block);
        let mut key = weak[4 - self.weak_size..].to_vec();
        key.extend_from_slice(&strong);
        // The modern two-byte description uses the low byte of A and B,
        // while older generators serialize the tail of the network word.
        let mut alternative = if self.weak_size == 2 {
            vec![weak[1], weak[3]]
        } else {
            weak[4 - self.weak_size..].to_vec()
        };
        alternative.extend_from_slice(&strong);
        [key, alternative]
    }

    pub(super) fn reconstruct(
        &self,
        seed: &mut File,
        output: &mut impl Write,
        mut fetch_range: impl FnMut(u64, u64) -> Result<Vec<u8>>,
        cancelled: impl Fn() -> bool,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<u64> {
        let seed_length = seed.metadata()?.len();
        ensure!(
            seed_length <= 256 * 1024 * 1024,
            "AppImage seed exceeds the update size limit"
        );
        let record_size = self.weak_size + self.strong_size;
        let mut candidates = HashMap::new();
        let mut block = vec![0_u8; self.block_size];
        seed.rewind()?;
        for offset in (0..seed_length).step_by(self.block_size) {
            ensure!(!cancelled(), "Update cancelled");
            let available = (seed_length - offset).min(self.block_size as u64) as usize;
            block.fill(0);
            seed.read_exact(&mut block[..available])?;
            for key in self.record_keys(&block) {
                candidates.entry(key).or_insert((offset, available));
            }
        }
        let mut reusable = 0_u64;
        let offsets: Vec<_> = self
            .checksums
            .chunks_exact(record_size)
            .enumerate()
            .map(|(index, record)| {
                let length =
                    (self.length - (index * self.block_size) as u64).min(self.block_size as u64);
                let candidate = candidates.get(record).filter(|(_, available)| {
                    u64::try_from(*available).is_ok_and(|size| size >= length)
                });
                if candidate.is_some() {
                    reusable += length;
                }
                candidate.map(|(offset, _)| *offset)
            })
            .collect();
        ensure!(reusable > 0, "No reusable AppImage blocks");
        let runs = offsets
            .iter()
            .enumerate()
            .filter(|(index, offset)| {
                offset.is_none() && (*index == 0 || offsets[*index - 1].is_some())
            })
            .count();
        ensure!(runs <= 128, "AppImage delta has too many separate ranges");

        let mut index = 0;
        let mut written = 0_u64;
        while index < offsets.len() {
            ensure!(!cancelled(), "Update cancelled");
            if let Some(offset) = offsets[index] {
                let length = (self.length - written).min(self.block_size as u64) as usize;
                seed.seek(SeekFrom::Start(offset))?;
                seed.read_exact(&mut block[..length])?;
                output.write_all(&block[..length])?;
                written += length as u64;
                index += 1;
            } else {
                let start = written;
                let max_blocks = (8 * 1024 * 1024 / self.block_size).max(1);
                let count = offsets[index..]
                    .iter()
                    .take(max_blocks)
                    .take_while(|offset| offset.is_none())
                    .count();
                let end = (start + (count * self.block_size) as u64).min(self.length);
                let bytes = fetch_range(start, end - 1)?;
                ensure!(
                    bytes.len() as u64 == end - start,
                    "Invalid AppImage range length"
                );
                output.write_all(&bytes)?;
                written = end;
                index += count;
            }
            progress(written, self.length);
        }
        ensure!(written == self.length, "Incomplete AppImage reconstruction");
        Ok(reusable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zsync_reuses_reordered_blocks_and_downloads_missing_ranges() -> Result<()> {
        let mut seed = tempfile::tempfile()?;
        let first = vec![1; 512];
        let second = vec![2; 512];
        let third = vec![3; 512];
        seed.write_all(&first)?;
        seed.write_all(&second)?;
        let target = [&second[..], &third[..], &first[..], &[4; 73][..]].concat();
        let header = format!(
            "zsync: 0.6.2\nFilename: test.AppImage\nBlocksize: 512\nLength: {}\nHash-Lengths: 1,4,16\nURL: test.AppImage\n\n",
            target.len()
        );
        let mut data = header.into_bytes();
        for slice in target.chunks(512) {
            let mut block = vec![0; 512];
            block[..slice.len()].copy_from_slice(slice);
            data.extend_from_slice(&Descriptor::weak(&block));
            data.extend_from_slice(&md4::Md4::digest(&block));
        }
        let descriptor = Descriptor::parse(&data, "test.AppImage", target.len() as u64)?;
        let mut ranges = Vec::new();
        let mut output = Vec::new();
        let reused = descriptor.reconstruct(
            &mut seed,
            &mut output,
            |start, end| {
                ranges.push((start, end));
                Ok(target[start as usize..=end as usize].to_vec())
            },
            || false,
            |_, _| {},
        )?;
        assert_eq!(reused, 1024);
        assert_eq!(output, target);
        assert_eq!(ranges, [(512, 1023), (1536, 1608)]);
        assert!(
            Descriptor::parse(
                &data[..data.len() - 1],
                "test.AppImage",
                target.len() as u64
            )
            .is_err()
        );
        Ok(())
    }
}
