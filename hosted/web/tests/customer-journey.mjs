import { expect } from "@playwright/test";
import { join } from "node:path";
import { fixtureExists, writeFixture, fixtureOrigin } from "../../test-support/files.mjs";
import { startIssuer } from "./oidc-issuer.mjs";
import { checkOwnKeys } from "./own-keys.mjs";
import { checkPublishedCatalog } from "./published-catalog.mjs";
import { pairDesktop, revokeDesktop } from "./paired-desktop.mjs";
import { checkUsageReport } from "./usage-report-flow.mjs";
import { checkServiceNotices } from "./service-notices.mjs";
import { checkCheckout } from "./checkout-flow.mjs";
import { checkRefunds } from "./refund-flow.mjs";
import { checkQualificationConfirmation } from "./qualification-confirmation.mjs";
import { openOwnerSection } from "./owner-navigation-flow.mjs";
import { checkCustomerSessions } from "./account-sessions-flow.mjs";
import { checkCustomerTotp } from "./customer-totp-flow.mjs";
import { checkCustomerAccess } from "./customer-access-flow.mjs";
import { loginFixture, checkLoginBudgets, checkLoginScopeExpiry } from "./customer-login-guard.mjs";
import { balanceLink, checkCabinetSwitch, checkCustomerShell, navigateCustomer } from "./customer-shell.mjs";

const emailAction = { name: "Sign in with email", exact: true };

