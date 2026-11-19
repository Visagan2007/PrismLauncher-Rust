import { __esmMin } from "./rolldown-runtime-DXoylpqc.js";

//#region dist/contracts/catalog/recordedCatalogDigests.js
var RECORDED_CATALOG_DIGEST_PROFILES, RECORDED_DEFAULT_CATALOG_IDENTITY;
function init_recordedCatalogDigests() {
	return (init_recordedCatalogDigests = __esmMin((() => {
		RECORDED_CATALOG_DIGEST_PROFILES = Object.freeze({
			"off": Object.freeze({
				"tools_sha256": "068e1b1b55fe425fc3d29b4ba672801176df23b7a540541323565fcc6943ce92",
				"prompts_sha256": "60078bd8ef8bd152b51440e7579fba2059beec18fec5148dd0ec10ef013213fe",
				"combined_sha256": "2c3cd50ee17b436e22d256b8026dd919007811b725d81ab5a2e5cc65c8037492"
			}),
			"compact": Object.freeze({
				"tools_sha256": "dd2b23f6f5878f27041f307daf08216f1e50d6bf97e507c9bcf55e783ef220c4",
				"prompts_sha256": "60078bd8ef8bd152b51440e7579fba2059beec18fec5148dd0ec10ef013213fe",
				"combined_sha256": "c0fc88b0ef95d1dccd8ee0afd508d6558b54544c99558c584470ea697d50bf7e"
			})
		});
		RECORDED_DEFAULT_CATALOG_IDENTITY = Object.freeze({
			counts: Object.freeze({
				"cli_commands": 201,
				"mcp_tools": 260,
				"mcp_prompts": 6
			}),
			digests: Object.freeze({
				"tools_sha256": "068e1b1b55fe425fc3d29b4ba672801176df23b7a540541323565fcc6943ce92",
				"prompts_sha256": "60078bd8ef8bd152b51440e7579fba2059beec18fec5148dd0ec10ef013213fe",
				"combined_sha256": "2c3cd50ee17b436e22d256b8026dd919007811b725d81ab5a2e5cc65c8037492"
			})
		});
	})))();
}

//#endregion
export { RECORDED_CATALOG_DIGEST_PROFILES, RECORDED_DEFAULT_CATALOG_IDENTITY, init_recordedCatalogDigests };