import { err, ok } from "./result.js";
export const PT_INTERP = 3;
/** Fixed ELF32/ELF64 program declarations; consumers own type, precision and mapping admission. */
export const readElfProgramHeader = (bytes, bits, littleEndian) => {
    const wide = bits === 64;
    if (bytes.byteLength < (wide ? 56 : 32))
        return err({
            kind: "malformed",
            message: "ELF program header is truncated",
        });
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const word = (at) => wide
        ? view.getBigUint64(at, littleEndian)
        : BigInt(view.getUint32(at, littleEndian));
    return ok({
        type: view.getUint32(0, littleEndian),
        flags: view.getUint32(wide ? 4 : 24, littleEndian),
        offset: word(wide ? 8 : 4),
        virtualAddress: word(wide ? 16 : 8),
        physicalAddress: word(wide ? 24 : 12),
        fileSize: word(wide ? 32 : 16),
        memorySize: word(wide ? 40 : 20),
        alignment: word(wide ? 48 : 28),
    });
};
/** Admit PT_LOAD sizes once for consumers that read through load mappings. */
export const admitElfLoadSegment = (segment, bits) => segment.fileSize > segment.memorySize ||
    segment.virtualAddress + segment.memorySize > 1n << BigInt(bits)
    ? err({
        kind: "malformed",
        message: "ELF load segment sizes or addresses are invalid",
    })
    : ok(null);
/** Project an admitted PT_LOAD into its file-backed prefix and zero-filled tail. */
export const elfLoadSpans = ({ virtualAddress, offset, fileSize, memorySize, }) => ({
    fileBacked: fileSize === 0n
        ? undefined
        : {
            address: virtualAddress,
            offset: Number(offset),
            size: Number(fileSize),
        },
    zeroFill: memorySize > fileSize
        ? { address: virtualAddress + fileSize, size: memorySize - fileSize }
        : undefined,
});
