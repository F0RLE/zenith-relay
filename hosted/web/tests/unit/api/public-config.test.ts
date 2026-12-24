import { expect, test } from "bun:test";
import { readPublicConfig } from "@/api/public/publicConfig";

test("the previous installation default becomes Relay without changing operator brands", () => {
  for (const [display_name, expected] of [["Relay Hosted", "Relay"], ["Example Hosted", "Example Hosted"]]) {
    expect(readPublicConfig({ meta, data: { ...data, display_name } }).displayName).toBe(expected);
  }
});

const meta = { api_version: "1", request_id: "aec1d95e-748c-4c09-9d76-844ed9471235" };
const data = { display_name: "Example", login_methods: [], registration_open: false, studio_enabled: false };

test("public config allows uppercase request IDs but keeps login IDs canonical", () => {
  const request_id = meta.request_id.toUpperCase();
  expect(readPublicConfig({ meta: { ...meta, request_id }, data }).displayName).toBe("Example");
  expect(() => readPublicConfig({ meta: { ...meta, request_id: request_id + "\n" }, data })).toThrow();
  expect(() => readPublicConfig({ meta, data: { ...data, login_methods: [request_id] } })).toThrow();
});

test("the setup client projects branding only, never trusts authority from the response", () => {
  expect(readPublicConfig({ meta, data: { ...data, admin: true } })).toEqual({ displayName: "Example" });
  for (const payload of [
    {}, { data }, { meta }, { meta: { ...meta, api_version: "2" }, data }, { meta: { ...meta, request_id: null }, data },
    ...[{ display_name: " " }, { display_name: "x".repeat(65) }, { display_name: "\x00" },
      { login_methods: ["fixture"] }, { registration_open: true }, { studio_enabled: true }].map(update => ({ meta, data: { ...data, ...update } })),
  ]) expect(() => readPublicConfig(payload)).toThrow();
});

test("the logo is optional and accepted only at the versioned same-origin asset path", () => {
  const parse = (logo_url: unknown) => readPublicConfig({ meta, data: { ...data, logo_url } });
  const logo = "/api/hosted/v1/public/logo?v=" + "a0".repeat(32);
  expect(parse(logo)).toEqual({ displayName: "Example", logoUrl: logo });
  for (const invalid of [null, 1, "", "//cdn.example" + logo, "https://cdn.example" + logo,
    "/assets/logo.png", logo.slice(0, -1), logo + "#extra", logo + "&other=1", logo + "\n"]) {
    expect(parse(invalid)).toEqual({ displayName: "Example" });
  }
});

test("only named, normalized, credential-free HTTPS pages can be published as links", () => {
  const parse = (policy_links: unknown) => readPublicConfig({ meta, data: { ...data, policy_links } });
  const links = { terms: "https://policy.example/terms", support: "https://help.example/" };
  expect(parse(links).policyLinks).toEqual(links);
  for (const value of [null, [], { secret: "unrecognized" }, ...[
    "javascript:alert(1)", "http://policy.example/", "//policy.example/privacy", "https://user@policy.example/",
    "https://policy.example/?secret=value", "https://policy.example/#frag", "https://policy.example/\\path",
  ].map(privacy => ({ privacy }))]) expect(() => parse(value)).toThrow();
});

test("only distinct, known public documents can be opened in the policy reader", () => {
  const parse = (policy_documents: unknown) => readPublicConfig({ meta, data: { ...data, policy_documents } });
  const documents = ["terms", "privacy", "refunds"];
  expect(parse(documents).policyDocuments).toEqual(documents);
  expect(readPublicConfig({ meta, data }).policyDocuments).toBeUndefined();
  for (const value of [null, "terms", [], ["privacy", "privacy"], ["support"], ["../admin"], { privacy: "text" }])
    expect(() => parse(value)).toThrow();
});

test("configured identity methods are not open public registration", () => {
  const provider = "991555b9-0124-4d25-9520-06c22ec36e1e";
  const parse = (methods: unknown[]) => readPublicConfig({ meta, data: { ...data, login_methods: methods } });
  expect(parse([provider])).toEqual({ displayName: "Example", loginMethods: [{ id: provider, kind: "oidc" }] });
  expect(parse(["google", "telegram", provider]).loginMethods).toEqual([
    { id: "google", kind: "google" }, { id: "telegram", kind: "telegram" }, { id: provider, kind: "oidc" },
  ]);
  for (const methods of [[provider, provider], [provider, meta.request_id], ["google", "google"], [null], ["//login.example"], [{}]])
    expect(() => parse(methods)).toThrow();
});

test("open registration uses the configured sign-in methods", () => {
  expect(readPublicConfig({ meta, data: { ...data, registration_open: true, login_methods: ["google"] } }))
    .toEqual({ displayName: "Example", loginMethods: [{ id: "google", kind: "google" }] });
});

test("a local-only cabinet is distinct from public registration and external login", () => {
  const settings = { ...data, local_cabinet: true };
  expect(readPublicConfig({ meta, data: settings })).toEqual({ displayName: "Example", localCabinet: true });
  expect(() => readPublicConfig({ meta, data: { ...settings, login_methods: ["google"] } })).toThrow();
});

test("only the configured custom login method gets the external email label", () => {
  const provider = "991555b9-0124-4d25-9520-06c22ec36e1e";
  const parse = (email_login_method: unknown, login_methods = ["google", "telegram", provider]) =>
    readPublicConfig({ meta, data: { ...data, login_methods, email_login_method } });
  expect(parse(provider).loginMethods).toEqual([
    { id: "google", kind: "google" }, { id: "telegram", kind: "telegram" }, { id: provider, kind: "email" },
  ]);
  for (const value of [null, "google", "email", meta.request_id]) expect(() => parse(value)).toThrow();
  expect(() => parse(provider, ["google", "telegram"])).toThrow();
});

test("email preview belongs only to the native email method", () => {
  const provider = "991555b9-0124-4d25-9520-06c22ec36e1e";
  const loginMethods = ["google", "telegram", provider, "email"];
  const parse = (email_preview?: unknown, login_methods = loginMethods) =>
    readPublicConfig({ meta, data: { ...data, login_methods, email_login_method: provider, email_preview } });
  expect(parse().loginMethods?.at(-1)).toEqual({ id: "email", kind: "email" });
  expect(parse(true).loginMethods?.filter(method => method.kind === "email")).toEqual([
    { id: provider, kind: "email" }, { id: "email", kind: "email", preview: true },
  ]);
  expect(() => parse(true, ["google", "telegram", provider])).toThrow();
  expect(() => parse("true")).toThrow();
});

test("only explicit opt-in enables the landing activity observer", () => {
  const parse = (landing_activity: unknown) => readPublicConfig({ meta, data: { ...data, landing_activity } });
  expect(parse(true).landingActivity).toBe(true);
  for (const value of [undefined, false, "true", null, { enabled: true }]) {
    expect(parse(value).landingActivity).toBeUndefined();
  }
});
