import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { IL2CPP_METADATA_MAGIC, init_il2cppMetadata } from "./analysisViewResult-6s1qviys.js";

//#region dist/domain/il2cpp/il2cppMetadataHeaderPrefix.js
var observeIl2cppMetadataHeaderPrefix;
function init_il2cppMetadataHeaderPrefix() {
	return (init_il2cppMetadataHeaderPrefix = __esmMin((() => {
		init_il2cppMetadata();
		observeIl2cppMetadataHeaderPrefix = (bytes) => {
			if (bytes.byteLength < 4) return {
				kind: "unavailable-magic",
				magic: null,
				rawVersion: null,
				version: null
			};
			const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
			const magic = view.getUint32(0, true);
			if (magic !== 4205910959) return {
				kind: "other-magic",
				magic,
				rawVersion: null,
				version: null
			};
			if (bytes.byteLength < 8) return {
				kind: "il2cpp",
				magic: IL2CPP_METADATA_MAGIC,
				rawVersion: null,
				version: null
			};
			return {
				kind: "il2cpp",
				magic: IL2CPP_METADATA_MAGIC,
				rawVersion: view.getUint32(4, true),
				version: view.getInt32(4, true)
			};
		};
	})))();
}

//#endregion
export { init_il2cppMetadataHeaderPrefix, observeIl2cppMetadataHeaderPrefix };