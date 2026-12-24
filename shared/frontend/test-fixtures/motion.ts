import type { Locator, Page, expect as playwrightExpect } from "@playwright/test";

export async function holdReveal(page: Page) {
  await page.addInitScript(() => {
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (...args) {
      const animation = animate.apply(this, args);
      if ((animation.effect as KeyframeEffect | null)?.pseudoElement === "::view-transition-old(root)") {
        animation.pause();
        animation.currentTime = 135;
      }
      return animation;
    };
  });
}

export async function checkPageArrival(link: Locator, reduced: boolean, expect: typeof playwrightExpect) {
  const page = link.page();
  const shell = page.locator(".relay-shell");
  // Sample the committed frame even when the runner is slower than the animation.
  await shell.evaluate(root => {
    const change = new MutationObserver(() => {
      change.disconnect();
      const sample = [".relay-content .relay-page", '.relay-sidebar [aria-current="page"] > svg'].map(selector => {
        const animations = root.querySelector(selector)?.getAnimations() ?? [];
        const active = animations.filter(a => !(a instanceof CSSTransition || a instanceof CSSAnimation));
        for (const a of active) a.pause();
        return active.length;
      });
      root.setAttribute("data-motion-sample", sample.join(","));
    });
    change.observe(root, { attributes: true, attributeFilter: ["data-page"] });
  });
  await link.press("Enter");
  await expect(link).toHaveAttribute("aria-current", "page");
  await expect(shell).toHaveAttribute("data-motion-sample", reduced ? "0,0" : "1,1");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect.poll(() => shell.evaluate(root =>
    root.querySelector(".relay-page")?.getAnimations().length)).toBe(0);
  await expect(shell.locator(".relay-page")).toHaveCSS("opacity", "1");
}
