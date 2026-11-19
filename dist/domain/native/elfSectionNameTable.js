import { decodeElfCompressedSection, readElfCompressedSectionHeader, } from "./elfCompressedSection.js";
const SUBJECT = "ELF compressed section-name table";
/** Read the same compression framing the decoder admits, before applying caller budgets. */
export const readElfSectionNameTableHeader = (bytes, flags, bits, little) => readElfCompressedSectionHeader(bytes, flags, bits, little, SUBJECT);
/** Decode section names through the shared ELF compressed-section owner. */
export const decodeElfSectionNameTable = (bytes, flags, bits, little, maximumDecodedBytes) => decodeElfCompressedSection(bytes, flags, bits, little, maximumDecodedBytes, SUBJECT);
