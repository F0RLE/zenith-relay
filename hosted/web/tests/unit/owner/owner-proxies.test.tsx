import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/i18n/LocaleProvider";
import { ProxyCard } from "@/features/owner/proxies/OwnerProxies";
import { exportProxyAddresses, safeProxyEndpoint } from "@/features/owner/proxies/proxyPresentation";
import type { OwnerProxy } from "@/features/owner/proxies/proxyPresentation";

const proxy = (id: string, assignedAccountIds: string[] = []): OwnerProxy => ({ id, endpoint: `http://${id}.example:8080`, assignedAccountIds, createdAtMs: 0 });

describe("admin proxy presentation and safe summaries", () => {
  test("addresses never include authentication data", () => {
    const endpoints = [
      "  host.example:8080:demo-user:demo-pass  ",
      "demo-user:demo-pass@second.example:3128",
      "https://demo-user:demo-pass@secure.example:8443",
      "http://[2001:db8::1]:3128@demo-user:demo-pass",
      "demo-user:demo-pass:remote.example:3128",
      "remote.example:3128@demo-user:demo-pass",
      "host.example:8080",
    ].map(safeProxyEndpoint);
    expect(endpoints).toEqual([
      "http://host.example:8080", "http://second.example:3128", "https://secure.example:8443",
      "http://[2001:db8::1]:3128", "http://remote.example:3128", "http://remote.example:3128", "http://host.example:8080",
    ]);
  });

  test("malformed proxy addresses remain unavailable", () => {
    for (const row of [
      "", "ftp://private-user:private-pass@host.example:21", "http://host.example:0",
      "http://host.example:65536", "http://host.example:8080/path?token=private-token",
      "not-a-proxy", "socks5://host.example:1080", "socks5h://host.example:1080",
      "https://host.example", "http://host.example:8080/#", "http://host.example:8080/?",
    ]) expect(safeProxyEndpoint(row)).toBeNull();
  });

  test("a proxy export includes only valid addresses, without credentials or bindings", () => {
    const entries: OwnerProxy[] = [
      { ...proxy("first", ["account-ref"]), label: "display label", endpoint: "https://demo-user:demo-pass@proxy.example:8443" },
      { ...proxy("second"), endpoint: "http://[2001:db8::1]:3128" },
      { ...proxy("third"), endpoint: "http://proxy.example:8080/?token=private-token" },
    ];
    expect(exportProxyAddresses(entries)).toEqual({ count: 2, text: "https://proxy.example:8443\nhttp://[2001:db8::1]:3128\n" });
    expect(exportProxyAddresses(entries.slice(2))).toEqual({ count: 0, text: "" });
  });

  test("an unmeasured proxy is not shown as healthy, located or measured", () => {
    const html = renderToStaticMarkup(<LocaleProvider><ProxyCard
      entry={{ ...proxy("first"), endpoint: "http://demo-user:demo-pass@proxy.example:8080" }} active selected={false}
      accountCount={0} accountAction="Linked accounts" onSelect={() => {}} onExport={() => {}} onManage={() => {}} /></LocaleProvider>);
    expect(html).toContain("Accounts: 0");
    expect(html).not.toContain("Not checked");
    expect(html).not.toContain("Connection verified");
    expect(html).not.toContain("demo-user");
    expect(html).not.toContain("demo-pass");
    expect(html).not.toContain("0 ms");
    expect(html).toContain('data-status="idle"');
  });
});
