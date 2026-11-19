import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/apple/machoSectionHeader.js
var readMachoSectionHeader, isMachoZeroFillSection, extentContains, machoSectionBacking, admitMachoSectionPayload;
function init_machoSectionHeader() {
	return (init_machoSectionHeader = __esmMin((() => {
		init_result();
		readMachoSectionHeader = (bytes, wide, littleEndian) => {
			if (bytes.byteLength < (wide ? 80 : 68)) return err({
				kind: "malformed",
				message: "Mach-O section header is truncated"
			});
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			return ok({
				nameBytes: Buffer.from(bytes.subarray(0, 16)),
				segmentNameBytes: Buffer.from(bytes.subarray(16, 32)),
				address: wide ? view.getBigUint64(32, littleEndian) : BigInt(view.getUint32(32, littleEndian)),
				size: wide ? view.getBigUint64(40, littleEndian) : BigInt(view.getUint32(36, littleEndian)),
				offset: view.getUint32(wide ? 48 : 40, littleEndian),
				relocationOffset: view.getUint32(wide ? 56 : 48, littleEndian),
				relocationCount: view.getUint32(wide ? 60 : 52, littleEndian),
				flags: view.getUint32(wide ? 64 : 56, littleEndian)
			});
		};
		isMachoZeroFillSection = (flags) => [
			1,
			12,
			18
		].includes(flags & 255);
		extentContains = (size, extentSize, delta) => delta >= 0n && delta <= extentSize && size <= extentSize - delta;
		machoSectionBacking = (section, segment) => {
			const { size } = section;
			const zeroFill = isMachoZeroFillSection(section.flags);
			const inSegmentFile = extentContains(size, segment.fileSize, BigInt(section.offset) - segment.fileOffset);
			const inSegmentMemory = extentContains(size, segment.memorySize, section.address - segment.address);
			return {
				onDisk: !zeroFill && inSegmentFile,
				issue: zeroFill ? "is zero-fill" : !inSegmentMemory ? "exceeds its segment's virtual extent" : !inSegmentFile ? "exceeds its segment's file extent" : null
			};
		};
		admitMachoSectionPayload = (section, imageBytes) => section.size === 0n || isMachoZeroFillSection(section.flags) || section.offset <= imageBytes && section.size <= BigInt(imageBytes - section.offset) ? ok(null) : err({
			kind: "malformed",
			message: "Mach-O section payload is outside the file"
		});
	})))();
}

//#endregion
export { admitMachoSectionPayload, init_machoSectionHeader, isMachoZeroFillSection, machoSectionBacking, readMachoSectionHeader };