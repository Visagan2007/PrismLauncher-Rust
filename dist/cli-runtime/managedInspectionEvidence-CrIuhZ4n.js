import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";
import { AnalysisInputError, EvidenceIntegrityError, init_analysisErrorCore, init_evidenceErrors } from "./jsonSerialization-BPDUvzbs.js";
import { err, init_result, ok } from "./cliBuiltinArguments-CqSJFnNt.js";
import { evidenceFileTarget, init_evidence, init_evidenceValidation, readEvidence, readEvidencePayload } from "./nativeValueFlow-D3PAP68n.js";

//#region dist/domain/managed/managedInspectionEvidence.js
var managedTokenScopesMatch, readManagedInspectionEvidence, validateManagedTokenScope, integrityFailure;
function init_managedInspectionEvidence() {
	return (init_managedInspectionEvidence = __esmMin((() => {
		init_evidence();
		init_analysisErrorCore();
		init_evidenceErrors();
		init_evidenceValidation();
		init_result();
		managedTokenScopesMatch = (leftMvid, rightMvid) => leftMvid !== null && rightMvid !== null && leftMvid.toLowerCase() === rightMvid.toLowerCase();
		readManagedInspectionEvidence = (rawEvidence, operation, schema, selection) => {
			const record = readEvidence(rawEvidence);
			if (!record.ok) return record;
			const evidence = record.value;
			if (evidence.operation !== operation || evidence.predicate_type !== "rea.analysis") {
				const message = `Expected rea.analysis ${operation} Evidence, received ${evidence.predicate_type} ${evidence.operation}`;
				return err(new AnalysisInputError(selection.operation, { userMessage: message }, [{
					path: selection.path,
					reason: "invalid_value",
					message
				}]));
			}
			const payload = readEvidencePayload(schema, evidence.normalized_result, { within: ["normalized_result"] });
			if (!payload.ok) return payload;
			const result = payload.value;
			const artifactSha256 = result.artifact.sha256;
			const subjectSha256 = evidenceFileTarget(evidence)?.sha256;
			if (subjectSha256 !== undefined && artifactSha256 !== subjectSha256) return err(integrityFailure(`Managed Evidence ${operation} (${evidence.evidence_id}) subject SHA-256 ${subjectSha256} does not match normalized artifact SHA-256 ${artifactSha256}`));
			const scope = validateManagedTokenScope(result, operation, evidence.evidence_id);
			if (!scope.ok) return scope;
			return ok({
				evidence,
				result
			});
		};
		validateManagedTokenScope = (result, operation, evidenceId) => {
			const artifactSha256 = result.artifact.sha256;
			const scope = result.identity_scope;
			if (scope !== undefined && scope.requires_artifact_sha256 !== artifactSha256) return err(integrityFailure(`Managed Evidence ${operation} (${evidenceId}) token scope SHA-256 ${scope.requires_artifact_sha256} does not match normalized artifact SHA-256 ${artifactSha256}`));
			const moduleMvid = result.module?.mvid ?? null;
			const scopedMvid = scope?.requires_mvid;
			if (scopedMvid !== undefined && scopedMvid?.toLowerCase() !== moduleMvid?.toLowerCase()) return err(integrityFailure(`Managed Evidence ${operation} (${evidenceId}) token scope MVID ${String(scopedMvid)} does not match module MVID ${String(moduleMvid)}`));
			return ok(undefined);
		};
		integrityFailure = (message) => new EvidenceIntegrityError(message, { userMessage: message });
	})))();
}

//#endregion
export { init_managedInspectionEvidence, managedTokenScopesMatch, readManagedInspectionEvidence, validateManagedTokenScope };