import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/elfRelocation.js
/** Decode standard REL/RELA fields; architecture-specific application remains with consumers. */
function readElfRelocationEntry(bytes, bits, littleEndian, encoding) {
	const wordBytes = bits === 64 ? 8 : 4;
	if (bytes.byteLength < wordBytes * (encoding === "rela" ? 3 : 2)) return err({
		kind: "malformed",
		message: "ELF relocation entry is truncated"
	});
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const offset = bits === 64 ? view.getBigUint64(0, littleEndian) : BigInt(view.getUint32(0, littleEndian));
	const info = bits === 64 ? view.getBigUint64(wordBytes, littleEndian) : BigInt(view.getUint32(wordBytes, littleEndian));
	const entry = {
		offset,
		...decodeElfRelocationInfo(info, bits)
	};
	if (encoding === "rel") return ok(entry);
	const addend = bits === 64 ? view.getBigInt64(wordBytes * 2, littleEndian) : BigInt(view.getInt32(wordBytes * 2, littleEndian));
	return ok({
		...entry,
		addend
	});
}
var decodeElfRelocationInfo;
function init_elfRelocation() {
	return (init_elfRelocation = __esmMin((() => {
		init_result();
		decodeElfRelocationInfo = (info, bits) => ({
			type: Number(info & (bits === 64 ? 4294967295n : 255n)),
			symbolIndex: Number(info >> (bits === 64 ? 32n : 8n))
		});
	})))();
}

//#endregion
export { decodeElfRelocationInfo, init_elfRelocation, readElfRelocationEntry };