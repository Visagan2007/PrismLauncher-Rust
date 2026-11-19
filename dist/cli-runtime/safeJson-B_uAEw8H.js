import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { errorMessage, init_errorMessage } from "./jsonSerialization-BPDUvzbs.js";
import { init_strictUtf8, strictUtf8Decoder } from "./internalInvariant-BT09p2Ms.js";

//#region dist/domain/safeJson.js
var safeParseUtf8Json, safeParseJson;
function init_safeJson() {
	return (init_safeJson = __esmMin((() => {
		init_strictUtf8();
		init_errorMessage();
		safeParseUtf8Json = (bytes) => {
			let text;
			try {
				text = strictUtf8Decoder("preserve").decode(bytes);
			} catch (cause) {
				return {
					ok: false,
					error: errorMessage(cause),
					cause
				};
			}
			return safeParseJson(text);
		};
		safeParseJson = (value, reviver) => {
			try {
				return {
					ok: true,
					value: JSON.parse(value, reviver)
				};
			} catch (cause) {
				return {
					ok: false,
					error: errorMessage(cause),
					cause
				};
			}
		};
	})))();
}

//#endregion
export { init_safeJson, safeParseJson, safeParseUtf8Json };