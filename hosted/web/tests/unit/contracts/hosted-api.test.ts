import { expect, spyOn, test } from "bun:test";
import { readFileSync } from "node:fs";
import { checkListenerJoins, hostedRoutes, registrations } from "./hostedRoutes";
import { parseAccountPoolRotation } from "@/api/pool/poolRotation";
import { readOwnerProfileSessions } from "@/api/owner/ownerProfile";
import { changeCustomerAccess, isServiceMode } from "@/api/owner/ownerSession";
import { parseReadiness } from "@/api/owner/ownerReadiness";
import { readCustomerTotp, changeCustomerTotp } from "@/api/customer/customerSecurity";
import { accountImportLimit, accountMembershipLimit, changeLocalAccount, importLocalAccounts, readLocalAccounts,
  readLocalAccountIdentities, readLocalMemberRules, revealLocalAccountNotes, reviewLocalAccounts } from "@/api/accounts/localAccounts";
import { readLocalAutomations } from "@/api/accounts/localAutomations";

function contract(name: string) {
  return Bun.YAML.parse(readFileSync(new URL(`../../../../server/${name}.yaml`, import.meta.url), "utf8"));
}

const control = contract("openapi"), inference = contract("inference.openapi");
const documents = { "": control, "inference.openapi.yaml": inference };
const routes = hostedRoutes();
const normalize = (operation: string) => operation.replace(/\{\w+\}/g, "{}");

function resolve(ref: string, local = control) {
  const [filename, fragment] = ref.split("#/");
  const doc = filename ? documents[filename as keyof typeof documents] : local;
  const target = fragment?.split("/").reduce((item, key) => item?.[key], doc);
  if (!target) throw new Error(`Broken API reference: ${ref}`);
  return target;
}

function checkRegistration(actual: Map<string, string>, ...specs: typeof control[]) {
  const methods = new Map([...actual].map(([name, group]) => [normalize(name), group]));
  if (methods.size !== actual.size) throw new Error("Duplicate route with renamed parameters");
  const declared = new Set<string>();
  const ids = new Set<string>();
  for (const spec of specs) {
    const prefix = spec.servers[0].url.replace(/\/$/, "");
    for (const path of Object.keys(spec.paths)) {
      const row = spec.paths[path];
      for (const verb of Object.keys(row).filter(key => key !== "parameters")) {
        const op = row[verb];
        const key = normalize(`${verb.toUpperCase()} ${prefix}${path}`);
        if (!op.operationId || ids.has(op.operationId) || declared.has(key)) throw new Error(`Duplicate or missing operation: ${key}`);
        ids.add(op.operationId);
        const parameters = [...row.parameters ?? [], ...op.parameters ?? []].map(p => p.$ref ? resolve(p.$ref, spec) : p);
        const slots = [...path.matchAll(/\{(\w+)\}/g)].map(m => m[1]).sort();
        const names = parameters.filter(p => p.in === "path" && p.required).map(p => p.name).sort();
        if (slots.join() !== names.join()) throw new Error(`Path parameters changed: ${key}`);
        const standard = !prefix ? "text" : /^\/admin\/local-accounts(\/|$)/.test(path) ? "accounts" : "control";
        const expected = op["x-relay-mount"] ?? standard;
        // These HEAD operations are supplied by GET and share its listener.
        if (verb === "head" && !methods.has(key) && row.get && path.startsWith("/public/")) {
          if (methods.get(normalize(`GET ${prefix}${path}`)) !== expected) {
            throw new Error(`Wrong listener or availability: ${key}`);
          }
          continue;
        }
        if (methods.has(key) && methods.get(key) !== expected) {
          throw new Error(`Wrong listener or availability: ${key}: ${methods.get(key)} instead of ${expected}`);
        }
        declared.add(key);
      }
    }
  }
  const missing = [...methods.keys()].filter(key => !declared.has(key));
  const stale = [...declared].filter(key => !methods.has(key));
  if (missing.length || stale.length) throw new Error(`Undocumented: ${missing.join("; ")}; stale: ${stale.join("; ")}`);
}

