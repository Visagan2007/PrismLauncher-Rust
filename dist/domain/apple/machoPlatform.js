import { LC } from "./machoLoadCommandCodes.js";
/** loader.h LC_VERSION_MIN_* command codes and their device platforms. */
export const MACHO_VERSION_MIN_PLATFORMS = new Map([
    [LC.VERSION_MIN_MACOSX, 1],
    [LC.VERSION_MIN_IPHONEOS, 2],
    [LC.VERSION_MIN_TVOS, 3],
    [LC.VERSION_MIN_WATCHOS, 4],
]);
/**
 * dyld derives legacy simulator platforms from the CPU type. tvOS uses
 * x86_64 only; iOS and watchOS also recognize i386. Explicit LC_BUILD_VERSION
 * platforms do not use this rule.
 */
export const legacyMachoPlatform = (platform, cpuType) => {
    if (platform === 3)
        return cpuType === 0x01000007 ? 8 : 3;
    if (cpuType === 7 || cpuType === 0x01000007) {
        if (platform === 2)
            return 7;
        if (platform === 4)
            return 9;
    }
    return platform;
};
