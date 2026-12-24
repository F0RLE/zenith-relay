import type { Locator, Page, TestInfo, expect as playwrightExpect } from "@playwright/test";
import { checkInterfaceFont } from "./typography";

export async function checkLoginNoteFields(dialog: Locator, expect: typeof playwrightExpect) {
  await expect(dialog).toHaveCSS("box-shadow", "none");
  await expect.poll(() => dialog.evaluate(element => {
    const backdrop = element instanceof HTMLDialogElement
      ? getComputedStyle(element, "::backdrop")
      : getComputedStyle(element.parentElement!);
    return { filter: backdrop.backdropFilter, dimmed: backdrop.backgroundColor !== "rgba(0, 0, 0, 0)" };
  })).toEqual({ filter: "blur(6px)", dimmed: true });
  const fields = dialog.locator(".account-login-fields");
  await expect(fields.locator("input")).toHaveCount(4);
  await expect(fields.locator('input[type="tel"]')).toHaveCount(0);
  await expect(fields.locator('input[type="password"]')).toHaveCount(2);
  await expect(fields.locator('input[inputmode="url"]')).toBeEditable();
  expect(await fields.evaluate(form => form.scrollWidth <= form.clientWidth + 1
    && Array.from(form.children).every(field => {
      const box = field.getBoundingClientRect();
      return box.width > 0 && box.width <= form.clientWidth + 1;
    }))).toBe(true);
}

export async function checkNotesAcrossSignInPage(dialog: Locator, open: Locator, expect: typeof playwrightExpect, editable = true) {
  const email = dialog.locator('.account-login-fields input[inputmode="email"]');
  await expect(email).toBeEnabled();
  await expect(email).toBeEditable({ editable });
  const original = await email.elementHandle();
  await open.click();
  await expect(dialog.locator(".oauth-page-slot")).toBeVisible();
  expect(await email.evaluate((element, first) => element === first, original)).toBe(true);
  await original.dispose();
  await expect(email).toBeEditable({ editable });
}

type NoteLabels = {
  email: string; password: string; secret: string; link: string; add: string; getCode: string;
  edit: string; done: string; showPassword: string; copy: string;
};

export async function checkCompactNotes(dialog: Locator, expect: typeof playwrightExpect, info: TestInfo, labels: NoteLabels, surface: "sign-in" | "notes") {
  const panel = surface === "notes" ? dialog : dialog.locator(".oauth-notes");
  const button = (name: string) => panel.getByRole("button", { name, exact: true });
  const email = panel.getByLabel(labels.email, { exact: true });
  const password = panel.getByLabel(labels.password, { exact: true });
  const secret = panel.getByLabel(labels.secret, { exact: true });
  const link = panel.getByLabel(labels.link, { exact: true });
  const add = button(labels.add);
  const edit = button(labels.edit);
  const done = button(labels.done);
  await expect(email).toHaveValue(/@example\.test$/);
  await expect(email).not.toBeEditable();
  await expect(password).not.toBeEditable();
  await expect(password).toHaveAttribute("type", "password");
  await expect(secret).toHaveCount(0);
  await expect(link).toHaveCount(0);
  await expect(panel.locator(".account-login-code strong")).toHaveText(/^\d{6}$/);
  await expect(add).toBeVisible();
  await checkInterfaceFont(panel.locator("header, button, label, input[inputmode=email]"), expect);
  await expect(password).toHaveCSS("font-family", /Cascadia Code/);
  await expect(panel.locator(".account-login-code strong")).toHaveCSS("font-family", /Cascadia Code/);
  await expect(button(`${labels.copy}: ${labels.email}`)).toBeEnabled();
  await expect(button(`${labels.copy}: ${labels.password}`)).toBeEnabled();
  await expect(edit).toBeEnabled();
  expect(await panel.evaluate((el, card) => {
    const header = el.querySelector(card ? "header" : ".oauth-notes-toggle")!.getBoundingClientRect();
    const edit = el.querySelector(".account-login-edit")!.getBoundingClientRect();
    const [action, close] = [...el.querySelectorAll("header button")].map(b => b.getBoundingClientRect());
    const aligned = card
      ? !!close && action?.left === edit.left && edit.right <= close.left && close.right <= header.right
        && Math.abs(edit.top + edit.height / 2 - close.top - close.height / 2) <= 1
      : header.right <= edit.left;
    return aligned && edit.top >= header.top && edit.bottom <= header.bottom
      && [...el.querySelectorAll(".account-login-fields, .account-login-codes, button, .account-code-label")]
        .every(node => node.scrollWidth <= node.clientWidth + 1);
  }, surface === "notes")).toBe(true);
  await dialog.page().mouse.move(0, 0);
  const frame = surface === "notes" ? dialog : dialog.locator(".oauth-waiting");
  const capture = (name: string) => frame.screenshot({ path: info.outputPath(`${surface}-${name}.png`), animations: "disabled" });
  await capture("details");
  await button(labels.showPassword).press("Enter");
  await expect(password).toHaveAttribute("type", "text");
  await edit.press("Enter");
  await expect(password).toBeEditable();
  await expect(password).toHaveAttribute("type", "password");
  await expect(secret).toHaveAttribute("type", "password");
  await expect(link).toHaveValue("");
  await done.press("Enter");
  await expect(secret).toHaveCount(0);
}

