// Windows development launcher. Not imported by Hosted web or server builds.
import { spawnSync } from "node:child_process";
import { createHash, randomBytes, randomUUID, X509Certificate } from "node:crypto";
import { existsSync, lstatSync, readFileSync, readdirSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "@playwright/test";
import { digest, encode, handoffKey, pair, publicPart } from "./local-owner-handoff.mjs";

const [origin, certFile, state, pwsh, setupDir, mode, request] = process.argv.slice(2);
const api = "/api/hosted/v1/";
const login = `${origin}/admin/login`;
const keyFile = join(state ?? "", "virtual-owner.dpapi");
const read = file => existsSync(file) ? readFileSync(file, "utf8").trim() : "";
class OwnerLaunchError extends Error {}

function protect(action, input) {
  const command = `
    $ErrorActionPreference = 'Stop'
    $inputBytes = [Convert]::FromBase64String([Console]::In.ReadToEnd())
    $outputBytes = [Security.Cryptography.ProtectedData]::${action}($inputBytes, $null, 'CurrentUser')
    [Console]::Write([Convert]::ToBase64String($outputBytes))
  `;
  const result = spawnSync(pwsh, ["-NoProfile", "-NonInteractive", "-EncodedCommand",
    Buffer.from(command, "utf16le").toString("base64")], {
    input, encoding: "utf8", timeout: 10_000, windowsHide: true,
  });
  if (result.status !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(result.stdout)) {
    throw new OwnerLaunchError("Windows could not access the local test key");
  }
  return result.stdout;
}

function checkKey(key) {
  if (key?.rpId !== "localhost" || typeof key.privateKey !== "string" || !key.privateKey
      || typeof key.credentialId !== "string" || !key.credentialId) {
    throw new OwnerLaunchError("Invalid localhost test key");
  }
  return key;
}

async function keepKey(cdp, authenticatorId) {
  const { credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId });
  if (credentials.length !== 1) throw new OwnerLaunchError("Expected exactly one test key");
  const record = { origin, key: checkKey(credentials[0]) };
  const encoded = protect("Protect", Buffer.from(JSON.stringify(record)).toString("base64"));
  const pending = `${keyFile}.${randomUUID()}.tmp`;
  writeFileSync(pending, encoded, { flag: "wx" });
  try {
    renameSync(pending, keyFile);
  } finally {
    if (existsSync(pending)) unlinkSync(pending);
  }
}

async function postSetup(setupOrigin, step, token, body) {
  if (!/^[a-f0-9]{64}$/.test(token)) throw new OwnerLaunchError("Local setup authorization unavailable");
  const response = await fetch(`${setupOrigin}${api}setup/${step}`, {
    method: "POST", redirect: "error", signal: AbortSignal.timeout(10_000),
    headers: { Origin: origin, Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new OwnerLaunchError(`Local owner setup: ${step} returned HTTP ${response.status}`);
  return (await response.json()).data;
}

function webauthn(page, action, publicKey) {
  return page.evaluate(async ({ origin, action, publicKey }) => {
    if (location.origin !== origin || location.pathname !== "/admin/login") throw new Error("Not local login");
    const result = action === "create"
      ? await navigator.credentials.create({ publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey) })
      : await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey) });
    return result.toJSON();
  }, { origin, action, publicKey });
}

async function control(page, path, body) {
  const result = await page.evaluate(async ({ origin, api, path, body }) => {
    if (location.origin !== origin) throw new Error("Not local Hosted");
    const reply = await fetch(api + path, body === undefined ? { cache: "no-store" } : {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
    });
    return { status: reply.status, data: reply.ok ? (await reply.json()).data : null };
  }, { origin, api, path, body });
  return result;
}

async function withAuthenticator(context, page, operation) {
  const cdp = await context.newCDPSession(page);
  try {
    await cdp.send("WebAuthn.enable");
    const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
      protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true,
      isUserVerified: true, automaticPresenceSimulation: true,
    } });
    return await operation(cdp, authenticatorId);
  } finally {
    try { await cdp.send("WebAuthn.disable"); } finally { await cdp.detach(); }
  }
}

async function useStoredKey(cdp, authenticatorId) {
  if (!existsSync(keyFile)) throw new OwnerLaunchError("This owner was not enrolled by the local launcher");
  const stored = JSON.parse(Buffer.from(protect("Unprotect", read(keyFile)), "base64").toString("utf8"));
  if (stored.origin !== origin) throw new OwnerLaunchError("Local test key belongs to another instance");
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: checkKey(stored.key) });
}

