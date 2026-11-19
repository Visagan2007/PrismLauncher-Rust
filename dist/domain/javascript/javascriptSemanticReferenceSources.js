import { semanticArrayIndex, } from "./javascriptSemanticPropertyPaths.js";
import { evaluateSemanticExpression, semanticValueDefinitelyDefined, } from "./javascriptSemanticValues.js";
import { semanticSlotAtPath } from "./javascriptSemanticSlots.js";
import { ambientPathMayObserveAt } from "./javascriptSemanticEffectLog.js";
/**
 * Node's wrapper module inherits require. A copy cannot read that delegate
 * unless an earlier own-slot write or opaque module escape may have exposed it.
 */
export const semanticCommonJsRequireOwnEnumerableAt = (capture, state) => ambientPathMayObserveAt(state, capture, ["commonjs-module", "require"], "contents");
/** Native array iteration preserves numeric slots only while its iterator is intact. */
export const semanticKnownArrayIteration = (value, state) => !state.arrayIterationUnknown &&
    value?.status === "array" &&
    value.items.every((item) => semanticArrayIndex(item.name) !== null);
/** Invocation spreads use the same native-iteration proof at their source read. */
export const semanticKnownArrayIterationAt = (node, state) => semanticKnownArrayIteration(evaluateSemanticExpression(node, state, node), state);
/** Numeric destructuring projections do not select slots of custom iterators. */
export const semanticReferenceIterationUnknown = (source, state) => source.iterationSources?.some((iterable) => !selectedReferenceIterationKnown(iterable, state)) === true;
const selectedReferenceIterationKnown = (source, state) => {
    let values = [evaluateSemanticExpression(source.node, state, source.node)];
    for (const key of source.projection) {
        if (typeof key === "object" && key !== null)
            return false;
        const selected = new Set();
        for (const value of values) {
            if (key === null) {
                // for-of projects any position of a native array. Its finite slot
                // inventory can prove every possible nested iterable without treating
                // a computed object property or custom iterator as an own-index read.
                if (!semanticKnownArrayIteration(value, state) ||
                    value.status !== "array" ||
                    value.unknownItems)
                    return false;
                for (const slot of value.items) {
                    if (slot.presence !== "present")
                        return false;
                    selected.add(slot.value);
                }
            }
            else {
                const slot = semanticSlotAtPath(value, [String(key)]);
                if (slot.presence !== "present")
                    return false;
                selected.add(slot.value);
            }
        }
        values = [...selected];
    }
    return values.every((value) => semanticKnownArrayIteration(value, state));
};
/** Exclude references whose source slot or destructuring fallback is absent. */
export const semanticReferenceSourcesInactive = (reference, state) => reference.requiredSources?.some((source) => !semanticReferenceIterationUnknown(source, state) &&
    semanticSelectedReferenceSlot(source, state, source.node)?.presence ===
        "absent") === true ||
    reference.fallbackSources?.some((source) => {
        // Selection precedes effects through the chosen reference. A later escape
        // cannot make a fallback that was excluded at destructuring reachable.
        const slot = semanticSelectedReferenceSlot(source, state, source.node);
        return (!semanticReferenceIterationUnknown(source, state) &&
            slot?.presence === "present" &&
            semanticValueDefinitelyDefined(slot.value));
    }) === true;
/** Select a retained source slot at its capture, before later effects. */
export const semanticSelectedReferenceSlot = (source, state, capturePoint) => {
    const path = [];
    for (const key of source.projection) {
        if (key === null || typeof key === "object")
            return undefined;
        path.push(String(key));
    }
    return semanticSlotAtPath(evaluateSemanticExpression(source.node, state, capturePoint), path);
};
