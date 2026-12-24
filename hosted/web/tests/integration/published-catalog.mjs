import { expect } from "@playwright/test";
import { join } from "node:path";
import { checkPurchaseLimit } from "./purchase-limit.mjs";
import { checkSellingReview } from "./selling-review.mjs";
import { checkModelStatus } from "./model-status-flow.mjs";
import { checkCapture } from "./diagnostic-capture-flow.mjs";
import { watchFirstUsage } from "./usage-report-flow.mjs";
import { readFixture } from "../../../test-support/files.mjs";
import { supplyPost } from "./supply-requests.mjs";
import { checkSourceLifecycle, checkSourceRemoval, checkSourceServing } from "./source-serving-flow.mjs";
import { navigateCustomer } from "./customer-shell.mjs";
import { addPoolModelFromConnection, checkPoolActivity, modelAccess, openPoolModel, poolModelsTab } from "./pool-members.mjs";
import { restrictFundedKey } from "./own-keys.mjs";
import messages from "../../src/i18n/messages/en.json" with { type: "json" };

async function checkPublicOffer({ a, owner, origin, api, row, modelView, sourceId, rules, list, postOwner, issue, wait }) {
  const guest = await owner.context().browser().newContext();
  try {
    const page = await guest.newPage();
    const read = async path => {
      const response = await guest.request.get(api + path);
      expect(response.status()).toBe(200);
      return (await response.json()).data;
    };
    const listed = { model: row.model, publisher: row.publisher, revision: row.revision, effective_at_s: expect.any(Number),
      protocol: row.protocol, terms: row.terms, rates: { input: row.rates.input, output: row.rates.output }, official: null };
    expect(await read("public/models")).toEqual({ items: [listed], has_more: false });
    await page.goto(origin + "/");
    await expect(page.locator("#pricing .price-row").getByRole("rowheader", { name: row.model, exact: true })).toBeVisible();
    await expect(page.locator("#pricing .price-retail .price-pair")).toHaveText("$20.00 / $40.00");
    await page.getByRole("contentinfo").getByRole("link", { name: "Status", exact: true }).click();
    const status = page.getByRole("table", { name: "Model status", exact: true });
    const checkStatus = async state => {
      expect(await read("public/status")).toEqual({ items: [{ model: row.model, state, observed_until_ms: null }] });
      await expect(status.getByRole("rowheader")).toHaveText([row.model]);
      await expect(status.locator(".model-status-condition")).toHaveAttribute("data-state", state);
      await expect(status.locator('.model-status-history > [data-state="unknown"]')).toHaveCount(48);
    };
    await checkStatus("unknown");
    await page.getByRole("button", { name: "7 days" }).click();
    await expect(status.locator('.model-status-history > [data-state="unknown"]')).toHaveCount(28);

    const paid = modelAccess(owner, row.model);
    await expect(paid).toBeChecked();
    await paid.click();
    await expect(paid).not.toBeChecked();
    expect(await list()).toEqual([]);
    expect(await read("public/models")).toEqual({ items: [], has_more: false });
    await page.reload();
    await checkStatus("paused");
    await paid.click();
    await expect(paid).toBeChecked();
    expect(await list()).toEqual([row]);
    await openPoolModel(owner, row.model);
    await expect(modelView).toBeVisible();

    const source = api + `admin/connections/${sourceId}/serving`;
    const changeSource = async (revision, action) => {
      const response = await postOwner(source, { expected_revision: revision, operation_id: crypto.randomUUID(), action });
      expect(response.status()).toBe(200);
    };
    await changeSource("2", "pause");
    expect((await rules())[0]).toMatchObject({ admitted: true, enabled: true, effective: null });
    expect(await list()).toEqual([]);
    await a.reload();
    await expect(a.getByText("No available models", { exact: true })).toBeVisible();
    expect(await read("public/models")).toEqual({ items: [], has_more: false });
    await page.reload();
    await checkStatus("unavailable");
    issue("last-source-paused"); await wait("last-source-refused");
    await changeSource("3", "resume");
    expect(await list()).toEqual([row]);
    expect(await read("public/models")).toEqual({ items: [listed], has_more: false });
    await page.reload();
    await checkStatus("unknown");
    await a.reload();
    await expect(a.getByRole("rowheader", { name: row.model, exact: true })).toBeVisible();
  } finally {
    await guest.close();
  }
}

