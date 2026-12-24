import { expect, type Page } from "@playwright/test";

export const pricesTitle = "Цены";
export const priceUnit = "USD за 1 млн токенов · вход / выход";
export const publicMeta = { api_version: "1", request_id: "a80ad6f8-4ffe-4e0d-8ae5-71daa4a2ff62" };
export const publicPrices = (items: object[], has_more = false) => ({ data: { items, has_more }, meta: publicMeta });

export async function visibleHeading(page: Page, id: string) {
  const heading = page.locator(`#${id}`).getByRole("heading").first();
  await expect(heading).toBeInViewport({ ratio: 1 });
  await expect.poll(() => heading.evaluate(element =>
    element.getBoundingClientRect().top - document.querySelector(".landing-header")!.getBoundingClientRect().bottom,
  )).toBeGreaterThanOrEqual(-1);
}

export async function checkNotFound(page: Page) {
  await page.addInitScript(() => localStorage.setItem("relay-hosted-locale", "zh-CN"));
  const heading = page.getByRole("heading", { name: "页面未找到", exact: true });
  const home = page.getByRole("main").getByRole("link", { name: "返回首页", exact: true });
  await page.goto("/missing-page");
  await expect(heading).toBeInViewport({ ratio: 1 });
  await expect(home).toBeInViewport({ ratio: 1 });
  await page.evaluate(() => document.fonts.ready);
  const [header, title, link] = await Promise.all([
    page.getByRole("banner").boundingBox(), heading.boundingBox(), home.boundingBox(),
  ]);
  const { width, height } = page.viewportSize()!;
  for (const box of [title!, link!]) {
    expect(Math.abs(box.x + box.width / 2 - width / 2)).toBeLessThan(1);
  }
  expect(Math.abs((title!.y + link!.y + link!.height) / 2 - (header!.y + header!.height + height) / 2)).toBeLessThan(1);
  return home;
}
