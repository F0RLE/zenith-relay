import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { parseSync, Visitor, type ESTree } from "vite";
import { defaultLocale, formatMessage, isLocaleLoaded, isMessageKey, loadLocale, locales, resolveLocale, translate } from "@/i18n/catalog";
import { english } from "@/i18n/sharedMessages";
import type { MessageKey } from "@/i18n/types";
import { formatCompact, formatDuration, formatInteger, formatMoney, formatPercent, formatSpeed, formatUsd, formatUtcMinute } from "@/i18n/values";
import { calendarDays, displayCalendarDate, parseCalendarInput } from "@/components/calendar-date";
import { ownerAccountValue } from "@/features/owner/accounts/accountPresentation";
import { accountFixture } from "../../fixtures/accounts";

const slots = (message: string) => [...message.matchAll(/\{(\w+)\}/g)].map(match => match[1]).sort();
const copyField = /^(?:aria-(?:label|description|roledescription|valuetext|braillelabel|brailleroledescription)|data-(?:relay-tooltip|label)|alt|title|placeholder|label|shortLabel|heading|subtitle|description|caption|hint|tooltip|empty(?:Text|Label)?)$/;

function* runtimeSources(dir: string): Generator<string> {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const file = join(dir, entry.name);
    if (entry.isDirectory()) yield* runtimeSources(file);
    else if (/\.(tsx?|css)$/.test(entry.name)) yield file;
  }
}

function literalCopy(file: string, source: string) {
  const { program, errors } = parseSync(file, source);
  expect(errors, file).toEqual([]);
  const violations: string[] = [];
  const report = (node: ESTree.Node, value: string, field: string, acceptsKey = false) => {
    if (/\p{L}/u.test(value) && !(acceptsKey && isMessageKey(value))) {
      violations.push(`${file}:${source.slice(0, node.start).split("\n").length}: ${field}: ${value.trim()}`);
    }
  };
  function inspect(node: ESTree.Node | null, field: string, acceptsKey = false) {
    if (!node) return;
    const read = (child: ESTree.Node) => inspect(child, field, acceptsKey);
    switch (node.type) {
      case "Literal":
        if (typeof node.value === "string") report(node, node.value, field, acceptsKey);
        break;
      case "TemplateLiteral":
        for (const part of node.quasis) report(part, part.value.cooked ?? part.value.raw, field, acceptsKey);
        node.expressions.forEach(read);
        break;
      case "JSXExpressionContainer":
      case "TSAsExpression":
      case "TSSatisfiesExpression":
      case "ParenthesizedExpression": read(node.expression); break;
      case "ConditionalExpression": read(node.consequent); read(node.alternate); break;
      case "LogicalExpression": if (node.operator !== "&&") read(node.left); read(node.right); break;
      case "BinaryExpression": if (node.operator === "+") { read(node.left); read(node.right); } break;
    }
  }
  const children = (node: ESTree.JSXElement | ESTree.JSXFragment) => {
    for (const child of node.children) if (child.type === "JSXExpressionContainer") inspect(child, "JSX child");
  };
  new Visitor({
    JSXText: node => report(node, node.value, "JSX text"),
    JSXElement(node) {
      children(node);
      const { name, attributes } = node.openingElement;
      // Custom components may accept a MessageKey; native elements need the translation.
      const component = name.type !== "JSXIdentifier" || /^[A-Z]/.test(name.name);
      for (const attribute of attributes) {
        if (attribute.type === "JSXAttribute" && attribute.name.type === "JSXIdentifier" && copyField.test(attribute.name.name)) {
          inspect(attribute.value, attribute.name.name, component);
        }
      }
    },
    JSXFragment: children,
    Property(node) {
      const key = node.key.type === "Identifier" ? node.key.name : node.key.type === "Literal" ? node.key.value : null;
      if (typeof key === "string" && copyField.test(key)) inspect(node.value, key, true);
    },
  }).visit(program);
  return violations;
}

