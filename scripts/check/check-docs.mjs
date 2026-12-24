import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, realpathSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

// Resolve the Markdown parser from the frontend's locked dependencies.
const requireFrontend = createRequire(new URL("../../desktop/frontend/package.json", import.meta.url));
const { unified } = await import(pathToFileURL(requireFrontend.resolve("unified")).href);
const { default: remarkParse } = await import(pathToFileURL(requireFrontend.resolve("remark-parse")).href);
const parser = unified().use(remarkParse);
const markdownFile = /\.(?:md|markdown)$/i;
const architectureMap = "docs/architecture/README.md";
const roadmapIndex = "docs/roadmaps/README.md";
const serverGuide = "hosted/server/README.md";
const webDesign = "hosted/web/DESIGN.md";
const designExamples = "hosted/web/.impeccable/design.json";
// Published entry points, including their original title and bookmark count.
// The maps themselves keep the heading text; CI needs no Git history.
const bookmarkMaps = new Map([
  ["docs/project/PLANNING.md", { guide: "../architecture/CORE_AND_DESKTOP.md", title: "zenith-relay-architecture", count: 39 }],
  ["docs/project/ROADMAP.md", { guide: "../roadmaps/DESKTOP.md", title: "zenith-relay-roadmap", count: 13 }],
  ["docs/project/BASIS_POINTS.md", { guide: "../architecture/BASIS_POINTS.md", title: "excel--basis-points", count: 8 }],
  ["docs/hosted/HOSTED_RELAY_ARCHITECTURE.md", { guide: "../architecture/HOSTED_TARGET.md", title: "hosted-relay-architecture", count: 99 }],
  ["docs/hosted/HOSTED_RELAY_ROADMAP.md", { guide: "../roadmaps/HOSTED.md", title: "hosted-relay-roadmap", count: 32 }],
  ["docs/hosted/HOSTED_RELAY_WEB_DESIGN.md", { guide: "../architecture/HOSTED_WEB_TARGET.md", title: "hosted-relay-web-design", count: 53 }],
]);
const renamedSections = new Map([
  ["ws-20--usage-errors-and-request-timeline", "ws-20--usage-errors-and-request-details"],
  ["ws-21--operations-and-service-lifecycle", "ws-21--readiness-and-service-lifecycle"],
]);
const requiredDocuments = [
  "README.md", "AGENTS.md", "docs/CONTRIBUTING.md", "LICENSE",
  "docs/CONTRIBUTOR_LICENSE_AGREEMENT.md", ".github/PULL_REQUEST_TEMPLATE.md", ".github/SECURITY.md",
  "docs/README.md", architectureMap, ...bookmarkMaps.keys(),
  ...[
    "CORE_AND_DESKTOP", "APPLICATIONS", "BASIS_POINTS", "CONNECTION_LIFECYCLE", "CONNECTION_METHODS",
    "CONNECTION_TRANSFERS", "CONTINUATIONS", "PROTOCOLS", "ROUTING", "SUBSCRIPTION_USE", "USAGE",
    "HOSTED_INGRESS", "HOSTED_TARGET", "HOSTED_ACCOUNTING_TARGET", "HOSTED_CONTRACTS_TARGET",
    "HOSTED_DEPLOYMENT_TARGET", "HOSTED_WEB_TARGET",
  ].map((name) => `docs/architecture/${name}.md`),
  roadmapIndex, "docs/roadmaps/DESKTOP.md", "docs/roadmaps/HOSTED.md",
  "docs/help/en/README.md", "docs/help/ru/README.md", "docs/help/zh-CN/README.md",
  "docs/releases/CHANGELOG.md", "docs/releases/CHANGELOG.ru.md",
  "crates/relay-core/catalog/README.md", serverGuide,
  "hosted/server/OPERATIONS.md", "hosted/server/SUPPLY.md", "hosted/server/EXECUTION.md", "hosted/server/VERIFICATION.md",
  "hosted/web/README.md", "hosted/web/README.ru.md", "hosted/web/PRODUCT.md", webDesign,
];

