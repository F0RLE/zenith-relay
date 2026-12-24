import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { holdReveal } from "@shared/test-fixtures/motion";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

const routes = ["/", "/app/overview", "/admin/overview"];
const toggle = (page: Page) => page.locator("[data-theme-toggle]");
const shell = (page: Page) => page.locator(".relay-app");

test("the landing keeps its neutral page background and green hero in both themes", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const landing = page.locator(".landing-home");
  for (const [theme, canvas, hero] of [
    ["light", "rgb(244, 243, 238)", "rgb(22, 76, 60)"],
    ["dark", "rgb(20, 20, 20)", "rgb(23, 63, 50)"],
  ] as const) {
    if (await landing.getAttribute("data-theme") !== theme) await toggle(page).click();
    await expect(page.locator("html")).toHaveCSS("background-color", canvas);
    await expect(landing).toHaveCSS("background-color", canvas);
    await expect(page.locator(".landing-header")).toHaveCSS("background-color", canvas);
    await expect(page.locator(".landing-hero")).toHaveCSS("background-color", hero);
  }
});

test.describe("touch landing", () => {
  test.use({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 844 } });

  test("a tap fades the visible header in both directions without the native blue flash", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.goto("/");
    const header = page.locator(".landing-header");
    const color = () => header.evaluate(el => getComputedStyle(el).backgroundColor);
    const button = toggle(page);
    await expect(button).toBeVisible();
    for (const control of [button, header.locator("a").first()]) {
      await expect(control).toHaveCSS("-webkit-tap-highlight-color", "rgba(0, 0, 0, 0)");
    }
    for (let i = 0; i < 2; i++) {
      const before = await color();
      const middle = header.evaluate(el => new Promise<string>((resolve, reject) => {
        const timeout = setTimeout(() => reject(Error("Header never started fading")), 1800);
        el.addEventListener("transitionstart", function sample(e) {
          if (e.target !== el || (e as TransitionEvent).propertyName !== "background-color") return;
          el.removeEventListener("transitionstart", sample);
          clearTimeout(timeout);
          const fade = el.getAnimations().find(a => a instanceof CSSTransition && a.transitionProperty === "background-color")!;
          fade.currentTime = 160;
          resolve(getComputedStyle(el).backgroundColor);
        });
      }));
      const [frame] = await Promise.all([middle, button.tap()]);
      await expect(page.locator("html")).not.toHaveAttribute("data-theme-fade");
      const after = await color();
      expect(before).not.toBe(after);
      expect([before, after]).not.toContain(frame);
    }
  });
});
const settled = (page: Page) => expect(page.locator("html")).not.toHaveAttribute("data-theme-transition");
const revealing = (page: Page) => page.waitForFunction(() =>
  document.getAnimations().some(animation =>
    (animation.effect as KeyframeEffect | null)?.pseudoElement === "::view-transition-old(root)"
  )
);

test("theme icon shows the current theme without shifting any header controls", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("relay-hosted-theme", "light"));
  for (const route of routes) {
    await page.goto(route);
    await page.evaluate(() => document.fonts.ready);
    const button = toggle(page);
    await expect(button.locator("svg")).toHaveCount(1);
    await expect(button.locator("svg")).toHaveAttribute("data-current-theme", "light");
    await expect(button).toHaveAccessibleName("Тёмная тема");
    const before = await button.boundingBox();
    await expect(button.locator("svg")).toHaveCSS("width", "20px");
    await expect(button.locator("svg")).toHaveCSS("height", "20px");
    await button.click();
    await expect(shell(page)).toHaveAttribute("data-theme", "dark");
    await settled(page);
    await expect(button.locator("svg")).toHaveAttribute("data-current-theme", "dark");
    await expect(button.locator("svg")).toHaveCount(1);
    await expect(button).toHaveAccessibleName("Светлая тема");
    expect(await button.boundingBox()).toEqual(before);
    expect(await page.evaluate(() => localStorage.getItem("relay-hosted-theme"))).toBe("dark");
    await button.press("Enter");
    await expect(shell(page)).toHaveAttribute("data-theme", "light");
    await settled(page);
    await expect(button).toBeFocused();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  }
});