// Each alternative is a conjunction of proofs, not a list of interchangeable roles.
const ceremonies: Record<string, string[][]> = {
  "/auth/admin/sign-in/options": [],
  "/auth/admin/methods": [],
  "/auth/admin/profile-methods": [],
  "/auth/admin/{provider}/begin": [],
  "/auth/admin/second-factor/cancel": [],
  "/auth/admin/sign-in/verify": [["adminAttempt"]],
  "/auth/admin/second-factor/verify": [["adminAttempt"]],
  "/auth/admin/sign-in/first-owner": [["firstOwnerProof"]],
  "/auth/admin/{provider}/callback": [["ownerOidcAttempt"]],
  "/auth/admin/identity/finish": [["ownerOidcFinish"], ["ownerOidcFinish", "adminSession"]],
  "/auth/customer/email/begin": [],
  "/auth/customer/email/callback": [["customerAttempt"], ["customerAttempt", "customerSession"]],
  "/auth/customer/{provider_id}/begin": [],
  "/auth/customer/{provider_id}/callback": [["customerAttempt"]],
  "/auth/customer/totp": [["customerTotpChallenge"]],
  "/admin/profile/login-methods/finish": [["adminSession", "customerLinkTicket"]],
  "/account/login-methods/finish": [["customerSession", "customerLinkTicket"]],
  "/account/totp/prepare": [["customerSession", "customerLinkTicket"]],
};

function authority(path: string, client: boolean) {
  if (client) {
    if (path.startsWith("/v1/messages")) return [["inferenceKey"], ["anthropicKey"]];
    if (path.startsWith("/v1beta/") || path === "/v1/interactions") return [["geminiKey"]];
    return [["inferenceKey"]];
  }
  if (ceremonies[path]) return ceremonies[path];
  if (path.startsWith("/public/") || path.startsWith("/worker/")) return [];
  if (path.startsWith("/admin/") || ["/auth/admin/activity", "/auth/admin/logout", "/auth/customer/local"].includes(path)) return [["adminSession"]];
  if (/^\/(account|models|keys|usage|wallet|payments|notifications)(\/|$)/.test(path) || path === "/auth/customer/logout") return [["customerSession"]];
  if (path.startsWith("/device/")) return [["pairedDesktop"]];
  if (path.startsWith("/transfer/")) return [[/^\/transfer\/(status|commit)$/.test(path) ? "sourceCopyBearer" : "webSourceVerifier"]];
  if (path.startsWith("/setup/")) return [["setupBearer"]];
  throw new Error(`Unclassified authority: ${path}`);
}

function checkAccess(spec: typeof control, client = false) {
  const canonical = (options: string[][]) => options.map(keys => keys.toSorted().join("+")).sort();
  for (const path of Object.keys(spec.paths)) {
    const row = spec.paths[path], roles = authority(path, client);
    for (const verb of Object.keys(row).filter(key => key !== "parameters")) {
      const op = row[verb];
      const grants = (op.security ?? spec.security ?? []).map((set: object) => Object.keys(set));
      if (JSON.stringify(canonical(grants)) !== JSON.stringify(canonical(roles))) {
        throw new Error(`Wrong role: ${verb} ${path}`);
      }
      for (const name of roles.flat()) {
        if (!spec.components.securitySchemes[name]) throw new Error(`Unknown credential: ${name}`);
      }
      if (client || verb === "get" || verb === "head") continue;
      const session = roles.some(proofs => proofs.some(key => key.endsWith("Session"))) && roles.length === 1;
      const parameters = [...row.parameters ?? [], ...op.parameters ?? []].map(p => p.$ref ? resolve(p.$ref, spec) : p);
      const required = parameters.filter(p => p.in === "header" && p.required).map(p => p.name);
      const origin = session || path.startsWith("/auth/") || roles.flat().some(role =>
        role === "webSourceVerifier" || role === "setupBearer");
      if (origin && !required.includes("Origin") || session && !required.includes("X-Relay-CSRF")) {
        throw new Error(`Missing origin or CSRF: ${verb} ${path}`);
      }
    }
  }
}

function data(path: string, verb = "get", spec = control) {
  const reply = spec.paths[path][verb].responses["200"];
  const response = reply.$ref ? resolve(reply.$ref, spec) : reply;
  return response.content["application/json"].schema.allOf.find(part => part.properties?.data).properties.data;
}

function checkFields(schema: typeof control, fixture: Record<string, unknown>, optional: Record<string, unknown> = {}) {
  for (const field of schema.required) {
    if (!(field in fixture)) throw new Error(`Client fixture missing ${field}`);
  }
  for (const [field, value] of Object.entries({ ...fixture, ...optional })) {
    const entry = schema.properties[field];
    const type = entry?.$ref ? resolve(entry.$ref) : entry;
    const kind = Array.isArray(value) ? "array" : value === null ? "null" : Number.isInteger(value) ? "integer" : typeof value;
    if (schema.required.includes(field) !== Object.hasOwn(fixture, field) || !type || (type.type && ![type.type].flat().includes(kind))
      || (type.enum && !type.enum.includes(value)) || ("const" in type && type.const !== value)) {
      throw new Error(`Response field changed: ${field}`);
    }
  }
}

