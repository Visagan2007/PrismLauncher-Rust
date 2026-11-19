import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/peSectionHeader.js
var PE_SECTION_HEADER_BYTES, peSectionTableExtent, observePeHeaderExtent, readPeSectionHeader;
function init_peSectionHeader() {
	return (init_peSectionHeader = __esmMin((() => {
		init_result();
		PE_SECTION_HEADER_BYTES = 40;
		peSectionTableExtent = (optionalHeaderOffset, optionalHeaderSize, sectionCount) => ({
			sectionTableOffset: optionalHeaderOffset + optionalHeaderSize,
			sectionTableBytes: sectionCount * 40
		});
		observePeHeaderExtent = ({ optionalHeaderOffset, optionalHeaderSize, sectionCount, sizeOfHeaders, fileSize }) => {
			const { sectionTableOffset, sectionTableBytes } = peSectionTableExtent(optionalHeaderOffset, optionalHeaderSize, sectionCount);
			const sizeOfHeadersState = sizeOfHeaders < sectionTableOffset + sectionTableBytes ? "before-section-table-end" : sizeOfHeaders > fileSize ? "past-file-end" : "valid";
			return {
				sectionTableOffset,
				sectionTableBytes,
				sizeOfHeadersState
			};
		};
		readPeSectionHeader = (bytes) => {
			if (bytes.length < 40) return err({
				kind: "malformed",
				message: "PE section header is truncated"
			});
			const name = bytes.subarray(0, 8);
			const nul = name.indexOf(0);
			const virtual_size = bytes.readUInt32LE(8);
			const raw_size = bytes.readUInt32LE(16);
			return ok({
				name: name.toString("latin1", 0, nul < 0 ? name.length : nul),
				virtual_size,
				virtual_address: bytes.readUInt32LE(12),
				raw_size,
				offset: bytes.readUInt32LE(20),
				characteristics: bytes.readUInt32LE(36),
				size: virtual_size === 0 ? raw_size : Math.min(virtual_size, raw_size)
			});
		};
	})))();
}

//#endregion
export { init_peSectionHeader, observePeHeaderExtent, peSectionTableExtent, readPeSectionHeader };