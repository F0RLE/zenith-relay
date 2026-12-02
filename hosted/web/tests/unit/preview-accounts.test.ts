import { expect, test } from "bun:test";
import transfer from "../../../../crates/relay-core/tests/fixtures/zenith-transfer.json";
import {
  makePreviewAccount, parsePreviewAccounts, previewAccountExample, previewAccountImportLimit, previewAccountImportMaxItems,
  previewImportRows,
} from "../../src/features/owner/previewAccounts";
import { updateConnections } from "../../src/features/owner/model";

const fixture = (accounts: unknown[]) => JSON.stringify({ format: "relay-preview-accounts", accounts });

test("preview fixtures accept only name and method", async () => {
  expect(await parsePreviewAccounts(previewAccountExample)).toEqual({ accounts: [
    { name: "Example Codex", method: "codex" }, { name: "Example SIWC", method: "siwc" },
  ] });
  for (const content of [
    "{", '[{"name":"Fixture","method":"codex"}]', fixture([]),
    fixture([{ name: "", method: "siwc" }]), fixture([{ name: "Fixture", method: "constructor" }]),
    fixture([{ name: "Fixture", method: "codex", refresh_token: "synthetic" }]),
  ]) expect(await parsePreviewAccounts(content)).toEqual({ error: "invalid" });
});

const desktopRow = (name: string, kind: string) => ({
  name,
  provider: "openai",
  auth: { type: "oauth", accessToken: "synthetic-access", refreshToken: "synthetic-refresh", idToken: "synthetic-id" },
  identity: { email: "synthetic@example.test", accountId: "synthetic-identity" },
  oauth_client_kind: kind,
  password: "synthetic-password",
  "2fa": "synthetic-2fa",
});

test("Zenith v1 and v2 project only safe display data and an opaque identity hint", async () => {
  for (const version of [1, 2]) {
    const accounts = [desktopRow("Example", "codex"), desktopRow("Example", "siwc"), desktopRow("Example", "excel_bps")];
    const proxies = version === 2 ? ["http://synthetic-user:synthetic-key@proxy.example.test:8123/"] : undefined;
    const document = {
      format: "zenith", version, proxies, routes: [{ members: [1, 2], selected: 1 }],
      accounts: accounts.map((row, index) => ({
        ...row,
        proxyIndex: version === 2 && index === 0 ? 0 : undefined,
        siwc: index === 1 ? transfer.group.accounts[1]!.siwc : undefined,
      })),
    };
    const parsed = await parsePreviewAccounts(JSON.stringify(document));
    expect(parsed).toEqual({ desktop: true, accounts: [
      { name: "Example", method: "codex", desktopIdentity: null },
      { name: "Example", method: "siwc", desktopIdentity: expect.stringMatching(/^[a-f0-9]{64}$/), linkedMethods: [
        { method: "siwc", desktopIdentity: expect.stringMatching(/^[a-f0-9]{64}$/) },
        { method: "excel_bps", desktopIdentity: null },
      ] },
    ] });
    expect(JSON.stringify(parsed)).not.toMatch(/fixture|synthetic|example\.test/);
  }
});

test("unknown export versions and methods cannot turn into preview accounts", async () => {
  const parse = (row: unknown, version: unknown = 1) =>
    parsePreviewAccounts(JSON.stringify({ format: "zenith", version, proxies: ["http://proxy.example.test:8123/"], accounts: [row] }));
  expect(await parse(desktopRow("Example", "codex"), 3)).toEqual({ error: "version" });
  expect(await parse(desktopRow("Example", "unknown"))).toEqual({ error: "invalid" });
  expect(await parse({ ...desktopRow("Example", "codex"), provider: "unknown" })).toEqual({ error: "invalid" });
  const name = "я".repeat(256);
  expect(await parse(desktopRow(name, "excel"), "2")).toEqual({ desktop: true, accounts: [{ name, method: "excel_bps", desktopIdentity: null }] });
  expect(await parse(desktopRow(`${name}я`, "codex"))).toEqual({ error: "invalid" });
});

