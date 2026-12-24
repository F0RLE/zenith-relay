import { readFileSync } from "node:fs";
import { basename, resolve } from "node:path";

function localePath(directory, code) {
  if (!/^[a-zA-Z0-9-]+$/.test(code)) throw new Error(`Invalid locale: ${code}`);
  return resolve(import.meta.dirname, directory, `${code}.json`);
}

export function readSharedSections(code, watch) {
  const common = localePath("../../../shared/frontend/i18n", code);
  let shared;
  try {
    shared = JSON.parse(readFileSync(common, "utf8"));
  } catch (error) {
    if (error.code === "ENOENT") return {};
    throw error;
  }
  watch?.(common);
  const { moveErrors, ...sections } = shared;
  return moveErrors ? { ...sections, errors: moveErrors } : sections;
}

/** Keep shared copy in its owning file, but ship one lazy JSON pack per language. */
export function readLocalePack(code, watch) {
  const file = localePath("../src/i18n/locales", code);
  const local = JSON.parse(readFileSync(file, "utf8"));
  for (const [section, shared] of Object.entries(readSharedSections(code, watch))) {
    for (const key of Object.keys(shared)) {
      if (Object.hasOwn(local[section] ?? {}, key)) throw new Error(`${code}: duplicate shared translation ${section}.${key}`);
    }
    local[section] = { ...shared, ...local[section] };
  }
  return local;
}

export function localePacks() {
  return {
    name: "relay-locale-packs",
    enforce: "pre",
    load: {
      filter: { id: /[\\/]src[\\/]i18n[\\/]locales[\\/][\w-]+\.json$/ },
      handler(id) {
        return JSON.stringify(readLocalePack(basename(id, ".json"), file => this.addWatchFile(file)));
      },
    },
  };
}