describe("English-first Hosted localization", () => {
  test("registered dictionaries share stable English keys and interpolation contracts", async () => {
    expect(defaultLocale).toBe("en");
    expect(locales.map(item => item.code)).toEqual(expect.arrayContaining(["en", "ru", "zh-CN"]));
    const files = readdirSync(new URL("../../../src/i18n/messages/", import.meta.url)).filter(file => file.endsWith(".json")).sort();
    expect(locales.map(item => `${item.code}.json`).sort()).toEqual(files);
    for (const entry of locales) {
      expect(resolveLocale(entry.code)).toBe(entry.code);
      expect(Intl.getCanonicalLocales(entry.code)).toEqual([entry.code]);
      expect(entry.label.trim()).not.toBe("");
      expect(["ltr", "rtl"]).toContain(entry.direction);
      expect([0, 1, 2, 3, 4, 5, 6]).toContain(entry.weekStart);
      const messages = await loadLocale(entry.code);
      expect(isLocaleLoaded(entry.code)).toBe(true);
      expect(await loadLocale(entry.code)).toBe(messages);
      expect(Object.keys(messages).sort()).toEqual(Object.keys(english).sort());
      for (const key of Object.keys(english) as MessageKey[]) {
        expect(key).toMatch(/^[a-z][a-zA-Z0-9]*(\.[a-zA-Z0-9]+)+$/);
        expect(messages[key]!.trim().length, `${entry.code}: ${key}`).toBeGreaterThan(0);
        expect(slots(messages[key]!), `${entry.code}: ${key}`).toEqual(slots(english[key]));
      }
    }
    const unregistered = ["fr", "ru-RU", "zh"].filter(code => !locales.some(entry => entry.code === code));
    for (const invalid of [null, undefined, "", "__unregistered_locale__", ...unregistered, {}, 1]) expect(resolveLocale(invalid)).toBe(defaultLocale);
    expect(isMessageKey("nav.overview")).toBe(true);
    expect(isMessageKey("Overview")).toBe(false);
    expect(isMessageKey("My custom project")).toBe(false);
    expect(translate("en", "connections.actionsFor", { name: "Проект 中文 $& {count}" })).toBe("Actions: Проект 中文 $& {count}");
  });

  test("missing or empty translations fall back to English without interpreting user text", () => {
    expect(formatMessage({}, "common.save")).toBe("Save");
    expect(formatMessage({ "common.save": "  " }, "common.save")).toBe("Save");
    expect(formatMessage({}, "connections.actionsFor", { name: "<script>$& {name}</script>" })).toBe("Actions: <script>$& {name}</script>");
    expect(formatMessage({}, "connections.actionsFor")).toBe("Actions: {name}");
  });

  test("valid translations may match English without losing interpolation", () => {
    expect(formatMessage({ "common.save": english["common.save"] }, "common.save")).toBe("Save");
    expect(formatMessage({ "connections.actionsFor": english["connections.actionsFor"] }, "connections.actionsFor", { name: "My project" })).toBe("Actions: My project");
  });

  test("UI copy stays in dictionaries, including shared UI", () => {
    const violations: string[] = [];
    const pinnedLocale = /\b(?:Intl\.\w+Format|toLocale(?:Date|Time)?String)\(\s*["']/;
    const web = join(import.meta.dir, "../../..");
    for (const dir of [join(web, "src"), join(web, "../../shared/frontend")]) {
      for (const file of runtimeSources(dir)) {
        const name = relative(web, file);
        const source = readFileSync(file, "utf8");
        source.split("\n").forEach((line, index) => {
          if (/(?![A-Za-z])\p{L}/u.test(line)) violations.push(`${name}:${index + 1}: non-ASCII text`);
          if (pinnedLocale.test(line)) violations.push(`${name}:${index + 1}: pinned formatter`);
        });
        if (/\.tsx?$/.test(file)) violations.push(...literalCopy(name, source));
      }
    }
    expect(violations).toEqual([]);
  });

  test("the copy check catches literals, not message keys or user values", () => {
    expect(literalCopy("sample.tsx", `
      const options = [{ label: "Open" }, { label: "common.close" }, { label: user.name }];
      <Panel title="nav.usage">
        <input placeholder={busy ? t("common.search") : "Query"} />
        <button aria-label="common.save" data-relay-tooltip="Save changes">
          Details {ready && "Now"}
        </button>
        <p>{user.name}</p>
      </Panel>;
    `).map(violation => violation.split(": ").at(-1)).sort()).toEqual([
      "Details", "Now", "Open", "Query", "Save changes", "common.save",
    ]);
  });

  test("calendar input round-trips locale formats while retaining ISO and leap-day validity", () => {
    for (const [locale, entry, compact, start] of [
      ["en", "02/29/2028", "02292028", "2028-01-30"],
      ["ru", "29.02.2028", "29022028", "2028-01-31"],
      ["zh-CN", "2028/02/29", "20280229", "2028-01-31"],
    ] as const) {
      expect(parseCalendarInput(entry, locale)).toBe("2028-02-29");
      expect(parseCalendarInput(compact, locale)).toBe("2028-02-29");
      expect(parseCalendarInput("2028-02-29", locale)).toBe("2028-02-29");
      expect(parseCalendarInput(displayCalendarDate("2028-02-29", locale), locale)).toBe("2028-02-29");
      expect(calendarDays("2028-02-29", locale)[0]).toBe(start);
      for (const invalid of ["2027-02-29", "2028-04-31", "0000-01-01"]) expect(parseCalendarInput(invalid, locale)).toBeNull();
    }
    expect(parseCalendarInput("03/04/2028", "en")).toBe("2028-03-04");
    expect(parseCalendarInput("03.04.2028", "ru")).toBe("2028-04-03");
  });

  test("history timestamps keep the locale and UTC minute from epoch seconds", () => {
    const instant = Date.parse("2028-03-01T00:05:42Z");
    for (const { code } of locales) {
      const formatter = new Intl.DateTimeFormat(code, { timeZone: "UTC", dateStyle: "medium", timeStyle: "short" });
      expect(formatUtcMinute(instant / 1000, code)).toBe(`${formatter.format(instant)} UTC`);
      expect(formatUtcMinute((instant + 60_000) / 1000, code)).toBe(`${formatter.format(instant + 60_000)} UTC`);
    }
  });

  test("money remains exact and unknown is not zero across locales", async () => {
    const asOf = "2026-10-20T14:32:00Z";
    for (const { code } of locales) {
      await loadLocale(code);
      expect(formatMoney(null, 6, code)).toBe("—");
      expect(formatDuration(null, code)).toBe("—");
      expect(formatSpeed(null, code)).toBe("—");
      // Format the integer and fraction separately to keep the reference exact.
      const whole = new Intl.NumberFormat(code).format(9007199254n);
      const exact = new Intl.NumberFormat(code, { minimumFractionDigits: 6, maximumFractionDigits: 6 })
        .formatToParts(0.740993).map(part => part.type === "integer" ? whole : part.value).join("");
      expect(formatMoney(9007199254740993n, 6, code)).toBe(exact);
      expect(formatMoney(999999n, 2, code)).toBe(new Intl.NumberFormat(code, { minimumFractionDigits: 2, maximumFractionDigits: 2 }).format(1));
      const account = accountFixture(Date.parse(asOf), "normal");
      expect(ownerAccountValue(account, Date.parse(asOf), code).paid).toBe(true);
    }
    expect(formatMoney(-1234567n, 6, "ru")).toBe("−1,234567");
    expect(formatMoney(0n, 6, "zh-CN")).toBe("0.000000");
  });

  test("USD keeps the same precision with or without the currency symbol", () => {
    for (const [value, locale, withSymbol, withoutSymbol] of [
      [null, "ru", "—", "—"],
      [0n, "en", "$0.00", "0.00"],
      [42800000n, "ru", "$42,80", "42,80"],
      [-1n, "ru", "−$0,000001", "−0,000001"],
      [9007199254740993n, "zh-CN", "$9,007,199,254.740993", "9,007,199,254.740993"],
    ] as const) {
      expect(formatUsd(value, locale)).toBe(withSymbol);
      expect(formatUsd(value, locale, "decimal")).toBe(withoutSymbol);
    }
    expect(formatMoney(60000n, 2)).toBe("0.06");
    expect(formatMoney(500000n, 0)).toBe("1");
  });

  test("counts and compact values are localized without changing their precision policy", () => {
    expect(formatInteger(null, "ru")).toBe("—");
    expect(formatInteger(9007199254740993n, "en")).toBe("9,007,199,254,740,993");
    expect(formatCompact(1250n, "en")).toBe("1.3K");
    expect(formatPercent(0.12345, "en")).toBe("12.3%");
    expect(formatPercent(0.12345, "en", 2)).toBe("12.35%");
  });
});