async function checkLandingCabinetEntry(page, origin, signedIn) {
  const account = `${origin}/api/hosted/v1/account`;
  const gate = Promise.withResolvers();
  const delay = async route => {
    await gate.promise;
    await route.continue();
  };
  await page.route(account, delay);
  const requested = page.waitForRequest(account);
  const landing = page.locator(".landing-home");
  const start = landing.getByRole("button", { name: "Get started", exact: true });
  const cabinet = landing.getByRole("link", { name: "Dashboard", exact: true });
  const compact = page.viewportSize().width <= 700;
  const prompt = compact ? "Sign in to continue" : "Customer sign-in";
  const signIn = page.getByRole("region", { name: prompt });
  const title = signIn.getByRole("heading", { name: prompt });
  const checkSignInLayout = async () => {
    await expect(title).toBeFocused();
    await expect(landing.locator(".landing-hero-content")).toHaveCSS("opacity", "0");
    await expect.poll(() => landing.evaluate((root, compact) => {
      const box = selector => root.querySelector(selector).getBoundingClientRect();
      const stage = box(".landing-entry-stage");
      const pane = box(".landing-sign-in-pane");
      const title = box("#landing-sign-in-title");
      const back = box(".landing-sign-in-back");
      const method = box(".landing-sign-in-methods > button");
      const center = rect => (rect.left + rect.right) / 2;
      const titleCenter = compact ? center(pane) : (stage.left + pane.left) / 2;
      const backGap = title.top - back.bottom;
      const methodGap = method.top - (compact ? title.bottom : back.bottom);
      return Math.abs(pane.left - (compact ? stage.left : stage.left + .55 * stage.width)) < 2
        && Math.abs(center(title) - titleCenter) < 2 && Math.abs(center(method) - center(pane)) < 2
        && (!compact || (backGap >= 0 && backGap <= 24)) && methodGap > 0 && methodGap <= 32;
    }, compact)).toBe(true);
  };
  try {
    try {
      await page.goto(origin);
      await requested;
      await expect(landing.getByRole("heading", { level: 1 })).toBeVisible();
      await expect(start).toHaveCount(0);
      await expect(cabinet).toHaveCount(0);
    } finally { gate.resolve(); }
    if (signedIn) {
      await expect(cabinet).toBeVisible();
      await expect(start).toHaveCount(0);
      await page.route(account, route => route.fulfill({ status: 401, json: {} }), { times: 1 });
      await cabinet.press("Enter");
      await checkSignInLayout();
      await expect(page).toHaveURL(origin + "/");
      if (compact) {
        await expect(landing.locator(".landing-header")).toHaveAttribute("inert", "");
        await expect(landing.locator(".weave-labels")).toHaveCSS("opacity", "0");
        await expect.poll(() => landing.locator(".landing-hero").evaluate(field => {
          const { top, right, bottom, left } = field.getBoundingClientRect();
          return Math.abs(top) < 1 && Math.abs(left) < 1 && right >= innerWidth - 1 && bottom >= innerHeight - 1;
        })).toBe(true);
        await expect(signIn.getByRole("button", emailAction)).toBeInViewport({ ratio: 1 });
      }
      await page.keyboard.press("Escape");
      await expect(start).toBeFocused();
      await expect(cabinet).toHaveCount(0);
      await page.reload();
      await cabinet.click();
      await expect(page).toHaveURL(url => url.pathname === "/app/overview");
      await expect(balanceLink(page)).toBeVisible();
      await expect(signIn).toHaveCount(0);
    } else {
      await expect(start).toBeVisible();
      await expect(cabinet).toHaveCount(0);
      await expect(start).toHaveAttribute("aria-controls", "landing-sign-in");
      await start.click();
      await checkSignInLayout();
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await expect(landing.getByRole("link", { name: "Models & pricing" })).toHaveCount(0);
      await expect(page).toHaveURL(origin + "/");
      await expect(page.locator(".relay-shell")).toHaveCount(0);
      await expect(signIn.getByText("Preview only", { exact: true })).toHaveCount(0);
      await expect(signIn.getByRole("button", { name: /register|sign up/i })).toHaveCount(0);
      await expect(signIn.getByRole("textbox")).toHaveCount(0);
      await page.keyboard.press("Tab");
      if (!compact) {
        await expect(signIn.getByRole("button", { name: "Back", exact: true })).toBeFocused();
        await page.keyboard.press("Tab");
      }
      await expect(signIn.getByRole("button", emailAction)).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(signIn).toHaveCount(0);
      await expect(start).toBeFocused();
      await start.press("Enter");
      await signIn.getByRole("button", { name: "Back", exact: true }).click();
      await expect(start).toBeFocused();
    }
  } finally { await page.unroute(account, delay); }
  await page.goto(origin + "/docs");
  if (signedIn) {
    await page.getByRole("link", { name: "Create key", exact: true }).click();
    await expect(page).toHaveURL(origin + "/app/keys");
    const guide = page.getByRole("link", { name: /^How to use your key/ });
    await expect(guide).toHaveAttribute("href", "/docs");
    await expect(guide).toHaveAttribute("target", "_blank");
    await page.goto(origin + "/app/overview");
  } else {
    const header = page.locator(".landing-header");
    await expect(header.getByRole("link", { name: "Dashboard" })).toHaveCount(0);
    await header.getByRole("button", { name: "Get started" }).click();
    await expect(page.getByRole("dialog", { name: "Customer sign-in" })).toBeVisible();
    await expect(page).toHaveURL(origin + "/docs");
    await page.keyboard.press("Escape");
    await page.getByRole("link", { name: "Create key", exact: true }).click();
    await expect(page).toHaveURL(origin + "/login?next=keys");
    await expect(page.getByRole("button", emailAction)).toBeVisible();
    await page.goto(origin + "/app/profile#security");
    await expect(page).toHaveURL(origin + "/login");
    await expect(page.getByRole("button", emailAction)).toBeVisible();
    await expect(page.locator(".relay-shell, #security")).toHaveCount(0);
  }
}

async function checkReferralOwner(owner, origin) {
  const path = "/admin/referrals";
  await owner.goto(origin + path);
  await expect(owner).toHaveURL(origin + "/admin/login?return=%2Fadmin%2Freferrals");
  await owner.getByRole("button", { name: "Sign in with a passkey" }).click();
  await expect(owner).toHaveURL(origin + path);
  await expect(owner.getByRole("heading", { name: "Referral program", exact: true })).toBeVisible();
  await expect(owner.getByText("No payout requests.", { exact: true })).toBeVisible();
  await owner.getByText("Program settings", { exact: true }).click();
  await owner.getByRole("combobox", { name: "Payout method", exact: true }).selectOption("usdt");
  await owner.getByLabel("Fee, USD", { exact: true }).fill("1.25");
  const save = owner.getByRole("button", { name: "Confirm decision", exact: true });
  const methods = owner.locator(".owner-referral-settings dl");
  await save.click();
  await expect(methods.locator("dd")).toHaveText("$1.25");
  await owner.getByRole("combobox", { name: "Status", exact: true }).selectOption("off");
  await save.click();
  await expect(methods.locator("dd")).toHaveText("Disable");
  await owner.getByRole("link", { name: "Overview", exact: true }).click();
  await openOwnerSection(owner, "Profile");
  await expect(owner.getByRole("link", { name: "Referral program", exact: true })).toHaveAttribute("href", path);
}

