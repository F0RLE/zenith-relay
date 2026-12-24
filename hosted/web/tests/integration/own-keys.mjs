import { expect } from "@playwright/test";
import { navigateCustomer } from "./customer-shell.mjs";

export async function restrictFundedKey(page, api, model) {
  await navigateCustomer(page, "API keys");
  const read = async () => (await (await page.request.get(api + "keys")).json()).data.keys;
  const [key] = (await read()).filter(item => item.status === "active" && item.name === "Test client");
  expect(key).toMatchObject({ allowed_models: null, model_policy_revision: "0" });
  const row = page.getByRole("row", { name: key.name, exact: true }).filter({ hasText: key.prefix });
  await row.getByRole("button", { name: /^Actions:/ }).click();
  await page.getByRole("menuitem", { name: "Model access", exact: true }).click();
  const editor = page.getByRole("form", { name: "Model access", exact: true });
  await expect(editor.getByRole("button", { name: "All available", exact: true })).toHaveAttribute("aria-pressed", "true");
  await editor.getByRole("checkbox", { name: model, exact: true }).click();
  await editor.getByRole("button", { name: "Save", exact: true }).click();
  await expect(editor).toHaveCount(0);
  await expect(row).toContainText("1 model");
  expect((await read()).find(item => item.id === key.id)).toEqual({
    ...key, allowed_models: [model], model_policy_revision: "1",
  });
  await navigateCustomer(page, "Models");
}

