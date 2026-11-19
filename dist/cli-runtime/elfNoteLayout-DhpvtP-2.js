import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";

//#region dist/domain/native/elfNoteLayout.js
var ELF_NOTE_HEADER_BYTES, elfNoteSectionStorage, elfNoteAlignment, readElfNoteHeader, readElfNoteFrame, isElfNotePadding;
function init_elfNoteLayout() {
	return (init_elfNoteLayout = __esmMin((() => {
		init_result();
		ELF_NOTE_HEADER_BYTES = 12;
		elfNoteSectionStorage = (section) => section.type !== 7 ? "not-note" : section.compressed ? "compressed" : "uncompressed";
		elfNoteAlignment = (declared) => declared === 8 || declared === 8n ? 8 : 4;
		readElfNoteHeader = (bytes, littleEndian) => {
			if (bytes.byteLength < 12) return err({
				kind: "malformed",
				message: "ELF note header is truncated"
			});
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			return ok({
				namesz: view.getUint32(0, littleEndian),
				descsz: view.getUint32(4, littleEndian),
				type: view.getUint32(8, littleEndian)
			});
		};
		readElfNoteFrame = (bytes, littleEndian, alignment, remaining) => {
			const header = readElfNoteHeader(bytes, littleEndian);
			if (!header.ok) return header;
			const { namesz, descsz, type } = header.value;
			const endOfName = 12 + namesz;
			const descriptor = Math.ceil(endOfName / alignment) * alignment;
			const endOfDescriptor = descriptor + descsz;
			const next = Math.ceil(endOfDescriptor / alignment) * alignment;
			const framing = endOfName > remaining ? "truncated-name" : endOfDescriptor > remaining ? "truncated-descriptor" : next > remaining ? "truncated-padding" : "complete";
			return ok({
				namesz,
				descsz,
				type,
				descriptor,
				next,
				framing
			});
		};
		isElfNotePadding = (bytes) => bytes.every((byte) => byte === 0);
	})))();
}

//#endregion
export { elfNoteAlignment, elfNoteSectionStorage, init_elfNoteLayout, isElfNotePadding, readElfNoteFrame, readElfNoteHeader };