export async function checkQuickMailboxLink(open: () => Promise<Locator>, expect: typeof playwrightExpect, info: TestInfo, labels: NoteLabels) {
  const panel = await open();
  const email = panel.locator('input[inputmode="email"]');
  const link = panel.getByLabel(labels.link, { exact: true });
  const add = panel.getByRole("button", { name: labels.add, exact: true });
  await add.press("Enter");
  await expect(link).toBeFocused();
  await link.fill("invalid");
  await link.press("Enter");
  await expect(link).toHaveAttribute("aria-invalid", "true");
  await expect(link).toBeFocused();
  await expect(panel.locator(".account-email-code")).toHaveCount(0);
  const url = `https://api.icmail.pro/api/free/v4/getcode?id=${encodeURIComponent(await email.inputValue())}`;
  await link.fill(url);
  await link.press("Enter");
  await expect(link).toHaveAttribute("type", "password");
  await expect(link).toHaveValue(url);
  const codes = panel.locator(".account-login-codes");
  await expect(codes).toBeFocused();
  await expect(add).toHaveCount(0);
  await checkLoginCodeLayout(panel, expect);
  await expect(panel.page().getByRole("tooltip")).toHaveCount(0);
  await panel.page().keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await checkStoredCodeLink(await open(), url, expect, info, labels);
  return url;
}

export async function checkStoredCodeLink(panel: Locator, url: string, expect: typeof playwrightExpect, info: TestInfo, labels: NoteLabels) {
  const link = panel.getByLabel(labels.link, { exact: true });
  await expect(link).toHaveValue(url);
  await expect(link).toHaveAttribute("type", "password");
  await expect(link).not.toBeEditable();
  const get = panel.getByRole("button", { name: labels.getCode, exact: true });
  await expect(get).toBeVisible();
  await panel.page().clock.fastForward(21_000);
  await expect(panel.locator(".account-email-code")).toHaveCount(0);
  await panel.screenshot({ path: info.outputPath("bookmark.png"), animations: "disabled" });
  await get.press("Enter");
  await checkLoginCodeLayout(panel, expect);
  await panel.screenshot({ path: info.outputPath("bookmark-codes.png"), animations: "disabled" });
}

export async function checkEmptyNotes(dialog: Locator, expect: typeof playwrightExpect, done: string) {
  const email = dialog.locator('input[inputmode="email"]');
  await expect(email).toBeEditable();
  await checkLoginNoteFields(dialog, expect);
  await expect(dialog.locator(".account-login-edit")).toHaveCount(0);
  await email.fill("new@example.test");
  await expect(email).toBeEditable();
  await dialog.getByRole("button", { name: done, exact: true }).click();
  await expect(email).not.toBeEditable();
  await expect(dialog.locator("input")).toHaveCount(1);
  await expect(email).toHaveValue("new@example.test");
}

