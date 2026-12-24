import { expect } from "@playwright/test";

export async function checkOwnerOperations({ owner, a, b, api, issue, wait }) {
  const status = api + "admin/operations/status", events = api + "admin/operations/events";
  const http = owner.context().request;
  for (const endpoint of [status, events]) {
    expect((await fetch(endpoint)).status).toBe(401);
    for (const customer of [a, b]) expect((await customer.context().request.get(endpoint)).status()).toBe(401);
  }
  for (const query of ["?before=0", "?before=01", "?before=1&before=2", "?log=any"])
    expect((await http.get(events + query)).status()).toBe(400);

  const read = async path => {
    const response = await http.get(path);
    expect(response.status()).toBe(200);
    expect(response.headers()["cache-control"]).toBe("no-store");
    return (await response.json()).data;
  };
  const reconciliation = async () => {
    const { jobs } = await read(status);
    expect(jobs).toHaveLength(6);
    return jobs.find(job => job.job === "request_reconciliation").state;
  };
  await wait("operations-failed");
  expect(await reconciliation()).toBe("failed");
  const { items: failures } = await read(events);
  expect(failures).toEqual([
    { id: expect.stringMatching(/^\d+$/), job: "request_reconciliation", code: "job_failed",
      first_at_ms: expect.any(Number), last_at_ms: expect.any(Number), observations: expect.any(Number) },
  ]);
  expect(failures[0].observations).toBeGreaterThanOrEqual(2);
  expect(failures[0].last_at_ms).toBeGreaterThan(failures[0].first_at_ms);
  issue("operations-failure-seen");
  await wait("operations-recovered");
  expect(await reconciliation()).toBe("succeeded");
  expect((await read(events)).items).toEqual(expect.arrayContaining([
    failures[0], expect.objectContaining({ job: "request_reconciliation", code: "job_recovered" }),
  ]));
  issue("operations-checked");
}
