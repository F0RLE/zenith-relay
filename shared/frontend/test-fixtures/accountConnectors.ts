const codex = {
  id: "openai.codex", providerFamily: "openai", oauthClientKind: "codex", signInFlow: "authorization_code_pkce",
};
const siwc = {
  id: "openai.siwc", providerFamily: "openai", oauthClientKind: "siwc", signInFlow: "dynamic_client_pkce",
};
const excel = {
  id: "openai.excel_bps", providerFamily: "openai", oauthClientKind: "excel_bps", signInFlow: "authorization_code_pkce",
};
const future = { id: "google.fixture", providerFamily: "google", signInFlow: "device_authorization" };

export const accountConnectorCases = [
  { catalog: [excel, codex, siwc], methods: ["excel_bps", "codex", "siwc"] },
  { catalog: [siwc, future, codex], methods: ["siwc", "codex"] },
  { catalog: [codex], methods: ["codex"] },
  { catalog: [future], methods: [] },
  { catalog: [], methods: [] },
  { catalog: [siwc, siwc], methods: [] },
  { catalog: [{ ...codex, oauthClientKind: undefined }], methods: [] },
  { catalog: [{ ...codex, providerFamily: "anthropic" }, siwc], methods: ["siwc"] },
  { catalog: [{ ...codex, signInFlow: "device_authorization" }], methods: [] },
  { catalog: [{ ...siwc, oauthClientKind: "codex" }], methods: [] },
  { catalog: [{ ...siwc, id: "google.siwc" }], methods: [] },
] as const;