export async function checkSavedMailboxLink(open: () => Promise<Locator>, expect: typeof playwrightExpect, labels: NoteLabels) {
  const dialog = await open();
  const page = dialog.page();
  const edit = dialog.getByRole("button", { name: labels.edit, exact: true });
  const email = dialog.locator('input[inputmode="email"]');
  const link = dialog.getByLabel(labels.link, { exact: true });
  const url = "https://mail.example.test/key?type=html&orderNo=fixture";
  const reopen = async () => {
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await open();
    await expect(edit).toBeEnabled();
  };
  await edit.click();
  await email.fill("changed@example.test");
  await link.fill(` ${url} `);
  await link.blur();
  await expect(link).not.toHaveAttribute("aria-invalid", "true");
  await reopen();
  await expect(email).toHaveValue("changed@example.test");
  await expect(link).toHaveValue(url);
  await expect(link).toHaveAttribute("type", "password");
  await expect(link).not.toBeEditable();
  await expect(dialog.getByRole("button", { name: `${labels.copy}: ${labels.link}`, exact: true })).toBeEnabled();
  await expect(dialog.getByRole("button", { name: labels.getCode, exact: true })).toHaveCount(0);
  await expect(dialog.locator(".account-email-code")).toHaveCount(0);
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))).not.toContain("orderNo=fixture");
  await edit.click();
  await link.fill("http://mail.example.test/invalid");
  await link.blur();
  await expect(link).toHaveAttribute("aria-invalid", "true");
  await reopen();
  await expect(link).toHaveValue(url);
  await edit.click();
  await link.fill("");
  await reopen();
  await expect(link).toHaveCount(0);
  await expect(email).toHaveValue("changed@example.test");
  return url;
}

export async function checkEmailOnlyDetails(dialog: Locator, expect: typeof playwrightExpect, addLabel: string) {
  const panel = dialog.locator(".oauth-notes");
  await expect(panel.locator("input")).toHaveCount(1);
  await expect(panel.locator("input")).not.toBeEditable();
  const add = panel.getByRole("button", { name: addLabel, exact: true });
  await expect(add).toBeVisible();
  const label = (await panel.locator(".account-code-label").boundingBox())!;
  const action = (await add.boundingBox())!;
  expect(label.x + label.width).toBeLessThanOrEqual(action.x);
  expect(label.y + label.height / 2).toBeCloseTo(action.y + action.height / 2, 0);
  await add.click();
  const link = panel.locator('input[inputmode="url"]');
  await expect(link).toBeFocused();
  await link.press("Enter");
  await expect(link).toHaveCount(0);
  await expect(add).toHaveAttribute("aria-expanded", "false");
}

export async function checkLoginCodeLayout(dialog: Locator, expect: typeof playwrightExpect) {
  const strip = dialog.locator(".account-login-codes");
  await expect(strip.locator(".account-login-code strong")).toHaveText(/^\d{6}$/);
  await expect(strip.locator(".account-email-code strong")).toHaveText("654321");
  await expect(strip.locator(".account-login-copy")).toHaveCount(2);
  expect(await strip.evaluate(element => {
    const [totp, mail] = [...element.querySelectorAll("strong")].map(node => node.getBoundingClientRect());
    const box = element.getBoundingClientRect();
    const items = [...element.querySelectorAll("strong, button, small, .account-code-label")];
    return !!totp && !!mail && Math.abs(totp.y - mail.y) < 1 && totp.right < mail.left
      && items.every((node, index) => {
        const rect = node.getBoundingClientRect();
        return rect.left >= box.left && rect.right <= box.right + 1 && node.scrollWidth <= node.clientWidth + 1
          && items.slice(index + 1).every(other => {
            const next = other.getBoundingClientRect();
            return rect.right <= next.left || rect.left >= next.right || rect.bottom <= next.top || rect.top >= next.bottom;
          });
      });
  })).toBe(true);
}

