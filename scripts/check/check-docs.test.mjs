import { afterEach, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { checkDocumentation, inspectMarkdown, listDocuments } from "./check-docs.mjs";

const temporaryRoots = [];
function fixture(files) {
  const root = mkdtempSync(join(tmpdir(), "relay-docs-test-"));
  temporaryRoots.push(root);
  for (const [path, content] of Object.entries(files)) {
    const target = join(root, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, content);
  }
  return root;
}
afterEach(() => {
  for (const root of temporaryRoots.splice(0)) rmSync(root, { recursive: true, force: true });
});
const check = (root, files, required = []) => checkDocumentation(root, { files, required });

describe("Markdown structure", () => {
  test("parses inline, reference, image and HTML links with parentheses, titles and entities", () => {
    const result = inspectMarkdown([
      '[one](guide(a).md#hello "A title")', '[two][target]', '[target]: <space file.md>',
      '![image](image.png)', '<a href="guide.md?x=1&amp;y=2" id="manual">link</a>',
      '<img src="image.png">',
    ].join("\n\n"));
    expect(result.links.map((link) => link.url)).toEqual([
      "guide(a).md#hello", "space file.md", "image.png", "guide.md?x=1&y=2", "image.png",
    ]);
    expect(result.anchors.has("manual")).toBe(true);
  });

  test("ignores code, escaped examples and commented-out links", () => {
    const source = [
      '```md', '[bad](missing.md)', '```', '~~~', '[bad](missing.md)', '~~~',
      '', '    [bad](missing.md)', '', '`[bad](missing.md)`',
      '\\[bad](missing.md)', '<!-- <a href="missing.md">hidden</a> -->',
    ].join("\n");
    expect(inspectMarkdown(source).links).toEqual([]);
  });

  test("does not mistake data attributes or quoted prose for HTML destinations", () => {
    const result = inspectMarkdown('<img alt="a > b; href=not-a-link" data-src="not-a-link.png" src="image.png">');
    expect(result.links.map((link) => link.url)).toEqual(['image.png']);
  });

  test("supports formatted and Unicode headings, setext headings and duplicate slugs", () => {
    const result = inspectMarkdown([
      '# **Привет** `API`', '## Excel / Basis Points', '## repeat', '## repeat-1',
      '## repeat', '', 'Setext heading', '--------------',
    ].join("\n"));
    expect([...result.anchors]).toEqual([
      "привет-api", "excel--basis-points", "repeat", "repeat-1", "repeat-2", "setext-heading",
    ]);
  });
});

describe("local documentation links", () => {
  test("resolves relative/root links, query strings, encoded spaces and anchors", () => {
    const root = fixture({
      'README.md': '[guide](docs/space%20file.md?view=1#%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82)\n![img](image.png)',
      'docs/space file.md': '# Привет\n[home](/README.md)\n[here](#привет)',
      'image.png': 'synthetic image fixture',
    });
    const result = check(root, ['README.md', 'docs/space file.md']);
    expect(result.errors).toEqual([]);
    expect(result.links).toBe(4);
    expect(result.anchors).toBe(2);
  });

  test("reports missing files and anchors with the source line", () => {
    const root = fixture({ 'README.md': '# Home\n[bad](absent.md)\n[bad](#absent)' });
    const result = check(root, ['README.md']);
    expect(result.errors).toHaveLength(2);
    expect(result.errors[0]).toContain('README.md:2: absent.md');
    expect(result.errors[1]).toContain('README.md:3: #absent');
  });

  test("rejects filename case mismatches on every platform", () => {
    const root = fixture({ 'README.md': '[bad](guide.md)', 'Guide.md': '# Guide' });
    expect(check(root, ['README.md']).errors[0]).toContain('wrong filename case');
  });

  test("limits the optional parent link to the workspace instruction link", () => {
    const root = fixture({ 'AGENTS.md': '[workspace](../AGENTS.md)', 'README.md': '[bad](../AGENTS.md)' });
    const result = check(root, ['AGENTS.md', 'README.md']);
    expect(result.optionalWorkspace).toBe(1);
    expect(result.errors).toHaveLength(1);
    expect(result.errors[0]).toContain('target leaves the repository');
  });

  test("does not fetch external URLs or require a live network", () => {
    const root = fixture({ 'README.md': '[web](https://example.invalid/x)\n[mail](mailto:example@example.invalid)' });
    const result = check(root, ['README.md']);
    expect(result.errors).toEqual([]);
    expect(result.external).toBe(2);
    expect(result.links).toBe(0);
  });

  test("rejects malformed encoding and nonexistent nested paths without throwing", () => {
    const root = fixture({ 'README.md': '[bad](bad%ZZ.md)\n[bad](absent/sub/file.md)' });
    expect(check(root, ['README.md']).errors).toHaveLength(2);
  });

  test("requires owned entry documents and a nonempty inventory", () => {
    const root = fixture({ 'README.md': '# Home' });
    expect(check(root, ['README.md'], ['README.md', 'AGENTS.md']).errors[0]).toContain('AGENTS.md: required document missing');
    expect(check(root, []).errors).toEqual(['No owned Markdown documents found.']);
  });

  test("keeps the architecture map and new chapters reachable from the docs index", () => {
    const files = {
      'docs/README.md': '[map](architecture/README.md#code)\n[plans](roadmaps/README.md)\n[server](../hosted/server/README.md)',
      'hosted/server/README.md': '# Server',
      'docs/architecture/README.md': '# Code\n[core](core.md)\n[plans](../roadmaps/README.md)\n[plan](../roadmaps/plan.md#next)',
      'docs/architecture/core.md': '# Core',
      'docs/roadmaps/README.md': '[plan](plan.md#next)',
      'docs/roadmaps/plan.md': '# Next',
    };
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([]);
    files['docs/README.md'] = '`[map](architecture/README.md)`\n[plans](roadmaps/README.md)\n[server](../hosted/server/README.md)';
    files['docs/architecture/new.md'] = '# New chapter';
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([
      'docs/README.md: missing navigation link to docs/architecture/README.md',
      'docs/architecture/README.md: missing navigation link to docs/architecture/new.md',
    ]);
  });

  test("requires the roadmap index to reach both products even when the architecture map links them", () => {
    const files = {
      "docs/README.md": "[map](architecture/README.md)\n[server](../hosted/server/README.md)",
      "hosted/server/README.md": "# Server",
      "docs/architecture/README.md": "[plans](../roadmaps/README.md)\n[desktop](../roadmaps/DESKTOP.md)\n[hosted](../roadmaps/HOSTED.md)",
      "docs/roadmaps/README.md": "[desktop](DESKTOP.md#delivery-focus)",
      "docs/roadmaps/DESKTOP.md": "# Delivery focus",
      "docs/roadmaps/HOSTED.md": "# Engineering priorities",
    };
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([
      "docs/README.md: missing navigation link to docs/roadmaps/README.md",
      "docs/roadmaps/README.md: missing navigation link to docs/roadmaps/HOSTED.md",
    ]);
    files["docs/README.md"] += "\n[plans](roadmaps/README.md)";
    files["docs/roadmaps/README.md"] += "\n[hosted](HOSTED.md#engineering-priorities)";
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([]);
  });

  test("requires a path from the docs index through the server guide to each sibling chapter", () => {
    const files = {
      'docs/README.md': '[map](architecture/README.md)\n[plans](roadmaps/README.md)\n[server](../hosted/server/README.md#install)',
      'docs/architecture/README.md': '# Architecture\n[plans](../roadmaps/README.md)',
      'docs/roadmaps/README.md': '# Plans',
      'hosted/server/README.md': '# Install\n[checks](VERIFICATION.md#verify)',
      'hosted/server/VERIFICATION.md': '# Verify',
      'hosted/server/tests/README.md': '# Fixtures',
    };
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([]);
    files['docs/README.md'] = '[map](architecture/README.md)\n[plans](roadmaps/README.md)';
    files['hosted/server/NEW.md'] = '# New';
    expect(check(fixture(files), Object.keys(files)).errors).toEqual([
      'docs/README.md: missing navigation link to hosted/server/README.md',
      'hosted/server/README.md: missing navigation link to hosted/server/NEW.md',
    ]);
  });

  test("checks Hosted example references and links to surface briefs against the design guide", () => {
    const guide = "hosted/web/DESIGN.md";
    const example = "hosted/web/.impeccable/design.json";
    const surface = "hosted/web/.impeccable/surfaces/home.md";
    const tokens = "---\ncolors: { pine: '#123456' }\ntypography: { body: {} }\ncomponents: { hero: {} }\n---\n";
    const metadata = {
      extensions: { colorMeta: { pine: { canonical: "#123456" } }, typographyMeta: { body: {} } },
      components: [{ refersTo: "hero" }],
    };
    const files = {
      [guide]: `${tokens}# Design\n[Home](.impeccable/surfaces/home.md)`,
      [surface]: "# Home",
      [example]: JSON.stringify(metadata),
    };
    expect(check(fixture(files), [guide, surface]).errors).toEqual([]);
    files[guide] = tokens.replaceAll("\n", "\r\n") + "# Design";
    metadata.extensions.colorMeta.pine.canonical = "#abcdef";
    metadata.extensions.typographyMeta = { retired: {} };
    metadata.components[0].refersTo = "retired-panel";
    files[example] = JSON.stringify(metadata);
    expect(check(fixture(files), [guide, surface]).errors).toEqual([
      `${example}: unknown typography.retired`,
      `${example}: pine differs from ${guide}`,
      `${example}: unknown component retired-panel`,
      `${guide}: missing navigation link to ${surface}`,
    ]);
  });

  test("reports a missing or unreadable design companion without dropping Markdown errors", () => {
    const guide = "hosted/web/DESIGN.md";
    const example = "hosted/web/.impeccable/design.json";
    const files = { [guide]: "---\ncolors: {}\n---\n[missing](gone.md)" };
    const missing = check(fixture(files), [guide]).errors;
    expect(missing[0]).toContain(`${example}: missing target`);
    expect(missing[1]).toContain("gone.md");
    const invalid = check(fixture({ ...files, [example]: "{" }), [guide]).errors;
    expect(invalid[0]).toBe(`${example}: invalid JSON`);
    expect(invalid[1]).toContain("gone.md");
  });

  test("keeps bookmarks to moved sections usable even without incoming repository links", () => {
    const bookmarks = {
      "docs/architecture/CORE_AND_DESKTOP.md": [
        "CONTINUATIONS.md#continuations-errors-and-redaction",
        "CONNECTION_LIFECYCLE.md#desktop-auth-switches-and-partner-oauth",
      ],
      "docs/architecture/HOSTED_TARGET.md": [
        "HOSTED_ACCOUNTING_TARGET.md#customer-balance-and-provider-expense",
        "HOSTED_CONTRACTS_TARGET.md#implementation-contract-map",
      ],
      "hosted/server/README.md": ["OPERATIONS.md#manage-owner-passkeys", "VERIFICATION.md#verify"],
      "docs/roadmaps/README.md": ["../CONTRIBUTING.md#hand-off-a-result"],
    };
    for (const [guide, targets] of Object.entries(bookmarks)) {
      const { anchors, links } = inspectMarkdown(readFileSync(new URL(`../../${guide}`, import.meta.url), "utf8"));
      for (const target of targets) {
        const anchor = target.split("#")[1];
        expect(anchors.has(anchor), `${guide}#${anchor}`).toBe(true);
        expect(links.some(({ url }) => url === target), `${guide} → ${target}`).toBe(true);
      }
    }
  });

  test("requires the six original paths even when no maintained guide links to them", () => {
    const root = fixture({ "README.md": "# Home" });
    const { errors } = checkDocumentation(root, { files: ["README.md"] });
    for (const path of [
      "docs/project/PLANNING.md", "docs/project/ROADMAP.md", "docs/project/BASIS_POINTS.md",
      "docs/hosted/HOSTED_RELAY_ARCHITECTURE.md", "docs/hosted/HOSTED_RELAY_ROADMAP.md",
      "docs/hosted/HOSTED_RELAY_WEB_DESIGN.md",
    ]) {
      expect(errors.some((error) => error.startsWith(`${path}: required document missing`)), path).toBe(true);
    }
  });

  test("rejects a lost bookmark, a wrong title destination and an unrelated same-name section", () => {
    const map = "docs/project/BASIS_POINTS.md";
    const guide = "docs/architecture/BASIS_POINTS.md";
    const original = readFileSync(new URL(`../../${map}`, import.meta.url), "utf8");
    const run = (text) => check(fixture({
      [map]: text,
      [guide]: readFileSync(new URL(`../../${guide}`, import.meta.url), "utf8"),
      "docs/architecture/Other.md": "# Other\n## HTTP request encoding",
    }), [map]).errors;
    expect(run(original)).toEqual([]);
    expect(run(original.replace(/^## \[HTTP request encoding\].*$/m, ""))[0]).toContain("expected 8 linked bookmarks");
    expect(run(original.replace("BASIS_POINTS.md)", "Other.md)"))[0]).toContain("title must link to");
    expect(run(original.replace("BASIS_POINTS.md#http-request-encoding", "Other.md#http-request-encoding"))[0])
      .toContain("bookmark must link to #http-request-encoding");
  });

  test("checks split chapters and renamed screens against their original headings", () => {
    const map = "docs/hosted/HOSTED_RELAY_WEB_DESIGN.md";
    const guide = "docs/architecture/HOSTED_WEB_TARGET.md";
    const original = readFileSync(new URL(`../../${map}`, import.meta.url), "utf8");
    const chapters = {
      [guide]: readFileSync(new URL(`../../${guide}`, import.meta.url), "utf8") +
        "\n\n[review](Review.md#required-design-review-set)",
      "docs/architecture/Review.md": "# Required design review set",
    };
    const split = original.replace("HOSTED_WEB_TARGET.md#required-design-review-set", "Review.md#required-design-review-set");
    expect(check(fixture({ ...chapters, [map]: split }), [map]).errors).toEqual([]);
    const { linkedHeadings } = inspectMarkdown(original);
    const usage = "ws-20--usage-errors-and-request-timeline";
    const operations = "ws-21--operations-and-service-lifecycle";
    expect(linkedHeadings.get(usage)).toBe("../architecture/HOSTED_WEB_TARGET.md#ws-20--usage-errors-and-request-details");
    expect(linkedHeadings.get(operations)).toBe("../architecture/HOSTED_WEB_TARGET.md#ws-21--readiness-and-service-lifecycle");
    // Both destinations exist, so an ordinary broken-link check would pass.
    const wrong = split.replace(linkedHeadings.get(usage), linkedHeadings.get(operations));
    const errors = check(fixture({ ...chapters, [map]: wrong }), [map]).errors;
    expect(errors).toHaveLength(1);
    expect(errors[0]).toContain(usage);
  });

  test("directs readers to maintained documents, not through bookmark maps", () => {
    const root = fixture({
      "README.md": "[old](/docs/project/%52OADMAP.md#delivery-focus)",
      "docs/project/ROADMAP.md": "# Delivery focus",
    });
    expect(check(root, ["README.md"]).errors).toEqual([
      "README.md:1: /docs/project/%52OADMAP.md#delivery-focus — link directly to the current guide, not docs/project/ROADMAP.md",
    ]);
  });

  test("checks HTML anchors and local image targets", () => {
    const root = fixture({ 'README.md': '<a name="manual"></a>\n\n[ok](#manual)\n<img src="absent.png">' });
    const result = check(root, ['README.md']);
    expect(result.anchors).toBe(1);
    expect(result.errors).toHaveLength(1);
    expect(result.errors[0]).toContain('absent.png');
  });

  test("includes tracked and new documents, but excludes ignored generated files", () => {
    const root = fixture({ '.gitignore': 'generated/\n', 'README.md': '# Home', 'new.md': '# New', 'generated/bad.md': '[bad](missing.md)' });
    execFileSync('git', ['init', '--quiet'], { cwd: root, windowsHide: true });
    execFileSync('git', ['add', '--', 'README.md'], { cwd: root, windowsHide: true });
    expect(listDocuments(root)).toEqual(['README.md', 'new.md']);
    expect(check(root, listDocuments(root)).errors).toEqual([]);
  });
});
