import { visit } from "jsonc-parser";

export function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

const encoder = new TextEncoder();
const refuse = (): never => { throw new Error("Invalid account document"); };

// JSON.parse discards repeated keys and turns a fractional index such as 1.0 into an integer.
export function readAccountJson(text: string): unknown {
  type Container = unknown[] | Record<string, unknown>;
  const stack: Container[] = [];
  let root: unknown;
  let key = "";
  function add(value: unknown) {
    if (stack.length >= 32) refuse();
    const parent = stack.at(-1);
    if (!parent) root = value;
    else if (Array.isArray(parent)) parent.push(value);
    else parent[key] = value;
  }
  function open(container: Container) { add(container); stack.push(container); }
  // serde_json accepts Unicode scalar values, not unpaired UTF-16 surrogates.
  const scalar = (s: string) => { if (/[\uD800-\uDFFF]/u.test(s)) refuse(); };
  visit(text, {
    onObjectBegin: () => open(Object.create(null) as Record<string, unknown>),
    onArrayBegin: () => open([]),
    onObjectEnd: () => { stack.pop(); }, onArrayEnd: () => { stack.pop(); },
    onObjectProperty: name => {
      scalar(name);
      if (Object.hasOwn(stack.at(-1)!, name)) refuse();
      key = name;
    },
    onLiteralValue: (value: unknown, offset, length) => {
      if (typeof value === "string") scalar(value);
      if (typeof value === "number" && !Number.isFinite(value)) refuse();
      add(typeof value === "number" && !/^(0|[1-9]\d*)$/.test(text.slice(offset, offset + length)) ? NaN : value);
    },
    onError: refuse,
  }, { disallowComments: true, allowTrailingComma: false });
  return root;
}

export function bundleVersion(value: unknown): 1 | 2 | undefined {
  if (typeof value === "string") value = /^\+?0*([12])$/.exec(value.trim())?.[1];
  if (value === 1 || value === "1") return 1;
  if (value === 2 || value === "2") return 2;
}

export function proxyUrl(value: unknown): URL | undefined {
  if (typeof value !== "string") return;
  const text = value.trim();
  if (!text || encoder.encode(text).length > 2048 || /\p{Cc}/u.test(text)) return;
  const split = text.indexOf("://");
  const scheme = split < 0 ? "http" : text.slice(0, split);
  let authority = split < 0 ? text : text.slice(split + 3);
  const endpoint = (url: URL) => !!url.hostname && !!url.port && url.pathname === "/" && !/[?#]/.test(url.href);
  function bare(part: string) {
    try {
      const url = new URL(`http://${part}`);
      return !url.username && !url.password && endpoint(url);
    } catch { return false; }
  }
  const credentials = (part: string) => /^[^:]+:.+$/su.test(part);
  const at = authority.indexOf("@");
  if (!(at >= 0 && bare(authority.slice(authority.lastIndexOf("@") + 1)))) {
    const candidates: [string, string][] = [];
    if (at >= 0) candidates.push([authority.slice(0, at), authority.slice(at + 1)]);
    const leading = /^([^:]+:\d+):(.+)$/su.exec(authority);
    if (leading) candidates.push([leading[1]!, leading[2]!]);
    const trailing = /^(.+):([^:]+:\d+)$/su.exec(authority);
    if (trailing) candidates.push([trailing[2]!, trailing[1]!]);
    const pair = candidates.find(([host, auth]) => bare(host) && credentials(auth));
    if (pair) authority = `${pair[1]}@${pair[0]}`;
  }
  try {
    const url = new URL(`${scheme}://${authority}`);
    if ((url.protocol === "http:" || url.protocol === "https:") && endpoint(url)) return url;
  } catch { /* Invalid proxy. */ }
}

const index = (v: unknown, count: number): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0 && v < count;

export function bundleError(bundle: Record<string, unknown>, accounts: unknown[], version: 1 | 2) {
  const proxies = version === 2 ? bundle.proxies : [];
  if (!Array.isArray(proxies) || version === 2 && (!proxies.length || proxies.length > accounts.length || !proxies.every(proxyUrl))
    || accounts.some(row => { const r = record(row); return r && "proxyIndex" in r && !index(r.proxyIndex, proxies.length); })) return "proxy";
  if ("routes" in bundle) {
    if (!Array.isArray(bundle.routes)) return "routes";
    const used = new Set<number>();
    for (const item of bundle.routes) {
      const route = record(item);
      if (!route || Object.keys(route).length !== 2 || !Array.isArray(route.members) ||
        route.members.length < 2 || route.members.length > 32 || !route.members.includes(route.selected)) return "routes";
      for (const member of route.members) {
        if (!index(member, accounts.length) || used.has(member)) return "routes";
        used.add(member);
      }
    }
  }
  const desc = bundle.description;
  if (desc != null && (typeof desc !== "string" || [...desc.trim()].length > 2000 || /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/u.test(desc.trim()))) return "invalid";
}