function plainText(node) {
  if (node.type === "html") return "";
  if (node.type === "image") return node.alt ?? "";
  return node.children?.map(plainText).join("") ?? node.value ?? "";
}

function htmlEntities(value) {
  const named = { amp: "&", quot: '"', apos: "'", lt: "<", gt: ">" };
  return value.replace(/&(#x[\da-f]+|#\d+|amp|quot|apos|lt|gt);/gi, (original, entity) => {
    if (!entity.startsWith("#")) return named[entity.toLowerCase()];
    const hex = entity[1].toLowerCase() === "x";
    const number = Number.parseInt(entity.slice(hex ? 2 : 1), hex ? 16 : 10);
    return number > 0 && number <= 0x10ffff ? String.fromCodePoint(number) : original;
  });
}

export function inspectMarkdown(text) {
  const links = [];
  const anchors = new Set();
  const headingIds = new Set();
  const linkedHeadings = new Map();
  function visit(node) {
    if (node.type === "heading") {
      const base = plainText(node).toLowerCase().replace(/[^\p{L}\p{N}\p{M}_\- ]/gu, "").replaceAll(" ", "-");
      let id = base;
      for (let index = 1; headingIds.has(id); index++) id = `${base}-${index}`;
      headingIds.add(id);
      anchors.add(id);
      if (node.children.length === 1 && node.children[0].type === "link") {
        linkedHeadings.set(id, node.children[0].url);
      }
    }
    // Definitions cover full, collapsed and shortcut reference links without
    // misreading literal brackets, task checkboxes or code as references.
    if (["link", "image", "definition"].includes(node.type)) {
      links.push({ url: node.url, line: node.position.start.line });
    }
    if (node.type === "html") {
      const html = node.value.replace(/<!--[^]*?(?:-->|$)/g, (match) => match.replace(/[^\n]/g, " "));
      for (const tag of html.matchAll(/<([a-z][\w:-]*)\b(?:"[^"]*"|'[^']*'|[^'">])*>/gi)) {
        for (const attribute of tag[0].matchAll(/\s+([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/gi)) {
          const name = attribute[1].toLowerCase();
          if (!["href", "src", "id", "name"].includes(name) || attribute.slice(2).every((value) => value === undefined)) continue;
          const value = htmlEntities(attribute[2] ?? attribute[3] ?? attribute[4]);
          if (name === "id" || (name === "name" && tag[1].toLowerCase() === "a")) anchors.add(value);
          if (name === "href" || name === "src") {
            links.push({ url: value, line: node.position.start.line + html.slice(0, tag.index).split("\n").length - 1 });
          }
        }
      }
    }
    for (const child of node.children ?? []) visit(child);
  }
  visit(parser.parse(text));
  return { links, anchors, linkedHeadings };
}

export function listDocuments(root) {
  const result = spawnSync("git", ["ls-files", "--cached", "--others", "--exclude-standard", "-z"], {
    cwd: root, encoding: "utf8", windowsHide: true,
  });
  if (result.error || result.status !== 0) throw new Error(`Cannot list repository documentation: ${result.error?.message ?? result.stderr}`);
  return [...new Set(result.stdout.split("\0"))]
    .filter((path) => markdownFile.test(path) && existsSync(resolve(root, path)))
    .sort();
}

function outsideRoot(root, path) {
  const local = relative(root, path);
  return local === ".." || local.startsWith(`..${sep}`) || isAbsolute(local);
}

