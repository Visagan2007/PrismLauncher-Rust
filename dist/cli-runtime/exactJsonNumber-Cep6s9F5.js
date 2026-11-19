import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { init_jsonValue, jsonValueSchema } from "./jsonSerialization-BPDUvzbs.js";
import { init_safeJson, safeParseJson } from "./safeJson-B_uAEw8H.js";
import { isSafeNumber } from "lossless-json";

//#region dist/domain/boundedList.js
var boundedList, BoundedListCollector, describeBoundedList;
function init_boundedList() {
	return (init_boundedList = __esmMin((() => {
		boundedList = (items, maximum, omitted = 0) => ({
			items: items.slice(0, maximum),
			omitted: omitted + Math.max(0, items.length - maximum)
		});
		BoundedListCollector = class {
			maximum;
			#items = [];
			#omitted = 0;
			constructor(maximum) {
				this.maximum = maximum;
			}
			push(item) {
				if (this.#items.length < this.maximum) this.#items.push(item);
				else this.#omitted += 1;
			}
			/** Whether a retained item equals `item`; omitted items are not kept. */
			retains(item) {
				return this.#items.includes(item);
			}
			toList() {
				return {
					items: [...this.#items],
					omitted: this.#omitted
				};
			}
		};
		describeBoundedList = (list, separator) => {
			if (list.omitted === 0) return list.items.join(separator);
			const rest = `and ${String(list.omitted)} more`;
			return list.items.length === 0 ? rest : `${list.items.join(separator)}${separator}${rest}`;
		};
	})))();
}

//#endregion
//#region dist/domain/exactJsonNumber.js
var isExactJsonNumber, parseExactJson;
function init_exactJsonNumber() {
	return (init_exactJsonNumber = __esmMin((() => {
		init_jsonValue();
		init_safeJson();
		isExactJsonNumber = (value, source) => source !== undefined && isSafeNumber(source) && isSafeNumber(String(value)) && !Object.is(value, -0);
		parseExactJson = (text) => {
			const parsed = safeParseJson(text, (_key, value, context) => {
				if (typeof value === "number" && !isExactJsonNumber(value, context?.source)) throw new RangeError("JSON numeric conversion would lose recorded data");
				return value;
			});
			if (!parsed.ok) return undefined;
			const value = jsonValueSchema.safeParse(parsed.value);
			return value.success ? value.data : undefined;
		};
	})))();
}

//#endregion
export { BoundedListCollector, boundedList, describeBoundedList, init_boundedList, init_exactJsonNumber, isExactJsonNumber, parseExactJson };