// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { after, test } from "node:test";
import { ADDRESS, callTool, connectionOf, MadopsError, subAccountIdsOf, type Connection } from "../src/lib/api.ts";
import { contactFromSearch, createContact, subAccounts } from "../src/lib/madops.ts";
import type { Store } from "../src/lib/submit.ts";

const ACME = "0190a000-0000-7000-8000-00000000aaaa";
const BLOOM = "0190a000-0000-7000-8000-00000000bbbb";
const BRAND = "0190a000-0000-7000-8000-00000000cccc";

type Handler = (request: IncomingMessage, response: ServerResponse, body: string) => void;
const servers: ReturnType<typeof createServer>[] = [];
after(() => {
  for (const server of servers) {
    server.closeAllConnections();
    server.close();
  }
});

async function serve(handler: Handler): Promise<Connection> {
  const server = createServer((request, response) => {
    let body = "";
    request.on("data", (part) => (body += String(part)));
    request.on("end", () => handler(request, response, body));
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { address: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, apiKey: "psk_invented" };
}

function answer(response: ServerResponse, status: number, body: unknown): void {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
}

function memory(): Store & { kept: Map<string, string> } {
  const kept = new Map<string, string>();
  return {
    kept,
    getItem: async (key) => kept.get(key),
    setItem: async (key, value) => void kept.set(key, value),
    removeItem: async (key) => void kept.delete(key),
  };
}

const problemOf = async (work: Promise<unknown>): Promise<MadopsError> => {
  const caught: unknown = await work.then(
    () => undefined,
    (error: unknown) => error,
  );
  assert.ok(caught instanceof MadopsError, `expected a MadopsError, got ${String(caught)}`);
  return caught;
};

test("a key goes to madOps only, and has no spaces", () => {
  assert.deepEqual(connectionOf({ apiKey: " psk_a " }), { address: ADDRESS, apiKey: "psk_a" });
  assert.throws(() => connectionOf({ apiKey: "psk_a b" }), /Copy it again/);
});

test("Sub-account ids are read from a list or from pasted addresses", () => {
  assert.deepEqual(subAccountIdsOf(`${ACME}, https://app.example.com/s/${BLOOM}/home`), [ACME, BLOOM]);
  assert.deepEqual(subAccountIdsOf(" "), []);
  assert.throws(() => subAccountIdsOf("Acme"), /not a Sub-account ID/);
});

test("a read is tried again through 502, 503 and 504", async () => {
  const statuses = [502, 503, 504];
  const connection = await serve((_request, response) => {
    const status = statuses.shift();
    if (status) response.writeHead(status).end("<html>");
    else answer(response, 200, { data: { fine: true } });
  });
  assert.deepEqual(await callTool(connection, "session.get", {}), { fine: true });
});

test("each way of not reaching madOps says what to do", async () => {
  const down = await serve((_request, response) => response.writeHead(503).end("<html>"));
  const other = await serve((_request, response) => response.writeHead(200).end("<html>A blog</html>"));
  const moved = await serve((_request, response) =>
    response.writeHead(301, { location: "https://app.example.com/x" }).end(),
  );
  const wrongKey = await serve((_request, response) =>
    answer(response, 401, { error: { code: "unauthenticated", message: "This API key was revoked." } }),
  );
  const lacksRight = await serve((_request, response) =>
    answer(response, 403, {
      error: { code: "forbidden", message: "The App's scopes do not include notes.create (create in Notes)." },
    }),
  );
  const elsewhere = await serve((_request, response) =>
    answer(response, 404, {
      error: { code: "not_found", message: "No Sub-account you can use here has the id in Sub-Account-Id." },
    }),
  );
  const closed = await serve(() => undefined);
  await new Promise((resolve) => servers.at(-1)?.close(resolve));

  const problems = await Promise.all(
    [down, other, moved, wrongKey, closed, lacksRight, elsewhere].map((connection) =>
      problemOf(callTool(connection, "session.get", {})),
    ),
  );
  assert.deepEqual(
    problems.map((one) => one.problem),
    ["unreachable", "address", "address", "key", "unreachable", "right", "sub-account"],
  );
  assert.match(problems[2].message, /sign-in page/);
  assert.equal(problems[3].message, "This API key was revoked.");
  assert.match(problems[5].message, /no right to create in Notes/);
});

test("a change sent again after a timeout keeps its Operation-Id, and the next one gets its own", async () => {
  const ids: unknown[] = [];
  let silent = true;
  const connection = await serve((request, response) => {
    ids.push(request.headers["operation-id"]);
    if (!silent) answer(response, 200, { data: { result: "created" } });
  });
  const store = memory();
  const { submit } = await import("../src/lib/submit.ts");
  const send = (body: string, timeoutMs?: number) =>
    submit(store, connection, ACME, "records.notes.create", { recordIds: [BLOOM], body }, { timeoutMs });

  const late = await problemOf(send("Sent the quote.", 200));
  assert.equal(late.settled, false);
  assert.match(late.message, /nothing is created twice/);
  silent = false;
  await send("Another note");
  await send("Sent the quote.");
  await send("Sent the quote.");
  assert.equal(ids.length, 4);
  assert.equal(ids[2], ids[0]);
  assert.equal(new Set(ids).size, 3);
  assert.equal(store.kept.size, 0);
});

test("a refused change forgets its Operation-Id and names the fields", async () => {
  const connection = await serve((_request, response) =>
    answer(response, 400, {
      error: { code: "invalid_input", message: "Check the phone.", fields: [{ path: "phone", message: "Too short." }] },
    }),
  );
  const store = memory();
  const refused = await problemOf(createContact({ store, connection, subAccountId: ACME }, { phone: "12345" }));
  assert.equal(refused.message, "Check the phone. Too short.");
  assert.deepEqual(refused.fields, [{ path: "phone", message: "Too short." }]);
  assert.equal(store.kept.size, 0);
});

test("a key's Sub-accounts come from madOps, or from the preferences when it may not list them", async () => {
  const refused = { error: { code: "forbidden", message: "No." } };
  const server = (session: [number, unknown], clients: [number, unknown]) =>
    serve((request, response) => {
      const url = new URL(request.url ?? "", "http://x");
      if (url.pathname === "/api/session/get") return answer(response, ...session);
      if (url.pathname === "/api/clients/list") return answer(response, ...clients);
      const id = url.searchParams.get("id");
      assert.equal(request.headers["sub-account-id"], id);
      return id === ACME ? answer(response, 200, { data: { name: "Acme Dental" } }) : answer(response, 403, refused);
    });
  const whole: [number, unknown] = [200, { data: { subAccountId: null, brand: { id: BRAND } } }];
  const twins = [ACME, BLOOM].map((id) => ({ id, name: "Acme Dental", brandId: BRAND }));
  const listed = { data: { clients: [...twins, { id: BRAND, name: "Another Brand's", brandId: ACME }], cursor: null } };

  assert.deepEqual(
    (await subAccounts(await server(whole, [200, listed]), [])).map((place) => place.label),
    ["Acme Dental (ID ends in aaaa)", "Acme Dental (ID ends in bbbb)", "Another Brand's"],
  );
  const some = await server([404, { error: { code: "not_found", message: "Name one." } }], [404, refused]);
  assert.deepEqual(await subAccounts(some, [ACME, BLOOM]), [
    { id: ACME, label: "Acme Dental" },
    { id: BLOOM, label: "Sub-account ending in bbbb" },
  ]);
  assert.match((await problemOf(subAccounts(some, []))).message, /Put their IDs in the preferences/);
  assert.match((await problemOf(subAccounts(await server(whole, [403, refused]), []))).message, /may not list/);
});

test("what was searched for starts the new Contact", () => {
  assert.deepEqual(contactFromSearch("ada@example.com"), { email: "ada@example.com" });
  assert.deepEqual(contactFromSearch("+1 202 555 0143"), { phone: "+1 202 555 0143" });
  assert.deepEqual(contactFromSearch("Ada King Lovelace"), { firstName: "Ada", lastName: "King Lovelace" });
});
