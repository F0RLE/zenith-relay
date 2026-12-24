import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { parsePoolActivity } from "@/api/pool/poolActivity";
import { livePoolActivity } from "@/features/owner/pool/livePool";
import { OwnerPoolRuntime } from "@/features/owner/pool/OwnerPoolRuntime";
import { LocaleProvider } from "@/i18n/LocaleProvider";

const source = { source_id: crypto.randomUUID(), source: "Test account", requests: 2, model: "model-a" };
const feed = (items: typeof source[]) => parsePoolActivity({ strategy: "automatic", member_order: [], items });

describe("pool activity presentation", () => {
  test("activity only comes from explicit dispatches, even after a source leaves inventory", () => {
    const projected = livePoolActivity(feed([source]), []);
    expect(projected.requests.get(source.source_id)).toBe(2);
    const summary = renderToStaticMarkup(<LocaleProvider><OwnerPoolRuntime activity={projected} /></LocaleProvider>);
    expect(summary).toContain("Working now: Test account");
    expect(summary).toContain("In progress (2): model-a × 2");
    expect(summary).not.toContain("Next:");
    expect(summary).toContain('data-active-request-count="2"');
  });

  test("observed idle never guesses a next candidate or claims work is in flight", () => {
    const projected = livePoolActivity(feed([]), []);
    const summary = renderToStaticMarkup(<LocaleProvider><OwnerPoolRuntime activity={projected} /></LocaleProvider>);
    expect(summary).toContain("Waiting for requests");
    expect(summary).not.toContain("Next:");
    expect(summary).not.toContain(source.source);
    expect(projected.current).toEqual([]);
  });
});
