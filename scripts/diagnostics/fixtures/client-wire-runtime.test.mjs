import { expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";
import { isolatedClientEnvironment, loopbackOrigin, runClient, withWireFixture } from "./client-wire-runtime.mjs";

test("wire fixtures stop listening and remove their workspace on failure", async () => {
  const server = createServer((_request, response) => response.end("fixture"));
  let workspace;
  await expect(withWireFixture("test", server, async (root, origin) => {
    workspace = root;
    await writeFile(join(root, "fixture.txt"), "synthetic");
    expect(loopbackOrigin(origin)).toBe(origin);
    expect(await (await fetch(origin)).text()).toBe("fixture");
    throw new Error("fixture failed");
  })).rejects.toThrow("fixture failed");
  expect(server.listening).toBeFalse();
  expect(existsSync(workspace)).toBeFalse();
});

test("bounds newly started child lifetime and output", async () => {
  await withWireFixture("test", createServer(), async (root, origin) => {
    const base = { cliPath: process.execPath, cwd: root, env: isolatedClientEnvironment(root, origin) };
    const timeout = await runClient({ ...base, args: ["-e", "setInterval(() => {}, 1000)"], timeoutMs: 100 });
    expect(timeout.failure).toBe("client_timeout");
    const output = await runClient({ ...base, args: ["-e", 'process.stdout.write("x".repeat(70000)); setInterval(() => {}, 1000)'], timeoutMs: 2000 });
    expect(output.failure).toBe("client_output_limit");
    expect(output.stdout.length + output.stderr.length).toBeLessThanOrEqual(64 * 1024);
  });
});