// DESIGN.md declares the tokens. The companion file describes them and
// illustrates selected components; it must not introduce a second catalog.
function checkDesignExamples(markdown, json, errors) {
  const header = /^---\r?\n([\s\S]*?)\r?\n---[ \t]*\r?$/m.exec(markdown);
  if (!header || header.index !== 0) {
    errors.push(`${webDesign}: missing design token front matter`);
    return;
  }
  let tokens, examples;
  try { tokens = Bun.YAML.parse(header[1]); }
  catch { errors.push(`${webDesign}: invalid design token YAML`); return; }
  try { examples = JSON.parse(json); }
  catch { errors.push(`${designExamples}: invalid JSON`); return; }
  const { colorMeta, typographyMeta } = examples?.extensions ?? {};
  if (!tokens?.colors || !tokens.typography || !tokens.components) {
    errors.push(`${webDesign}: expected colors, typography and components`);
    return;
  }
  if (!colorMeta || !typographyMeta || !Array.isArray(examples.components)) {
    errors.push(`${designExamples}: expected colorMeta, typographyMeta and component examples`);
    return;
  }
  for (const [kind, metadata] of [["colors", colorMeta], ["typography", typographyMeta]]) {
    for (const name of Object.keys(metadata)) {
      if (!Object.hasOwn(tokens[kind], name)) errors.push(`${designExamples}: unknown ${kind}.${name}`);
    }
  }
  for (const [name, color] of Object.entries(colorMeta)) {
    if (Object.hasOwn(tokens.colors, name) && color?.canonical !== tokens.colors[name]) {
      errors.push(`${designExamples}: ${name} differs from ${webDesign}`);
    }
  }
  for (const example of examples.components) {
    if (!Object.hasOwn(tokens.components, example?.refersTo)) {
      errors.push(`${designExamples}: unknown component ${example?.refersTo}`);
    }
  }
}

