import { err, ok } from "../result.js";
export const ELF_NOTE_HEADER_BYTES = 12;
/** Which note section declarations can be walked at their raw file offsets. */
export const elfNoteSectionStorage = (section) => section.type !== 7
    ? "not-note"
    : section.compressed
        ? "compressed"
        : "uncompressed";
/** ELF note padding follows binutils: only a declared alignment of 8 uses 8. */
export const elfNoteAlignment = (declared) => (declared === 8 || declared === 8n ? 8 : 4);
/** Fixed ELF note words without interpreting the rest of the table. */
export const readElfNoteHeader = (bytes, littleEndian) => {
    if (bytes.byteLength < ELF_NOTE_HEADER_BYTES)
        return err({
            kind: "malformed",
            message: "ELF note header is truncated",
        });
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    return ok({
        namesz: view.getUint32(0, littleEndian),
        descsz: view.getUint32(4, littleEndian),
        type: view.getUint32(8, littleEndian),
    });
};
/**
 * Frame one note in the bytes left in its table. Align from the start of the
 * header. Preserve offsets on incomplete extents for bounded owner checks.
 */
export const readElfNoteFrame = (bytes, littleEndian, alignment, remaining) => {
    const header = readElfNoteHeader(bytes, littleEndian);
    if (!header.ok)
        return header;
    const { namesz, descsz, type } = header.value;
    const endOfName = ELF_NOTE_HEADER_BYTES + namesz;
    const descriptor = Math.ceil(endOfName / alignment) * alignment;
    const endOfDescriptor = descriptor + descsz;
    const next = Math.ceil(endOfDescriptor / alignment) * alignment;
    const framing = endOfName > remaining
        ? "truncated-name"
        : endOfDescriptor > remaining
            ? "truncated-descriptor"
            : next > remaining
                ? "truncated-padding"
                : "complete";
    return ok({ namesz, descsz, type, descriptor, next, framing });
};
/** A short remainder after the last aligned note may be zero padding. */
export const isElfNotePadding = (bytes) => bytes.every((byte) => byte === 0);
