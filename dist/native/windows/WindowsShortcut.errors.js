/** Resource boundary exceeded while walking a Shell Link file. */
export class WindowsShortcutResourceFailure extends Error {
    boundary;
    maximum;
    constructor(boundary, maximum, message) {
        super(message);
        this.boundary = boundary;
        this.maximum = maximum;
        this.name = "WindowsShortcutResourceFailure";
    }
}
