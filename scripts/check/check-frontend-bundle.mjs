import { gzipSync } from "node:zlib";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { startupAssets } from "./frontend-bundle-assets.mjs";

const distDirectory = resolve(import.meta.dirname, "../../desktop/frontend/dist");
const indexPath = join(distDirectory, "index.html");
const limits = {
  initialJavaScript: 150 * 1024,
  initialCss: 40 * 1024,
  // Includes lazy integration settings and debug context diagnostics.
  applicationAssets: 375 * 1024,
  totalAssets: (375 + 8 * 1024) * 1024,
  languagePack: 40 * 1024,
  allLanguagePacks: 8 * 1024 * 1024,
  helpDocument: 40 * 1024,
  helpDocuments: 8 * 1024 * 1024,
};

function gzipSize(path) {
  return gzipSync(readFileSync(path), { level: 9 }).byteLength;
}

function assetPath(url) {
  const pathname = new URL(url, "https://bundle-check.invalid").pathname;
  const path = resolve(distDirectory, `.${decodeURIComponent(pathname)}`);
  if (relative(distDirectory, path).startsWith("..")) throw new Error(`Asset escapes dist: ${url}`);
  return path;
}

function collectAssets(directory) {
  return readdirSync(directory).flatMap((entry) => {
    const path = join(directory, entry);
    return statSync(path).isDirectory() ? collectAssets(path) : /\.(?:js|css)$/.test(path) ? [path] : [];
  });
}

function attribute(tag, name) {
  return tag.match(new RegExp(`\\b${name}=["']([^"']+)["']`, "i"))?.[1];
}

const html = readFileSync(indexPath, "utf8");
const tags = html.match(/<(?:script|link)\b[^>]*>/gi) ?? [];
const htmlAssets = tags.flatMap((tag) => {
  const isScript = /^<script\b/i.test(tag);
  const isPreload = /^<link\b/i.test(tag) && /\brel=["'][^"']*\bmodulepreload\b[^"']*["']/i.test(tag);
  const isStylesheet = /^<link\b/i.test(tag) && /\brel=["'][^"']*\bstylesheet\b[^"']*["']/i.test(tag);
  const url = attribute(tag, isScript ? "src" : "href");
  return (isScript || isPreload || isStylesheet) && url ? [assetPath(url)] : [];
});
const manifest = JSON.parse(readFileSync(join(distDirectory, ".vite/manifest.json"), "utf8"));
const initialAssets = [...new Set([...htmlAssets, ...startupAssets(manifest).map((file) => assetPath(`/${file}`))])];

const initialJavaScript = initialAssets.filter((path) => path.endsWith(".js"));
const initialCss = initialAssets.filter((path) => path.endsWith(".css"));
const allAssets = collectAssets(distDirectory);
const registry = JSON.parse(readFileSync(new URL("../../desktop/frontend/src/i18n/registry.json", import.meta.url), "utf8"));
const languageAssets = registry.map(locale => {
  const entry = manifest[`src/i18n/locales/${locale.code}.json`];
  if (!entry?.isDynamicEntry || entry.imports?.length) throw new Error(`Expected a standalone lazy language pack: ${locale.code}`);
  return assetPath(`/${entry.file}`);
});
const languageFiles = new Set(languageAssets);
if (languageFiles.size !== registry.length) throw new Error("Each language must have its own pack");
if (initialAssets.some(file => languageFiles.has(file))) throw new Error("Language packs must remain lazy, outside the shared startup graph");
const helpDocuments = readdirSync(join(distDirectory, "assets"))
  .filter((file) => /^README-.*\.md$/.test(file))
  .map((file) => join(distDirectory, "assets", file));
if (helpDocuments.length < new Set(registry.map(locale => locale.helpLocale)).size) throw new Error("Registered local Help assets are missing");
if (!initialJavaScript.length) throw new Error("Production entry script is missing from index.html");
const measurements = {
  initialJavaScript: initialJavaScript.reduce((total, path) => total + gzipSize(path), 0),
  initialCss: initialCss.reduce((total, path) => total + gzipSize(path), 0),
  applicationAssets: allAssets.filter(path => !languageFiles.has(path)).reduce((total, path) => total + gzipSize(path), 0),
  totalAssets: allAssets.reduce((total, path) => total + gzipSize(path), 0),
  languagePack: Math.max(...languageAssets.map(gzipSize)),
  allLanguagePacks: languageAssets.reduce((total, path) => total + gzipSize(path), 0),
  helpDocument: Math.max(...helpDocuments.map(gzipSize)),
  helpDocuments: helpDocuments.reduce((total, path) => total + gzipSize(path), 0),
};

const exceeded = [];
for (const [name, value] of Object.entries(measurements)) {
  const limit = limits[name];
  const difference = Math.abs(limit - value);
  console.log(`${name}: ${(value / 1024).toFixed(1)} KiB gzip (limit ${(limit / 1024).toFixed(1)} KiB; ${difference} bytes ${value > limit ? "over" : "remaining"})`);
  if (value > limit) exceeded.push(name);
}
if (exceeded.length) {
  console.error(`[bundle] Gzip limits exceeded: ${exceeded.join(", ")}. Reduce the affected output before building the native app.`);
  process.exitCode = 1;
}
