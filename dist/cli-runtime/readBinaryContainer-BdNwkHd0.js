import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { BinaryFormatFailure, init_binaryContainer } from "./unicodeCodePointOrder-DaSUlMHd.js";
import { classifyFatContainerIdentity, init_machoContainer, readFatContainerHeader, readFatHeaderPrefix, readMachoHeaderPrefixFacts } from "./machoLoadCommands-Bv_WEdCD.js";
import { init_elfImage, init_peImage, readElfImage, readPeImage } from "./elfImage-D4mf1sz7.js";
import { init_machoImage, readMachoImage } from "./machoImage-BONgqUrf.js";

//#region dist/domain/native/readBinaryContainer.js
var readBinaryContainer;
function init_readBinaryContainer() {
	return (init_readBinaryContainer = __esmMin((() => {
		init_binaryContainer();
		init_machoContainer();
		init_elfImage();
		init_peImage();
		init_machoImage();
		readBinaryContainer = (bytes) => {
			if (bytes.subarray(0, 4).equals(Buffer.from([
				127,
				69,
				76,
				70
			]))) return readElfImage(bytes);
			if (bytes.subarray(0, 2).equals(Buffer.from("MZ"))) return readPeImage(bytes);
			if (bytes.length >= 4) {
				const fatPrefix = readFatHeaderPrefix(bytes);
				if (fatPrefix.state === "incomplete" || fatPrefix.state === "parsed") {
					const fatHeader = readFatContainerHeader(bytes, bytes.length);
					if (fatHeader.state === "malformed") throw new BinaryFormatFailure("malformed", fatHeader.reason);
					const identity = fatHeader.state === "parsed" ? classifyFatContainerIdentity(fatHeader, (offset) => {
						if (offset >= bytes.length) return undefined;
						if (offset + 4 > bytes.length) return null;
						return bytes.readUInt32BE(offset);
					}) : undefined;
					const confirmedFatMachO = identity?.state === "mach-o";
					if (confirmedFatMachO) throw new BinaryFormatFailure("unsupported", "Universal/fat Mach-O containers require selecting a thin slice");
				}
				if (readMachoHeaderPrefixFacts(bytes).format !== null) return readMachoImage(bytes);
			}
			throw new BinaryFormatFailure("unsupported", "Only ELF, PE, and thin Mach-O native images are supported");
		};
	})))();
}

//#endregion
export { init_readBinaryContainer, readBinaryContainer };