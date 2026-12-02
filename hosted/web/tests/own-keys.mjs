import { expect } from "@playwright/test";
import { navigateCustomer } from "./customer-shell.mjs";

export async function checkOwnKeys({ a, b, ownerHttp, origin, acctA, acctB, checkpoint, wait }) {
  const url = origin + "/api/hosted/v1/keys";
  const ah = a.context().request, bh = b.context().request;
  const headers = csrf => ({ Origin:origin, "X-Relay-CSRF":csrf });
  const post = (client, csrf, data) => client.post(url,{headers:headers(csrf),data});
  const patch = (client, csrf, id, data) => client.patch(`${url}/${id}`, {headers:headers(csrf),data});
  const list = async (client, query = "") => (await (await client.get(url + query)).json()).data.keys;
  const reveal = a.getByRole("region",{name:"Key created"});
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
  const create = a.locator(".page-heading").getByRole("button", { name: "Create key", exact: true });
  const editor = a.getByRole("form", { name: "Create key", exact: true });
  const nameField = editor.getByLabel("Key name");
  await navigateCustomer(a, "API keys");
  await expect(a.getByText("No keys yet. Create the first one for your app.")).toBeVisible();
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
  expect(Object.keys(record).sort()).toEqual(["expires_at_s","id","last_request_at_s","name","operation_id","prefix","replaces_key_id","status"]);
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
  await expect(row("Test client").getByText("Active",{exact:true})).toBeVisible();
  expect(await list(ah)).toEqual([record]);
  await action(row("Test client"), "Reissue");
  await expect(group(row("Test client")).getByRole("button",{name:"Cancel",exact:true})).toBeFocused();
  await expect(group(row("Test client")).getByRole("button",{name:"Yes, reissue"})).toBeVisible();
  expect((await list(ah)).length).toBe(1);
  await group(row("Test client")).getByRole("button",{name:"Yes, reissue"}).click();
  await expect(reveal).toBeVisible();
  const second = await copyKey();
  expect(first !== second && second.length === 101).toBe(true);
  await reveal.getByRole("button",{name:"Done"}).click();
  const keys = await list(ah);
  expect(keys.map(k => k.status)).toEqual(["active","active"]);
  expect(keys[0].replaces_key_id).toBe(record.id);

  // Only the Rust test reads this anonymous pipe. Never put bearer material in
  // checkpoint files, assertions that echo values, screenshots, URLs or logs.
  process.stdout.write(first + second);
  checkpoint("keys-issued"); await wait("keys-verified");
  const original = row("Test client").filter({hasText:record.prefix});
  await action(original, "Revoke");
  await expect(group(original).getByRole("button",{name:"Cancel",exact:true})).toBeFocused();
  await a.keyboard.press("Escape");
  await expect(original.getByRole("button", {name:/^Actions:/})).toBeFocused();
  expect((await list(ah)).find(k => k.id === record.id)?.status).toBe("active");
  await action(original, "Revoke");
  await group(original).getByRole("button",{name:"Yes, revoke"}).click();
  await expect(original.getByText("Revoked",{exact:true})).toBeVisible();
  expect((await ah.delete(url+"/"+record.id,{headers:headers(acctA.csrf_token)})).status()).toBe(200);
  expect((await patch(ah,acctA.csrf_token,record.id,{paused:false})).status()).toBe(409);
  expect((await post(ah,acctA.csrf_token,{...request,operation_id:crypto.randomUUID(),replaces_key_id:record.id})).status()).toBe(409);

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
  await expect(a.getByRole("status").filter({hasText:"Your key was created"})).toBeVisible();
  await expect(create).toBeFocused();
  await expect(row("Lost reply")).toHaveCount(1); await expect(reveal).toHaveCount(0);
  await a.reload(); await expect(row("Lost reply")).toBeVisible();
  expect(sends).toBe(1); await a.unroute(url);
  expect((await list(ah)).length).toBe(3);
  const widths = [320,1024];
  for (const width of widths) {
    await a.setViewportSize({width,height:760});
    expect(await a.evaluate(() => document.documentElement.scrollWidth <= innerWidth
      && [...document.querySelectorAll(".own-keys-heading button,.own-keys button")].every(el => {
        const box = el.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth;
      }))).toBe(true);
    const action = await create.boundingBox(), title = await a.getByRole("heading", {name:"API keys",exact:true}).boundingBox();
    expect(action.height).toBeGreaterThanOrEqual(width === 320 ? 44 : 40);
    if (width === 320) {
      expect(action.y).toBeGreaterThanOrEqual(title.y + title.height);
      expect(Math.abs(action.x - title.x)).toBeLessThanOrEqual(1);
    }
    else expect(action.x - (title.x + title.width)).toBeCloseTo(24, 0);
    const dir = process.env.RELAY_TEST_KEY_UI_CAPTURE;
    if (dir) await a.screenshot({path:`${dir}/keys-${width}.png`,fullPage:true});
  }
  await navigateCustomer(a, "Overview");
  return replies.find(v => typeof v.secret === "string").secret;
}
