import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { createInstance } from "i18next";
import { readLocalePack } from "../../../build/localePacks.mjs";
import { createLanguageController, readLanguagePreference } from "@/i18n/controller";
import { canonicalLocale, languageChain, locales, resolveLanguage, type LocaleDefinition } from "@/i18n/registry";
import { createTranslationLoader } from "@/i18n/resources";
import { flattenTranslations, validateRegistry, validateTranslations } from "@/i18n/contract";
import { synchronizeNativeLanguage } from "@/i18n/presentation";

const definition = (code: string, fallbacks = ["en"]): LocaleDefinition => ({ code, nativeName: code, englishName: code, direction: "ltr", helpLocale: "en", fallbacks });

describe("scalable Desktop localization", () => {
  test("every registered dictionary and locale-aware plural set is valid", async () => {
    validateRegistry(locales);
    const files = readdirSync(join(import.meta.dir, "../../../src/i18n/locales"));
    expect(files.sort()).toEqual(locales.map(locale => `${locale.code}.json`).sort());
    const loadTranslations = createTranslationLoader(Object.fromEntries(
      locales.map(({ code }) => [`./locales/${code}.json`, async () => readLocalePack(code)]),
    ));
    const english = await loadTranslations("en");
    for (const locale of locales) {
      expect(locale).not.toHaveProperty("format");
      expect(existsSync(new URL(`../../../../../docs/help/${locale.helpLocale}/README.md`, import.meta.url))).toBe(true);
      expect(validateTranslations(locale.code, await loadTranslations(locale.code), english, true).missing).toEqual([]);
    }
    expect(await loadTranslations("zh-Hans-CN")).toEqual(readLocalePack("zh-CN"));
    expect(await loadTranslations("ru_RU.UTF-8")).toEqual(readLocalePack("ru"));
    expect(await loadTranslations("../../path")).toEqual(english);
  });

  test("request telemetry keeps the scheduler's routing reasons even without a UI label", () => {
    const source = readFileSync(new URL("../../../../../crates/relay-core/src/scheduler/selection/snapshot.rs", import.meta.url), "utf8");
    const body = source.match(/pub enum SelectionReason \{([^}]+)\}/s)?.[1];
    expect(body).toBeDefined();
    const reasons = [...body!.matchAll(/^\s*(\w+),\s*$/gm)]
      .map(([, variant]) => variant.replace(/[A-Z]/g, (letter, offset) => `${offset ? "_" : ""}${letter.toLowerCase()}`))
      .sort();
    expect(reasons.length).toBeGreaterThan(0);
    const types = readFileSync(new URL("../../../src/features/relay/api/types/usage.ts", import.meta.url), "utf8");
    const union = types.match(/type RoutingDiagnostics = \{\s*reason: ([^;]+);/)?.[1] ?? "";
    expect([...union.matchAll(/"(\w+)"/g)].map(([, name]) => name).sort()).toEqual(reasons);
  });

  test("preserves scripts, regions and canonical OS spelling", () => {
    const available = [definition("en", []), definition("pt"), definition("pt-BR", ["pt"]), definition("zh-Hans"), definition("zh-Hant"), definition("sr-Latn")];
    expect(canonicalLocale("pt_BR.UTF-8")).toBe("pt-BR");
    expect(resolveLanguage("pt-BR", available)).toBe("pt-BR");
    expect(resolveLanguage("pt-PT", available)).toBe("pt");
    expect(resolveLanguage("zh-Hant-TW", available)).toBe("zh-Hant");
    expect(resolveLanguage("zh-Hans", available)).toBe("zh-Hans");
    expect(resolveLanguage("sr-Latn-RS", available)).toBe("sr-Latn");
    expect(resolveLanguage("zh", available)).toBe("en");
    expect(resolveLanguage("../../path", available)).toBe("en");
    expect(languageChain("pt-BR", available)).toEqual(["pt-BR", "pt", "en"]);
  });

  test("Simplified Chinese accepts its OS spellings without claiming Traditional Chinese", () => {
    for (const code of ["zh_CN.UTF-8", "zh-SG", "zh-Hans-CN"]) {
      expect(languageChain(code)).toEqual(["zh-CN", "en"]);
    }
    for (const code of ["zh-Hant", "zh-Hant-TW", "zh-TW", "zh-HK"]) {
      expect(resolveLanguage(code)).not.toBe("zh-CN");
    }
  });

  test("150+ metadata records do not load their dictionaries", async () => {
    const available = [definition("en", []), ...Array.from({ length: 160 }, (_, index) => definition(`en-x-test-${index}`))];
    validateRegistry(available);
    const reads: string[] = [];
    const engine = createInstance();
    const controller = createLanguageController(engine, async code => { reads.push(code); return { example: code }; }, available);
    await controller.initialize("en-x-test-159");
    expect(reads.sort()).toEqual(["en", "en-x-test-159"]);
    for (let index = 0; index < 10; index++) await controller.change(`en-x-test-${index}`, false);
    expect(available.filter(locale => engine.hasResourceBundle(locale.code, "translation")).length).toBeLessThanOrEqual(4);
  });

  test("latest selection wins even if an earlier dictionary finishes last", async () => {
    let release!: () => void;
    const wait = new Promise<void>(resolve => { release = resolve; });
    const engine = createInstance();
    const controller = createLanguageController(engine, async code => { if (code === "ru") await wait; return { example: code }; });
    await controller.initialize("en");
    const slow = controller.change("ru", false);
    await controller.change("en", false);
    release();
    expect(await slow).toBe(false);
    expect(engine.language).toBe("en");
  });

  test("a late OS answer updates the automatic option but never overrides a manual choice in flight", async () => {
    let finish!: () => void;
    const wait = new Promise<void>(resolve => { finish = resolve; });
    const engine = createInstance();
    const controller = createLanguageController(engine, async code => {
      if (code === "ru") await wait;
      return { example: code };
    });
    await controller.initialize("en-US");
    const manual = controller.change("ru");
    await controller.updateSystem("zh-Hans-CN");
    finish();
    expect(await manual).toBe(true);
    expect(engine.language).toBe("ru");
    expect(controller.snapshot()).toMatchObject({ system: "zh-CN", selection: "ru", pending: false });
    await controller.change("system");
    expect(engine.language).toBe("zh-CN");
    await controller.updateSystem("ru-RU");
    expect(engine.language).toBe("ru");
    expect(controller.snapshot().selection).toBe("system");
  });

  test("a failed change to system keeps the working manual selection and can be retried", async () => {
    const engine = createInstance();
    let fail = true;
    const controller = createLanguageController(engine, async code => {
      if (code === "zh-CN" && fail) throw new Error("missing translation");
      return { example: code };
    });
    await controller.initialize("zh-SG", "ru");
    await expect(controller.change("system")).rejects.toThrow("missing translation");
    expect(engine.language).toBe("ru");
    expect(controller.snapshot()).toMatchObject({ selection: "ru", failed: true, pending: false });
    fail = false;
    await controller.change("system");
    expect(engine.language).toBe("zh-CN");
    expect(controller.snapshot()).toMatchObject({ selection: "system", failed: false });
  });

  test("missing keys fall back, failed loads retain current language and retry", async () => {
    let failures = 1;
    const engine = createInstance();
    const controller = createLanguageController(engine, async code => {
      if (code === "ru" && failures-- > 0) throw new Error("synthetic failed chunk");
      return code === "en" ? { example: "English", fallback: "Available" } : { example: "Русский" };
    });
    await controller.initialize("en");
    await expect(controller.change("ru", false)).rejects.toThrow("synthetic");
    expect(engine.language).toBe("en");
    await controller.change("ru", false);
    expect(engine.t("example")).toBe("Русский");
    expect(engine.t("fallback")).toBe("Available");
  });

  test("invalid dictionaries and fallback cycles fail the quality gate", () => {
    expect(() => validateTranslations("ru", { name: "Привет {{other}}" }, { name: "Hi {{name}}" }, false)).toThrow("interpolation");
    expect(() => validateTranslations("en", { missing: "value" }, { name: "name" }, false)).toThrow("unknown key");
    expect(() => flattenTranslations({ empty: "" })).toThrow("Empty");
    expect(() => validateRegistry([definition("en", ["ru"]), definition("ru", ["en"])])).toThrow("Cyclic");
  });

  test("unavailable preference storage does not block initialization or selection", async () => {
    const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem() { throw new Error("synthetic denial"); }, setItem() { throw new Error("synthetic denial"); } } });
    try {
      expect(readLanguagePreference()).toBeNull();
      const engine = createInstance();
      const controller = createLanguageController(engine, async code => ({ example: code }));
      await controller.initialize("en");
      expect(await controller.change("ru")).toBe(true);
      expect(engine.language).toBe("ru");
    } finally {
      if (previous) Object.defineProperty(globalThis, "localStorage", previous);
      else Reflect.deleteProperty(globalThis, "localStorage");
    }
  });

  test("a failed selected startup dictionary uses the English recovery UI", async () => {
    const engine = createInstance();
    const controller = createLanguageController(engine, async code => {
      if (code === "ru") throw new Error("synthetic missing chunk");
      return { example: "English" };
    });
    await controller.initialize("ru");
    expect(engine.language).toBe("en");
    expect(engine.t("example")).toBe("English");
  });

  test("native language synchronization recovers after a failed preference write", async () => {
    const applied: string[] = [];
    await expect(synchronizeNativeLanguage(async () => {
      applied.push("ru");
      throw new Error("synthetic preference write failure");
    })).rejects.toThrow("preference write failure");
    await synchronizeNativeLanguage(async () => { applied.push("en"); });
    expect(applied).toEqual(["ru", "en"]);
  });
});