function checkDocument(spec: typeof control) {
  JSON.stringify(spec, (key, value) => {
    if (key === "$ref") resolve(value, spec);
    if (value?.additionalProperties === false && Array.isArray(value.required)) {
      for (const field of value.required) {
        if (!Object.hasOwn(value.properties ?? {}, field)) throw new Error(`Closed schema excludes ${field}`);
      }
    }
    // A comma in an unquoted flow-map description becomes another YAML key.
    if (value?.description) {
      for (const [name, field] of Object.entries(value)) {
        if (field === null && !["default", "example", "const"].includes(name) && !name.startsWith("x-"))
          throw new Error(`Unexpected empty property after description: ${name}`);
      }
    }
    return value;
  });
}

function checkResponseBodies(spec: typeof control) {
  const missing: string[] = [];
  for (const row of Object.values(spec.paths) as (typeof control)[]) {
    for (const [verb, op] of Object.entries(row) as [string, typeof control][]) {
      if (verb === "parameters" || verb === "head") continue;
      for (const [status, reply] of Object.entries(op.responses) as [string, typeof control][]) {
        if (!/^2\d\d$/.test(status) || status === "204" || status === "205") continue;
        const response = reply.$ref ? resolve(reply.$ref, spec) : reply;
        const types = Object.values(response.content ?? {}) as (typeof control)[];
        if (!types.length || types.some(item => !item.schema)) missing.push(`${op.operationId} ${status}`);
      }
    }
  }
  if (missing.length) throw new Error(`Missing success body schema: ${missing.join(", ")}`);
}

test("every successful payload declares its media type and schema, including downloads", () => {
  for (const spec of Object.values(documents)) checkResponseBodies(spec);
  const broken = structuredClone(control);
  delete broken.paths["/worker/install"].get.responses[200].content;
  expect(() => checkResponseBodies(broken)).toThrow("downloadWorkerInstaller 200");
});

test("registered Hosted methods, conditional branches and path parameters match both contracts", () => {
  checkRegistration(routes, control, inference);
  checkAccess(control);
  checkAccess(inference, true);
  for (const spec of Object.values(documents)) checkDocument(spec);
  const split = Bun.YAML.parse("{description: Applied, or previously applied.}");
  expect(() => checkDocument(split)).toThrow("Unexpected empty property after description");
  expect(() => checkDocument({ additionalProperties: false, required: ["revision"] })).toThrow("Closed schema excludes revision");
});

test("a route on the wrong listener or outside its build gate is not equivalent", () => {
  for (const [key, group] of [
    ["GET /api/hosted/v1/public/config", "control"],
    ["GET /api/hosted/v1/public/logo", "setup"],
    ["POST /api/hosted/v1/admin/local-accounts/export", "accounts"],
    ["POST /api/hosted/v1/transfer/proxies/{id}", "control"],
    ["GET /api/hosted/v1/worker/link", "control"],
    ["GET /v1/responses", "text"],
    ["POST /v1/images/edits", "text"],
  ] as const) {
    expect(() => checkRegistration(new Map(routes).set(key, group), control, inference))
      .toThrow("Wrong listener or availability");
  }
});

test("removing a listener or bypassing a mount condition breaks the contract even with unchanged paths", () => {
  const read = (file: string) => readFileSync(new URL(`../../../../server/src/${file}.rs`, import.meta.url), "utf8");
  const http = read("http"), setup = read("setup"), accounts = read("auth/local_accounts");
  for (const [before, after] of [
    ["if state.landing_activity", "if true"],
    ["admin.local_accounts.is_some()", "true"],
    ["logo_route(app, logo)", "app"],
    ["logo_route(app, state.logo.as_ref())", "app"],
  ] as const) {
    expect(() => checkListenerJoins(http.replace(before, after), setup, accounts)).toThrow("Review listener join");
  }
  expect(() => checkListenerJoins(http, "", accounts)).toThrow("setup branding");
  expect(() => checkListenerJoins(http, setup, accounts.replace("!local_origin(origin)", "false"))).toThrow("native move");
  const changed = structuredClone(control);
  delete changed.paths["/public/config"].head["x-relay-mount"];
  expect(() => checkRegistration(routes, changed, inference)).toThrow("Wrong listener or availability: HEAD");
});