export async function checkCustomerJourney({ browser, owner, origin, issuer, exchange, funded }) {
  origin = fixtureOrigin(origin);
  const api = origin + "/api/hosted/v1/";
  const issue = (file, value = "") => writeFixture(exchange, file, value);
  const wait = file => expect.poll(() => fixtureExists(exchange, file), { timeout: 25000 }).toBe(true);
  await expect.poll(async () => {
    try { return (await fetch(api + "public/config")).status; } catch { return 0; }
  }, { timeout: 15000 }).toBe(200);
  const cfg = (await (await fetch(api + "public/config")).json()).data;
  expect(cfg.registration_open).toBe(false);
  expect(cfg.referrals_enabled).toBe(funded ? undefined : true);
  expect(cfg.email_login_method).toBe(cfg.login_methods[0]);
  const base = api + "auth/customer/" + cfg.login_methods[0], callback = base + "/callback";
  const idp = await startIssuer(issuer, callback, "relay-fixture");
  const signIn = loginFixture(base, origin);
  const pageFor = async (subject, width = 1024) => {
    const ctx = await browser.newContext({ viewport: { width, height: 760 } });
    await ctx.addCookies([{ url: issuer, name: "test_subject", value: subject }]);
    return ctx.newPage();
  };
  const login = async (page, reviewOnly = false) => {
    await page.goto(origin + (reviewOnly ? "/login?review=1" : "/login"));
    await page.getByRole("button", emailAction).click();
  };
  const loginFromLanding = async page => {
    await page.goto(origin);
    await page.getByRole("button", { name: "Get started", exact: true }).click();
    await page.getByRole("region", { name: "Customer sign-in" }).getByRole("button", emailAction).click();
  };
  const candidate = async (page, reviewOnly = false) => {
    await login(page, reviewOnly);
    await expect(page.getByRole("heading", { name: "Your review ID" })).toBeVisible();
    await expect(page.locator(".relay-sidebar")).toHaveCount(0);
    if (reviewOnly) await expect(page).toHaveURL(origin + "/login?review=1");
    return page.locator(".entry-review-id").innerText();
  };
  const signOwner = async () => {
    await owner.goto(origin + "/admin");
    await owner.getByRole("button", { name: "Sign in with a passkey" }).click();
    await expect(owner.getByRole("link", { name: "Profile", exact: true })).toBeVisible();
    return owner.context().request;
  };
  const account = async page => (await (await page.context().request.get(api + "account")).json()).data;
  const balance = (page, dollars) => expect(balanceLink(page)).toHaveAccessibleName("Balance: " + dollars + " USD");
  const fundedBalance = "8.799400"; // $10 minus $1.20 and the $0.000600 net corrected charge.
  const finalBalance = funded ? fundedBalance : "8.00";
  const mobileFits = async page => {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  };
  try {
    const a = await pageFor("alice", 360), b = await pageFor("bob"), other = await pageFor("outsider");
    if (funded) await signOwner();
    else await checkReferralOwner(owner, origin);
    const ownerHttp = owner.context().request;
    const ownerRead = async () => (await (await ownerHttp.get(api + "admin/overview")).json()).data;
    await owner.getByRole("link", { name:"Connections", exact:true }).click();
    await owner.getByRole("button", { name:"API sources", exact:true }).click();
    await expect(owner.getByText("No saved connections")).toBeVisible();
    await pairDesktop({owner,ownerRead,origin,exchange,wait,issue});
    await owner.getByRole("link", { name:"Overview", exact:true }).click();
    expect((await ownerHttp.get(api + "account")).status()).toBe(401);
    const idA = await candidate(a, true), idB = await candidate(b);
    expect(idA).not.toBe(idB); await mobileFits(a);
    expect(await candidate(a)).toBe(idA);
    for (const subject of ["wrong-issuer","wrong-audience","wrong-nonce","expired","not-yet-valid","wrong-signature","wrong-party"]) {
      const invalid = await pageFor(subject);
      try {
        const reviewOnly = subject === "wrong-audience";
        await login(invalid, reviewOnly);
        await expect(invalid.getByRole("alert")).toHaveText(/Access was not granted/);
        if (reviewOnly) await expect(invalid).toHaveURL(origin + "/login?review=1");
      } finally { await invalid.context().close(); }
    }
    expect((await a.context().request.get(api + "account")).status()).toBe(401);
    const staleLocation = await signIn.prepare(a.request);
    await checkQualificationConfirmation({
      browser, owner, customer: a.request, origin, issuer, candidates: [idA, idB], thorough: !funded,
      beforeApproval: async () => { issue("review"); await wait("approve"); },
    });
    const staleCounts = { ...idp.counts };
    expect((await signIn.complete(a.request, staleLocation)).headers().location).toBe("/login#denied");
    expect(idp.counts).toEqual(staleCounts);

    // A foreign cookie or wrong state must not use up the legitimate browser attempt.
    const probe = a.context().request;
    expect((await probe.post(base + "/begin")).status()).toBe(403);
    const redirect = await signIn.prepare(probe);
    const before = idp.counts.exchanges;
    expect((await probe.head(redirect, { maxRedirects: 0 })).status()).toBe(405);
    const wrong = new URL(redirect); wrong.searchParams.set("state", "00".repeat(32));
    await probe.get(wrong.href,{ maxRedirects: 0 });
    await other.context().request.get(redirect,{ maxRedirects: 0 });
    expect(idp.counts.exchanges).toBe(before);
    const secondA = await pageFor("alice");
    await Promise.all([a.goto(redirect), loginFromLanding(secondA), ...(funded ? [login(b)] : [])]);
    await Promise.all([balance(a,"0.00"), balance(secondA,"0.00"), ...(funded ? [balance(b,"0.00")] : [])]);
    await expect(secondA).toHaveURL(url => url.origin === origin && url.pathname === "/app/overview");
    await Promise.all([checkLandingCabinetEntry(a, origin, true), checkLandingCabinetEntry(other, origin, false)]);
    await checkCustomerShell({ mobile: a, desktop: secondA, origin });
    await checkCabinetSwitch({ owner, customer: a, origin });
    const count = idp.counts.exchanges;
    await probe.get(redirect,{ maxRedirects: 0 });
    expect(idp.counts.exchanges).toBe(count);
    let notices = null;
    if (!funded) {
      await a.goto(origin + "/app/profile#referrals");
      const invitation = a.getByRole("textbox", { name: "Invite link", exact: true });
      await expect(invitation).toBeVisible();
      const inviteUrl = await invitation.inputValue();
      const code = new URL(inviteUrl).searchParams.get("ref");
      await expect(a.getByRole("button", { name: "Enter code", exact: true })).toHaveCount(0);
      await a.getByRole("button", { name: "How referrals work" }).click();
      const terms = a.getByRole("group", { name: "How referrals work" });
      await expect(terms).toBeVisible();
      await expect(terms).toContainText("After 7 days");
      await a.goto(origin + "/app/overview");
      notices = await checkServiceNotices({
        a,b,owner,origin,api,ownerRead,issue,wait,
        login: async page => {
          await page.goto(origin + "/login");
          const inviteField = page.getByText("Invite code for first sign-in", { exact: true });
          await inviteField.click();
          const field = page.getByRole("textbox", { name: "Invite code", exact: true });
          await field.fill("not a code");
          await page.getByRole("button", emailAction).click();
          await expect(field).toBeFocused();
          await expect(page.getByRole("alert")).toContainText("Check the invite code format.");
          await field.fill(` ${code.toUpperCase()} `);
          await inviteField.click();
          await expect(field).toBeHidden();
          const begin = page.waitForRequest(base + "/begin?ref=" + code);
          await page.getByRole("button", emailAction).click();
          await begin;
        },
      });
      const referral = await probe.get(api + "account/referrals");
      expect(referral.status()).toBe(200);
      expect((await referral.json()).data).toMatchObject({
        invited: 1, funded: 0, available_micro_usd: "0", pending_micro_usd: "0", reward_bps: 500,
        next_threshold_micro_usd: "500000000", payout_methods: [],
      });
      const invited = await b.request.get(api + "account/referrals");
      const invitedData = (await invited.json()).data;
      expect(invitedData).toMatchObject({ welcome: { bonus_bps: 500, used: false } });
      expect(invitedData).not.toHaveProperty("can_claim");
      const returning = await pageFor("alice");
      try {
        await returning.goto(`${origin}/login?ref=${invitedData.code}`);
        await expect(returning.getByText("Invite code for first sign-in", { exact: true })).toHaveCount(0);
        const begin = returning.waitForRequest(base + "/begin?ref=" + invitedData.code);
        await returning.getByRole("button", emailAction).click();
        await begin;
        await expect(returning).toHaveURL(url => url.origin === origin && url.pathname === "/app/overview");
        const existing = await account(returning);
        expect(existing.workspace_id).toBe((await account(a)).workspace_id);
        expect((await (await returning.request.get(api + "account/referrals")).json()).data.welcome).toBeNull();
        expect((await returning.request.post(api + "account/referrals/claim", {
          headers: { Origin: origin, "X-Relay-CSRF": existing.csrf_token }, data: { code: invitedData.code },
        })).status()).toBe(404);
        expect((await returning.request.post(api + "auth/customer/logout", {
          headers: { Origin: origin, "X-Relay-CSRF": existing.csrf_token },
        })).status()).toBe(200);
      } finally { await returning.context().close(); }
    }
    const acctA = await account(a), acctB = await account(b);
    expect((await account(secondA)).workspace_id).toBe(acctA.workspace_id);
    expect(acctA.workspace_id).not.toBe(acctB.workspace_id);
    expect((await b.context().request.get(api + "account?workspace_id=" + acctA.workspace_id)).status()).toBe(200);
    expect((await (await b.context().request.get(api + "account?workspace_id=" + acctA.workspace_id)).json()).data.workspace_id).toBe(acctB.workspace_id);
    expect((await probe.get(api + "admin/overview")).status()).toBe(401);
    expect((await probe.get(api + "admin/referrals")).status()).toBe(401);
    expect((await probe.get(api + "admin/devices")).status()).toBe(401);
    expect((await probe.get(api + "device/connections")).status()).toBe(401);
    expect((await probe.post(api + "auth/customer/logout", { headers: { Origin: origin, "X-Relay-CSRF":acctB.csrf_token } })).status()).toBe(403);
    expect(await a.context().cookies()).toEqual(expect.arrayContaining([
      expect.objectContaining({ name: "__Host-relay_customer", httpOnly: true, secure: true, sameSite: "Strict" }),
    ]));
    await login(other); await expect(other.getByRole("alert")).toHaveText(/Access was not granted/);
    expect((await other.context().request.get(api + "account")).status()).toBe(401);
    if (!funded) await checkLoginBudgets({ flow: signIn, idp, pageFor, login });
    issue("customers",JSON.stringify([acctA.workspace_id,acctB.workspace_id]));
    const checkout = { a,b,secondA,owner,ownerRead,origin,api,acctA,acctB,exchange,issue,wait };
    const payment = funded ? null : await checkRefunds(checkout, await checkCheckout(checkout));
    await wait("funded");
    await a.reload(); await b.reload(); await balance(a,funded ? "10.00" : finalBalance); await balance(b,"0.00"); await mobileFits(a);
    const bKey = await checkOwnKeys({ a,b,ownerHttp,origin,acctA,acctB,checkpoint:issue,wait });
    if (funded) {
      process.stdout.write(bKey); issue("funding-keys");
      const reopenSessions = async () => {
        expect((await ownerHttp.get(api + "admin/connections")).status()).toBe(401);
        await Promise.all([signOwner(), login(a), login(b)]);
        for (const page of [a, b])
          await expect.poll(async () => (await page.request.get(api + "account")).status()).toBe(200);
      };
      await checkPublishedCatalog({ a,b,owner,origin,api,ownerRead,issue,wait,exchange,reopenSessions });
      const { current, corrected } = await checkUsageReport({ a,b,owner,origin,api,wait: file => expect.poll(
        () => fixtureExists(exchange,file), {timeout:155000},
      ).toBe(true),issue,exchange });
      const { checkOwnerOperations } = await import("./owner-operations-flow.mjs");
      await checkOwnerOperations({ owner,a,b,origin,api,issue,wait });
      await expect.poll(() => fixtureExists(exchange,"charge-complete"), {timeout:155000}).toBe(true);
      await balance(a,fundedBalance);
      const history = async (p,path) => (await (await p.context().request.get(api+path)).json()).data.items;
      const charged = (await history(a,"usage/requests?report="+current)).find(v=>v.charge_micro_usd==="1200000");
      expect(charged.basis).toBe("provider_final");
      expect(charged.total_tokens).toBe("50000");
      const usedKey = (await (await a.request.get(api + "keys")).json()).data.keys.find(k => k.id === charged.key_id);
      expect(usedKey.last_request_at_s).toBeGreaterThanOrEqual(Math.floor(charged.started_at_ms / 1000));
      await navigateCustomer(a, "API keys");
      const usedRow = a.getByRole("row", { name: usedKey.name, exact: true }).filter({ hasText: usedKey.prefix });
      await expect(usedRow.locator(".key-last time")).toHaveAttribute("datetime", new Date(usedKey.last_request_at_s * 1000).toISOString());
      expect(charged.elapsed_ms).toEqual(expect.any(Number));
      expect(charged.generation_tokens_per_second).toBeNull();
      const entries=await history(a,"wallet/entries?id="+charged.wallet_receipt_id);
      expect(entries.length===1 && entries[0].amount_micro_usd==="1200000" && entries[0].request_id===charged.request_id).toBe(true);
      expect(await history(b,"usage/requests?id="+charged.request_id)).toHaveLength(0);
      expect(await history(b,"wallet/entries?id="+charged.wallet_receipt_id)).toHaveLength(0);
      await navigateCustomer(a, "Usage");
      await expect(a).toHaveURL(url => url.origin === origin && url.pathname === "/app/usage");
      await expect(a.getByRole("heading",{name:"Usage",exact:true})).toBeVisible();
      for (const [hours,label] of [[168,"7 days"],[720,"30 days"],[24,"24 hours"]]) {
        const period = a.getByRole("button", { name: label, exact: true });
        await expect(period, `Before choosing ${label}`).toHaveAttribute("aria-pressed", "false");
        const [response] = await Promise.all([
          a.waitForResponse(r => r.url() === api + "usage/reports"
            && r.request().method() === "POST" && r.request().postDataJSON().hours === hours),
          period.click(),
        ]);
        const result = await response.json().catch(() => null);
        expect(response.status(), `Usage report for ${label}: ${result?.error?.code ?? ""}`).toBe(200);
        await expect(a).toHaveURL(url => url.searchParams.get("report") === result.data.report_id
          && url.searchParams.get("hours") === String(hours));
        await expect(period).toHaveAttribute("aria-pressed", "true");
      }
      const detail = a.locator(".own-receipt").filter({ has: a.locator("code", { hasText: charged.request_id }) });
      await expect(detail.locator("summary .receipt-amount")).toContainText("$1.20");
      await detail.locator("summary").click();
      await expect(detail.getByText("50,000",{exact:true})).toBeVisible();
      await expect(detail.getByText("Response time",{exact:true})).toBeVisible();
      await expect(detail.getByText("Generation speed",{exact:true})).toHaveCount(0);
      await expect(detail.getByText("$2.00",{exact:true})).toBeVisible();
      await expect(detail.getByText("$1.20 · Verified usage",{exact:true})).toBeVisible();
      for (const width of [320,1024]) {
        await a.setViewportSize({width,height:760}); await mobileFits(a);
        const aligned=await a.locator(".history-requests").evaluate(list=>{
          const edge=list.getBoundingClientRect().right;
          const amounts=list.querySelectorAll(".receipt-amount");
          const inset=list.parentElement.querySelector(".report-request-head")?.getClientRects().length ? 16 : 12;
          return amounts.length > 0 && [...amounts].every(el=>Math.abs(el.getBoundingClientRect().right-(edge-inset))<1);
        });
        expect(aligned).toBe(true);
        if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
          await a.screenshot({path:join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE,`usage-${width}.png`),fullPage:true});
      }
      await detail.getByRole("link",{name:"Wallet entry"}).click();
      await expect(a).toHaveURL(origin+"/app/profile?id="+charged.wallet_receipt_id);
      const entry=a.getByRole("listitem").filter({hasText:"Request charge"});
      await expect(entry.getByText("$1.20",{exact:true})).toBeVisible();
      await a.goto(origin+"/app/billing?id="+charged.wallet_receipt_id);
      await expect(entry.getByText("$1.20",{exact:true})).toBeVisible();
      await expect(a.locator(".own-top-ups")).toHaveCount(0);
      await entry.getByRole("link",{name:"Request identifier"}).click();
      await expect(a).toHaveURL(origin+"/app/usage?id="+charged.request_id);
      await expect(a.getByText("50,000",{exact:true})).toBeVisible();
      expect(corrected.charge_micro_usd).toBe("4000");
      expect(corrected.credit.amount_micro_usd).toBe("3400");
      expect(await history(b,"usage/requests?id="+corrected.request_id)).toHaveLength(0);
      expect(await history(b,"wallet/entries?id="+corrected.credit.wallet_receipt_id)).toHaveLength(0);
      await a.goto(origin+"/app/usage?id="+corrected.request_id);
      await expect(a.locator("summary").getByText("$0.000600",{exact:true})).toBeVisible();
      await expect(a.getByText("$0.004000 · Partial usage",{exact:true})).toBeVisible();
      await a.getByRole("link",{name:"+$0.003400",exact:true}).click();
      await expect(a).toHaveURL(origin+"/app/profile?id="+corrected.credit.wallet_receipt_id);
      const correction=a.getByRole("listitem").filter({hasText:"Charge correction"});
      await expect(correction.getByText("+$0.003400",{exact:true})).toBeVisible();
      await correction.getByRole("link",{name:"Request identifier"}).click();
      await expect(a).toHaveURL(origin+"/app/usage?id="+corrected.request_id);
      await navigateCustomer(b, "Usage");
      await expect(b.getByText("No requests found")).toBeVisible();
      await navigateCustomer(a, "Overview");
    }
    if (!funded) {
      await checkCustomerSessions({ a,b,secondA,ownerHttp,origin,api,login,pageFor,issue,wait });
      await checkCustomerTotp({ page: a, origin, api, login });
      await navigateCustomer(a, "Overview");
    }
    await navigateCustomer(a, "Profile");
    await a.getByRole("region", { name: "Account & security", exact: true }).getByRole("button", { name: "Sign out", exact: true }).click();
    await a.getByRole("dialog", { name: "Sign out of your account?", exact: true }).getByRole("button", { name: "Sign out", exact: true }).click();
    await expect(a).toHaveURL(origin + "/login");
    expect((await probe.get(api + "account")).status()).toBe(401);
    await login(a); await balance(a,finalBalance);
    const sessionList = async client => (await (await client.get(api + "account/sessions")).json()).data.sessions;
    const previousSessions = await sessionList(probe);
    issue("restart"); await wait("restarted");
    expect((await probe.get(api + "account")).status()).toBe(401);
    expect((await probe.get(api + "account/sessions")).status()).toBe(401);
    expect((await ownerHttp.get(api + "admin/connections")).status()).toBe(401);
    await login(a); await balance(a,finalBalance);
    const restored = await account(a);
    expect(restored.workspace_id).toBe(acctA.workspace_id);
    const afterRestart = await sessionList(probe);
    expect(afterRestart).toHaveLength(1);
    expect(previousSessions.map(session => session.id)).not.toContain(afterRestart[0].id);
    expect((await probe.delete(api + "account/sessions/" + previousSessions[0].id, {
      headers: { Origin: origin, "X-Relay-CSRF": restored.csrf_token },
    })).status()).toBe(404);
    if (payment) expect((await (await probe.get(api + "payments/" + payment.id)).json()).data.payment).toEqual(payment);
    expect((await (await probe.get(api + "keys")).json()).data.keys).toHaveLength(3);
    await login(b); await balance(b,"0.00");
    const list = async client => (await (await client.get(api + "notifications")).json()).data.items.map(n => [n.id, n.read]);
    if (notices) {
      expect(await list(probe)).toEqual([[notices.sharedId, true], [notices.privateId, true]]);
      expect(await list(b.context().request)).toEqual([[notices.sharedId, false]]);
    }
    issue("after-restart");
    if (notices) {
      await wait("notice-expired");
      expect(await list(probe)).toEqual([[notices.sharedId, true]]);
      expect((await probe.post(api + "notifications/read", {
        headers: { Origin: origin, "X-Relay-CSRF": restored.csrf_token }, data: { ids: [notices.privateId] },
      })).status()).toBe(404);
      issue("notice-expiry-seen");
    }
    await checkCustomerAccess({ owner, a, b, api, origin, login, signOwner, account, funded });
    if (!funded) await checkLoginScopeExpiry({ flow: signIn, idp, pageFor, customer: b.request,
      expire: async () => { issue("suspension-checked"); await wait("scope-expired"); } });
    else { issue("suspension-checked"); await wait("check-maintenance"); }
    await owner.goto(origin + "/admin/operations/setup");
    if (!funded) await expect(owner.getByRole("listitem").filter({ hasText: "Test access" })).toContainText("Expired");
    const pause = owner.getByRole("button", { name: "Enter maintenance" });
    await pause.click();
    await expect(owner.getByRole("button", { name: "Confirm pause", exact: true })).toBeVisible();
    await owner.getByRole("button", { name: "Cancel", exact: true }).click();
    expect((await ownerRead()).service_mode).toBe("qualification");
    await pause.click();
    await owner.getByRole("button", { name: "Confirm pause", exact: true }).click();
    await expect(owner.getByText("New requests and top-ups are paused.", { exact: true })).toBeVisible();
    await openOwnerSection(owner, "Overview");
    await expect(owner.locator(".owner-overview-notice")).toHaveText("New requests and top-ups are paused.");

    if (funded) {
      const bob = await account(b);
      expect(bob.service_mode).toBe("maintenance");
      expect(bob.workspace_id).toBe(acctB.workspace_id);
      const headers = { Origin: origin, "X-Relay-CSRF": bob.csrf_token };
      for (const [path, data] of [
        ["keys", { name: "Blocked", operation_id: crypto.randomUUID() }],
        ["payments/quotes", { method_id: crypto.randomUUID(), credit_micro_usd: "1000000" }],
        ["payments", { quote_id: crypto.randomUUID(), operation_id: crypto.randomUUID() }],
      ]) {
        const r = await b.request.post(api + path, { headers, data });
        expect(r.status()).toBe(409);
        expect((await r.json()).error.code).toBe("service_paused");
      }
      for (const path of ["wallet/entries", "payments", "keys", "account/sessions", "models/status"])
        expect((await b.request.get(api + path)).status()).toBe(200);
      await b.goto(origin + "/app/keys");
      await expect(b.getByText("Maintenance: new requests, top-ups and keys are paused. Your history is still available.")).toBeVisible();
      await expect(b.getByRole("button", { name: "Create key" })).toHaveCount(0);
      const known = await pageFor("bob"), review = await pageFor("bob");
      try {
        await login(known);
        await balance(known, "0.00");
        expect((await account(known)).workspace_id).toBe(acctB.workspace_id);
        const reviewHref = await owner.getByRole("link", { name: "Get a review ID" }).getAttribute("href");
        expect(reviewHref).toBe("/login?review=1");
        await candidate(review, true);
        expect((await review.request.get(api + "account")).status()).toBe(401);
        await candidate(other);
        expect((await other.request.get(api + "account")).status()).toBe(401);
      } finally { await Promise.all([known.context().close(), review.context().close()]); }
      issue("maintenance-read");
      await wait("scope-expired");
    }
    expect((await b.context().request.get(api + "keys")).status()).toBe(401);
    expect((await b.context().request.get(api + "account")).status()).toBe(401);
    expect((await b.context().request.get(api + "account/sessions")).status()).toBe(401);
    expect((await b.context().request.get(api + "models")).status()).toBe(401);
    expect((await b.context().request.get(api + "models/status")).status()).toBe(401);
    expect((await b.context().request.get(api + "notifications")).status()).toBe(401);
    expect((await probe.get(api + "account")).status()).toBe(401);
    expect((await probe.post(origin + "/v1/responses")).status()).toBe(404);
    await revokeDesktop(owner);
    issue("paused");
  } finally { await idp.close(); }
}