export async function checkPublishedCatalog({ a,b,owner,origin,api,ownerRead,issue,wait,exchange,reopenSessions,runtime }) {
  const ah=a.context().request, oh=owner.context().request, endpoint=api+"admin/pools/model-rules";
  const read=async (client,url)=>(await (await client.get(url)).json()).data.items;
  const rules=()=>read(oh,endpoint), list=page=>read(page.context().request,api+"models");
  const send=(client,id,csrf,body)=>client.post(`${endpoint}/${id}`,{headers:{Origin:origin,"X-Relay-CSRF":csrf},data:body});
  const op=(rev,action,rates)=>({expected_revision:rev,operation_id:crypto.randomUUID(),action,...(rates&&{rates})});
  const csrf=async ()=>(await ownerRead()).csrf_token;
  const postOwner=supplyPost(owner,origin,csrf);
  await wait("inventory-ready");
  const sources = api + "admin/connections";
  expect((await fetch(sources)).status).toBe(401);
  expect((await ah.get(sources)).status()).toBe(401);
  const connectionLogin = (await ah.get(origin+"/admin/connections",{maxRedirects:0})).headers().location;
  expect(connectionLogin).toBe("/admin/login?return=%2Fadmin%2Fconnections");
  expect((await ah.get(sources+"?view=trash")).status()).toBe(401);
  expect((await ah.get(sources+"?view=proxies")).status()).toBe(401);
  for (const q of ["?after=invalid","?view=bogus","?view=trash&view=api","?workspace_id="+crypto.randomUUID(),"?after="+crypto.randomUUID()+"&after="+crypto.randomUUID()])
    expect((await oh.get(sources+q)).status()).toBe(400);
  await owner.getByRole("link",{name:"Connections",exact:true}).click();
  await expect(owner.getByRole("heading",{name:"Connections"})).toBeVisible();
  const tab = name => owner.getByRole("group", { name: "Connections sections" }).getByRole("button", { name, exact: true });
  await expect(tab("API sources")).toHaveAttribute("aria-pressed", "true");
  await expect(owner.getByRole("searchbox", { name: "Search connections" })).toBeEnabled();
  const saved = owner.getByRole("article", { name: "Test connection", exact: true });
  await expect(saved.getByRole("img", { name: "Proxy assigned", exact: true })).toBeVisible();
  const models = saved.locator(".owner-source-models");
  await expect(models.getByText("Models", { exact: true })).toBeVisible();
  await expect(models.getByText("1", { exact: true })).toBeVisible();
  const pencil = saved.getByRole("button", { name: "Edit API connection: Test connection", exact: true });
  await pencil.click();
  const checks = owner.getByRole("dialog", { name: "Edit API connection", exact: true });
  await checks.getByRole("tab", { name: "Generation", exact: true }).click();
  const generation = checks.getByRole("tabpanel", { name: "Generation" });
  await expect(generation.getByRole("note", { name: "Models: 1" })).toHaveAttribute("data-relay-tooltip", /fixture-text/);
  await expect(generation.getByRole("combobox", { name: "Protocol for Other" })).toHaveText("Automatic");
  await owner.keyboard.press("Escape");
  await expect(pencil).toBeFocused();
  const response = await oh.get(sources);
  expect(response.headers()["cache-control"]).toBe("no-store");
  const inventory = (await response.json()).data, sourceId = inventory.items[0].id;
  expect(inventory).toEqual({items:[{id:sourceId,label:"Test connection",credential_state:"stored",
    serving:{revision:"0",state:"enabled",in_pool:false,draining:false},
    proxy_bound:true,verified_models:["fixture-text"]}],next_after:null});
  expect((await (await oh.get(sources+"?view=proxies")).json()).data.items).toEqual(inventory.items);
  for (const width of [320,1024]) {
    await owner.setViewportSize({width,height:760});
    expect(await owner.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
    if (process.env.RELAY_TEST_CATALOG_CAPTURE) {
      await owner.getByRole("heading", { name: "Connections", exact: true }).click();
      await owner.screenshot({path:join(process.env.RELAY_TEST_CATALOG_CAPTURE,`connections-${width}.png`),fullPage:true});
    }
  }
  await checkSourceServing({ owner, customer: a, saved, origin, api, sourceId, ownerRead, runtime });
  expect((await ah.get(endpoint)).status()).toBe(401);
  expect((await oh.get(api+"models")).status()).toBe(401);
  expect((await fetch(api+"models")).status).toBe(401);
  await a.route(api+"models", route => route.fulfill({ status: 503 }), { times: 1 });
  await navigateCustomer(a, "Models");
  const catalog = a.locator(".customer-models-page");
  await expect(catalog.getByRole("alert")).toHaveText("Could not load the data. Refresh the page later.");
  await expect(catalog.getByRole("table")).toHaveCount(0);
  await catalog.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(catalog.getByText("No available models", { exact: true })).toBeVisible();
  await owner.getByRole("link",{name:"Pool",exact:true}).click();
  await expect(owner.getByText("No members in the pool", { exact: true })).toBeVisible();
  const [parked]=await rules();
  expect([parked.admitted,parked.enabled,parked.ready,parked.proxy,parked.effective,parked.purchase])
    .toEqual([false,false,true,true,null,null]);
  await poolModelsTab(owner).click();
  await expect(owner.getByText("No models in the pool", { exact: true })).toBeVisible();
  const mutation=endpoint+"/"+parked.id, options=mutation+"/options", admission=op("0","admit");
  const reject=async (pending,status,code)=>{
    const r=await pending; expect(r.status()).toBe(status);
    if(code) expect((await r.json()).error.code).toBe(code);
  };
  await reject(postOwner(mutation,admission,{client:ah}),401);
  await reject(postOwner(mutation,admission,{token:"0".repeat(64)}),403);
  await reject(postOwner(mutation,admission,{site:"https://foreign.invalid"}),403);
  await reject(postOwner(options,admission),404);
  await reject(postOwner(mutation,op("0","publish")),400,"invalid_model_rule");
  expect((await rules())[0]).toEqual(parked);
  const sessionToken=await csrf();
  await owner.getByRole("link", { name: "Connections", exact: true }).click();
  await tab("API sources").click();
  await addPoolModelFromConnection(owner, "Test connection", "fixture-text", mutation);
  expect(await csrf()).toBe(sessionToken);
  await poolModelsTab(owner).click();
  const columns = owner.getByRole("table", { name: "Models", exact: true }).getByRole("columnheader");
  await expect(columns).toHaveText(["Model", "Input", "Output", "Status"]);
  const access = modelAccess(owner, "fixture-text");
  await expect(access).not.toBeChecked();
  await openPoolModel(owner, "fixture-text");
  const modelView = owner.getByRole("region", { name: "fixture-text", exact: true });
  const editor = checks.getByRole("form", { name: "fixture-text", exact: true });
  const openPurchase = async () => {
    await owner.goto(origin + "/admin/connections?tab=api");
    await pencil.click();
    await checks.getByRole("tab", { name: "Purchase prices", exact: true }).click();
    await expect(editor).toBeVisible();
  };
  const save = editor.getByRole("button", { name: "Save", exact: true });
  const buy = editor.getByRole("group", { name: "Purchase prices", exact: true });
  const price = name => buy.getByLabel(name, { exact: true });
  // Model-wide fixed drafts are an owner API contract. The connection form
  // edits the supplier's costs, not the published customer tariff.
  const saveRetail = async (input, output) => {
    const [current] = await rules();
    const rates = { input, cached: "20.000000000000", output };
    const response = await postOwner(mutation, op(current.revision, "save", rates));
    expect(response.status()).toBe(200);
    expect((await rules())[0].draft).toEqual(rates);
  };
  const back = modelView.getByRole("button", { name: "All models", exact: true });
  await expect(modelView.getByText("Set purchase prices.", { exact: true })).toBeVisible();
  await expect(modelView.getByRole("link", { name: "API sources" })).toHaveAttribute("href", "/admin/connections?tab=api");
  await back.click();
  await access.click();
  await expect(access).toHaveAccessibleDescription(messages["catalog.purchaseRequired"]);
  await expect(access).not.toBeChecked();
  await saveRetail("20.000000000000", "39.000000000000");
  const [draft] = await rules();
  expect(draft.purchase).toBeNull();
  const noPurchase=await send(oh,parked.id,await csrf(),op(draft.revision,"publish"));
  expect(noPurchase.status()).toBe(409);
  expect((await noPurchase.json()).error.code).toBe("purchase_prices_required");
  await openPurchase();
  await expect(save).toBeHidden();
  await price("Input").fill("5");
  await price("Cache read").fill("0");
  await expect(save).toBeDisabled();
  await price("Output").fill("11");
  await save.click(); await expect(save).toBeHidden();
  expect((await rules())[0].purchase)
    .toEqual({input:"5.000000000000",cached:"0.000000000000",output:"11.000000000000"});
  await saveRetail("20.000000000000", "40.000000000000");
  await owner.goto(origin + "/admin/pools?tab=models");
  await expect(columns).toHaveText(["Model", "Input", "Output", "Cache read", "Status"]);
  await openPoolModel(owner, "fixture-text");
  expect(await list(a)).toEqual([]);
  const ready=(await rules())[0];
  const safePublish=op(ready.revision,"publish");
  await reject(postOwner(mutation,safePublish,{client:ah}),401);
  await reject(postOwner(mutation,safePublish,{token:"0".repeat(64)}),403);
  await reject(postOwner(mutation,safePublish,{site:"https://foreign.invalid"}),403);
  await reject(postOwner(options,safePublish),404);
  await reject(postOwner(options,op(ready.revision,"save",ready.draft)),404);
  const modelAccessEndpoint=api+"admin/pools/model-access";
  const enable={models:[{model:ready.model,expected_revision:ready.pool_access.revision}],enabled:true};
  await reject(postOwner(modelAccessEndpoint,enable,{client:ah}),401);
  await reject(postOwner(modelAccessEndpoint,enable,{token:"0".repeat(64)}),403);
  await reject(postOwner(modelAccessEndpoint,enable,{site:"https://foreign.invalid"}),403);
  await expect(modelView.getByRole("button", { name: "Publish", exact: true })).toHaveCount(0);
  await back.click();
  const activated=owner.waitForResponse(r=>r.url()===modelAccessEndpoint && r.ok());
  await access.click();
  expect((await activated).request().postDataJSON()).toEqual(enable);
  await expect(access).toBeChecked();
  expect((await (await postOwner(modelAccessEndpoint,enable)).json()).data)
    .toEqual({items:[{model:ready.model,enabled:true,revision:"1"}]});
  await reject(postOwner(modelAccessEndpoint,{...enable,enabled:false}),409,"model_pool_access_changed");
  expect(await csrf()).toBe(sessionToken);
  const [row]=await list(a);
  expect(row.model).toBe("fixture-text"); expect(row.protocol).toBe("responses");
  expect(row.revision).toBe("1"); expect(row.rates.input).toBe("20.000000000000");
  expect(row.formats).toEqual({ input: ["text"], output: ["text"] });
  expect(row.relay_http_features).toEqual([]);
  expect(await list(b)).toEqual([row]);
  expect(row).not.toHaveProperty("source"); expect(row).not.toHaveProperty("draft");
  expect(row).not.toHaveProperty("purchase"); expect(row).not.toHaveProperty("purchase_rates");
  const refreshed=a.waitForResponse(r=>r.url()===api+"models" && r.status()===200);
  await a.bringToFront();
  // Headless contexts do not consistently send OS window activation events.
  await a.evaluate(()=>window.dispatchEvent(new Event("focus")));
  await refreshed; await expect(a.getByText(row.model,{exact:true})).toBeVisible();
  const publicRow = catalog.getByRole("row").filter({ has: a.getByRole("rowheader", { name: row.model, exact: true }) });
  await expect(publicRow.locator(".price-retail .price-pair")).toHaveText("$20.00 / $40.00");
  await expect(catalog.locator(".price-official, .price-saving, .price-pager")).toHaveCount(0);
  const details = publicRow.getByRole("button", { name: `Pricing details for ${row.model}`, exact: true });
  await details.click();
  const opened = publicRow.getByRole("group", { name: `Pricing details for ${row.model}`, exact: true });
  await expect(opened.getByText("Responses", { exact: true })).toBeVisible();
  await expect(opened.locator('[data-component="cacheRead"] strong')).toHaveText("$20");
  await expect(opened.getByText("Context", { exact: true })).toHaveCount(0);
  await details.click();
  const formats = publicRow.getByRole("button", { name: `Formats supported by ${row.model}`, exact: true });
  await expect(formats).toHaveAccessibleDescription("Input: Text. Output: Text");
  const copyId = publicRow.getByRole("button", { name: `Copy ${row.model} model ID`, exact: true });
  await a.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await copyId.click();
  await expect.poll(() => a.evaluate(() => navigator.clipboard.readText())).toBe(row.model);
  await restrictFundedKey(a, api, row.model);
  await checkPublicOffer({ a, owner, origin, api, row, modelView, sourceId, rules, list: () => list(a), postOwner, issue, wait });
  for (const theme of ["light","dark"]) {
    for (const [view,page] of [["pool",owner],["models",a]]) {
      await page.emulateMedia({colorScheme:theme,reducedMotion:"reduce"});
      const path = new URL(page.url()).pathname;
      expect((await page.reload())?.status()).toBe(200);
      await expect(page).toHaveURL(url => url.origin === origin && url.pathname === path);
      await expect(page.locator(".hosted-app")).toHaveAttribute("data-theme",theme);
      if (page===owner) {
        await openPoolModel(owner, row.model);
        await expect(modelView.locator(".owner-current-rates")).toBeVisible();
        await expect(modelView.locator(".price-quote-card")).toContainText("Test connection");
      } else await expect(a.getByText(row.model,{exact:true})).toBeVisible();
      for (const width of page===a ? [320,1024,1440] : [320,1024]) {
        await page.setViewportSize({width,height:760});
        expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth &&
          [...document.querySelectorAll(".owner-catalog :is(button,input,legend),.catalog-prices dd,.customer-models-page button,.hosted-tools > :is(a, button)")].every(el=>{
            if (el.getClientRects().length === 0) return true;
            const box=el.getBoundingClientRect();return box.left>=0&&box.right<=innerWidth;
          }))).toBe(true);
        if (page===a && width===1440) {
          const centers = await publicRow.evaluate(el => {
            const middle = node => { const box = node.getBoundingClientRect(); return box.top + box.height / 2; };
            return [...el.querySelectorAll(".price-pair, .price-model-hint-trigger, .copy-icon-button")]
              .map(node => Math.abs(middle(node) - middle(el)));
          });
          expect(centers).toHaveLength(3);
          expect(centers.every(offset => offset <= 1), `Model row center offsets: ${centers}`).toBe(true);
        }
        if (process.env.RELAY_TEST_CATALOG_CAPTURE)
          await page.screenshot({path:join(process.env.RELAY_TEST_CATALOG_CAPTURE,`${view}-${width}-${theme}.png`),fullPage:true});
      }
    }
  }
  await expect(a.getByRole("link", { name: "Status", exact: true })).toBeVisible();
  const status = await a.context().newPage();
  await checkModelStatus({ page: status, foreign: b, owner, origin, api, model: row.model });
  const views = await Promise.all([watchFirstUsage(a, origin, "customer"), watchFirstUsage(owner, origin, "owner")]);
  issue("rule-published"); await wait("first-hold");
  await Promise.all(views.map(view => view.held()));
  await checkPoolActivity({ owner, customer: a, api, sourceId, model: row.model });
  await openPurchase();
  // Lose the acknowledgement after the price revision commits. Retry the same edit and operation.
  const writes=[];
  const interrupt=async route=>{
    const body=route.request().postDataJSON();
    writes.push(body);
    if (writes.length===1) {
      expect((await route.fetch()).status()).toBe(200);
      await route.abort();
    } else await route.continue();
  };
  await owner.route(mutation,interrupt);
  try {
    await price("Input").fill("8");
    await price("Cache read").fill("2");
    await price("Output").fill("10");
    await save.click();
    await expect(owner.getByRole("alert")).toHaveText(/Could not confirm the change/);
    await expect(save).toBeDisabled();
    await owner.getByRole("button", { name: "Retry", exact: true }).click();
    await expect(save).toBeHidden();
  } finally { await owner.unroute(mutation,interrupt); }
  expect(writes).toHaveLength(2);
  expect(writes[1]).toEqual(writes[0]);
  expect(writes[0]).not.toHaveProperty("rates");
  expect(await list(a)).toEqual([row]);
  await saveRetail("19.000000000001", "40.000000000000");
  await owner.goto(origin + "/admin/pools?tab=models");
  await openPoolModel(owner, row.model);
  const nextRates = { ...row.rates, input: "19.000000000001" };
  await expect.poll(() => list(a)).toMatchObject([{ revision: "2", rates: nextRates }]);
  const publicModels = await fetch(api + "public/models");
  expect(publicModels.status).toBe(200);
  expect((await publicModels.json()).data.items).toMatchObject([{
    model: row.model, revision: "2", rates: { input: nextRates.input, output: nextRates.output },
  }]);
  await a.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(details).toContainText("$19.000000000001");
  await details.click();
  await expect(opened.locator('[data-component="input"] strong')).toHaveText("$19.000000000001");
  await details.click();
  issue("lower-price");
  await checkCapture({ owner, a, b, origin, api, ownerRead, issue, wait, exchange });
  const firstRequest = readFixture(exchange, "capture-request");
  issue("usage-rendered", JSON.stringify(await Promise.all(views.map(view => view.posted(firstRequest)))));
  await navigateCustomer(a, "Overview");
  await checkPurchaseLimit({ owner, customer: a, origin, api, sourceId, ownerRead, issue, wait, exchange });
  await owner.getByRole("link",{name:"Pool",exact:true}).click();
  await poolModelsTab(owner).click();
  await openPoolModel(owner, row.model);
  await status.getByRole("button", { name: "Refresh model status" }).click();
  const requestTotal = status.locator(".model-status-summary dd").nth(1).locator(":scope > span").first();
  await expect(requestTotal).toHaveText(/^[1-9][0-9]*$/);
  const latency = status.locator('.model-status-row [data-metric="latency"]');
  await expect(latency.locator("span[data-relay-tooltip]")).toHaveText(/^\d[\d,]*\s*ms$/);
  await expect(latency.locator("span[data-relay-tooltip]")).toHaveAttribute("data-relay-tooltip", /^Average time to completion · [1-9]/);
  await expect(status.locator('.model-status-row[data-state="unknown"]')).toHaveCount(1);
  if (process.env.RELAY_TEST_CATALOG_CAPTURE)
    await status.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, "live-status-timing.png"), fullPage: true });
  const suspension = { ...op((await rules())[0].revision, "suspend"), suspension_reason: "security" };
  await reject(postOwner(mutation, suspension, {client: ah}), 401);
  await reject(postOwner(mutation, { ...suspension, suspension_reason: undefined }), 400, "invalid_model_rule");
  await reject(postOwner(mutation, { ...suspension, suspension_reason: "unknown" }), 400, "invalid_model_rule");
  expect(await list(a)).toHaveLength(1);
  expect((await postOwner(mutation, suspension)).status()).toBe(200);
  await expect.poll(()=>list(a)).toEqual([]);
  const notices = await read(ah, api + "notifications");
  const [notice] = notices.filter(n => n.suspended_model === row.model);
  expect(notice).toMatchObject({ title: "Model suspended", suspended_model: row.model, read: false });
  expect(notice).not.toHaveProperty("suspension_reason");
  expect(await read(b.context().request, api + "notifications")).toContainEqual(notice);
  await a.getByRole("button", { name: /Notifications/ }).click();
  const inbox = a.getByRole("dialog", { name: "Notifications" });
  await expect(inbox.getByRole("heading", { name: "Model suspended", exact: true })).toBeVisible();
  await expect(inbox.getByText(`New requests for ${row.model} were paused.`, { exact: true })).toBeVisible();
  await inbox.getByRole("button", { name: "Mark as read", exact: true }).click();
  await expect.poll(async () => (await read(ah, api + "notifications")).find(n => n.id === notice.id)?.read).toBe(true);
  expect(await read(b.context().request, api + "notifications")).toContainEqual(notice);
  await inbox.getByRole("button", { name: "Close notifications" }).click();
  await status.bringToFront();
  await status.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(status.getByText("No models available yet")).toBeVisible();
  await expect(status.getByRole("group", { name: "Availability history: " + row.model })).toHaveCount(0);
  issue("withdrawn"); await wait("withdrawal-seen");
  await owner.reload();
  await expect(access).not.toBeChecked();
  await access.click();
  await expect.poll(async ()=>(await list(a))[0]?.revision).toBe("3");
  await status.getByRole("button", { name: "Refresh model status" }).click();
  const restored = status.getByRole("group", { name: "Availability history: " + row.model });
  await expect(restored).toBeVisible();
  await expect(restored.locator(':scope > span:not([data-state="unknown"])')).toHaveCount(0);
  await expect(latency.locator("span[aria-hidden=true]").last()).toHaveText("—");
  await status.close();
  issue("republished");
  await wait("selling-review-ready");
  await reopenSessions();
  await owner.getByRole("link", { name: "Pool", exact: true }).click();
  await checkSellingReview({ owner, customer: a, rules, list: () => list(a), send, csrf, endpoint, postOwner, issue, wait });
  await wait("source-lifecycle-ready");
  await reopenSessions();
  await checkSourceLifecycle({ owner, saved, origin, api, sourceId, ownerRead, models: () => list(a) });
  issue("source-lifecycle-checked");
  await wait("connections-changed");
  await expect(tab("API sources")).toHaveAttribute("aria-pressed", "true");
  const refreshedConnections = owner.waitForResponse(r => r.url() === sources + "?view=api" && r.ok());
  await owner.getByRole("button", { name: "Refresh connections", exact: true }).click();
  const first = (await (await refreshedConnections).json()).data;
  expect(first.items).toHaveLength(32);
  expect(first.next_after).toBe(first.items.at(-1).id);
  expect(first.items.filter(r=>r.label!==null).map(r=>r.label)).toEqual(["Second connection"]);
  expect(first.items.every(r=>!r.proxy_bound && r.verified_models.length===0)).toBe(true);
  const revokedId = first.items.find(source => source.credential_state === "revoked")?.id;
  expect(revokedId).toBe("00000000-0000-0000-0000-000000000001");
  const revokedBadge = owner.getByRole("img", { name: "Provider key revoked", exact: true });
  const revoked = owner.getByRole("article", { name: revokedId, exact: true });
  await expect(revoked.filter({ has: revokedBadge })).toBeVisible();
  const revokedActions = revoked.getByRole("button", { name: `Actions: ${revokedId}`, exact: true });
  await revokedActions.click();
  await expect(owner.getByRole("menuitem")).toHaveText(["Copy connection ID"]);
  await owner.keyboard.press("Escape");
  await expect(revokedActions).toBeFocused();
  await expect(revoked.getByRole("button", { name: `Edit API connection: ${revokedId}`, exact: true })).toHaveCount(0);
  const unchecked = first.items.find(source => source.serving?.in_pool === false && !source.label);
  expect(unchecked).toBeDefined();
  const uncheckedModels = owner.getByRole("article", { name: unchecked.id, exact: true }).locator(".owner-source-models");
  await expect(uncheckedModels.getByText("Models", { exact: true })).toBeVisible();
  await expect(uncheckedModels.getByText("—", { exact: true })).toBeVisible();
  const second = first.items.find(source => source.label === "Second connection");
  const secondCard = owner.getByRole("article", { name: second.label, exact: true });
  await owner.getByRole("button",{name:"Next page"}).click();
  await expect(saved).toBeVisible();
  await expect(saved.getByRole("img", { name: "Proxy assigned", exact: true })).toHaveCount(0);
  const last=(await (await oh.get(sources+"?after="+first.next_after)).json()).data;
  const late = { id: "00000000-0000-0000-0000-000000000021", label: null, proxy_bound: false,
    credential_state: "stored", verified_models: [], serving: { revision: "0", state: "enabled", in_pool: false, draining: false } };
  expect(last).toEqual({items:[late, {...inventory.items[0],proxy_bound:false,verified_models:[],
    serving:{revision:"8",state:"enabled",in_pool:false,draining:false}}],next_after:null});
  await expect(saved.getByRole("img", { name: "Provider key revoked", exact: true })).toHaveCount(0);
  await expect(owner.getByRole("button",{name:"Next page"})).toHaveCount(0);
  await owner.getByRole("searchbox", { name: "Find on this page" }).fill("no-match-for-this-page");
  await expect(owner.getByText("No matching connections on this page")).toBeVisible();
  await owner.getByRole("searchbox", { name: "Find on this page" }).fill("");
  // Trash must see a source beyond the unfiltered first page.
  const lateEndpoint = `${sources}/${late.id}/serving`;
  const commit = async (revision, action) => {
    expect((await postOwner(lateEndpoint, op(revision, action))).status()).toBe(200);
  };
  await commit("0", "trash");
  await owner.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(owner.getByRole("article", { name: late.id, exact: true }).locator("time")).toHaveText(/^Deleted: /);
  expect((await (await oh.get(sources + "?view=trash")).json()).data).toEqual({
    items: [{ ...late, serving: { revision: "1", state: "trashed", in_pool: false, draining: false }, trashed_at_ms: expect.any(Number) }],
    next_after: null,
  });
  await commit("1", "restore");
  await commit("2", "resume");
  await owner.getByRole("button", { name: "API sources", exact: true }).click();
  await expect(owner.getByRole("button",{name:"Previous page"})).toHaveCount(0);
  await owner.getByRole("button",{name:"Next page"}).click();
  await saved.getByRole("button", { name: "Actions: Test connection", exact: true }).click();
  const pause = owner.getByRole("menuitem", { name: "Pause", exact: true });
  await expect(pause).toBeEnabled();
  await pause.press("Escape");
  await owner.getByRole("button",{name:"Previous page"}).click();
  await owner.getByRole("searchbox", { name: "Find on this page" }).fill("");
  await expect(revoked).toBeVisible();
  await checkSourceRemoval({ owner, saved: secondCard,
    origin, api, sourceId: second.id, ownerRead });
  issue("connections-checked");
}
