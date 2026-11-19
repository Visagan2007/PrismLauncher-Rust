import { BinaryReader } from "./binaryContainer.js";
/** Whether bytes start with a standalone Godot PCK header. */
export const hasGodotPckHeader = (bytes) => bytes.length >= 4 &&
    bytes[0] === 0x47 &&
    bytes[1] === 0x44 &&
    bytes[2] === 0x50 &&
    bytes[3] === 0x43;
const pckReader = (bytes) => new BinaryReader(Buffer.isBuffer(bytes)
    ? bytes
    : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength), true, "godot-pck");
/** Decode declared fields after the caller admits a complete 20-byte header. */
export const readGodotPckHeaderFacts = (bytes) => {
    const reader = pckReader(bytes);
    return {
        formatVersion: reader.u32(4),
        engineMajor: reader.u32(8),
        engineMinor: reader.u32(12),
        enginePatch: reader.u32(16),
    };
};
/** Decode an admitted complete 12-byte trailer and its host-sized source extent. */
export const readGodotPckTrailerFacts = (trailer, fileSize) => {
    if (!hasGodotPckHeader(trailer.subarray(8, 12)))
        return { state: "absent" };
    const packBytes = pckReader(trailer).word(0, 64);
    const end = fileSize - 12;
    return {
        state: "declared",
        packBytes,
        start: packBytes > BigInt(end) ? null : end - Number(packBytes),
        end,
    };
};