export async function checkEmailCodeLink(dialog: Locator, calls: () => number | Promise<number>, expect: typeof playwrightExpect, screenshot: string, hint: string) {
  const page = dialog.page();
  const email = dialog.locator('.account-login-fields input[inputmode="email"]');
  const link = dialog.locator('.account-login-fields input[inputmode="url"]');
  const row = dialog.locator(".account-email-code");
  const wake = async () => {
    await page.clock.fastForward(21_000);
    await page.evaluate(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
  };
  await expect(email).toHaveValue(/@example\.test$/);
  await wake();
  expect(await calls()).toBe(0);
  await expect(row).toHaveCount(0);
  await expect(link).toHaveValue("");
  await link.hover();
  await expect(page.getByRole("tooltip")).toContainText(hint);
  await expect(link).not.toHaveAttribute("title");
  await link.fill("http://example.test/unsupported");
  await link.blur();
  await expect(link).toHaveAttribute("aria-invalid", "true");
  await wake();
  expect(await calls()).toBe(0);
  await expect(row).toHaveCount(0);

  const address = await email.inputValue();
  const value = `https://api.icmail.pro/api/free/v4/getcode?id=${encodeURIComponent(address)}`;
  await link.fill(value);
  await expect(row.locator("strong")).toHaveText("654321");
  await expect(page.getByRole("tooltip")).toBeHidden();
  await expect(link).toHaveValue(value);
  await expect(row.locator(".account-login-copy")).toBeEnabled();
  await checkLoginCodeLayout(dialog, expect);
  await link.blur();
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: screenshot, animations: "disabled" });
  await link.fill("");
  await link.blur();
  await expect(row).toHaveCount(0);
  const before = await calls();
  await wake();
  expect(await calls()).toBe(before);
  await expect(dialog.locator(".account-login-code strong")).toHaveText(/^\d{6}$/);
  return value;
}

