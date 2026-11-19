import { AnalysisInputError, AnalysisResourceConstraintError, AnalysisUnsupportedTargetError, } from "./analysisErrorCore.js";
import { ParseFailureError } from "./parseFailure.js";
/** A parse limit of `format`; any other cause, or another format's limit, is not one. */
export const isParseLimit = (cause, format) => cause instanceof ParseFailureError &&
    cause.failure.kind === "limit" &&
    cause.failure.format === format;
const reportedRequired = (required) => typeof required === "bigint" ? String(required) : required;
/**
 * The public refusal for a parse that stopped at a named limit. The reason is
 * the failure's detail (prefixed with `Selected artifact <path>:` when `path`
 * names one) and `reportedLimits` comes from the failure's `LimitRef`
 * (`{ boundary: name, maximum, required? }`), so neither is spelled again at
 * the catch site. The producer still supplies the recovery, which names a
 * budget only it knows.
 */
export const parseLimitConstraint = (operation, resource, cause, options) => {
    const { detail, limit } = cause.failure;
    const { path, ...errorOptions } = options;
    return new AnalysisResourceConstraintError(operation, resource, path === undefined ? detail : `Selected artifact ${path}: ${detail}`, {
        boundary: limit.name,
        maximum: limit.maximum,
        ...(limit.required === undefined
            ? {}
            : { required: reportedRequired(limit.required) }),
    }, { ...errorOptions, cause });
};
/**
 * The public refusal for a parser's format failure on the selected artifact.
 *
 * Malformed and truncated bytes are an invalid `field` (the input that
 * selected the artifact, `path` by default); unsupported bytes are an
 * unsupported target. A `limit` and any other cause return `undefined`:
 * a limit's recovery names a budget only its producer knows.
 */
export const parseFailureAnalysisError = (operation, path, cause, field = "path") => {
    if (!(cause instanceof ParseFailureError))
        return undefined;
    const { failure } = cause;
    switch (failure.kind) {
        case "limit":
            return undefined;
        case "unsupported":
            return new AnalysisUnsupportedTargetError(operation, path, failure.detail, { cause, undecodedContent: failure.undecodedContent });
        case "malformed":
        case "truncated":
            return new AnalysisInputError(operation, { cause }, [
                {
                    path: [field],
                    reason: "invalid_format",
                    message: `Selected artifact ${path}: ${failure.detail}`,
                },
            ]);
    }
};
