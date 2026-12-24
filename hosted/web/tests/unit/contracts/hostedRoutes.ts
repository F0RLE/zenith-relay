import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = new URL("../../../../../", import.meta.url);
const source = (path: string) => readFileSync(new URL(path, root), "utf8");
const server = "hosted/server/src/";

// Non-literal paths are read from the defining crate, not copied from the spec.
const constants: Record<string, string> = {
  LOGO_PATH: server + "config/branding.rs",
  ACCOUNT_PATH: server + "identity/totp.rs",
  LOGIN_PATH: server + "identity/totp.rs",
  COLLECTION: server + "inference/gemini_cache.rs",
  "crate::inference::images::account::PATH": server + "inference/images/account.rs",
  "zenith_relay_worker::LINK": "hosted/worker/src/lib.rs",
  "handoff::PATH": "crates/relay-core/src/accounts/handoff.rs",
  "flow::CALLBACK_PATH": "crates/relay-core/src/providers/chatgpt/connector/oauth.rs",
  COPY_STATUS_PATH: "crates/relay-hosted-device/src/copy.rs",
  COPY_COMMIT_PATH: "crates/relay-hosted-device/src/copy.rs",
};

function pathValue(expr: string) {
  if (/^"\/[^"]*"$/.test(expr)) return JSON.parse(expr) as string;
  const file = constants[expr];
  const name = expr.split("::").at(-1);
  const path = file && source(file).match(new RegExp(`\\bconst ${name}:\\s*&str\\s*=\\s*"([^"]+)"`))?.[1];
  if (!path) throw new Error(`Unclassified Hosted route path: ${expr}`);
  return path;
}

// This is a registration check, not a Rust parser. Only accept the method-router
// forms in use. Skip nested handler / layer calls, including .get() on headers.
function methods(body: string, file: string, code: string) {
  if (/^responses\s*[,)]/.test(body) && file === "inference.rs") {
    const base = code.match(/let responses = (\w+)\(generate\);/)?.[1];
    const upgrade = code.match(/responses\.(\w+)\(websocket::upgrade\)/)?.[1];
    if (!base || !upgrade || !/let responses = if sockets\.is_some\(\)\s*\{\s*responses\./.test(code)) {
      throw new Error("Review conditional Responses registration");
    }
    return [base, upgrade];
  }
  const result: string[] = [];
  let level = 0;
  for (const token of body.matchAll(/"(?:\\.|[^"\\])*"|[\w:]+|[(),.]|[^\s]/g)) {
    const part = token[0];
    if (part === "(") level++;
    else if (part === ")") {
      if (level === 0) break;
      level--;
    } else if (level === 0 && part !== ".") {
      if (part === ",") break;
      const name = part.replace(/^axum::routing::/, "");
      // OIDC callbacks deliberately reject HEAD instead of running GET.
      if (name === "head" && body.slice(token.index! + part.length).startsWith("(http::wrong_method)")) continue;
      if (/^(?:get|put|patch|delete|post|head|options|trace)$/.test(name)) result.push(name);
      else if (name !== "layer") throw new Error(`Unclassified method router in ${file}: ${part}`);
    }
  }
  if (!result.length) throw new Error(`Missing method router in ${file}`);
  return result;
}

// Exceptions are scoped to a listener, method AND path. A public route cannot
// disappear from the contract by reusing the private listener's path.
const internal = new Map([
  ["auth.rs GET /admin/operations", "HTML navigation"],
  ["probes.rs GET /health/live", "operator liveness"],
  ["probes.rs GET /health/ready", "operator readiness"],
  ["probes.rs GET /metrics", "process metrics"],
  ["backup_monitor.rs GET /metrics", "backup monitor"],
  ["auth/local_accounts/sign_in.rs GET /auth/callback", "temporary authorization listener"],
  ["auth/local_accounts/pool/supply.rs POST /v1/responses", "signed account channel"],
  ["auth/local_accounts/pool/supply.rs POST /v1/account-image", "signed account channel"],
  ["auth/local_accounts/handoff.rs GET /api/hosted/v1/native/account-move", "local native status"],
  ["auth/local_accounts/handoff.rs POST /api/hosted/v1/native/account-move", "local native operation"],
  ["auth/local_accounts.rs NEST /api/hosted/v1/local-pool", "localhost workspace fallback"],
]);

