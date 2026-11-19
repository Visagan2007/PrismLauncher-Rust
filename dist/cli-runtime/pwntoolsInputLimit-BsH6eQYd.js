import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { currentAnalysisOperationSnapshot, init_analysisOperationSnapshot } from "./internalInvariant-BT09p2Ms.js";
import { PWNTOOLS_LIMITS, init_pwntoolsResourceLimits } from "./urlComponents-DGd7ek1S.js";
import { z } from "zod";

//#region dist/config/pwntoolsInputLimit.js
var MAXIMUM_INPUT_BYTES, pwntoolsInputBytesSchema, CONSTRAINT, pwntoolsInputBytes;
function init_pwntoolsInputLimit() {
	return (init_pwntoolsInputLimit = __esmMin((() => {
		init_analysisOperationSnapshot();
		init_pwntoolsResourceLimits();
		MAXIMUM_INPUT_BYTES = 1024 * 1024 * 1024;
		pwntoolsInputBytesSchema = z.string().regex(/^[1-9]\d*$/u, "must be a positive decimal integer").transform(Number).pipe(z.int().safe().max(MAXIMUM_INPUT_BYTES));
		CONSTRAINT = `REA_PWNTOOLS_MAX_INPUT_BYTES must be a decimal integer from 1 to ` + `${String(MAXIMUM_INPUT_BYTES)} bytes, and REA never installs Python or packages.`;
		pwntoolsInputBytes = (environment) => {
			const override = currentAnalysisOperationSnapshot()?.overrides["pwntools.max_input_bytes"];
			if (override !== undefined) return {
				configured: true,
				bytes: override,
				source: "runtime"
			};
			const value = environment.REA_PWNTOOLS_MAX_INPUT_BYTES;
			if (value === undefined) return {
				configured: true,
				bytes: PWNTOOLS_LIMITS.input_bytes,
				source: "default"
			};
			const parsed = pwntoolsInputBytesSchema.safeParse(value);
			return parsed.success ? {
				configured: true,
				bytes: parsed.data,
				source: "setting"
			} : {
				configured: false,
				error: CONSTRAINT
			};
		};
	})))();
}

//#endregion
export { init_pwntoolsInputLimit, pwntoolsInputBytes, pwntoolsInputBytesSchema };