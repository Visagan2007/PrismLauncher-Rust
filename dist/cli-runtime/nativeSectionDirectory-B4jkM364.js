import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { BinaryFormatFailure, BinaryReader, BinaryResourceFailure, declaredFileRange, init_binaryContainer } from "./unicodeCodePointOrder-DaSUlMHd.js";
import { PE_COFF_FRAME_BYTES, init_dosMz, init_peCoffHeader, init_peOptionalHeader, mzWindowsHeaderLayoutLimitation, observePeCoffFrame, parseMzHeaderEvidence, readPeOptionalHeaderStructure } from "./peOptionalHeader-B7V3Q7oi.js";
import { init_peSectionHeader, peSectionTableExtent, readPeSectionHeader } from "./peSectionHeader-Mm3YJkSE.js";
import { init_elfProgramHeader, readElfProgramHeader } from "./elfProgramHeader-DaBwWU3O.js";
import { elfStringTableText, init_elfStringTable, observeElfStringTableEntry } from "./elfStringTable-sJ8Wt9Bv.js";
import { init_elfDeclaredRanges, init_elfSectionHeader, readElfSectionHeader, readElfTableDeclarations, validateElfDeclaredRanges } from "./elfDeclaredRanges-dZbbii2P.js";
import { constants, inflateSync, zstdDecompressSync } from "node:zlib";

//#region dist/kernel/nodeCodecResult.js
var nodeCodecResult;
function init_nodeCodecResult() {
	return (init_nodeCodecResult = __esmMin((() => {
		nodeCodecResult = (value) => {
			if (typeof value !== "object" || value === null || !("buffer" in value) || !Buffer.isBuffer(value.buffer) || !("engine" in value) || typeof value.engine !== "object" || value.engine === null || !("bytesWritten" in value.engine) || typeof value.engine.bytesWritten !== "number") throw new Error("Built-in decoder omitted its buffer or consumed-input accounting");
			return {
				buffer: value.buffer,
				consumedBytes: value.engine.bytesWritten
			};
		};
	})))();
}