export async function checkQuotaSignInChoices(group: Locator, expect: typeof playwrightExpect) {
  const buttons = group.getByRole("button");
  await expect(buttons).toHaveText(["Excel", "Codex"]);
  await expect(buttons.first()).toHaveCSS("border-radius", "0px");
  await expect(buttons.last()).toHaveCSS("border-radius", "0px");
  expect(await group.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await buttons.first().focus();
  await group.page().keyboard.press("Tab");
  await expect(buttons.last()).toBeFocused();
  await expect(buttons.last()).toHaveCSS("outline-style", "solid");
}

export async function checkAccountIcons(page: Page, expect: typeof playwrightExpect) {
  async function check(container: Locator, size: number, names: string[]) {
    for (const name of names) {
      const icon = container.locator(`svg[data-icon="${name}"]`);
      await expect(icon).toBeVisible();
      await expect(icon).toHaveCSS("width", `${size}px`);
      await expect(icon).toHaveCSS("height", `${size}px`);
      await expect(icon).toHaveCSS("stroke-width", "1.5px");
    }
  }
  const sidebar = page.locator(".relay-sidebar");
  if (await sidebar.isVisible()) await check(sidebar, 20, ["overview", "connection", "pool", "usage"]);
  await check(page.locator(".relay-status-summary, .owner-resource-summary"), 16, ["user", "success", "warning", "paused"]);
  const toolbar = page.locator(".connection-command-bar");
  await check(toolbar, 16, ["search"]);
  await check(toolbar, 20, ["group-by-plan", "dollar", "refresh"]);
}

export async function checkSourceMenu(trigger: Locator, labels: {
  refresh: string; play: string; pause: string; trash: string;
}, expect: typeof playwrightExpect) {
  await expect(trigger.locator('[data-icon="more"]')).toBeVisible();
  await trigger.press("Enter");
  const menu = trigger.page().getByRole("menu");
  await expect(menu).toBeVisible();
  for (const [name, label] of Object.entries(labels)) {
    const icon = menu.getByRole("menuitem", { name: label, exact: true }).locator("svg");
    await expect(icon).toHaveAttribute("data-icon", name);
    await expect(icon).toHaveAttribute("aria-hidden", "true");
    await expect(icon).toHaveAttribute("viewBox", "0 0 20 20");
    await expect(icon).toHaveCSS("stroke-width", "1.5px");
    await expect(icon).toHaveCSS("width", "16px");
    await expect(icon).toHaveCSS("height", "16px");
  }
  await trigger.page().keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(trigger).toBeFocused();
}

export async function checkTransferSelection(row: Locator, selectAll: Locator, expect: typeof playwrightExpect) {
  const checkbox = row.getByRole("checkbox");
  await expect(row.locator(".relay-selection-mark")).toBeVisible();
  await expect(checkbox).toBeChecked();
  await row.click();
  await expect(checkbox).not.toBeChecked();
  await expect(selectAll).toHaveJSProperty("indeterminate", true);
  await checkbox.press("Space");
  await expect(checkbox).toBeChecked();
  await expect(selectAll).toBeChecked();
}

export async function checkTransferMotion(control: Locator, expect: typeof playwrightExpect) {
  const { before, start, middle, end, reduced } = await control.evaluate(async element => {
    const dialog = element.closest("dialog, [role=dialog]")!;
    const label = element.closest(".account-export-method")?.lastElementChild;
    const measure = () => label ? label.getBoundingClientRect().x : dialog.getBoundingClientRect().height;
    const before = measure();
    (element as HTMLElement).click();
    await new Promise(requestAnimationFrame);
    // Seek the transitions instead of racing a 120–160 ms wall-clock window.
    const transitions = dialog.getAnimations({ subtree: true }).filter(a => a instanceof CSSTransition);
    const sample = (fraction: number) => {
      for (const a of transitions) {
        a.pause();
        a.currentTime = Number(a.effect!.getTiming().duration) * fraction;
      }
      return measure();
    };
    const start = sample(0);
    const middle = sample(.25);
    for (const a of transitions) a.finish();
    return { before, start, middle, end: measure(), reduced: matchMedia("(prefers-reduced-motion: reduce)").matches };
  });
  expect(end).not.toBe(before);
  expect(start).toBeCloseTo(reduced ? end : before, 1);
  if (reduced) expect(middle).toBe(end);
  else {
    expect(middle).toBeGreaterThan(Math.min(before, end));
    expect(middle).toBeLessThan(Math.max(before, end));
  }
}

/** Seventeen two-method cards exceed the native batch size; sixteen fit exactly. */
export async function checkMoveCapacity(move: Locator, cards: Locator, expect: typeof playwrightExpect) {
  await expect(cards).toHaveCount(17);
  await expect(move).toBeDisabled();
  const selection = cards.first().getByRole("checkbox");
  await expect(selection).toBeChecked();
  await selection.press("Space");
  await expect(selection).not.toBeChecked();
  await expect(move).toBeEnabled();
  await move.click();
  await expect(move.page().getByRole("dialog")).toBeVisible();
}

export async function checkRequiredSignIn(card: Locator, label: string, expect: typeof playwrightExpect) {
  const action = card.getByRole("button", { name: label, exact: true });
  await expect(action).toHaveCount(1);
  await expect(action).toBeVisible();
  await expect(action).toBeEnabled();
  await expect(card.getByRole("meter")).toHaveCount(0);
  await expect(card.getByRole("slider")).toHaveCount(0);
  return action;
}

export async function checkUnavailableAutomation(rule: Locator, labels: {
  edit: string; save: string; warning: string;
}, expect: typeof playwrightExpect) {
  await expect(rule.getByRole("status")).toHaveText(labels.warning);
  await rule.getByRole("button", { name: labels.edit, exact: true }).click();
  const editor = rule.page().getByRole("dialog");
  await expect(editor.getByRole("alert")).toHaveText(labels.warning);
  await expect(editor.getByRole("button", { name: labels.save, exact: true })).toBeDisabled();
}

export async function checkModelListRefusal(card: Locator, expect: typeof playwrightExpect, title: string, hint: string) {
  await card.getByRole("button", { name: new RegExp(title) }).press("Enter");
  const dialog = card.page().getByRole("dialog");
  await expect(dialog).toContainText(title);
  await expect(dialog).toContainText(hint);
  await expect(dialog.getByText("models_forbidden", { exact: true })).not.toBeVisible();
}
