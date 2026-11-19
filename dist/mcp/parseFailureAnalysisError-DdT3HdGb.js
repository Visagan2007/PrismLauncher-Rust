import { t as __esmMin } from "./rolldown-runtime-BjeaiXFo.js";
import { i as init_parseFailure, t as ParseFailureError } from "./parseFailure-DO_X40ER.js";
import { _ as init_analysisErrorCore, d as AnalysisUnsupportedTargetError, l as AnalysisResourceConstraintError, o as AnalysisInputError } from "./analysisErrorCore-CrdY4k0A.js";

//#region dist/domain/parseFailureAnalysisError.js
var isParseLimit, reportedRequired, parseLimitConstraint, parseFailureAnalysisError;
function init_parseFailureAnalysisError() {
	return (init_parseFailureAnalysisError = __esmMin((() => {
		init_analysisErrorCore();
		init_parseFailure();
		isParseLimit = (cause, format) => cause instanceof ParseFailureError && cause.failure.kind === "limit" && cause.failure.format === format;
		reportedRequired = (required) => typeof required === "bigint" ? String(required) : required;
		parseLimitConstraint = (operation, resource, cause, options) => {
			const { detail, limit } = cause.failure;
			const { path, ...errorOptions } = options;
			return new AnalysisResourceConstraintError(operation, resource, path === undefined ? detail : `Selected artifact ${path}: ${detail}`, {
				boundary: limit.name,
				maximum: limit.maximum,
				...limit.required === undefined ? {} : { required: reportedRequired(limit.required) }
			}, {
				...errorOptions,
				cause
			});
		};
		parseFailureAnalysisError = (operation, path, cause, field = "path") => {
			if (!(cause instanceof ParseFailureError)) return undefined;
			const { failure } = cause;
			switch (failure.kind) {
				case "limit": return undefined;
				case "unsupported": return new AnalysisUnsupportedTargetError(operation, path, failure.detail, {
					cause,
					undecodedContent: failure.undecodedContent
				});
				case "malformed":
				case "truncated": return new AnalysisInputError(operation, { cause }, [{
					path: [field],
					reason: "invalid_format",
					message: `Selected artifact ${path}: ${failure.detail}`
				}]);
			}
		};
	})))();
}

//#endregion
export { parseLimitConstraint as i, isParseLimit as n, parseFailureAnalysisError as r, init_parseFailureAnalysisError as t };