import { expect, test } from "bun:test";
import { copyFile, mkdtemp, mkdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join } from "node:path";

const bins = ["CADDY", "BLACKBOX", "PROMETHEUS", "ALERTMANAGER"].map(
  name => process.env[`RELAY_TEST_${name}`],
);
const enabled = process.env.RELAY_TEST_MONITORING === "1";
const configs = new URL("../../hosted/deploy/monitoring/", import.meta.url);
const path = "/api/hosted/v1/public/config";
const suffix = "relay-hosted-monitoring-";
const canary = "fixture-monitor-response-canary";
const receiverToken = "fixture-monitor-receiver-token";
const base = port => `http://127.0.0.1:${port}`;
const address = port => `127.0.0.1:${port}`;
const ok = (body, type) => new Response(body, { headers: { "content-type": type } });

test("worker scrapes keep pressure and refusal metrics after routing starts", async () => {
  const yaml = await readFile(new URL("worker-scrapes.yml", configs), "utf8");
  const [job] = Bun.YAML.parse(yaml).scrape_configs;
  const keep = job.metric_relabel_configs.find(rule => rule.action === "keep");
  const accepted = new RegExp(`^(?:${keep.regex})$`);
  const singleSeries = [
    "storage_ready", "disk_used_percent", "job_state", "recovery_outstanding",
    "recovery_blocked", "recovery_quarantined", "recovery_oldest_seconds",
    "recovery_processed_total", "recovery_retries_total", "websocket_connections",
    "websocket_connection_limit", "websocket_upgrade_busy_total",
    "websocket_bridge_history_bytes", "websocket_bridge_history_limit_bytes",
    "text_requests_active", "text_request_limit", "text_working", "text_waiting",
    "text_queue_credit", "text_queue_limit", "text_queue_limit_bytes", "text_workspace_limit",
    "text_auth_limit", "text_auth_pending", "text_image_limit", "text_count_limit",
  ];
  for (const name of [...singleSeries, "settlement_overdue", "text_refused_total"]) {
    expect(`relay_hosted_${name}`).toMatch(accepted);
  }
  expect("relay_hosted_text_routing_seconds_bucket").not.toMatch(accepted);
  // Two settlement stages and sixteen distinct refusal reasons on the text worker.
  expect(job.sample_limit).toBeGreaterThanOrEqual(singleSeries.length + 2 + 16);
  // Filtering the 19 stage histograms does not shrink the HTTP response.
  const kib = /^(\d+)KiB$/.exec(job.body_size_limit);
  expect(Number(kib?.[1])).toBeGreaterThanOrEqual(64);
});