// Registration is not permission. Retain the listener and conditional branch
// so moving an existing path onto the normal router cannot pass a union check.
function insideBranch(before: string, start: string) {
  const index = before.lastIndexOf(start);
  if (index < 0) return false;
  let depth = 1;
  for (const token of before.slice(index + start.length).matchAll(/"(?:\\.|[^"\\])*"|[{}]/g)) {
    if (token[0] === "{") depth++;
    if (token[0] === "}" && --depth === 0) return false;
  }
  return true;
}

function mount(file: string, before: string, verb: string, expr: string) {
  if (file === "http.rs") {
    const owner = Array.from(before.matchAll(/\bfn\s+(\w+)/g)).at(-1)?.[1];
    if (owner === "setup_branding") return "setup";
    if (owner === "logo_route") return "control-and-setup";
  }
  if (file === "transfers.rs") return "transfers";
  if (file === "setup.rs") return "setup";
  if (file === "http/landing_activity.rs") return "landing-activity";
  if (file === "auth/workers.rs" && insideBranch(before, "if let Some((path, _)) = DIST.as_ref() {")) {
    return "worker-package";
  }
  if (file === "auth/local_accounts.rs") {
    return /if !cfg!\(feature = "local-account-workspace"\) \|\| !local_origin\(origin\)\s*\{\s*return admin;\s*\}/.test(before)
      ? "local-workspace" : "accounts";
  }
  if (file.startsWith("auth/local_accounts/")) return "accounts";
  if (file === "inference.rs") {
    if (expr === '"/v1/responses"' && verb === "get") return "local-websocket";
    if (insideBranch(before, "if local || account_link.is_some() {")) return "image-routes";
    return "text";
  }
  return file.startsWith("inference/") ? "text" : "control";
}

type Registration = { operation: string; mount: string };

function scan(file: string, code: string) {
  const routes: Registration[] = [];
  const rust = code.replace(/^\s*\/\/.*$/gm, "").replace(/#\[cfg\(test\)\]\s*mod tests\s*\{[\s\S]*?^\}/gm, "");
  for (const match of rust.matchAll(/\.\s*(fallback_service|fallback|method_not_allowed_fallback)\s*\(\s*/g)) {
    const rest = rust.slice(match.index! + match[0].length);
    if (match[1] === "fallback" && /^(?:http::)?not_found\s*\)/.test(rest)) continue;
    if (match[1] === "method_not_allowed_fallback" && /^(?:http::)?wrong_method\s*\)/.test(rest)) continue;
    if (file === "auth/local_accounts.rs" && match[1] === "fallback" && /^pool::inference\s*\)/.test(rest)) continue;
    throw new Error(`Unclassified fallback in ${file}: ${rest.slice(0, 80)}`);
  }
  for (const match of rust.matchAll(/\.\s*(route|route_service|nest|nest_service)\s*\(\s*(?!\))/g)) {
    const rest = rust.slice(match.index! + match[0].length);
    const pathArgument = /^([^(),\s]+)\s*,\s*/.exec(rest);
    if (!pathArgument) throw new Error(`Review route expression in ${file}: ${rest.slice(0, 80)}`);
    const call = match[1], expr = pathArgument[1]!;
    const body = rest.slice(pathArgument[0].length);
    if (call === "route_service" && /^index(?:\.clone\(\))?\s*[,)]/.test(body)) {
      if (file === "http.rs" && expr === "path") continue; // public HTML pages
      if (file !== "auth.rs" || (!expr.startsWith('"/admin') && !["PROFILE_PAGE", "service::SETUP_PAGE", "service::SERVICE_PAGE"].includes(expr))) {
        throw new Error(`Unclassified HTML route ${expr}`);
      }
      continue;
    }
    const path = pathValue(expr);
    if (call === "nest_service") {
      if (file === "http.rs" && ["/assets", "/fonts"].includes(path)
        && body.startsWith(`ServeDir::new(dist.join("${path.slice(1)}"))`)) continue;
      throw new Error(`Unclassified nested service in ${file}: ${path}`);
    }
    if (call === "route_service" && !(file === "auth/workers.rs" && path === "/api/hosted/v1/worker/linux-amd64"
      && body.startsWith("tower_http::services::ServeFile::new(path)"))) {
      throw new Error(`Unclassified service in ${file}: ${path}`);
    }
    const verbs = call === "nest" ? ["nest"] : call === "route_service" ? ["get"] : methods(body, file, rust);
    for (const verb of verbs) {
      const group = mount(file, rust.slice(0, match.index), verb, expr);
      const add = (path: string) => routes.push({ operation: `${verb.toUpperCase()} ${path}`, mount: group });
      if (file === "inference.rs" && path === "/v1beta/models/{action}") {
        const request = source("crates/relay-core/src/gateway/hosted/request.rs");
        const actions = Array.from(request.matchAll(/\("(\w+)",\s*(?:Some\("alt=sse"\)|None)\)\s*=>\s*(?:true|false)/g), m => m[1]);
        if (rust.includes('.ends_with(":countTokens")')) actions.push("countTokens");
        if (!actions.length) throw new Error("Review Gemini model actions");
        for (const action of actions) add(`/v1beta/models/{model}:${action}`);
      } else add(path);
    }
  }
  return routes;
}

