import { expect, test } from "bun:test";
import { applicationNavigation, applicationPage } from "@/features/relay/pages/integrations/applicationShortcuts";

const apps = Array.from({ length: 24 }, (_, i) => ({
  id: `client-${i + 1}`,
  label: `Client ${i + 1}`,
  icon: "/test.svg",
}));

test("Access shows direct tabs through three apps, then three shortcuts and a directory", () => {
  for (const count of [1, 2, 3, 4, 11, 24]) {
    const items = apps.slice(0, count);
    expect(applicationNavigation(items, null)).toEqual({ overflow: count > 3, pinned: items.slice(0, 3) });
  }
});

test("only available shortcuts survive, without overriding unpinning or hiding a small list", () => {
  const saved = ["client-4", "missing", "client-4", null, "client-1", "client-9", "client-2"];
  expect(applicationNavigation(apps, saved).pinned.map(item => item.id)).toEqual(["client-4", "client-1", "client-9"]);
  expect(applicationNavigation(apps, []).pinned).toEqual([]);
  expect(applicationNavigation(apps, "bad data").pinned).toEqual(apps.slice(0, 3));
  expect(applicationNavigation(apps.slice(0, 3), saved).pinned).toEqual(apps.slice(0, 3));
});

test("the catalog pages through every remaining app, searching pinned and unpinned IDs together", () => {
  const pinned = apps.slice(0, 3);
  const pages = [0, 1, 2].map(page => applicationPage(apps, pinned, "", page));
  expect(pages.map(page => page.results.length)).toEqual([9, 9, 3]);
  expect(new Set([...pinned, ...pages.flatMap(page => page.results)])).toEqual(new Set(apps));
  expect(applicationPage(apps, pinned, "CLIENT_2", 0)).toMatchObject({ shortcuts: [], total: 6 });
  expect(applicationPage(apps, pinned, "client-24", 2)).toMatchObject({ results: [apps[23]], index: 0 });
  expect(applicationPage(apps, pinned, "missing", 0).results).toHaveLength(0);
});