//#endregion
//#region dist/domain/native/elfCompressedSection.js
var SHF_COMPRESSED, ELFCOMPRESS_ZLIB, ELFCOMPRESS_ZSTD, readElfCompressedSectionHeader, decodeElfCompressedSection, decodeElfGnuZlibSection, inflateDeclared;
function init_elfCompressedSection() {
	return (init_elfCompressedSection = __esmMin((() => {
		init_binaryContainer();
		init_nodeCodecResult();
		SHF_COMPRESSED = 2048n;
		ELFCOMPRESS_ZLIB = 1;
		ELFCOMPRESS_ZSTD = 2;
		readElfCompressedSectionHeader = (bytes, flags, bits, little, subject) => {
			if ((flags & SHF_COMPRESSED) === 0n) return { state: "uncompressed" };
			const headerBytes = bits === 64 ? 24 : 12;
			if (bytes.length < headerBytes) return {
				state: "malformed",
				message: `${subject} header is truncated`
			};
			const reader = new BinaryReader(bytes, little, "elf");
			const compressionType = reader.u32(0);
			if (compressionType !== ELFCOMPRESS_ZLIB && compressionType !== ELFCOMPRESS_ZSTD) return {
				state: "unsupported",
				compressionType
			};
			const declaredSize = reader.word(bits === 64 ? 8 : 4, bits);
			const alignment = reader.word(bits === 64 ? 16 : 8, bits);
			if ((alignment & alignment - 1n) !== 0n) return {
				state: "malformed",
				message: `${subject} has an invalid decoded alignment`
			};
			return {
				state: "compressed",
				compressionType,
				declaredSize,
				headerBytes
			};
		};
		decodeElfCompressedSection = (bytes, flags, bits, little, maximumDecodedBytes, subject) => {
			const header = readElfCompressedSectionHeader(bytes, flags, bits, little, subject);
			if (header.state === "uncompressed") return {
				state: "available",
				bytes,
				compressed: false,
				compression: "none",
				inflatedBytes: 0
			};
			if (header.state === "malformed") return {
				...header,
				inflatedBytes: 0
			};
			if (header.state === "unsupported") return header;
			const { compressionType, declaredSize, headerBytes } = header;
			if (declaredSize > BigInt(maximumDecodedBytes)) return {
				state: "limit",
				requiredBytes: declaredSize,
				maximumBytes: maximumDecodedBytes
			};
			return inflateDeclared(bytes.subarray(headerBytes), declaredSize, compressionType === ELFCOMPRESS_ZSTD ? "zstd" : "zlib", subject);
		};
		decodeElfGnuZlibSection = (bytes, maximumDecodedBytes, subject) => {
			if (bytes.length < 12 || bytes.subarray(0, 4).toString("latin1") !== "ZLIB") return {
				state: "malformed",
				message: `${subject} is not a GNU ZLIB compressed section`,
				inflatedBytes: 0
			};
			const declaredSize = new BinaryReader(bytes, false, "elf").word(4, 64);
			if (declaredSize > BigInt(maximumDecodedBytes)) return {
				state: "limit",
				requiredBytes: declaredSize,
				maximumBytes: maximumDecodedBytes
			};
			return inflateDeclared(bytes.subarray(12), declaredSize, "zlib", subject);
		};
		inflateDeclared = (payload, declaredSize, compression, subject) => {
			const expected = Number(declaredSize);
			const inflatedBytes = Math.max(expected, payload.length);
			let decoded;
			try {
				const maxOutputLength = Math.max(1, expected);
				if (compression === "zstd") {
					decoded = zstdDecompressSync(payload, {
						maxOutputLength,
						params: { [constants.ZSTD_d_windowLogMax]: 27 }
					});
				} else {
					const result = nodeCodecResult(inflateSync(payload, {
						info: true,
						maxOutputLength
					}));
					if (result.consumedBytes !== payload.length) return {
						state: "malformed",
						message: `${subject} has bytes after its zlib stream`,
						inflatedBytes
					};
					decoded = result.buffer;
				}
			} catch (cause) {
				return {
					state: "malformed",
					inflatedBytes,
					message: `${subject} could not be decompressed: ${cause instanceof Error ? cause.message : "invalid compressed data"}`
				};
			}
			if (decoded.length !== expected) return {
				state: "malformed",
				message: `${subject} size is inconsistent`,
				inflatedBytes
			};
			return {
				state: "available",
				bytes: decoded,
				compressed: true,
				compression,
				inflatedBytes
			};
		};
	})))();
}

//#endregion
//#region dist/domain/native/elfSectionNameTable.js
var SUBJECT, readElfSectionNameTableHeader, decodeElfSectionNameTable;
function init_elfSectionNameTable() {
	return (init_elfSectionNameTable = __esmMin((() => {
		init_elfCompressedSection();
		SUBJECT = "ELF compressed section-name table";
		readElfSectionNameTableHeader = (bytes, flags, bits, little) => readElfCompressedSectionHeader(bytes, flags, bits, little, SUBJECT);
		decodeElfSectionNameTable = (bytes, flags, bits, little, maximumDecodedBytes) => decodeElfCompressedSection(bytes, flags, bits, little, maximumDecodedBytes, SUBJECT);
	})))();
}

