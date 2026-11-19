import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/elfSymbol.js
var readElfSymbol;
function init_elfSymbol() {
	return (init_elfSymbol = __esmMin((() => {
		init_result();
		readElfSymbol = (bytes, bits, littleEndian) => {
			const wide = bits === 64;
			if (bytes.byteLength < (wide ? 24 : 16)) return err({
				kind: "malformed",
				message: "ELF symbol record is truncated"
			});
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			const info = view.getUint8(wide ? 4 : 12);
			return ok({
				name_offset: view.getUint32(0, littleEndian),
				binding: info >>> 4,
				type: info & 15,
				other: view.getUint8(wide ? 5 : 13),
				section_index: view.getUint16(wide ? 6 : 14, littleEndian),
				value: wide ? view.getBigUint64(8, littleEndian) : BigInt(view.getUint32(4, littleEndian)),
				size: wide ? view.getBigUint64(16, littleEndian) : BigInt(view.getUint32(8, littleEndian))
			});
		};
	})))();
}

//#endregion
export { init_elfSymbol, readElfSymbol };