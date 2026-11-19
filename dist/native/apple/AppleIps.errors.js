/** The ParseFailure format of an Apple DiagnosticReports `.ips` crash report. */
export const APPLE_IPS_FORMAT = "apple-ips";
/** Resource boundary exceeded while walking an IPS crash report. */
export class AppleIpsResourceFailure extends Error {
    boundary;
    maximum;
    constructor(boundary, maximum, message) {
        super(message);
        this.boundary = boundary;
        this.maximum = maximum;
        this.name = "AppleIpsResourceFailure";
    }
}
