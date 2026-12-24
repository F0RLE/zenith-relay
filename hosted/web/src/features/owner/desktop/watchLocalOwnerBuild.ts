import { hasPendingControlWrites, observeControl } from "@/api/control";

// The local watcher serves a regular build, not a development server with HMR.
// Only compare the entry files; lazy stylesheets come and go during navigation.
function entryFiles(doc: Document) {
  const script = doc.head.querySelector('script[type="module"][src^="/assets/index-"]')?.getAttribute("src");
  const style = doc.head.querySelector('link[rel="stylesheet"][href^="/assets/index-"]')?.getAttribute("href");
  if (script && style && /^\/assets\/index-[\w-]+\.js$/.test(script) && /^\/assets\/index-[\w-]+\.css$/.test(style))
    return [script, style];
}

function canReload() {
  if (document.hidden || hasPendingControlWrites() ||
    document.activeElement?.matches('input:not([type="checkbox"], [type="radio"]), textarea, select, [contenteditable]')) return false;
  // Closed popovers and inactive tabs can still contain mounted editors.
  const blockers = document.querySelectorAll('dialog[open], [role="dialog"], [aria-busy="true"], [data-dragging="true"], ' +
    'form:not(.owner-request-lookup), .owner-catalog-detail, input[type="search"]:not(:placeholder-shown)');
  return !Array.from(blockers).some(element => element.getClientRects().length);
}

export function watchLocalOwnerBuild() {
  const loaded = entryFiles(document);
  if (!loaded) return;
  const changed = async (signal: AbortSignal) => {
    if (document.hidden) return false;
    const options: RequestInit = {
      mode: "same-origin", credentials: "omit", cache: "no-store", redirect: "error",
      signal: AbortSignal.any([signal, AbortSignal.timeout(4_000)]),
    };
    const response = await fetch("/", options);
    if (!response.ok || response.headers.get("content-type")?.split(";")[0] !== "text/html") return false;
    const next = entryFiles(new DOMParser().parseFromString(await response.text(), "text/html"));
    if (!next || next.every((file, i) => file === loaded[i]) || !canReload()) return false;
    // The watcher can replace the index before the new files are readable.
    const ready = await Promise.all(next.map(file => fetch(file, { ...options, method: "HEAD" })));
    return ready.every(asset => asset.ok && asset.headers.get("content-length") !== "0" &&
      !asset.headers.get("content-type")?.startsWith("text/html"));
  };
  return observeControl(changed, ready => {
    if (ready && canReload()) location.reload();
  }, () => { /* Keep the current document through rebuilds and server restarts. */ }, { pollMs: 5_000 });
}