async function waitFor(check, ms, description) {
  const start = performance.now();
  while (performance.now() - start < ms) {
    const value = await check();
    if (value) return value;
    await Bun.sleep(125);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

test.skipIf(!enabled)("Hosted edge, worker and backup monitoring deliver outages and verified recovery", async () => {
  for (const bin of bins) if (!bin || !isAbsolute(bin)) throw new Error("Set absolute RELAY_TEST_* executable paths");
  const [caddyBin, blackboxBin, prometheusBin, alertmanagerBin] = bins;
  const parent = await realpath(tmpdir());
  const root = await mkdtemp(join(parent, suffix));
  const state = join(root, "caddy-state");
  const work = join(root, "monitoring");
  const children = [];
  const servers = [];
  const notices = [];
  const delivery = [];
  const heartbeats = [];
  let mode = "healthy";
  let workerMode = "healthy";
  let backupMode = "healthy";
  let failDelivery = true;
  let calledRedirect = 0;
  let credentialSent = false;
  const listen = fetch => {
    const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch });
    servers.push(server);
    return server;
  };
  const start = (binary, ...args) => {
    const child = Bun.spawn([binary, ...args], {
      cwd: work,
      env: {
        ...process.env, HTTP_PROXY: "", HTTPS_PROXY: "", ALL_PROXY: "", NO_PROXY: "127.0.0.1",
        XDG_DATA_HOME: root, XDG_CONFIG_HOME: root, APPDATA: root,
      },
      stdin: "ignore", stdout: "ignore", stderr: "inherit", windowsHide: true,
    });
    children.push(child);
    return child;
  };
  const local = async url => {
    if (children.some(child => child.exitCode !== null)) throw new Error("A monitoring fixture process exited");
    try {
      const response = await fetch(url, { redirect: "error", signal: AbortSignal.timeout(1_500) });
      if (!response.ok) return null;
      return response;
    } catch {
      return null;
    }
  };
  try {
    const receiver = listen(async req => {
      if (req.method !== "POST" || new URL(req.url).pathname !== "/receiver") return new Response(null, { status: 404 });
      if (req.headers.get("authorization") !== `Bearer ${receiverToken}`) return new Response(null, { status: 401 });
      const notice = await req.json();
      if (notice.commonLabels.alertname === "RelayHostedMonitorHeartbeat") {
        if (notice.status === "firing") heartbeats.push(notice);
        return new Response(null, { status: 204 });
      }
      delivery.push(notice.status);
      if (failDelivery) return new Response(null, { status: 503 });
      notices.push(notice);
      return new Response(null, { status: 204 });
    });
    const target = listen(req => {
      credentialSent ||= ["authorization", "cookie"].some(name => req.headers.has(name));
      switch (new URL(req.url).pathname) {
        case "/": return ok("<!doctype html><html><body>Fixture landing</body></html>", "text/html; charset=utf-8");
        case path:
          if (mode === "redirect") return Response.redirect(`${base(target.port)}/redirected`);
          if (mode === "spoof") return ok(JSON.stringify({ meta: { api_version: "1" }, data: { registration_open: "false" } }), "application/json");
          if (mode === "oversize") return ok(" ".repeat(16_385), "application/json");
          if (mode === "outage") return ok(`<html>${canary}</html>`, "text/html");
          return ok(JSON.stringify({
            data: { display_name: "Fixture", registration_open: false },
            meta: { api_version: "1", request_id: "a7472f70-6c38-401f-80ae-836565928473" },
          }), "application/json");
        case "/redirected": calledRedirect++; return new Response("redirected");
        default: return new Response(null, { status: 404 });
      }
    });
    const scrapeType = "text/plain; version=0.0.4; charset=utf-8";
    const storage = "relay_hosted_storage_ready 1\n";
    const job = task => `relay_hosted_job_state{task="${task}",state="succeeded"} 1\n`;
    const controlWorker = listen(() => ok(storage + [
      "usage_report_cleanup", "service_notice_cleanup", "checkout_quote_cleanup",
      "checkout_resume_cleanup", "request_diagnostic_cleanup",
    ].map(job).join(""), scrapeType));
    const textWorker = listen(req => {
      if (new URL(req.url).pathname !== "/metrics") return new Response(null, { status: 404 });
      if (workerMode === "unavailable") return new Response(null, { status: 503 });
      return ok(storage + job("request_reconciliation")
        + `relay_hosted_settlement_overdue{stage="hold"} ${workerMode === "overdue" ? 1 : 0}\n`
        + 'relay_hosted_settlement_overdue{stage="terminal"} 0\n', scrapeType);
    });
    const transferWorker = listen(() => ok(storage, scrapeType));
    const backupWorker = listen(req => {
      if (new URL(req.url).pathname !== "/metrics") return new Response(null, { status: 404 });
      const now = Math.floor(Date.now() / 1_000);
      const pending = backupMode === "backlog" ? now - 360 : 0;
      const repo = backupMode === "missing" ? "" :
        `relay_hosted_backup_completed_timestamp_seconds ${now - 30}\n`
        + `relay_hosted_wal_archived_timestamp_seconds ${now - 10}\n`;
      return ok(`${repo}relay_hosted_wal_oldest_pending_timestamp_seconds ${pending}\n`, scrapeType);
    });
    const ports = Array.from({ length: 4 }, () => listen(() => new Response(null)));
    const [edge, blackbox, prometheus, alertmanager] = ports.map(server => server.port);
    for (const server of ports) server.stop(true);
    const origin = `https://${address(edge)}`;
    await mkdir(work);
    for (const name of ["alertmanager.yml", "alerts.yml", "blackbox.yml", "prometheus.yml",
      "worker-alerts.yml", "worker-scrapes.yml", "backup-alerts.yml", "backup-scrapes.yml"]) {
      await copyFile(new URL(name, configs), join(work, name));
    }
    await mkdir(state);
    await writeFile(join(work, "Caddyfile"), `{
      admin off
      persist_config off
      auto_https disable_redirects
      skip_install_trust
      servers {
        protocols h1 h2
      }
      log {
        level ERROR
      }
      storage file_system ${JSON.stringify(state.replaceAll("\\", "/"))}
    }
    ${origin} {
      bind 127.0.0.1
      tls internal
      reverse_proxy ${address(target.port)}
    }
`);
    await writeFile(join(work, "receiver-url"), `${base(receiver.port)}/receiver`, { mode: 0o600 });
    await writeFile(join(work, "receiver-token"), receiverToken, { mode: 0o600 });
    const ca = join(state, "pki", "authorities", "local", "root.crt");
    const blackboxConfig = await readFile(join(work, "blackbox.yml"), "utf8");
    await writeFile(join(work, "blackbox.yml"), blackboxConfig.replace("      method: GET",
      `      tls_config:\n        ca_file: ${JSON.stringify(ca)}\n      method: GET`));
    const prometheusConfig = await readFile(join(work, "prometheus.yml"), "utf8");
    // Compress only the clock. The module, retained metrics and alert expression are real.
    await writeFile(join(work, "prometheus.yml"), prometheusConfig
      .replaceAll("15s", "1s").replace("scrape_timeout: 5s", "scrape_timeout: 900ms")
      .replace("rule_files: [alerts.yml]", "rule_files: [alerts.yml, worker-alerts.yml, backup-alerts.yml]\nscrape_config_files: [worker-scrapes.yml, backup-scrapes.yml]")
      .replaceAll("https://relay.example.invalid", origin)
      .replace("127.0.0.1:9093", address(alertmanager))
      .replace("127.0.0.1:9115", address(blackbox)));
    const alerts = await readFile(join(work, "alerts.yml"), "utf8");
    await writeFile(join(work, "alerts.yml"), alerts.replace("for: 2m", "for: 6s"));
    const workerAlerts = await readFile(join(work, "worker-alerts.yml"), "utf8");
    await writeFile(join(work, "worker-alerts.yml"), workerAlerts.replaceAll("for: 2m", "for: 6s"));
    const workerScrapes = await readFile(join(work, "worker-scrapes.yml"), "utf8");
    await writeFile(join(work, "worker-scrapes.yml"), workerScrapes
      .replace("scrape_timeout: 2s", "scrape_timeout: 900ms")
      .replace("127.0.0.1:1443", address(controlWorker.port))
      .replace("127.0.0.1:1444", address(textWorker.port))
      .replace("127.0.0.1:1445", address(transferWorker.port)));
    const backupAlerts = await readFile(join(work, "backup-alerts.yml"), "utf8");
    await writeFile(join(work, "backup-alerts.yml"), backupAlerts.replaceAll("for: 2m", "for: 6s"));
    const backupScrapes = await readFile(join(work, "backup-scrapes.yml"), "utf8");
    await writeFile(join(work, "backup-scrapes.yml"), backupScrapes
      .replace("scrape_timeout: 2s", "scrape_timeout: 900ms")
      .replace("127.0.0.1:1448", address(backupWorker.port)));
    const alertmanagerConfig = await readFile(join(work, "alertmanager.yml"), "utf8");
    await writeFile(join(work, "alertmanager.yml"), alertmanagerConfig
      .replace("group_wait: 10s", "group_wait: 1s").replace("group_interval: 30s", "group_interval: 3s")
      .replace("group_interval: 15s", "group_interval: 1s").replace("repeat_interval: 1m", "repeat_interval: 3s"));

    start(caddyBin, "run", "--config", "Caddyfile", "--adapter", "caddyfile");
    await waitFor(() => Bun.file(ca).exists(), 10_000, "fixture CA");
    const startExporter = () => start(blackboxBin, "--config.file=blackbox.yml", "--history.limit=0",
      "--log.level=warn", "--log.prober=error", `--web.listen-address=${address(blackbox)}`);
    const exporter = startExporter();
    const check = (module, uri) => `${base(blackbox)}/probe?${new URLSearchParams({ module, target: `${origin}${uri}` })}`;
    const metric = async (module, uri) => (await (await local(check(module, uri)))?.text()) ?? "";
    await waitFor(async () => /(?:^|\n)probe_success 1\n/.test(await metric("relay_site", "/")), 12_000, "validated HTTPS");
    expect(await metric("relay_control", path)).toMatch(/(?:^|\n)probe_success 1\n/);
    for (const state of ["redirect", "spoof", "oversize", "outage"]) {
      mode = state;
      expect(await metric("relay_control", path)).toMatch(/(?:^|\n)probe_success 0\n/);
    }
    expect(calledRedirect).toBe(0);
    mode = "healthy";

    start(alertmanagerBin, "--config.file=alertmanager.yml", "--storage.path=alert-state",
      `--web.listen-address=${address(alertmanager)}`, "--cluster.listen-address=", "--log.level=error");
    await waitFor(() => local(`${base(alertmanager)}/-/ready`), 10_000, "Alertmanager");
    start(prometheusBin, "--config.file=prometheus.yml", "--storage.tsdb.path=prom-data",
      `--web.listen-address=${address(prometheus)}`, "--log.level=warn");
    const query = async expr => {
      const value = await (await local(`${base(prometheus)}/api/v1/query?query=${encodeURIComponent(expr)}`))?.json();
      return value?.data?.result ?? [];
    };
    await waitFor(async () => (await query("relay_hosted:edge_verified")).length === 2, 20_000, "healthy Prometheus samples");
    await waitFor(async () => (await query("relay_hosted:worker_clear_stage")).length === 2,
      10_000, "healthy settlement samples");
    await waitFor(async () => (await query("relay_hosted:backup_recent")).length === 1
      && (await query("relay_hosted:wal_queue_current and relay_hosted:wal_recent")).length === 1,
      10_000, "healthy backup samples");
    await waitFor(() => heartbeats.length >= 2, 15_000, "repeated monitor heartbeat");
    expect(heartbeats[0].commonLabels).toMatchObject({ relay_monitor: "relay-installation", severity: "heartbeat" });
    expect(notices).toEqual([]);

    mode = "outage";
    const delivered = (status, instance, alertname = "RelayHostedEdgeUnverified") => notices.find(notice =>
      notice.status === status && notice.commonLabels.instance === instance && notice.commonLabels.alertname === alertname);
    await waitFor(() => delivery.includes("firing"), 22_000, "attempted notification to unavailable receiver");
    expect(notices).toEqual([]);
    failDelivery = false;
    const firing = await waitFor(() => delivered("firing", "control"), 22_000, "control outage notification");
    expect(firing.commonLabels).toMatchObject({
      alertname: "RelayHostedEdgeUnverified", instance: "control", relay_monitor: "relay-installation", severity: "page",
    });
    expect(firing.alerts).toHaveLength(1);
    expect(delivery.length).toBeGreaterThan(1);
    expect(notices.some(notice => notice.commonLabels.instance === "site")).toBe(false);
    exporter.kill();
    await exporter.exited;
    children.splice(children.indexOf(exporter), 1);
    await waitFor(() => delivered("firing", "site"), 22_000, "missing exporter notification");
    expect(delivered("resolved", "control")).toBeUndefined();
    mode = "healthy";
    startExporter();
    await waitFor(() => delivered("resolved", "control") && delivered("resolved", "site"),
      22_000, "both recovery notifications");

    const settlement = status => delivered(status, "text", "RelayHostedSettlementUnverified");
    workerMode = "overdue";
    await waitFor(() => settlement("firing"), 20_000, "overdue settlement notification");
    workerMode = "unavailable";
    await waitFor(() => delivered("firing", "text", "RelayHostedRuntimeUnverified"),
      20_000, "unreachable worker notification");
    expect(settlement("resolved")).toBeUndefined();
    workerMode = "healthy";
    await waitFor(() => settlement("resolved"), 20_000, "settlement recovery notification");

    const backup = status => delivered(status, "backup", "RelayHostedBackupUnverified");
    const wal = status => delivered(status, "backup", "RelayHostedWalUnverified");
    backupMode = "backlog";
    await waitFor(() => wal("firing"), 20_000, "WAL backlog notification");
    expect(backup("firing")).toBeUndefined();
    backupMode = "missing";
    await waitFor(() => backup("firing"), 20_000, "unverified backup notification");
    expect(wal("resolved")).toBeUndefined();
    backupMode = "healthy";
    await waitFor(() => backup("resolved") && wal("resolved"), 20_000, "backup and WAL recovery notifications");
    expect(JSON.stringify([...notices, ...heartbeats])).not.toContain(canary);
    expect(JSON.stringify([...notices, ...heartbeats])).not.toContain(receiverToken);
    expect(credentialSent).toBe(false);
  } finally {
    for (const child of children.reverse()) if (child.exitCode === null) child.kill();
    await Promise.all(children.map(child => child.exited));
    for (const server of servers) server.stop(true);
    const resolved = await realpath(root);
    if (dirname(resolved) !== parent || !basename(resolved).startsWith(suffix)) {
      throw new Error("Unexpected fixture directory");
    }
    await rm(resolved, { recursive: true, force: true });
  }
}, 180_000);
