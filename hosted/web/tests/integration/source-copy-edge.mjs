import { readFixture } from "../../../test-support/files.mjs";
import { request } from "node:http";
import { createServer } from "node:https";

const [port, web, transfers, certPath, keyPath] = process.argv.slice(2);
const ports = transfers === "-" ? [port, web] : [port, web, transfers];
if (!ports.every(p => /^\d+$/.test(p) && +p > 0 && +p <= 65535)
  || new Set(ports).size !== ports.length) throw new Error("Expected distinct isolated test ports");

// Fixture edge: forward only to these two local processes. No logs or retries.
createServer({ cert: readFixture(certPath), key: readFixture(keyPath) }, (req, res) => {
  if (req.headers.host !== `localhost:${port}` || !req.url?.startsWith("/")) {
    res.writeHead(400).end();
    return;
  }
  const copy = req.method === "GET" && req.url === "/api/hosted/v1/transfer/status"
    || req.method === "POST" && req.url === "/api/hosted/v1/transfer/commit";
  const intake = req.method === "POST" && /^\/api\/hosted\/v1\/transfer\/(?:intake|proxies)\/[0-9a-f-]{36}$/.test(req.url);
  if ((copy || intake) && transfers === "-") {
    res.writeHead(404).end();
    return;
  }
  const upstream = request({
    hostname: "127.0.0.1", port: copy || intake ? transfers : web, agent: false,
    method: req.method, path: req.url, headers: req.headers,
  }, reply => {
    res.writeHead(reply.statusCode, reply.headers);
    reply.pipe(res);
    reply.on("error", () => res.destroy());
  });
  upstream.on("error", () => {
    if (res.headersSent) res.destroy();
    else res.writeHead(502, { "cache-control": "no-store" }).end();
  });
  res.on("close", () => { if (!res.writableEnded) upstream.destroy(); });
  req.pipe(upstream);
}).listen(+port, "127.0.0.1");