//#endregion
//#region dist/domain/native/nativeSectionDirectory.js
/** One ELF interpretation for in-memory images and bounded descriptor-backed inspections. */
function* readElfSectionDirectory(fileSize) {
	const prefix = yield request(fileSize, 0n, 16n);
	const headerSize = prefix[4] === 1 ? 52 : 64;
	const bytes = yield request(fileSize, 0n, BigInt(headerSize));
	const parsed = yield* readElfTableDeclarations(bytes, fileSize);
	if (!parsed.ok) return reject(parsed.error);
	const { header, programs, sections: sectionTable } = parsed.value;
	const { elfClass: bits, byteOrder, machine } = header;
	const little = byteOrder === "little";
	const { offset: program_offset, width: program_width, count: program_count } = programs;
	const { offset: sectionOffset, width: sectionWidth, count, namesIndex } = sectionTable;
	const programDeclarations = [];
	if (program_count !== 0) {
		const programBytes = yield request(fileSize, program_offset, BigInt(program_count) * BigInt(program_width));
		for (let index = 0; index < program_count; index++) {
			const at = index * program_width;
			const parsedProgram = readElfProgramHeader(programBytes.subarray(at, at + program_width), bits, little);
			if (!parsedProgram.ok) return reject(parsedProgram.error.message);
			const program = parsedProgram.value;
			const { type } = program;
			const header_offset = exact(program_offset) + at;
			const span = {
				header_offset,
				flags: program.flags,
				file_offset: program.offset,
				virtual_address: program.virtualAddress,
				file_size: program.fileSize,
				memory_size: program.memorySize,
				alignment: program.alignment
			};
			if (type === 1) programDeclarations.push({
				type,
				...span
			});
			else if (type === 2) programDeclarations.push({
				type,
				header_offset,
				offset: program.offset,
				size: program.fileSize
			});
			else if (type === 4) programDeclarations.push({
				type: 4,
				...span
			});
			else if (type === 3) programDeclarations.push({
				type: 3,
				...span
			});
			else if (type === 1685382480) programDeclarations.push({
				type: ELF_PT_GNU_EH_FRAME,
				...span
			});
			else if (type === 1685382481) programDeclarations.push({
				type: ELF_PT_GNU_STACK,
				...span
			});
			else if (type === 1685382482) programDeclarations.push({
				type: ELF_PT_GNU_RELRO,
				...span
			});
			else if (type === 1685382483) programDeclarations.push({
				type: ELF_PT_GNU_PROPERTY,
				...span
			});
		}
	}
	const sections = [];
	let section_names_limitation;
	if (count !== 0) {
		const table = yield request(fileSize, sectionOffset, BigInt(count) * BigInt(sectionWidth));
		let names = null;
		if (namesIndex !== 0) {
			const h = namesIndex * sectionWidth;
			const parsedNames = readElfSectionHeader(table.subarray(h, h + sectionWidth), bits, little);
			if (!parsedNames.ok) return reject(parsedNames.error.message);
			const namesSection = parsedNames.value;
			if (namesSection.type !== 3) reject("ELF section name table is not a string table");
			const rawNames = yield request(fileSize, namesSection.offset, namesSection.size);
			const decoded = decodeElfSectionNameTable(rawNames, namesSection.flags, bits, little, Math.max(0, STRUCTURE_BYTES - rawNames.length));
			if (decoded.state === "malformed") return reject(decoded.message);
			if (decoded.state === "limit") throw new BinaryResourceFailure("structure", STRUCTURE_BYTES, `Decoded ELF section names require ${String(decoded.requiredBytes)} bytes, above the ${String(decoded.maximumBytes)}-byte remaining structural budget`, "structure", "bytes");
			if (decoded.state === "unsupported") section_names_limitation = `ELF section names are unavailable because compression type ${String(decoded.compressionType)} is unsupported`;
			else names = decoded.bytes;
		} else if (count > 1) {
			section_names_limitation = "ELF section names are unavailable because no section-name string table is declared";
		}
		const decodedNames = new Map();
		let nameBytes = 0;
		for (let index = 0; index < count; index++) {
			const h = index * sectionWidth;
			const parsedSection = readElfSectionHeader(table.subarray(h, h + sectionWidth), bits, little);
			if (!parsedSection.ok) return reject(parsedSection.error.message);
			const section = parsedSection.value;
			const nameOffset = section.nameOffset;
			let name = null;
			let name_state = "unavailable";
			if (names !== null) {
				let decoded = decodedNames.get(nameOffset);
				if (decoded === undefined) {
					const observed = observeElfStringTableEntry(names, nameOffset, 65536);
					nameBytes += observed.examinedBytes;
					if (nameBytes > STRUCTURE_BYTES) throw new BinaryResourceFailure("structure", STRUCTURE_BYTES, "Decoded ELF section names exceed the 16 MiB structural budget", "structure", "bytes");
					decoded = {
						name: elfStringTableText(observed),
						state: observed.state === "terminated" ? "known" : observed.state === "outside" ? "unavailable" : "truncated"
					};
					if (observed.state === "outside") section_names_limitation ??= "ELF section names are incomplete because a name offset is outside its string table";
					else if (observed.state === "truncated") section_names_limitation ??= "ELF section names are unavailable because a name is not NUL-terminated";
					if (observed.state !== "outside") decodedNames.set(nameOffset, decoded);
				}
				name_state = decoded.state;
				name = decoded.name;
			}
			const { type, offset, size } = section;
			sections.push({
				index,
				name,
				name_state,
				header_offset: exact(sectionOffset) + h,
				offset,
				size,
				address: section.address,
				type,
				flags: section.flags,
				link: section.link,
				info: section.info,
				entry_size: section.entrySize,
				alignment: section.alignment,
				file_backed: type !== 8 && declaredFileRange(fileSize, offset, size).file_backed,
				compressed: section.compressed
			});
		}
	}
	return {
		format: "elf",
		elf_os_abi: header.osAbi,
		elf_type: header.type,
		bits,
		little,
		machine,
		flags: header.flags,
		...section_names_limitation === undefined ? {} : { section_names_limitation },
		programs: programDeclarations,
		sections
	};
}
function* readPeSectionDirectory(fileSize) {
	const dos = new BinaryReader(yield request(fileSize, 0n, 64n), true, "pe");
	if (dos.u16(0) !== 23117) reject("Missing DOS MZ header");
	const evidence = parseMzHeaderEvidence(dos.bytes, fileSize);
	const observed = evidence.windowsHeader;
	if (observed.state === "absent" || observed.state === "header-needed") return reject("MZ header does not declare a PE image");
	if (observed.state === "declared" && observed.signature === "PE") {
		const limitation = mzWindowsHeaderLayoutLimitation(observed);
		if (limitation !== undefined) throw new BinaryFormatFailure("unsupported", limitation);
	}
	const pe = observed.offset;
	request(fileSize, BigInt(pe), BigInt(PE_COFF_FRAME_BYTES));
	const frame = yield* observePeCoffFrame(dos.bytes, fileSize, evidence);
	if (frame.kind !== "pe") return reject("PE signature is invalid");
	const limitation = mzWindowsHeaderLayoutLimitation(frame.observation);
	if (limitation !== undefined) throw new BinaryFormatFailure("unsupported", limitation);
	const { coff: parsedCoff } = frame;
	if (!parsedCoff.ok) return reject(parsedCoff.error.message);
	const { sectionCount: count, optionalHeaderSize: optionalSize, machine, characteristics, symbolTableOffset, symbolCount } = parsedCoff.value;
	const optional = readPeOptionalHeaderStructure(yield request(fileSize, BigInt(pe + PE_COFF_FRAME_BYTES), BigInt(optionalSize)));
	if (!optional.ok) {
		switch (optional.error.reason) {
			case "truncated-magic": return reject("16-bit field range is truncated or outside the file");
			case "unsupported-magic": throw new BinaryFormatFailure("unsupported", "Only PE32/PE32+ images are supported");
			case "truncated-fixed-fields":
			case "truncated-directory-table": return reject("PE optional header or data directories are truncated");
		}
	}
	const { bits } = optional.value;
	const { sectionTableOffset, sectionTableBytes } = peSectionTableExtent(pe + PE_COFF_FRAME_BYTES, optionalSize, count);
	const table = yield request(fileSize, BigInt(sectionTableOffset), BigInt(sectionTableBytes));
	const sections = [];
	for (let index = 0; index < count; index++) {
		const at = index * 40;
		const parsed = readPeSectionHeader(table.subarray(at, at + 40));
		if (!parsed.ok) return reject(parsed.error.message);
		const row = parsed.value;
		sections.push({
			index,
			name: row.name,
			name_state: "known",
			header_offset: sectionTableOffset + at,
			offset: BigInt(row.offset),
			size: BigInt(row.size),
			address: BigInt(row.virtual_address),
			type: 0,
			flags: BigInt(row.characteristics),
			link: 0,
			info: 0,
			entry_size: 0n,
			alignment: 1n,
			file_backed: declaredFileRange(fileSize, BigInt(row.offset), BigInt(row.size)).file_backed,
			compressed: false
		});
	}
	return {
		format: "pe",
		pe_symbol_table: {
			offset: symbolTableOffset,
			count: symbolCount
		},
		elf_os_abi: null,
		bits,
		little: true,
		machine,
		flags: characteristics,
		programs: [],
		sections
	};
}
var ELF_PT_NOTE, ELF_PT_INTERP, ELF_PT_GNU_EH_FRAME, ELF_PT_GNU_STACK, ELF_PT_GNU_RELRO, ELF_PT_GNU_PROPERTY, STRUCTURE_BYTES, reject, exact, request, driveFromBuffer, readElfDirectoryFromBuffer, readElfTableDeclarationsFromBuffer, assertElfDeclaredRangesFromBuffer;
function init_nativeSectionDirectory() {
	return (init_nativeSectionDirectory = __esmMin((() => {
		init_elfStringTable();
		init_dosMz();
		init_elfSectionHeader();
		init_elfProgramHeader();
		init_peCoffHeader();
		init_peSectionHeader();
		init_elfDeclaredRanges();
		init_peOptionalHeader();
		init_binaryContainer();
		init_elfSectionNameTable();
		ELF_PT_NOTE = 4;
		ELF_PT_INTERP = 3;
		ELF_PT_GNU_EH_FRAME = 1685382480;
		ELF_PT_GNU_STACK = 1685382481;
		ELF_PT_GNU_RELRO = 1685382482;
		ELF_PT_GNU_PROPERTY = 1685382483;
		STRUCTURE_BYTES = 16 * 1024 * 1024;
		reject = (message) => {
			throw new BinaryFormatFailure("malformed", message);
		};
		exact = (value) => {
			if (value < 0n || value > BigInt(Number.MAX_SAFE_INTEGER)) reject("Native offset exceeds exact host precision");
			return Number(value);
		};
		request = (fileSize, offset, size) => {
			if (offset < 0n || size < 0n || offset > BigInt(fileSize) || size > BigInt(fileSize) - offset) reject("Native directory range is truncated or outside the file");
			if (size > BigInt(STRUCTURE_BYTES)) throw new BinaryResourceFailure("structure", STRUCTURE_BYTES, "Native directory exceeds the 16777216-byte (16 MiB) structural decoding budget. This release has no runtime override.", "structure", "bytes");
			return {
				offset: exact(offset),
				size: exact(size)
			};
		};
		driveFromBuffer = (bytes, steps) => {
			let next = steps.next();
			while (!next.done) {
				const { offset, size } = next.value;
				next = steps.next(bytes.subarray(offset, offset + size));
			}
			return next.value;
		};
		readElfDirectoryFromBuffer = (bytes) => driveFromBuffer(bytes, readElfSectionDirectory(bytes.length));
		readElfTableDeclarationsFromBuffer = (bytes) => driveFromBuffer(bytes, readElfTableDeclarations(bytes, bytes.length));
		assertElfDeclaredRangesFromBuffer = (bytes) => {
			const checked = driveFromBuffer(bytes, validateElfDeclaredRanges(bytes.subarray(0, 64), bytes.length));
			if (!checked.ok) reject(checked.error);
		};
	})))();
}

//#endregion
export { ELF_PT_GNU_EH_FRAME, ELF_PT_GNU_PROPERTY, ELF_PT_GNU_RELRO, ELF_PT_GNU_STACK, assertElfDeclaredRangesFromBuffer, decodeElfCompressedSection, decodeElfGnuZlibSection, decodeElfSectionNameTable, init_elfCompressedSection, init_elfSectionNameTable, init_nativeSectionDirectory, init_nodeCodecResult, nodeCodecResult, readElfDirectoryFromBuffer, readElfSectionDirectory, readElfSectionNameTableHeader, readElfTableDeclarationsFromBuffer, readPeSectionDirectory };