export async function checkOwnKeys({ a, b, ownerHttp, origin, acctA, acctB, checkpoint, wait }) {
  const url = origin + "/api/hosted/v1/keys";
  const ah = a.context().request, bh = b.context().request;
  const headers = csrf => ({ Origin:origin, "X-Relay-CSRF":csrf });
  const post = (client, csrf, data) => client.post(url,{headers:headers(csrf),data});
  const patch = (client, csrf, id, data) => client.patch(`${url}/${id}`, {headers:headers(csrf),data});
  const list = async (client, query = "") => (await (await client.get(url + query)).json()).data.keys;
  const reveal = a.getByRole("region",{name:/^Key (created|reissued)$/});
  const copyKey = async () => {
    // Keep generated test keys in this browser context, not on the OS clipboard.
    await a.evaluate(() => {
      let contents = "";
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        writeText: async text => { contents = text; },
        readText: async () => contents,
      } });
    });
    await reveal.getByRole("button", { name: "Copy", exact: true }).click();
    await expect(reveal.getByRole("status")).toHaveText("Copied.");
    await expect(reveal.locator("code, input, textarea")).toHaveCount(0);
    const secret = await a.evaluate(() => navigator.clipboard.readText());
    expect(await a.evaluate(value => !document.body.outerHTML.includes(value)
      && ![sessionStorage,localStorage].some(store =>
        Object.values(store).some(entry => String(entry).includes(value))), secret)).toBe(true);
    return secret;
  };
  const row = name => a.getByRole("row",{name,exact:true});
  const group = item => item.locator("xpath=parent::tbody");
  const action = async (item, label) => {
    await item.getByRole("button", {name:/^Actions:/}).click();
    await a.getByRole("menuitem", {name:label,exact:true}).click();
  };
  const create = a.locator(".own-keys-heading").getByRole("button", { name: "Create key", exact: true });
  const editor = a.getByRole("form", { name: "Create key", exact: true });
  const nameField = editor.getByLabel("Key name");
  await navigateCustomer(a, "API keys");
  await expect(a.getByText("No keys yet.", { exact: true })).toBeVisible();
  await expect(editor).toHaveCount(0);
  await create.click();
  await expect(nameField).toBeFocused();
  await nameField.fill("Discarded draft");
  await a.keyboard.press("Escape");
  await expect(editor).toHaveCount(0);
  await expect(create).toBeFocused();
  expect(await list(ah)).toHaveLength(0);
  await create.click();
  await expect(nameField).toHaveValue("");
  await nameField.fill("Test client");
  await editor.getByRole("button", { name: "Create key", exact: true }).click();
  await expect(reveal).toBeVisible();
  const first = await copyKey();
  const [record] = await list(ah);
  expect(Object.keys(record).sort()).toEqual([
    "allowed_models","budget_revision","expires_at_s","id","last_request_at_s","model_policy_revision",
    "month_charged_micro_usd","month_reserved_micro_usd","month_utc","monthly_limit_micro_usd",
    "name","operation_id","prefix","replaces_key_id","status",
  ]);
  expect(record.allowed_models).toBeNull();
  expect(record.model_policy_revision).toBe("0");
  expect(record.last_request_at_s).toBeNull();
  await expect(row("Test client").locator(".key-last")).toContainText("No recorded requests");
  expect(first.startsWith(record.prefix) && first.length === 101).toBe(true);
  await reveal.getByRole("button",{name:"Done"}).click();
  await expect(create).toBeFocused();
  await a.reload(); await expect(row("Test client")).toBeVisible(); await expect(reveal).toHaveCount(0);
  const request = {operation_id:record.operation_id,name:record.name};
  expect((await ownerHttp.get(url)).status()).toBe(401);
  expect((await post(ownerHttp,acctA.csrf_token,request)).status()).toBe(401);
  expect((await post(ah,acctB.csrf_token,request)).status()).toBe(403);
  expect((await ah.post(url,{headers:{...headers(acctA.csrf_token),Origin:"https://elsewhere.invalid"},data:request})).status()).toBe(403);
  expect((await post(ah,acctA.csrf_token,{...request,workspace_id:acctB.workspace_id})).status()).toBe(400);
  expect((await post(ah,acctA.csrf_token,{...request,operation_id:crypto.randomUUID(),expires_at_s:1})).status()).toBe(400);
  expect((await post(ah,acctA.csrf_token,{...request,name:"Changed intent"})).status()).toBe(409);
  const replay = await (await post(ah,acctA.csrf_token,request)).json();
  expect("secret" in replay.data).toBe(false);
  expect(replay.data.key.id).toBe(record.id);
  expect((await list(ah,"?operation_id=" + record.operation_id))[0].id).toBe(record.id);
  expect(await list(bh,"?operation_id=" + record.operation_id)).toHaveLength(0);
  expect((await bh.delete(url + "/" + record.id,{headers:headers(acctB.csrf_token)})).status()).toBe(404);
  expect((await post(bh,acctB.csrf_token,{...request,replaces_key_id:record.id})).status()).toBe(404);
  expect((await patch(ownerHttp,acctA.csrf_token,record.id,{paused:true})).status()).toBe(401);
  expect((await patch(ah,acctB.csrf_token,record.id,{paused:true})).status()).toBe(403);
  expect((await patch(bh,acctB.csrf_token,record.id,{paused:true})).status()).toBe(404);
  expect((await patch(ah,acctA.csrf_token,record.id,{paused:"true"})).status()).toBe(400);
  expect((await ah.patch(`${url}/${record.id}`,{
    headers:{...headers(acctA.csrf_token),Origin:"https://elsewhere.invalid"},data:{paused:true},
  })).status()).toBe(403);
  const unauth = await a.context().browser().newContext();
  try {
    expect((await unauth.request.get(url,{headers:{Authorization:"Bearer " + first}})).status()).toBe(401);
  } finally { await unauth.close(); }
  await action(row("Test client"), "Pause");
  await expect(row("Test client").getByText("Paused",{exact:true})).toBeVisible();
  const samePause = await patch(ah,acctA.csrf_token,record.id,{paused:true});
  expect(samePause.status()).toBe(200);
  expect((await samePause.json()).data).toEqual({key:{...record,status:"paused"}});
  await a.reload();
  await expect(row("Test client").getByText("Paused",{exact:true})).toBeVisible();
  await action(row("Test client"), "Enable");
  await expect(row("Test client").locator(".key-state, .status-badge")).toHaveCount(0);
  expect(await list(ah)).toEqual([record]);
  await action(row("Test client"), "Reissue");
  await expect(group(row("Test client")).getByRole("button",{name:"Cancel",exact:true})).toBeFocused();
  const reissue = group(row("Test client")).getByRole("button", { name: "Reissue", exact: true });
  await expect(reissue).toHaveAccessibleDescription("The old key will stop working immediately.");
  expect((await list(ah)).length).toBe(1);
  await reissue.click();
  await expect(group(row("Test client")).getByRole("region", { name: "Key reissued" })).toBeVisible();
  const second = await copyKey();
  expect(first !== second && second.length === 101 && first.slice(0,37) === second.slice(0,37)).toBe(true);
  await reveal.getByRole("button",{name:"Done"}).click();
  const keys = await list(ah);
  expect(keys).toEqual([{...record, operation_id:expect.any(String)}]);
  expect(keys[0].operation_id).not.toBe(record.operation_id);
  await expect(row("Test client")).toHaveCount(1);
  await expect(row("Test client").getByRole("button", {name:/^Actions:/})).toBeFocused();
  expect(await list(ah,"?operation_id=" + record.operation_id)).toEqual([record]);

  // Only the Rust test reads this anonymous pipe. Never put bearer material in
  // checkpoint files, assertions that echo values, screenshots, URLs or logs.
  process.stdout.write(first + second);
  checkpoint("keys-issued"); await wait("keys-verified");
  // Delete a separate fixture; the rotated key must stay usable after restart.
  const disposable = {operation_id:crypto.randomUUID(),name:"Temporary"};
  const {key:temp} = (await (await post(ah,acctA.csrf_token,disposable)).json()).data;
  await a.reload();
  const original = row(disposable.name);
  await action(original, "Delete");
  await expect(group(original).getByRole("button",{name:"Cancel",exact:true})).toBeFocused();
  await a.keyboard.press("Escape");
  await expect(original.getByRole("button", {name:/^Actions:/})).toBeFocused();
  expect((await list(ah)).find(k => k.id === temp.id)?.status).toBe("active");
  await action(original, "Delete");
  await group(original).getByRole("button",{name:"Yes, delete"}).click();
  await expect(original).toHaveCount(0);
  await expect(row("Test client").filter({hasText:keys[0].prefix})).toBeVisible();
  expect(await list(ah)).toEqual([keys[0]]);
  expect(await list(ah,"?operation_id=" + temp.operation_id)).toEqual([{...temp,status:"revoked"}]);
  expect((await ah.delete(url+"/"+temp.id,{headers:headers(acctA.csrf_token)})).status()).toBe(200);
  expect((await patch(ah,acctA.csrf_token,temp.id,{paused:false})).status()).toBe(409);
  expect((await post(ah,acctA.csrf_token,{...disposable,operation_id:crypto.randomUUID(),
    replaces_key_id:temp.id,expected_operation_id:temp.operation_id})).status()).toBe(409);

  // Concurrent requests in two DB transactions: one secret, one row.
  const duel = {operation_id:crypto.randomUUID(),name:"Concurrent issue"};
  const raced = await Promise.all([post(bh,acctB.csrf_token,duel),post(bh,acctB.csrf_token,duel)]);
  expect(raced.every(r => r.status() === 200)).toBe(true);
  const replies = await Promise.all(raced.map(async r => (await r.json()).data));
  expect(replies.filter(v => typeof v.secret === "string").length).toBe(1);
  expect(replies[0].key.id).toBe(replies[1].key.id);
  expect(await list(bh)).toHaveLength(1);

  // The database commits the POST but the browser never receives its response.
  let sends = 0;
  await a.route(url,async route => {
    if (route.request().method() !== "POST") return route.continue();
    sends++;
    const committed = await route.fetch();
    expect(committed.status()).toBe(200); await committed.dispose(); await route.abort("failed");
  });
  await create.click();
  await nameField.fill("Lost reply");
  await editor.getByRole("button", { name: "Create key", exact: true }).click();
  await expect(a.getByRole("status").filter({hasText:"Your key was issued"})).toBeVisible();
  await expect(create).toBeFocused();
  await expect(row("Lost reply")).toHaveCount(1); await expect(reveal).toHaveCount(0);
  await a.reload(); await expect(row("Lost reply")).toBeVisible();
  expect(sends).toBe(1); await a.unroute(url);
  expect((await list(ah)).map(k => k.name)).toEqual(["Lost reply", "Test client"]);
  const widths = [320,1024];
  const heading = a.getByRole("heading", { name: "API keys", exact: true, level: 1 });
  const sidebar = a.locator(".relay-sidebar");
  for (const width of widths) {
    await a.setViewportSize({width,height:760});
    expect(await a.evaluate(() => document.documentElement.scrollWidth <= innerWidth
      && [...document.querySelectorAll(".own-keys-heading button,.own-keys button")].every(el => {
        const box = el.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth;
      }))).toBe(true);
    const action = await create.boundingBox();
    expect(action.height).toBeGreaterThanOrEqual(width === 320 ? 44 : 40);
    if (width === 320) {
      await expect(heading).toHaveCSS("clip-path", "none");
      const title = await heading.boundingBox();
      expect(action.y).toBeGreaterThanOrEqual(title.y + title.height);
      expect(action.x + action.width).toBeLessThanOrEqual(title.x + title.width + 1);
    } else {
      const collapse = sidebar.getByRole("button", { name: "Collapse menu", exact: true });
      const expand = sidebar.getByRole("button", { name: "Expand menu", exact: true });
      if (await expand.count()) await expand.click();
      await expect(heading).toHaveCSS("clip-path", "none");
      const header = await a.locator(".own-keys-heading").boundingBox();
      expect(action.x + action.width).toBeCloseTo(header.x + header.width, 0);
      await collapse.click();
      await expect(heading).toHaveCSS("clip-path", "none");
      const title = await heading.boundingBox();
      expect((await create.boundingBox()).y).toBeGreaterThanOrEqual(title.y + title.height);
      await expand.click();
    }
    const dir = process.env.RELAY_TEST_KEY_UI_CAPTURE;
    if (dir) await a.screenshot({path:`${dir}/keys-${width}.png`,fullPage:true});
  }
  await navigateCustomer(a, "Overview");
  return replies.find(v => typeof v.secret === "string").secret;
}
