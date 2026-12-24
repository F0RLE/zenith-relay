import { execFileSync } from "node:child_process";
import { repoRoot } from "../lib/rust-env.mjs";

// Keep both sides of a move, even if the file was also edited or deleted.
export function changedFiles(base, cwd = repoRoot()) {
  const git = (...args) => execFileSync("git", args, {
    cwd, encoding: "utf8", stdio: "pipe", maxBuffer: 32 * 1024 * 1024, windowsHide: true,
  });
  const paths = new Set();
  const collect = (...args) => {
    for (const file of git(...args).split("\0")) if (file) paths.add(file);
  };
  const diff = (...args) => collect("diff", "--no-ext-diff", "--no-renames", "--name-only", "-z", ...args, "--");
  if (base) {
    const sha = git("rev-parse", "--verify", "--end-of-options", `${base}^{commit}`).trim();
    diff(`${sha}...HEAD`);
  }
  diff("--cached");
  diff();
  collect("ls-files", "-z", "--others", "--exclude-standard");
  return [...paths];
}

export function changesFor(files) {
  const areas = new Set();
  const add = (...names) => names.forEach(name => areas.add(name));
  for (const file of files) {
    if (file === "docs/architecture/CONNECTION_METHODS.md") add("connectors");
    if (file.startsWith("docs/help/")) add("desktop", "help");
    if (file === "desktop/frontend/src/i18n/registry.json") add("native");
    if (/\.(?:md|markdown)$/i.test(file) || file.startsWith("docs/")) add("docs");
    else if (file.startsWith("shared/frontend/")) add("desktop", "web");
    else if (file.startsWith("desktop/frontend/")) add("desktop");
    else if (file.startsWith("hosted/web/")) {
      add("web");
      if (file.startsWith("hosted/web/.impeccable/")) add("docs");
      if (file.startsWith("hosted/web/src/i18n/messages/")) add("hosted");
    }
    else if (file.startsWith("crates/relay-core/")) add("core", "native", "hosted");
    else if (/^crates\/relay-(hosted-device|vault-envelope)\//.test(file)) add("native", "hosted");
    else if (/^(desktop\/src-tauri|crates\/relay-(windows-[^/]+|webview2))\//.test(file)) add("native");
    else if (file.startsWith("hosted/worker/")) add("worker", "hosted");
    else if (file.startsWith("hosted/server/")) {
      add("hosted");
      if (/\.sql$|\/src\/db[./]|\/tests\/(bootstrap|schema_baseline)[./]/.test(file)) add("database");
      if (file.endsWith(".yaml")) add("web");
    }
    else if (/^scripts\/(check|diagnostics|dev|setup|maintenance)\//.test(file)) add("scripts");
    else add("all"); // Includes build tooling, CI, manifests and unknown inputs.
  }
  return areas;
}