test("theme reveal starts at the button and covers the viewport in both directions", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await holdReveal(page);
  for (const route of routes) {
    await page.goto(route);
    for (let step = 0; step < 2; step++) {
      const tint = page.locator("meta[name='theme-color']");
      const oldTint = route === "/" ? await tint.getAttribute("content") : null;
      // Measure at the click, after Playwright's actionability and layout waits.
      await toggle(page).evaluate(button => {
        button.addEventListener("click", () => {
          const { x, y, width, height } = button.getBoundingClientRect();
          button.setAttribute("data-test-click-box", JSON.stringify({ x, y, width, height }));
        }, { once: true });
      });
      await toggle(page).click();
      const box = await toggle(page).evaluate(button => JSON.parse(button.getAttribute("data-test-click-box")!) as {
        x: number; y: number; width: number; height: number;
      });
      await revealing(page);
      if (oldTint) await expect(tint).toHaveAttribute("content", oldTint);
      const effect = await page.evaluate(() => {
        const animation = document.getAnimations().find(animation => (animation.effect as KeyframeEffect | null)?.pseudoElement === "::view-transition-old(root)")!;
        const effect = animation.effect as KeyframeEffect;
        animation.finish();
        return { frames: effect.getKeyframes().map(frame => String(frame.clipPath)), timing: effect.getTiming() };
      });
      expect(effect.timing).toMatchObject({ duration: 450, fill: "both" });
      const hole = /Z M (-?[\d.]+) (-?[\d.]+) C /.exec(effect.frames[0]!);
      const expanded = /Z M (-?[\d.]+) (-?[\d.]+) C /.exec(effect.frames[1]!);
      expect(hole).not.toBeNull();
      expect(expanded).not.toBeNull();
      expect(Number(hole![1])).toBeCloseTo(box.x + box.width / 2, 2);
      expect(Number(hole![2])).toBeCloseTo(box.y + box.height / 2, 2);
      expect(Number(expanded![1])).toBeCloseTo(box.x + box.width / 2, 2);
      const radius = box.y + box.height / 2 - Number(expanded![2]);
      const viewport = page.viewportSize()!;
      expect(radius).toBeGreaterThan(Math.hypot(Math.max(box.x + box.width / 2, viewport.width - box.x - box.width / 2), Math.max(box.y + box.height / 2, viewport.height - box.y - box.height / 2)) - 1);
      await settled(page);
      if (oldTint) {
        await expect(tint).not.toHaveAttribute("content", oldTint);
        await expect(tint).toHaveAttribute("content", await page.locator("html").evaluate(el => getComputedStyle(el).backgroundColor));
      }
    }
  }
});

test("the running reveal paints both palettes without flashing back", async ({ page }, testInfo) => {
  test.skip(!["desktop-dark", "mobile-light"].includes(testInfo.project.name), "Sample desktop and phone compositor frames");
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await holdReveal(page);
  await page.goto("/?client=claude");
  await expect(page.locator("#connection h2")).toBeInViewport();
  await page.evaluate(() => document.fonts.ready);
  const { x, y, width, height } = (await toggle(page).boundingBox())!;
  const viewport = page.viewportSize()!;
  const points = [[x + width / 2, 12], [12, viewport.height - 2]] as const;
  const color = () => shell(page).evaluate(element => getComputedStyle(element).backgroundColor);
  const cdp = await page.context().newCDPSession(page);
  const frames: { data: string; time: number | undefined }[] = [];
  cdp.on("Page.screencastFrame", ({ sessionId, data, metadata }) => {
    frames.push({ data, time: metadata.monotonicTimestamp ?? metadata.timestamp });
    void cdp.send("Page.screencastFrameAck", { sessionId });
  });

  try {
    for (let step = 0; step < 2; step++) {
      const next = await shell(page).getAttribute("data-theme") === "dark" ? "light" : "dark";
      const before = await color();
      frames.length = 0;
      await cdp.send("Page.startScreencast", { format: "png", maxWidth: 512, maxHeight: 512 });
      await expect.poll(() => frames.length).toBeGreaterThan(0);
      // Hit the sticky button without locator auto-scroll, which can cancel the reveal.
      await page.mouse.click(x + width / 2, y + height / 2);
      await expect(shell(page)).toHaveAttribute("data-theme", next);
      await revealing(page);
      await page.screenshot(); // Flush the held intermediate compositor frame before releasing it.
      await page.evaluate(() => document.getAnimations().find(animation =>
        (animation.effect as KeyframeEffect | null)?.pseudoElement === "::view-transition-old(root)")!.play());
      await settled(page);
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
      await cdp.send("Page.stopScreencast");
      const after = await color();
      // Check what the compositor displayed, not the order in which PNGs arrived.
      if (frames.every(frame => frame.time !== undefined)) frames.sort((a, b) => a.time! - b.time!);
      const pixels = await page.evaluate(async ({ frames, points, viewport }) => {
        const canvas = new OffscreenCanvas(1, 1);
        const context = canvas.getContext("2d", { willReadFrequently: true })!;
        const result: string[][] = [];
        for (const data of frames) {
          const png = Uint8Array.from(atob(data), char => char.charCodeAt(0));
          const image = await createImageBitmap(new Blob([png], { type: "image/png" }));
          result.push(points.map(([x, y]) => {
            context.drawImage(image, Math.floor(x * image.width / viewport.width), Math.floor(y * image.height / viewport.height), 1, 1, 0, 0, 1, 1);
            const [r, g, b] = context.getImageData(0, 0, 1, 1).data;
            return `rgb(${r}, ${g}, ${b})`;
          }));
          image.close();
        }
        return result;
      }, { frames: frames.map(frame => frame.data), points, viewport });
      expect(pixels[0]).toEqual([before, before]);
      expect(pixels).toContainEqual([after, before]);
      expect(pixels.at(-1)).toEqual([after, after]);
      for (const point of points.keys()) {
        const firstRevealed = pixels.findIndex(pixel => pixel[point] === after);
        expect(pixels.slice(firstRevealed).map(pixel => pixel[point])).not.toContain(before);
      }
    }
  } finally {
    await cdp.detach();
  }
});

