import { decodeXmlPropertyList } from "./propertyListXml.js";
import { decodeOpenStepPropertyList, startsOpenStepPropertyList, } from "./propertyListOpenStep.js";
import { createPlistNumberCollector, } from "./apple/plistNumbers.js";
import { MAX_PLIST_DEPTH } from "./apple/plistValue.js";
import { createPlistDuplicateKeyCollector, } from "./apple/plistDuplicateKeys.js";
/** Decode XML or the existing OpenStep container form, retaining every dictionary key. */
export const parseXmlPropertyList = (text, maximumDepth = MAX_PLIST_DEPTH) => {
    if (!startsOpenStepPropertyList(text))
        return decodeXmlPropertyList(text, maximumDepth);
    const duplicates = createPlistDuplicateKeyCollector();
    return {
        value: decodeOpenStepPropertyList(text, maximumDepth, duplicates),
        numberLiterals: createPlistNumberCollector().result(true),
        duplicateKeys: duplicates.result(),
    };
};
