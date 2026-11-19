import { __esmMin, __exportAll } from "./rolldown-runtime-DXoylpqc.js";
import { init_localPath, localPathStringSchema } from "./jsonSerialization-BPDUvzbs.js";
import { init_analysisErrorProjection, projectAnalysisError } from "./analysisErrorProjection-D3Lp6bgm.js";
import { analysisInputErrorFromIssues, init_inputIssueProjection } from "./inputIssueProjection-DR-o5Z1p.js";
import { CLI_COMMANDS, init_cliCommandNames } from "./cliCommandNames-DZy9lizl.js";
import { init_commandRegistry, registerCliCommand } from "./commandRegistry-DHcPW-cJ.js";
import { init_cliLogging, logCliCommand } from "./cliLogging-C7QQiaZ6.js";
import { ArtifactResourceScope, init_ArtifactResourceScope, init_resources } from "./resources-CT9Gj6HI.js";
import { init_commandCancellation, withCommandCancellation } from "./commandCancellation-Bz_K8loo.js";
import { contractNamed, init_contractCliDescription, init_contractCommand, init_jsonInputArgument, jsonInputArgument, registerContractDocumentCommand } from "./contractCommand-a0bHCgE7.js";
import { init_EvidenceBundleCommands, inspectEvidenceBundleCommand } from "./EvidenceBundleCommands-s3iBPeoo.js";
import { ANALYSIS_VIEW_PROVIDER, init_investigationProviders } from "./investigationProviders-TuoKl-Yg.js";
import { init_AnalysisViewService, inspectAnalysisView } from "./AnalysisViewService-Bhk29hc7.js";
import { finishAnalysisCommand, init_finishAnalysisCommand } from "./finishAnalysisCommand-DTLncC8e.js";
import { init_cliJsonInput, parseCliJsonInput } from "./cliJsonInput-B2zrhLS9.js";
import { getEvidenceBundleInputSchema, importEvidenceBundleInputSchema, init_sessionToolSchemas } from "./sessionToolContracts-DYiMUuEZ.js";
import { ANALYSIS_VIEW_TOOL_CONTRACTS, init_analysisViewToolContracts } from "./analysisViewToolContracts-Dk6pfdDZ.js";
import { z } from "zod";

//#region dist/cli/analysisViewCommands.js
var analysisViewCommands_exports = /* @__PURE__ */ __exportAll({ registerAnalysisViewCommands: () => registerAnalysisViewCommands });
var inspectEvidenceBundleCliInputSchema, registerAnalysisViewCommands;
function init_analysisViewCommands() {
	return (init_analysisViewCommands = __esmMin((() => {
		init_AnalysisViewService();
		init_resources();
		init_investigationProviders();
		init_EvidenceBundleCommands();
		init_analysisViewToolContracts();
		init_sessionToolSchemas();
		init_cliCommandNames();
		init_cliJsonInput();
		init_cliLogging();
		init_analysisErrorProjection();
		init_inputIssueProjection();
		init_commandRegistry();
		init_localPath();
		init_commandCancellation();
		init_contractCliDescription();
		init_contractCommand();
		init_finishAnalysisCommand();
		init_jsonInputArgument();
		inspectEvidenceBundleCliInputSchema = getEvidenceBundleInputSchema.safeExtend({ path: importEvidenceBundleInputSchema.shape.path });
		registerAnalysisViewCommands = (cli, logger) => {
			registerCliCommand(cli, CLI_COMMANDS.inspectEvidenceBundle, {
				description: "Inspect a local Evidence bundle completely, as discovery metadata, as a page of selected complete records, or as direct-link and retained-closure membership.",
				args: z.object({ inputJson: jsonInputArgument("JSON or JSON file with absolute path, detail, optional record filters, records or links offset/limit, and links traversal/link_status", inspectEvidenceBundleCliInputSchema) }),
				run: ({ args }) => withCommandCancellation((signal) => logCliCommand(logger, CLI_COMMANDS.inspectEvidenceBundle, async () => {
					const input = await parseCliJsonInput(args.inputJson, CLI_COMMANDS.inspectEvidenceBundle, signal);
					if (!input.ok) return input.error;
					const parsed = inspectEvidenceBundleCliInputSchema.safeParse(input.value);
					if (!parsed.success) return {
						error: "Evidence bundle inspection failed",
						...projectAnalysisError(analysisInputErrorFromIssues(CLI_COMMANDS.inspectEvidenceBundle, parsed.error.issues, input.value))
					};
					const result = await inspectEvidenceBundleCommand(parsed.data, signal);
					return result.ok ? result.value : {
						error: "Evidence bundle inspection failed",
						...projectAnalysisError(result.error)
					};
				}))
			});
			registerContractDocumentCommand(cli, logger, contractNamed(ANALYSIS_VIEW_TOOL_CONTRACTS, "inspect_analysis_view"), {
				description: "Project a selected view of completed Evidence JSON for a supported analysis operation. For inventory rows, use --format csv or --format tsv with --filter-output normalized_result.items and --columns logical_path,artifact_id (if those fields are included in the view).",
				document: "Inline workflow JSON or JSON file path",
				callerPaths: [["source", "path"]],
				cliOptions: { evidenceBundle: localPathStringSchema.optional().describe("Read the exact retained-evidence source ID from this local Evidence bundle without reopening the target; omit for inline Evidence") }
			}, async (document, { signal, operation, cliOptions }) => {
				const resources = new ArtifactResourceScope();
				const bundlePath = cliOptions.evidenceBundle;
				const result = await finishAnalysisCommand(() => inspectAnalysisView(document, undefined, {
					signal,
					resources,
					...bundlePath === undefined ? {} : { evidenceBundlePath: bundlePath }
				}), resources, ANALYSIS_VIEW_PROVIDER.id, operation, signal);
				return result.ok ? result.value : bundlePath === undefined ? {
					error: "Application workflow failed",
					...result.error
				} : result.error;
			});
		};
	})))();
}

//#endregion
export { analysisViewCommands_exports, init_analysisViewCommands };