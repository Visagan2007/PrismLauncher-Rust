import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";
import { LC, init_machoLoadCommandCodes, init_machoLoadCommands, readMachoCommandStringBytes } from "./machoLoadCommands-Bv_WEdCD.js";

//#region dist/domain/apple/machoDylibCommand.js
var DEPENDENCY_COMMANDS, machoDependencyCommand, readMachoDylibCommandFacts;
function init_machoDylibCommand() {
	return (init_machoDylibCommand = __esmMin((() => {
		init_machoLoadCommandCodes();
		init_result();
		init_machoLoadCommands();
		DEPENDENCY_COMMANDS = new Map([
			[LC.LOAD_DYLIB, "LC_LOAD_DYLIB"],
			[LC.LOAD_WEAK_DYLIB, "LC_LOAD_WEAK_DYLIB"],
			[LC.REEXPORT_DYLIB, "LC_REEXPORT_DYLIB"],
			[LC.LAZY_LOAD_DYLIB, "LC_LAZY_LOAD_DYLIB"],
			[LC.LOAD_UPWARD_DYLIB, "LC_LOAD_UPWARD_DYLIB"]
		]);
		machoDependencyCommand = (code) => DEPENDENCY_COMMANDS.get(code) ?? null;
		readMachoDylibCommandFacts = (body, littleEndian) => {
			if (body.byteLength < 24) return err({
				_tag: "InvalidMachoDylibCommand",
				reason: "truncated-header"
			});
			const name = readMachoCommandStringBytes(body, 24, littleEndian);
			if (!name.ok) return name;
			const view = new DataView(body.buffer, body.byteOffset, body.byteLength);
			const timestampOrMarker = view.getUint32(12, littleEndian);
			const usesFlags = name.value.offset === 28 && body.byteLength >= 28 && timestampOrMarker === 443815936;
			return ok({
				encoding: usesFlags ? "dylib_use_command" : "dylib_command",
				flags: usesFlags ? view.getUint32(24, littleEndian) : null,
				currentVersion: view.getUint32(16, littleEndian),
				compatibilityVersion: view.getUint32(20, littleEndian),
				timestampOrMarker,
				nameOffset: name.value.offset,
				nameBytes: name.value.bytes
			});
		};
	})))();
}

//#endregion
export { init_machoDylibCommand, machoDependencyCommand, readMachoDylibCommandFacts };