export function checkDocumentation(root, { files = listDocuments(root), required = requiredDocuments } = {}) {
  root = realpathSync(root);
  const errors = [];
  const documents = new Map();
  const directories = new Map();
  const counts = { documents: files.length, links: 0, anchors: 0, external: 0, optionalWorkspace: 0 };
  const document = (path) => {
    if (!documents.has(path)) documents.set(path, inspectMarkdown(readFileSync(path, "utf8")));
    return documents.get(path);
  };
  function localTarget(path) {
    if (outsideRoot(root, path)) return "target leaves the repository";
    // Check spelling on Windows too: a case-only typo must not pass locally
    // and fail when the same link is published or checked on Linux.
    let parent = root;
    for (const part of relative(root, path).split(sep).filter(Boolean)) {
      if (!directories.has(parent)) directories.set(parent, readdirSync(parent));
      if (!directories.get(parent).includes(part)) return "missing target or wrong filename case";
      parent = resolve(parent, part);
      if (outsideRoot(root, realpathSync(parent))) return "symlink target leaves the repository";
      if (parent !== path && !statSync(parent).isDirectory()) return "target parent is not a directory";
    }
    return undefined;
  }
  function checkBookmarks(file, source, { guide, title, count }) {
    const { linkedHeadings, anchors } = document(source);
    if (linkedHeadings.size !== count || anchors.size !== count) {
      errors.push(`${file}: expected ${count} linked bookmarks, found ${linkedHeadings.size} linked / ${anchors.size} total`);
    }
    if (linkedHeadings.get(title) !== guide) errors.push(`${file}#${title}: title must link to ${guide}`);
    const owner = resolve(dirname(source), guide);
    if (localTarget(owner) || !statSync(owner).isFile()) return; // Reported by the ordinary link check.
    // A split chapter must be linked from the guide, not just have a
    // coincidentally matching heading in an unrelated document.
    const folder = guide.slice(0, guide.lastIndexOf("/") + 1);
    const chapters = new Set(document(owner).links
      .filter(({ url }) => /^[^/#:]+\.md#/.test(url))
      .map(({ url }) => folder + url));
    for (const [id, url] of linkedHeadings) {
      if (id === title) continue;
      const fragment = `#${renamedSections.get(id) ?? id}`;
      if (url !== guide + fragment && !(chapters.has(url) && url.endsWith(fragment))) {
        errors.push(`${file}#${id}: bookmark must link to ${fragment} in ${guide} or its chapter`);
      }
    }
  }
  for (const path of required) {
    const target = resolve(root, path);
    const problem = localTarget(target);
    if (problem || !statSync(target).isFile()) errors.push(`${path}: required document missing (${problem ?? "not a file"})`);
  }
  if (!files.length) errors.push("No owned Markdown documents found.");
  // Check discoverability as well as broken destinations. Include new chapters
  // from the same inventory rather than maintaining a second list of titles.
  const chapters = (index, pattern) => new Set(files.filter((file) => file !== index && pattern.test(file)));
  const navigation = new Map([
    ["docs/README.md", new Set([architectureMap, roadmapIndex, serverGuide])],
    [architectureMap, chapters(architectureMap, /^docs\/(?:architecture|roadmaps)\/[^/]+$/)],
    [roadmapIndex, chapters(roadmapIndex, /^docs\/roadmaps\/[^/]+$/)],
    [serverGuide, chapters(serverGuide, /^hosted\/server\/[^/]+$/)],
    [webDesign, chapters(webDesign, /^hosted\/web\/\.impeccable\/surfaces\/[^/]+$/)],
  ]);
  for (const file of files) {
    const source = resolve(root, file);
    const sourceProblem = localTarget(source);
    if (sourceProblem) { errors.push(`${file}: ${sourceProblem}`); continue; }
    const unlinked = navigation.get(file);
    if (bookmarkMaps.has(file)) checkBookmarks(file, source, bookmarkMaps.get(file));
    if (file === webDesign) {
      const examples = resolve(root, designExamples);
      const problem = localTarget(examples);
      if (problem || !statSync(examples).isFile()) errors.push(`${designExamples}: ${problem ?? "not a file"}`);
      else checkDesignExamples(readFileSync(source, "utf8"), readFileSync(examples, "utf8"), errors);
    }
    for (const { url, line } of document(source).links) {
      if (/^[a-z][a-z\d+.-]*:/i.test(url) || url.startsWith("//")) { counts.external++; continue; }
      // Workspace guidance is explicitly optional in AGENTS.md. Do not require
      // a parent checkout in CI, or silently exempt other escaping links.
      if (file === "AGENTS.md" && url === "../AGENTS.md") { counts.optionalWorkspace++; continue; }
      counts.links++;
      const fail = (message) => errors.push(`${file}:${line}: ${url} — ${message}`);
      let path;
      let fragment;
      try {
        const hash = url.indexOf("#");
        path = decodeURIComponent((hash < 0 ? url : url.slice(0, hash)).split("?")[0]);
        fragment = hash < 0 ? "" : decodeURIComponent(url.slice(hash + 1));
      } catch { fail("invalid percent encoding"); continue; }
      if (path.includes("\\") || path.includes("\0")) { fail("use a repository URL path with forward slashes"); continue; }
      const target = path ? resolve(path.startsWith("/") ? root : dirname(source), path.replace(/^\/+/, "")) : source;
      const problem = localTarget(target);
      if (problem) { fail(problem); continue; }
      const destination = relative(root, target).split(sep).join("/");
      if (bookmarkMaps.has(destination)) fail(`link directly to the current guide, not ${destination}`);
      unlinked?.delete(destination);
      if (fragment && markdownFile.test(target) && statSync(target).isFile()) {
        counts.anchors++;
        if (!document(target).anchors.has(fragment)) fail("missing heading or explicit HTML anchor");
      }
    }
    for (const missing of unlinked ?? []) errors.push(`${file}: missing navigation link to ${missing}`);
  }
  return { ...counts, errors };
}

if (import.meta.main) {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  try {
    const result = checkDocumentation(root);
    for (const error of result.errors) console.error(error);
    console.log(`Documentation: ${result.documents} files, ${result.links} local links, ${result.anchors} anchors; ${result.errors.length} errors. External URLs are not fetched; ${result.optionalWorkspace} optional workspace link(s) skipped.`);
    if (result.errors.length) process.exitCode = 1;
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
