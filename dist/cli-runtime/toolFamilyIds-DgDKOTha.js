import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";

//#region dist/contracts/toolFamilyIds.js
var TOOL_FAMILY_IDS, isToolFamilyId, registerToolFamilies;
function init_toolFamilyIds() {
	return (init_toolFamilyIds = __esmMin((() => {
		TOOL_FAMILY_IDS = [
			"direct",
			"enhanced",
			"native",
			"artifact",
			"managed",
			"firmware",
			"android",
			"pcap",
			"flutter",
			"frida",
			"apktool",
			"jeb",
			"adb",
			"browser",
			"electron",
			"javascript-runtime",
			"application",
			"session"
		];
		isToolFamilyId = (value) => TOOL_FAMILY_IDS.includes(value);
		registerToolFamilies = (registrars) => {
			for (const id of TOOL_FAMILY_IDS) registrars[id]();
		};
	})))();
}

//#endregion
export { TOOL_FAMILY_IDS, init_toolFamilyIds, isToolFamilyId };