test("legacy Zenith v1 exports infer Codex only with no client declaration and mask email names", async () => {
  const { oauth_client_kind: _kind, ...legacy } = desktopRow("legacy-user@private.example.test", "codex");
  const parse = (row: unknown, version = 1) =>
    parsePreviewAccounts(JSON.stringify({ format: "zenith", version, proxies: ["proxy.example.test:8123"], accounts: [row] }));
  expect(await parse(legacy)).toEqual({ desktop: true, accounts: [{ name: "l***@p***.test", method: "codex", desktopIdentity: null }] });
  expect(await parse(legacy, 2)).toEqual({ error: "invalid" });
  for (const row of [
    { ...legacy, oauth_client_kind: null },
    { ...legacy, oauth_client_kind: "" },
    { ...legacy, client_id: "synthetic-unknown-client" },
    { ...legacy, auth: { ...legacy.auth, oauthClientKind: "excel" } },
    { ...legacy, siwc: {} },
    { ...legacy, basis_points_headers: [] },
    { ...legacy, oauth_client_kind: "codex", siwc: {} },
  ]) expect(await parse(row)).toEqual({ error: "invalid" });
});

test("preview import bounds JSON bytes, rows and depth", async () => {
  expect(await parsePreviewAccounts("a".repeat(previewAccountImportLimit + 1))).toEqual({ error: "tooLarge" });
  expect(await parsePreviewAccounts("я".repeat(previewAccountImportLimit / 2 + 1))).toEqual({ error: "tooLarge" });
  const accounts = Array.from({ length: previewAccountImportMaxItems }, (_, index) => desktopRow(`Account ${index}`, "codex"));
  const document = (rows: unknown[]) => JSON.stringify({ format: "zenith", version: 1, accounts: rows });
  expect(await parsePreviewAccounts(document(accounts))).toHaveProperty("accounts", accounts.map(({ name }) => ({ name, method: "codex", desktopIdentity: null })));
  expect(await parsePreviewAccounts(document([...accounts, accounts[0]]))).toEqual({ error: "tooLarge" });
  const deep = (n: number) => JSON.stringify(transfer.legacy).replace('{"format"', `{"extra":${"[".repeat(n)}0${"]".repeat(n)},"format"`);
  expect(await parsePreviewAccounts(deep(30))).toHaveProperty("accounts");
  expect(await parsePreviewAccounts(deep(31))).toEqual({ error: "invalid" });
});

test("Desktop and Hosted use the same Zenith transfer contract fixtures", async () => {
  const parse = (v: unknown) => parsePreviewAccounts(JSON.stringify(v));
  expect(await parse(transfer.legacy)).toHaveProperty("accounts.0.method", "codex");
  expect(await parse(transfer.group)).toHaveProperty("accounts.0.linkedMethods.1.method", "siwc");
  for (const url of transfer.proxySpellings) expect(await parse({ ...transfer.group, proxies: [url] })).toHaveProperty("accounts");
  for (const patch of transfer.invalidSiwcRows) expect(await parse({
    ...transfer.group, accounts: [transfer.group.accounts[0], { ...transfer.group.accounts[1], ...patch }],
  })).toEqual({ error: "invalid" });
  for (const patch of transfer.invalidBindings) expect(await parse({ ...transfer.group, ...patch })).toHaveProperty("error");
  for (const proxyIndex of transfer.invalidProxyIndices) expect(await parse({
    ...transfer.group, accounts: transfer.group.accounts.map(a => ({ ...a, proxyIndex })),
  })).toEqual({ error: "proxy" });
  for (const raw of transfer.invalidRaw) expect(await parsePreviewAccounts(raw)).toHaveProperty("error");
  const { proxies: _, ...withoutTable } = transfer.group;
  expect(await parse(withoutTable)).toEqual({ error: "proxy" });
});

test("SIWC identity is the registered client and subject, not the masked label", async () => {
  const original = transfer.group.accounts[1]!;
  const row = (clientId: string, subject: string) =>
    ({ ...original, client_id: clientId, siwc: { ...original.siwc, clientId, subject } });
  const accounts = [row("oaiapp_one", "user/一"), row("oaiapp_two", "user/一"), row("oaiapp_one", "user/二"), row("oaiapp_one", "user/一")];
  const parsed = await parsePreviewAccounts(JSON.stringify({ format: "zenith", version: 1, accounts }));
  if ("error" in parsed) throw new Error(parsed.error);
  expect(previewImportRows(parsed.accounts, []).map(r => r.duplicate)).toEqual([false, false, false, true]);
});