export function registrations(file: string, code: string) {
  return scan(file, code).map(row => row.operation);
}

// Check the joins as well as the leaf routes. A helper can still exist after
// the listener stops mounting it or the condition moves past the merge.
export function checkListenerJoins(http: string, setup: string, accounts: string) {
  function once(code: string, pattern: RegExp, label: string) {
    if (code.match(pattern)?.length !== 1) throw new Error(`Review listener join: ${label}`);
  }
  once(setup, /http::setup_branding\(/g, "setup branding");
  once(http, /logo_route\(app, logo\)\.route\(/g, "setup logo");
  once(http, /logo_route\(app, state\.logo\.as_ref\(\)\)/g, "control logo");
  once(http, /if state\.landing_activity\s*\{\s*public = public\.merge\(landing_activity::routes\(\)\);/g, "activity");
  once(http, /\.is_some_and\(\|admin\| admin\.local_accounts\.is_some\(\)\)\s*\{\s*app = app\.merge\(crate::auth::local_accounts::routes\(&state\.origin\)\);/g, "account workspace");
  once(accounts, /if !cfg!\(feature = "local-account-workspace"\) \|\| !local_origin\(origin\)\s*\{\s*return admin;\s*\}[\s\S]*?admin\.merge\(handoff::routes\(\)\)\.nest\(/g, "native move");
  for (const [code, name] of [[http, "landing_activity"], [http, "local_accounts"], [accounts, "handoff"]] as const) {
    once(code, new RegExp(`\\b${name}::routes\\(`, "g"), name);
  }
}

export function hostedRoutes() {
  const routes = new Map<string, string>();
  const remaining = new Map(internal);
  checkListenerJoins(source(server + "http.rs"), source(server + "setup.rs"), source(server + "auth/local_accounts.rs"));
  const cwd = fileURLToPath(new URL(server, root));
  for (const item of new Bun.Glob("**/*.rs").scanSync({ cwd })) {
    const file = item.replaceAll("\\", "/");
    if (/(^|\/)(?:\w+_)?tests(?:\.rs|\/)/.test(file)) continue;
    const code = source(server + file);
    if (!/\.\s*(?:route|nest|fallback|method_not_allowed_fallback)/.test(code)) continue;
    for (const { operation, mount } of scan(file, code)) {
      if (remaining.delete(`${file} ${operation}`)) continue;
      const previous = routes.get(operation);
      if (previous) {
        // Require exactly one call on each listener, not two copies on control.
        if (file !== "http.rs" || operation !== "GET /api/hosted/v1/public/config"
          || [previous, mount].sort().join() !== "control,setup") {
          throw new Error(`Duplicate registration in ${file}: ${operation}`);
        }
        routes.set(operation, "control-and-setup");
      } else {
        routes.set(operation, mount);
      }
    }
  }
  if (remaining.size) throw new Error(`Stale internal route exceptions: ${[...remaining.keys()].join(", ")}`);
  return routes;
}
