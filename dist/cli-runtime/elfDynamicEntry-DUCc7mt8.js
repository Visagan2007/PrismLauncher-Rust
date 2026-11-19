import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/elfDynamicEntry.js
var DT_NEEDED, DT_HASH, DT_STRTAB, DT_SYMTAB, DT_STRSZ, DT_SYMENT, DT_RPATH, DT_RUNPATH, DT_FLAGS, DT_GNU_HASH, DT_FLAGS_1, elfDynamicEntryWidth, readDynamicWords, readElfDynamicEntry, walkElfDynamicTable;
function init_elfDynamicEntry() {
	return (init_elfDynamicEntry = __esmMin((() => {
		init_result();
		DT_NEEDED = 1n;
		DT_HASH = 4n;
		DT_STRTAB = 5n;
		DT_SYMTAB = 6n;
		DT_STRSZ = 10n;
		DT_SYMENT = 11n;
		DT_RPATH = 15n;
		DT_RUNPATH = 29n;
		DT_FLAGS = 30n;
		DT_GNU_HASH = 1879047925n;
		DT_FLAGS_1 = 1879048187n;
		elfDynamicEntryWidth = (bits) => bits === 64 ? 16 : 8;
		readDynamicWords = (view, offset, width, littleEndian) => ({
			tag: width === 16 ? view.getBigInt64(offset, littleEndian) : BigInt(view.getInt32(offset, littleEndian)),
			value: width === 16 ? view.getBigUint64(offset + 8, littleEndian) : BigInt(view.getUint32(offset + 4, littleEndian))
		});
		readElfDynamicEntry = (bytes, bits, littleEndian) => {
			const width = elfDynamicEntryWidth(bits);
			if (bytes.byteLength < width) return err({
				kind: "malformed",
				message: "ELF dynamic entry is truncated"
			});
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			return ok(readDynamicWords(view, 0, width, littleEndian));
		};
		walkElfDynamicTable = (bytes, { bits, littleEndian }, singletonTags, visit) => {
			const width = elfDynamicEntryWidth(bits);
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			const firstOffsets = new Map();
			for (let offset = 0; offset + width <= bytes.byteLength; offset += width) {
				const { tag, value } = readDynamicWords(view, offset, width, littleEndian);
				if (tag === 0n) return ok({ terminatorOffset: offset });
				const singleton = singletonTags.has(tag);
				if (singleton) {
					const firstOffset = firstOffsets.get(tag);
					if (firstOffset !== undefined) return err({
						kind: "duplicate-singleton",
						tag,
						firstOffset,
						offset
					});
					firstOffsets.set(tag, offset);
				}
				const visited = visit({
					tag,
					value,
					offset,
					singleton
				});
				if (visited !== undefined && !visited.ok) return err({
					kind: "visitor",
					error: visited.error
				});
			}
			return ok({ terminatorOffset: null });
		};
	})))();
}

//#endregion
export { DT_FLAGS, DT_FLAGS_1, DT_GNU_HASH, DT_HASH, DT_NEEDED, DT_RPATH, DT_RUNPATH, DT_STRSZ, DT_STRTAB, DT_SYMENT, DT_SYMTAB, elfDynamicEntryWidth, init_elfDynamicEntry, readElfDynamicEntry, walkElfDynamicTable };