import { BinaryReader } from "../binaryContainer.js";
import { constants, inflateSync, zstdDecompressSync } from "node:zlib";
import { nodeCodecResult } from "../../kernel/nodeCodecResult.js";
const SHF_COMPRESSED = 0x800n;
const ELFCOMPRESS_ZLIB = 1;
const ELFCOMPRESS_ZSTD = 2;
/** The decoder and preflight admission use the same accepted framing. */
export const readElfCompressedSectionHeader = (bytes, flags, bits, little, subject) => {
    if ((flags & SHF_COMPRESSED) === 0n)
        return { state: "uncompressed" };
    const headerBytes = bits === 64 ? 24 : 12;
    if (bytes.length < headerBytes)
        return { state: "malformed", message: `${subject} header is truncated` };
    const reader = new BinaryReader(bytes, little, "elf");
    const compressionType = reader.u32(0);
    if (compressionType !== ELFCOMPRESS_ZLIB &&
        compressionType !== ELFCOMPRESS_ZSTD)
        return { state: "unsupported", compressionType };
    const declaredSize = reader.word(bits === 64 ? 8 : 4, bits);
    const alignment = reader.word(bits === 64 ? 16 : 8, bits);
    if ((alignment & (alignment - 1n)) !== 0n)
        return {
            state: "malformed",
            message: `${subject} has an invalid decoded alignment`,
        };
    return { state: "compressed", compressionType, declaredSize, headerBytes };
};
/**
 * Decode one ELF section payload. `subject` is the noun phrase used in
 * failure text so existing section-name messages stay stable.
 */
export const decodeElfCompressedSection = (bytes, flags, bits, little, maximumDecodedBytes, subject) => {
    const header = readElfCompressedSectionHeader(bytes, flags, bits, little, subject);
    if (header.state === "uncompressed")
        return {
            state: "available",
            bytes,
            compressed: false,
            compression: "none",
            inflatedBytes: 0,
        };
    if (header.state === "malformed")
        return { ...header, inflatedBytes: 0 };
    if (header.state === "unsupported")
        return header;
    const { compressionType, declaredSize, headerBytes } = header;
    if (declaredSize > BigInt(maximumDecodedBytes))
        return {
            state: "limit",
            requiredBytes: declaredSize,
            maximumBytes: maximumDecodedBytes,
        };
    return inflateDeclared(bytes.subarray(headerBytes), declaredSize, compressionType === ELFCOMPRESS_ZSTD ? "zstd" : "zlib", subject);
};
/**
 * Decode a legacy GNU `.zdebug_*` payload: `ZLIB`, an 8-byte big-endian
 * uncompressed size, then a zlib stream. The declared size is admitted
 * before inflation.
 */
export const decodeElfGnuZlibSection = (bytes, maximumDecodedBytes, subject) => {
    if (bytes.length < 12 || bytes.subarray(0, 4).toString("latin1") !== "ZLIB")
        return {
            state: "malformed",
            message: `${subject} is not a GNU ZLIB compressed section`,
            inflatedBytes: 0,
        };
    const declaredSize = new BinaryReader(bytes, false, "elf").word(4, 64);
    if (declaredSize > BigInt(maximumDecodedBytes))
        return {
            state: "limit",
            requiredBytes: declaredSize,
            maximumBytes: maximumDecodedBytes,
        };
    return inflateDeclared(bytes.subarray(12), declaredSize, "zlib", subject);
};
const inflateDeclared = (payload, declaredSize, compression, subject) => {
    const expected = Number(declaredSize);
    const inflatedBytes = Math.max(expected, payload.length);
    let decoded;
    try {
        const maxOutputLength = Math.max(1, expected);
        if (compression === "zstd") {
            decoded = zstdDecompressSync(payload, {
                maxOutputLength,
                // Retain Zstandard's default maximum decoder window of 128 MiB.
                params: { [constants.ZSTD_d_windowLogMax]: 27 },
            });
        }
        else {
            const result = nodeCodecResult(inflateSync(payload, { info: true, maxOutputLength }));
            if (result.consumedBytes !== payload.length)
                return {
                    state: "malformed",
                    message: `${subject} has bytes after its zlib stream`,
                    inflatedBytes,
                };
            decoded = result.buffer;
        }
    }
    catch (cause) {
        return {
            state: "malformed",
            inflatedBytes,
            message: `${subject} could not be decompressed: ${cause instanceof Error ? cause.message : "invalid compressed data"}`,
        };
    }
    if (decoded.length !== expected)
        return {
            state: "malformed",
            message: `${subject} size is inconsistent`,
            inflatedBytes,
        };
    return {
        state: "available",
        bytes: decoded,
        compressed: true,
        compression,
        inflatedBytes,
    };
};