test("account names cannot echo a credential or a proxy password into the review", async () => {
  for (const text of ["synthetic-excel-access", "synthetic-note", "synthetic-proxy"]) {
    const parsed = await parsePreviewAccounts(JSON.stringify({
      ...transfer.group, routes: [{ members: [0, 1], selected: 0 }],
      accounts: [{ ...transfer.group.accounts[0], name: `Work: ${text}` }, transfer.group.accounts[1]],
    }));
    expect(parsed).toHaveProperty("accounts.0.name", "•••");
    expect(JSON.stringify(parsed)).not.toContain(text);
  }
});

test("masked labels are not identities, changing labels and rotating tokens do not change the principal", async () => {
  const row = (name: string, userId: string, accountId: string, method = "codex") =>
    ({ ...desktopRow(name, method), identity: { userId, accountId } });
  const original = row("anna@example.test", "person-A", "workspace-A");
  const project = async (accounts: unknown[]) => {
    const result = await parsePreviewAccounts(JSON.stringify({ format: "zenith", version: 1, accounts }));
    if ("error" in result) throw new Error(result.error);
    return result.accounts;
  };
  const initial = await project([original]);
  const saved = { ...makePreviewAccount(initial[0]!, []), name: "Renamed in Hosted", trashed: true };
  const distinct = row("alex@example.test", "person-B", "workspace-A");
  const unknown = desktopRow("anna@example.test", "codex");
  const imported = await project([original, distinct, { ...distinct, name: "Renamed in Desktop", auth: { type: "oauth", accessToken: "new" } },
    row("anna@example.test", "person-A", "workspace-B"), row("anna@example.test", "person-A", "workspace-A", "excel_bps"), unknown, unknown]);
  expect(imported[0]!.name).toBe(imported[1]!.name);
  expect(previewImportRows(imported, [saved]).map(r => r.duplicate)).toEqual([true, false, true, false, false, false, false]);
  expect(previewImportRows([unknown, unknown].map(() => ({ name: initial[0]!.name, method: "codex" })), [makePreviewAccount(initial[0]!, [])])
    .map(r => r.duplicate)).toEqual([false, true]);
  expect(JSON.stringify([saved, ...imported])).not.toMatch(/person-A|workspace-A|synthetic-password|anna@example\.test/);
});

test("preview review detects duplicates per method even when the account is in trash", () => {
  const saved = { ...makePreviewAccount({ name: "Fixture", method: "codex" }, []), trashed: true };
  const rows = previewImportRows([
    { name: "FIXTURE", method: "codex" },
    { name: "Fixture", method: "siwc" },
    { name: " Fixture ", method: "siwc" },
  ], [saved]);
  expect(rows.map(row => row.duplicate)).toEqual([true, false, true]);
  expect(makePreviewAccount({ name: "Fixture", method: "siwc" }, []).inPool).toBe(false);
});

test("25 Desktop route groups stay distinct and keep all identities after a switch", async () => {
  const accounts = Array.from({ length: 25 }, (_, index) => [
    { ...desktopRow(`Account ${index}`, "excel_bps"), identity: { userId: `user-${index}`, accountId: `workspace-${index}` } },
    { ...desktopRow(`Account ${index}`, "siwc"), siwc: { ...transfer.group.accounts[1]!.siwc, subject: `user-${index}` } },
  ]).flat();
  const routes = Array.from({ length: 25 }, (_, index) => ({ members: [2 * index + 1, 2 * index], selected: 2 * index }));
  const parsed = await parsePreviewAccounts(JSON.stringify({ format: "zenith", version: 1, routes, accounts }));
  if ("error" in parsed) throw new Error(parsed.error);
  expect(parsed.accounts).toHaveLength(25);
  expect(previewImportRows(parsed.accounts, []).every(row => !row.duplicate)).toBe(true);
  const first = makePreviewAccount(parsed.accounts[0]!, []);
  expect(first.inPool).toBe(false);
  expect(first.account?.route).toBe("Excel / BPS");
  const pool = updateConnections([first], { type: "pool", id: first.id });
  const switched = updateConnections(pool, { type: "selectPreviewMethod", id: first.id, method: "siwc" });
  expect(switched[0]).toMatchObject({ id: first.id, inPool: true, account: { route: "SIWC" } });
  expect(updateConnections(switched, { type: "selectPreviewMethod", id: first.id, method: "codex" })).toBe(switched);
  expect(previewImportRows(parsed.accounts, switched).filter(row => row.duplicate)).toHaveLength(1);
});