async function signIn(context, page, setupPort, codeDir) {
  await withAuthenticator(context, page, async (cdp, authenticatorId) => {
    if (codeDir) {
      const files = readdirSync(codeDir).filter(name => /^relay-setup-[a-zA-Z0-9]{6}$/.test(name));
      const file = files.length === 1 && join(codeDir, files[0]);
      if (!file || !lstatSync(file).isFile()) throw new OwnerLaunchError("Private local setup file missing");
      const listener = `http://127.0.0.1:${setupPort}`;
      const start = await postSetup(listener, "start", read(file), {});
      const registration = await webauthn(page, "create", start.options.publicKey);
      const proof = await postSetup(listener, "register", start.session, registration);
      const assertion = await webauthn(page, "get", proof.publicKey);
      // Save before committing enrollment so a failed write cannot strand the owner.
      await keepKey(cdp, authenticatorId);
      const done = await postSetup(listener, "prove", start.session, assertion);
      if (!done.owner_bound) throw new OwnerLaunchError("Local owner was not enrolled");
    } else {
      await useStoredKey(cdp, authenticatorId);
    }

    const options = await control(page, "auth/admin/sign-in/options", {});
    if (options.status !== 200 || !options.data?.publicKey) {
      throw new OwnerLaunchError(`Local sign-in options returned HTTP ${options.status}`);
    }
    const assertion = await webauthn(page, "get", options.data.publicKey);
    await keepKey(cdp, authenticatorId);
    const reply = await control(page, "auth/admin/sign-in/verify", assertion);
    if (!reply.data?.signed_in) throw new OwnerLaunchError(`Local sign-in was not confirmed (HTTP ${reply.status})`);
  });
}

async function publishProof(context, page) {
  const fields = /^([A-Za-z0-9_-]{32,128})\.([A-Za-z0-9_-]{87})$/.exec(request);
  if (!fields) throw new OwnerLaunchError("Invalid local browser request");
  const [, challenge, peer] = fields;
  const sender = await pair();
  const key = await handoffKey(sender.privateKey, peer, request, "encrypt");
  const assertion = await withAuthenticator(context, page, async (cdp, authenticatorId) => {
    await useStoredKey(cdp, authenticatorId);
    const proof = await webauthn(page, "get", { rpId: "localhost", challenge, userVerification: "required", timeout: 10_000 });
    await keepKey(cdp, authenticatorId);
    return proof;
  });
  const iv = randomBytes(12);
  const enc = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, Buffer.from(JSON.stringify(assertion)));
  const target = join(dirname(state), "site", "assets", "relay-local-owner", `${await digest(request)}.json`);
  const pending = `${target}.${randomUUID()}.tmp`;
  writeFileSync(pending, JSON.stringify({ peer: await publicPart(sender.publicKey), iv: encode(iv), proof: encode(enc) }), { flag: "wx" });
  try {
    renameSync(pending, target);
    try {
      console.log("Local browser request approved.");
      await sleep(12_000);
    } finally { unlinkSync(target); }
  } finally { if (existsSync(pending)) unlinkSync(pending); }
}

async function start() {
  const port = /^https:\/\/localhost:(\d{4,5})$/.exec(origin)?.[1];
  if (process.platform !== "win32" || !state || !pwsh || !["check", "approve"].includes(mode)
      || !port || String(Number(port)) !== port || Number(port) < 1024 || Number(port) > 65530) {
    throw new OwnerLaunchError("The Windows development launcher requires a localhost HTTPS origin");
  }
  const cert = new X509Certificate(readFileSync(certFile));
  if (!cert.checkHost("localhost")) throw new OwnerLaunchError("Expected the local Hosted certificate");
  const spki = cert.publicKey.export({ type: "spki", format: "der" });
  const pin = createHash("sha256").update(spki).digest("base64");
  const launch = () => chromium.launchPersistentContext("", {
    headless: true, chromiumSandbox: true,
    args: [`--ignore-certificate-errors-spki-list=${pin}`, "--disable-sync"],
  });
  const context = await launch();
  try {
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(login, { waitUntil: "domcontentloaded" });
    if (page.url() !== login) throw new OwnerLaunchError("Unexpected redirect from local owner sign-in");
    if (mode === "approve") {
      await publishProof(context, page);
      return;
    }
    await signIn(context, page, Number(port) + 5, setupDir !== "none" ? setupDir : undefined);
    await page.goto(`${origin}/admin/overview`, { waitUntil: "domcontentloaded" });
    if ((await control(page, "admin/overview")).status !== 200) {
      throw new OwnerLaunchError("Owner session did not reach Hosted");
    }
    await page.locator("main#hosted-content").waitFor({ state: "visible", timeout: 10_000 });
    console.log("Verified a real local owner session and admin page.");
  } finally {
    await context.close();
  }
}

function report(error) {
  console.error(error instanceof OwnerLaunchError ? error.message : "Local owner browser or key operation failed.");
}

await start().catch(error => {
  report(error);
  process.exitCode = 1;
});
