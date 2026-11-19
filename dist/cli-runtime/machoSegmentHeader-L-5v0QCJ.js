import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/apple/machoSegmentHeader.js
var readMachoSegmentHeader, admitMachoSegmentMapping, admitMachoSegmentCommand;
function init_machoSegmentHeader() {
	return (init_machoSegmentHeader = __esmMin((() => {
		init_result();
		readMachoSegmentHeader = (bytes, wide, littleEndian) => {
			const headerSize = wide ? 72 : 56;
			if (bytes.byteLength < headerSize) return err({
				kind: "malformed",
				message: "Mach-O segment header is truncated"
			});
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			const word = (offset) => wide ? view.getBigUint64(offset, littleEndian) : BigInt(view.getUint32(offset, littleEndian));
			return ok({
				headerSize,
				nameBytes: Buffer.from(bytes.subarray(8, 24)),
				address: word(24),
				memorySize: word(wide ? 32 : 28),
				fileOffset: word(wide ? 40 : 32),
				fileSize: word(wide ? 48 : 36),
				maxProtection: view.getUint32(wide ? 56 : 40, littleEndian),
				protection: view.getUint32(wide ? 60 : 44, littleEndian),
				sectionCount: view.getUint32(wide ? 64 : 48, littleEndian)
			});
		};
		admitMachoSegmentMapping = (segment, bits) => {
			const unmapped = segment.memorySize === 0n && segment.protection === 0;
			return !unmapped && segment.fileSize > segment.memorySize || segment.address + segment.memorySize > 1n << BigInt(bits) ? err({
				kind: "malformed",
				message: "Mach-O segment addresses or sizes are invalid"
			}) : ok({ unmapped });
		};
		admitMachoSegmentCommand = (segment, commandBytes, bits, imageBytes) => {
			const mapping = admitMachoSegmentMapping(segment, bits);
			if (!mapping.ok) return mapping;
			const sectionBytes = bits === 64 ? 80 : 68;
			if (segment.sectionCount > Math.floor((commandBytes - segment.headerSize) / sectionBytes)) return err({
				kind: "malformed",
				message: "Mach-O section table exceeds its segment command"
			});
			const image = BigInt(imageBytes);
			if (segment.fileSize !== 0n && (segment.fileOffset > image || segment.fileSize > image - segment.fileOffset)) return err({
				kind: "malformed",
				message: "Mach-O segment range is outside the file"
			});
			return mapping;
		};
	})))();
}

//#endregion
export { admitMachoSegmentCommand, admitMachoSegmentMapping, init_machoSegmentHeader, readMachoSegmentHeader };