test("a second pointer click during the reveal changes the theme again", async ({ page }) => {
  const failures: string[] = [];
  page.on("pageerror", error => failures.push(error.message));
  await holdReveal(page);
  await page.goto("/app/overview");
  const initial = await shell(page).getAttribute("data-theme");
  const button = toggle(page);
  await button.click();
  await revealing(page);
  await expect(shell(page)).not.toHaveAttribute("data-theme", initial!);
  const box = (await button.boundingBox())!;
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  expect(await button.evaluate((element, {x, y}) => ({
    revealing: document.documentElement.getAttribute("data-theme-transition") === "reveal",
    hit: element.contains(document.elementFromPoint(x, y)),
  }), {x, y})).toEqual({revealing: true, hit: true});
  await page.mouse.click(x, y);
  await expect(shell(page)).toHaveAttribute("data-theme", initial!);
  await revealing(page);
  await page.evaluate(() => document.getAnimations().find(animation =>
    (animation.effect as KeyframeEffect | null)?.pseudoElement === "::view-transition-old(root)")!.finish());
  await settled(page);
  await expect(button).toBeFocused();
  expect(await page.evaluate(() => localStorage.getItem("relay-hosted-theme"))).toBe(initial);
  expect(failures).toEqual([]);
  await page.reload();
  await expect(shell(page)).toHaveAttribute("data-theme", initial!);
});

test("a short wheel gesture during the reveal still advances the landing composition", async ({ page }) => {
  await holdReveal(page);
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  await toggle(page).click();
  await revealing(page);
  await page.mouse.move(500, 420);
  await page.mouse.wheel(0, 40);
  await settled(page);
  await expect.poll(() => page.evaluate(() => scrollY)).toBeGreaterThan(80);
});

test("reduced motion changes the theme without a circular reveal", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  for (const route of routes) {
    await page.goto(route);
    const initial = await shell(page).getAttribute("data-theme");
    await toggle(page).click();
    await expect(shell(page)).not.toHaveAttribute("data-theme", initial!);
    await settled(page);
    expect(await page.evaluate(() => document.getAnimations().some(animation => (animation.effect as KeyframeEffect | null)?.pseudoElement?.startsWith("::view-transition")))).toBe(false);
    await expect(toggle(page).locator("svg")).toHaveCount(1);
  }
});

test("theme switching has a fallback when view transitions and storage are unavailable", async ({ page }) => {
  const failures: string[] = [];
  page.on("pageerror", error => failures.push(error.message));
  await page.addInitScript(() => {
    Object.defineProperty(document, "startViewTransition", { value: undefined, configurable: true });
    Object.defineProperty(window, "localStorage", { get() { throw new DOMException("Denied", "SecurityError"); } });
  });
  for (const route of routes) {
    await page.goto(route);
    const initial = await shell(page).getAttribute("data-theme");
    await toggle(page).click();
    await expect(shell(page)).not.toHaveAttribute("data-theme", initial!);
    await settled(page);
    await expect(page.locator("html")).not.toHaveAttribute("data-theme-fade");
  }
  expect(failures).toEqual([]);
});
