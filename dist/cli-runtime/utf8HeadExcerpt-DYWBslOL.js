import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { excerptText, init_excerpt } from "./zipEndOfCentralDirectory-ClOPr9Cw.js";

//#region dist/domain/utf8HeadExcerpt.js
var utf8HeadExcerpt;
function init_utf8HeadExcerpt() {
	return (init_utf8HeadExcerpt = __esmMin((() => {
		init_excerpt();
		utf8HeadExcerpt = (text, maximumBytes) => {
			if (maximumBytes <= 0) return {
				text: excerptText(""),
				bytes: 0,
				truncated: text.length > 0
			};
			const { read, written } = new TextEncoder().encodeInto(text, new Uint8Array(Math.min(maximumBytes, text.length * 3)));
			return {
				text: excerptText(text.slice(0, read)),
				bytes: written,
				truncated: read < text.length
			};
		};
	})))();
}

//#endregion
export { init_utf8HeadExcerpt, utf8HeadExcerpt };