test("typed UUID path errors have the same envelope in control and transfer operations", () => {
  for (const [path, row] of Object.entries(control.paths) as [string, typeof control][]) {
    if (!/^\/(?:admin\/(?:local-accounts|connections|models|pools\/members|overview\/economics|desktop\/pool|profile\/sessions)|transfer)\//.test(path)) continue;
    if (!path.includes("{")) continue;
    for (const method of Object.keys(row).filter(name => name !== "parameters")) {
      expect(row[method].responses[400]?.$ref, `${method} ${path}`).toBe("#/components/responses/Error");
    }
  }
});

const id = "19b3b040-4e94-433b-a665-d828708aaac1";
const rotation = "/admin/local-accounts/rotation";
const session = { id, scope: "owner", current: true, active_ms: 1700000000000, device: null };
const totp = { enabled: true, can_unlink_without_code: false };

test("control envelopes identify v1 and errors retain only the declared correlation and retry fields", () => {
  const { Envelope, Meta, Error: failure } = control.components.schemas;
  const meta = { api_version: "1", request_id: id };
  checkFields(Envelope, { data: {}, meta });
  expect(resolve(Envelope.properties.meta.$ref)).toBe(Meta);
  checkFields(Meta, meta);
  expect(Meta.properties.api_version.const).toBe("1");
  expect(Meta.properties.request_id.format).toBe("uuid");
  const error = { code: "revision_conflict", message: "Conflict", request_id: id, retryable: false };
  checkFields(failure, { error });
  checkFields(failure.properties.error, error, { details: {} });
  expect(failure.properties.error.properties.request_id.format).toBe("uuid");
});

test("the inference operation key is optional for text and required for image and cache writes", () => {
  const key = inference.components.schemas.OperationKey;
  expect(key).toMatchObject({ type: "string", minLength: 1, maxLength: 128, pattern: "^[!-~]+$" });
  for (const [path, row] of Object.entries(inference.paths) as [string, typeof inference][]) {
    for (const [method, op] of Object.entries(row) as [string, typeof inference][]) {
      if (method === "parameters") continue;
      const headers = [...row.parameters ?? [], ...op.parameters ?? []]
        .map(p => p.$ref ? resolve(p.$ref, inference) : p)
        .filter(p => p.in === "header" && p.name.toLowerCase() === "idempotency-key");
      const readOnly = method === "get" || /(?:\/input_tokens|\/count_tokens|:countTokens)$/.test(path);
      if (readOnly) {
        expect(headers).toHaveLength(0);
        continue;
      }
      expect(headers).toHaveLength(1);
      expect(resolve(headers[0].schema.$ref, inference)).toBe(key);
      expect(headers[0].required ?? false).toBe(path.startsWith("/v1/images/") || path.startsWith("/v1beta/cachedContents"));
      expect(op.responses["409"]).toBeDefined();
    }
  }
});

test("the operating workspace has no checklist; the test scope needs all nine checks", () => {
  const schema = resolve(data("/admin/operations/readiness").$ref);
  const fields = schema.properties;
  const modes = resolve(fields.mode.$ref).enum;
  expect(modes).toEqual(["setup", "qualification", "maintenance"]);
  expect(modes.every(isServiceMode)).toBe(true);
  expect(isServiceMode("live")).toBe(false);
  expect(schema.if).toEqual({ required: ["runtime_workspace"] });
  expect(fields.runtime_workspace.const).toBe(true);
  expect(schema.then.properties.checks.maxItems).toBe(0);
  const ids = fields.checks.items.properties.check_id.enum;
  expect(new Set(ids).size).toBe(9);
  expect([schema.else.properties.checks.minItems, fields.checks.maxItems]).toEqual([ids.length, ids.length]);
  const state = { mode: "maintenance", revision: "3", schema_version: 1,
    observed_at_ms: 1700000000000, identity_configured: false, checks: [] };
  checkFields(schema, state, { runtime_workspace: true });
  const workspace = { ...state, runtime_workspace: true };
  expect(parseReadiness(workspace).items).toEqual([]);
  for (const bad of [state, { ...workspace, checks: [{}] }, { ...workspace, mode: "live" }])
    expect(() => parseReadiness(bad)).toThrow();
});

test("all four scope changes bind the revision and accept only their own operation receipt", async () => {
  const path = "/admin/operations/service/transitions";
  const body = control.paths[`${path}/options`].post.requestBody;
  expect(control.paths[path].post.requestBody).toEqual(body);
  const schema = resolve(body.$ref).content["application/json"].schema;
  const fetch = spyOn(globalThis, "fetch");
  const seen = new Set<string>();
  let mismatch = false;
  try {
    fetch.mockImplementation(async (url, init) => {
      expect(String(url)).toBe(`/api/hosted/v1${path}/options`);
      expect(init?.method).toBe("POST");
      const command = JSON.parse(String(init?.body));
      checkFields(schema, command);
      expect([command.expected_revision, command.operation_id]).toEqual(["3", id]);
      const rules = schema.oneOf.filter(({ properties: p }: typeof schema) =>
        command.target === p.target.const && command.reason_code === p.reason_code.const
        && command.candidate_ids.length >= (p.candidate_ids.minItems ?? 0)
        && command.candidate_ids.length <= (p.candidate_ids.maxItems ?? schema.properties.candidate_ids.maxItems));
      expect(rules).toHaveLength(1);
      seen.add(command.reason_code);
      return Response.json({ data: { applied: true, operation_id: mismatch ? crypto.randomUUID() : id },
        meta: { api_version: "1", request_id: id } });
    });
    const submit = (pause: boolean, runtime: boolean) =>
      changeCustomerAccess("a".repeat(64), id, "3", pause || runtime ? [] : [id], pause, runtime);
    for (const runtime of [false, true]) for (const pause of [false, true]) await submit(pause, runtime);
    expect(seen.size).toBe(4);
    expect(seen).toEqual(new Set(schema.properties.reason_code.enum));
    mismatch = true;
    await expect(submit(true, true)).rejects.toThrow("Invalid confirmation options");
    expect(fetch).toHaveBeenCalledTimes(5);
  } finally {
    fetch.mockRestore();
  }
});

test("owner overview includes the trust policy; all account JSON commands declare safe parser failures", () => {
  const overview = data("/admin/overview");
  expect(overview.required).toContain("desktop_auth");
  checkFields(resolve(overview.properties.desktop_auth.$ref), { installation: id, strict: true, grants: [] });
  let checked = 0;
  let ids = 0;
  for (const path of Object.keys(control.paths).filter(p => p.startsWith("/admin/local-accounts/"))) {
    for (const verb of ["get", "post", "put", "patch", "delete"]) {
      const op = control.paths[path][verb];
      if (op && path.includes("{id}")) {
        const params = [...(control.paths[path].parameters ?? []), ...(op.parameters ?? [])];
        const parameter = params.map(p => p.$ref ? resolve(p.$ref) : p)
          .find(p => p.in === "path" && p.name === "id");
        expect(parameter?.schema.format, `${verb} ${path}`).toBe("uuid");
        expect(parameter.required).toBe(true);
        expect(op.responses[400]?.$ref, `${verb} ${path}`).toBe("#/components/responses/Error");
        ids++;
      }
      const body = op?.requestBody;
      if (!(body?.$ref ? resolve(body.$ref) : body)?.content?.["application/json"]) continue;
      for (const status of [400, 413, 415, 422]) {
        expect(op.responses[status]?.$ref, `${status}: ${verb} ${path}`).toBe("#/components/responses/Error");
      }
      checked++;
    }
  }
  expect(checked).toBeGreaterThanOrEqual(18);
  expect(ids).toBeGreaterThanOrEqual(14);
});

test("the private email preview has a closed request and returns both fields read by the client", () => {
  const path = "/admin/local-accounts/email-code";
  const op = control.paths[path].post;
  const input = op.requestBody.content["application/json"].schema;
  expect(op.requestBody.required).toBe(true);
  expect(input.additionalProperties).toBe(false);
  checkFields(input, { email: "" });
  checkFields(data(path, "post"), { code: "", link: "" });
  expect(op.responses[502].$ref).toBe("#/components/responses/Error");
});

test("account rotation schema covers every mode and status accepted by the web reader", () => {
  const schema = data(rotation);
  const policy = resolve(schema.properties.policy.$ref);
  const status = resolve(schema.properties.members.items.properties.status.$ref);
  expect(policy.properties.mode.enum).toHaveLength(5);
  expect(status.enum).toHaveLength(4);
  for (const mode of policy.properties.mode.enum) for (const state of status.enum) {
    const fixture = {
      revision: "a".repeat(64),
      policy: { version: 3, mode, members: [{ kind: "account", id, weight: 1, maxConcurrency: 0 }] },
      members: [{ id, status: state, label: "Fixture" }],
    };
    checkFields(schema, fixture);
    checkFields(policy, fixture.policy);
    checkFields(policy.properties.members.items, fixture.policy.members[0]!);
    checkFields(schema.properties.members.items, fixture.members[0]!);
    expect(parseAccountPoolRotation(fixture)).toEqual(fixture);
  }
});

test("owner sessions and customer TOTP use real client adapters and distinct contracts", async () => {
  const fetch = spyOn(globalThis, "fetch");
  const calls: string[] = [];
  const csrf = "a".repeat(64);
  try {
    fetch.mockImplementation(async (url, init) => {
      const path = String(url).replace(/^\/api\/hosted\/v1/, "");
      const verb = (init?.method ?? "GET").toLowerCase();
      calls.push(`${verb} ${path}`);
      const schema = data(path, verb);
      const value = path === "/admin/profile/sessions" ? { sessions: [session] }
        : path === "/account/totp" ? totp : { enabled: path.endsWith("/enable") };
      checkFields(schema, value);
      if ("sessions" in value) checkFields(resolve(schema.properties.sessions.items.$ref), session);
      if (verb === "post") {
        expect(new Headers(init?.headers).get("X-Relay-CSRF")).toBe(csrf);
        const input = control.paths[path].post.requestBody.content["application/json"].schema;
        const body = JSON.parse(String(init?.body));
        expect(input.required?.every((field: string) => field in body) ?? true).toBe(true);
        expect(Object.keys(body).every(field => field in input.properties)).toBe(true);
      }
      return Response.json({ data: value, meta: { api_version: "1", request_id: id } });
    });
    expect(await readOwnerProfileSessions(new AbortController().signal)).toEqual([
      { id, scope: "owner", current: true, activeMs: session.active_ms, device: null },
    ]);
    expect(await readCustomerTotp()).toEqual({ enabled: true, canUnlinkWithoutCode: false });
    await changeCustomerTotp(csrf, true, "000000", id);
    await changeCustomerTotp(csrf, false);
    expect(calls).toEqual(["get /admin/profile/sessions", "get /account/totp", "post /account/totp/enable", "post /account/totp/disable"]);
  } finally {
    fetch.mockRestore();
  }
});

test("inventory keeps connector availability, quota observations and editable limits distinct", async () => {
  const root = "/admin/local-accounts";
  const schema = data(root);
  const card = resolve(schema.properties.items.items.$ref);
  const fields = card.properties;
  const now = 1700000000000;
  const window = { kind: "primary", providerCycleId: null, windowStartMs: null, availableBasisPoints: 7711,
    explicitlyFull: null, resetAtMs: now + 300000, windowMinutes: 300, observedAtMs: now,
    fullTransitionFingerprint: null, exhaustionTransitionFingerprint: null };
  const quota = { primary: null, secondary: null, supplemental: [], limitReached: false, resetCreditsAvailable: null,
    availableCreditsMicroUnits: null, providerCreditsAvailable: false, providerCreditsUnlimited: false,
    providerCreditsObservedAtMs: null, directBalanceMicroUsd: null, updatedAtMs: null, error: null };
  const economics = { api_equivalent: null, purchase_cost_micro_usd: null, usage_incomplete: false,
    ledger_key: null, quota_window_usage: null };
  const account = { id, revision: id, card_id: id, rules_revision: id, connector_id: "openai.siwc", method: "siwc",
    methods: ["siwc", "codex"], label: "Fixture", note: "", identity_available: false, proxy_endpoint: null,
    plan: null, state: "connected", expires_at_ms: null, exportable: false, enabled: true, draining: false,
    in_pool: false, pool_eligible: true, models_ready: true, health: "healthy", economics, quota, subscription_until_ms: null };
  const source = { id: "f617cb75-9895-4142-851c-fe99e35b7960", method: "codex" };
  const reader = { method: source.method, access_only_expires_at_ms: null, subscription_until_ms: null,
    display_eligible: true, quota: { ...quota, primary: window, updatedAtMs: now } };
  const subscription = { method: source.method, plan: "fixture", active_until_ms: null, observed_at_ms: now, access_only_expires_at_ms: null };
  const cap = { window: "five_hours", basisPoints: 10000 };
  const evidence = { slot: "primary", confirmedUntilMs: now + 60000 };
  const linked = { siwc_retry_at_ms: now + 60000, quota_sign_in_methods: ["excel_bps"], linked_quota_readers: [reader], linked_subscriptions: [subscription],
    quota_limit_source: source, quota_limit_controls: [{ ...cap, ...evidence }, { window: "week", basisPoints: 0 }] };
  const connector = { id: account.connector_id, providerFamily: "openai", signInFlow: "dynamic_client_pkce" };
  const item = { ...account, ...linked };
  const inventory = { items: [item], trashed: [], member_rules: true, saved_proxy_routes: true, sign_in_methods: ["siwc"],
    account_connectors: [{ ...connector, oauthClientKind: account.method }] };
  checkFields(schema, inventory);
  for (const field of ["items", "trashed"]) expect(schema.properties[field].maxItems).toBe(accountImportLimit);
  checkFields(resolve(schema.properties.account_connectors.items.$ref), connector, { oauthClientKind: account.method });
  checkFields(card, account, linked);
  expect(card.dependentSchemas.siwc_retry_at_ms.properties.method.const).toBe("siwc");
  checkFields(fields.economics, economics);
  checkFields(resolve(fields.quota.$ref), quota);
  checkFields(resolve(fields.linked_quota_readers.items.$ref), reader);
  checkFields(resolve(fields.linked_subscriptions.items.$ref), subscription);
  checkFields(resolve(fields.quota_limit_source.$ref), source);
  checkFields(resolve(resolve(fields.quota.$ref).properties.primary.anyOf[0].$ref), window);
  expect(fields.state.enum).toEqual(["connected", "identity_only", "sign_in_required"]);
  expect(fields.quota_limit_controls.maxItems).toBe(2);
  const limits = resolve(fields.quota_limit_controls.items.$ref);
  checkFields(limits, cap, evidence);
  expect(limits.dependentRequired.confirmedUntilMs).toEqual(["slot"]);
  const settings = control.paths[`${root}/{id}/settings`].post.requestBody.content["application/json"].schema;
  const update = settings.oneOf.find(branch => branch.properties.action.const === "quota_limit");
  expect(update.required).toEqual(["window", "basis_points", "expected_basis_points"]);
  expect(update.properties.window.$ref).toBe(limits.properties.window.$ref);
  expect(resolve(update.properties.window.$ref).enum).toEqual(["five_hours", "week"]);
  for (const key of ["basis_points", "expected_basis_points"]) {
    expect(update.properties[key].$ref).toBe(limits.properties.basisPoints.$ref);
    expect(resolve(update.properties[key].$ref)).toMatchObject({ type: "integer", minimum: 0, maximum: 10000, multipleOf: 10 });
  }
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const reply = (value: object) => Response.json({ data: value, meta: { request_id: id, api_version: "1" } });
  try {
    fetch.mockResolvedValueOnce(reply(inventory));
    expect(await readLocalAccounts()).toMatchObject({ items: [item], useConnectorIds: true, signInMethods: ["siwc"] });
    fetch.mockResolvedValueOnce(reply({ ...inventory, items: [{ ...item, siwc_retry_at_ms: "later" }] }));
    await expect(readLocalAccounts()).rejects.toThrow("Invalid account list");
    const command = { action: "quota_limit", window: "five_hours", basis_points: 7010,
      expected_basis_points: cap.basisPoints, expected_quota_source: source.id } as const;
    fetch.mockImplementationOnce(async (path, init) => {
      expect(path).toBe(`/api/hosted/v1${root}/${id}/settings`);
      expect(init?.method).toBe("POST");
      expect(JSON.parse(String(init?.body))).toEqual({ ...command, revision: id });
      return new Response(null, { status: 204 });
    });
    await changeLocalAccount("b".repeat(64), item, command);
    for (const catalog of [[], [{ id: "future.adapter", providerFamily: "future", signInFlow: "device_authorization" }]]) {
      fetch.mockResolvedValueOnce(reply({ ...inventory, account_connectors: catalog }));
      expect((await readLocalAccounts()).signInMethods).toEqual([]);
    }
    fetch.mockResolvedValueOnce(reply({ items: [], sign_in_methods: ["codex"] }));
    expect((await readLocalAccounts()).signInMethods).toEqual(["codex"]);
    for (const invalid of [{ ...cap, basisPoints: 7711 }, { ...cap, confirmedUntilMs: now }]) {
      fetch.mockResolvedValueOnce(reply({ ...inventory, items: [{ ...item, quota_limit_controls: [invalid] }] }));
      await expect(readLocalAccounts()).rejects.toThrow("Invalid account list");
    }
  } finally {
    fetch.mockRestore();
  }
});

test("account inventory commands and member views agree with the client limits and parsers", async () => {
  const root = "/admin/local-accounts";
  const signal = new AbortController().signal;
  const properties = control.paths[`${root}/membership`].post.requestBody.content["application/json"].schema.properties;
  expect(properties.accounts.maxItems).toBe(accountMembershipLimit);
  const identity = { id, revision: id, identity: "fixture@example.test" };
  const rules = { revision: id, rules_revision: id, draining: false, purchase_cost_micro_usd: null,
    sale_pricing: {}, pool_discounts: {}, items: [{ model: "fixture", publisher: null, allowed: true }] };
  const automation = { rules: [], accounts: [{ id, name: "Fixture", models: ["fixture"], weekly: true }] };
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const reply = (value: object) => Response.json({ data: value, meta: { request_id: id, api_version: "1" } });
  try {
    fetch.mockImplementationOnce(async (path, init) => {
      expect(path).toBe(`/api/hosted/v1${root}/identities`);
      expect(init?.method).toBe("POST");
      expect(JSON.parse(String(init?.body))).toEqual({ ids: [id] });
      checkFields(data(`${root}/identities`, "post").properties.items.items, identity);
      return reply({ items: [identity] });
    });
    expect((await readLocalAccountIdentities("b".repeat(64), [id], signal)).get(id)?.identity).toBe(identity.identity);
    const member = data(`${root}/{id}/member`);
    checkFields(member, rules);
    checkFields(member.properties.items.items, rules.items[0]!);
    fetch.mockResolvedValueOnce(reply(rules));
    expect(await readLocalMemberRules(id, signal)).toEqual(rules);
    checkFields(data(`${root}/automations`), automation);
    fetch.mockResolvedValueOnce(reply(automation));
    expect(await readLocalAutomations(signal)).toEqual(automation);
  } finally {
    fetch.mockRestore();
  }
});

test("local import, notes and sign-in schemas distinguish review, credentials and device attempts", async () => {
  const root = "/admin/local-accounts";
  const review = data(`${root}/import`, "post");
  const selection = control.paths[`${root}/import/{id}`].post.requestBody.content["application/json"].schema;
  const row = { item_id: "import_0000000000000001", label: "Fixture", method: "siwc", state: "sign_in_required" };
  const preview = { id, rows: [row] };
  checkFields(review, preview);
  checkFields(review.properties.rows.items, row);
  expect(review.properties.rows.maxItems).toBe(accountImportLimit);
  expect(selection.properties.item_ids.maxItems).toBe(accountImportLimit);
  expect(selection.properties.item_ids.items.$ref).toBe(review.properties.rows.items.properties.item_id.$ref);
  const notes = { email: "", phone: "", password: "", totpSecret: "" };
  const emailLink = "https://mail.example.test/key?orderNo=fixture";
  checkFields(data(`${root}/{id}/notes`, "post"), notes, { emailLink });
  checkFields(data(`${root}/import/{id}`, "post"), { imported: 1 });
  checkFields(data("/admin/proxies/import", "post"), { operation_id: id });
  const start = data(`${root}/sign-in`, "post");
  const attempt = { id, connector_id: "openai.codex", url: "https://fixture.example/", expires_at_ms: 1700000000000,
    native_callback: false, manual_callback: false };
  checkFields(start, attempt, { sign_in_flow: "device_authorization", user_code: "fixture", poll_after_seconds: 5 });
  expect(start.oneOf[1].required).toEqual(["sign_in_flow", "user_code", "poll_after_seconds"]);
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const reply = (value: object) => Response.json({ data: value, meta: { request_id: id, api_version: "1" } });
  const csrf = "b".repeat(64), signal = new AbortController().signal;
  try {
    fetch.mockResolvedValueOnce(reply(preview));
    expect(await reviewLocalAccounts(csrf, "[]", "", signal)).toEqual(preview);
    fetch.mockResolvedValueOnce(reply({ imported: 1 }));
    expect(await importLocalAccounts(csrf, id, [row.item_id])).toBe(1);
    fetch.mockResolvedValueOnce(reply(notes));
    expect(await revealLocalAccountNotes(csrf, id, signal)).toEqual({ ...notes, emailLink: "" });
    fetch.mockResolvedValueOnce(reply({ ...notes, emailLink }));
    expect(await revealLocalAccountNotes(csrf, id, signal)).toEqual({ ...notes, emailLink });
  } finally {
    fetch.mockRestore();
  }
});

test("new services and catch-all handlers need an explicit method and listener review", () => {
  expect(registrations("http.rs", `app.nest_service("/assets", ServeDir::new(dist.join("assets")))`)).toEqual([]);
  for (const route of [
    `app.nest_service("/assets", inventory)`, `app. nest_service("/private", inventory)`,
    `app.route_service("/v1/models", inventory)`, `app.fallback_service(inventory)`,
    `app.fallback(inventory)`, `app.method_not_allowed_fallback(inventory)`,
  ]) expect(() => registrations("http.rs", route)).toThrow("Unclassified");
});

test("the gate rejects a new method, stale path, weaker role, missing CSRF and response drift", () => {
  const added = registrations("fixture.rs", `app.route("/v1/models", get(list).put(change).layer(limit(1)))`);
  const extra = new Map(routes);
  for (const name of added) extra.set(name, "text");
  expect(() => checkRegistration(extra, control, inference)).toThrow("Undocumented: PUT /v1/models");
  const copy = structuredClone(control);
  copy.paths["/old/rotation"] = copy.paths[rotation];
  delete copy.paths[rotation];
  expect(() => checkRegistration(routes, copy, inference)).toThrow("stale: GET /api/hosted/v1/old/rotation");
  const changed = structuredClone(control);
  changed.paths["/setup/register"].post.parameters = [];
  expect(() => checkAccess(changed)).toThrow("Missing origin or CSRF: post /setup/register");
  changed.paths["/setup/register"] = control.paths["/setup/register"];
  changed.paths[rotation].get.security.push({ customerSession: [] });
  expect(() => checkAccess(changed)).toThrow("Wrong role");
  changed.paths[rotation].get.security.pop();
  changed.paths[rotation].put.parameters = [];
  expect(() => checkAccess(changed)).toThrow("Missing origin or CSRF");
  data("/account/totp", "get", changed).properties.enabled.type = "string";
  expect(() => checkFields(data("/account/totp", "get", changed), totp)).toThrow("Response field changed: enabled");
});
