import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { absoluteCallerPath, init_callerPath } from "./unicodeCodePointOrder-DaSUlMHd.js";
import { init_executableSearch, posixPathCandidates } from "./executableSearch-DDedsLwe.js";
import { constants } from "node:fs";
import { access, stat } from "node:fs/promises";

//#region dist/desktop/ProgramLookup.js
var isExecutable, resolveProgram;
function init_ProgramLookup() {
	return (init_ProgramLookup = __esmMin((() => {
		init_callerPath();
		init_executableSearch();
		isExecutable = async (path) => {
			try {
				await access(path, constants.X_OK);
				return (await stat(path)).isFile();
			} catch {
				return false;
			}
		};
		resolveProgram = async (program, environment, startedIn) => {
			if (program.includes("/")) {
				const path = absoluteCallerPath(program, { cwd: startedIn });
				return await isExecutable(path) ? {
					path,
					fromRelativeEntry: false
				} : undefined;
			}
			if (environment.PATH === undefined) return undefined;
			for (const candidate of posixPathCandidates(program, environment.PATH, {
				relativeEntries: "resolve",
				workingDirectory: startedIn
			})) if (await isExecutable(candidate.path)) return {
				path: candidate.path,
				fromRelativeEntry: candidate.relativeEntry
			};
			return undefined;
		};
	})))();
}

//#endregion
export { init_ProgramLookup, resolveProgram };