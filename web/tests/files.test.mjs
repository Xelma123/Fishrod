// The files of the page: all of them are kept for offline use, and nothing
// refers to a file that does not exist.

import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const root = new URL("../www/", import.meta.url);
const read = (name) => readFile(new URL(name, root), "utf8");

// Runs sw.js with stand-ins for the browser's stores. `stores` maps names of
// stores that exist already to the files in them.
async function runWorker(stores = {}) {
  const listeners = {};
  const kept = new Map(Object.entries(stores).map(([name, files]) => [name, new Map(files)]));
  const log = { requests: [], skipped: 0, claimed: 0 };
  class Request {
    constructor(url, options) {
      Object.assign(this, { url, method: "GET" }, options);
    }
  }
  const open = async (name) => {
    if (!kept.has(name)) kept.set(name, new Map());
    const files = kept.get(name);
    return {
      addAll: async (requests) => {
        log.requests.push(...requests);
        for (const { url } of requests) files.set(url, `${name}:${url}`);
      },
      match: async ({ url }) => files.get(new URL(url).pathname.slice(1) || "./"),
    };
  };
  const context = {
    self: {
      addEventListener: (type, listener) => (listeners[type] = listener),
      skipWaiting: async () => log.skipped++,
      clients: { claim: async () => log.claimed++ },
      location: { origin: "https://fishrod.example" },
    },
    caches: { open, keys: async () => [...kept.keys()], delete: async (name) => kept.delete(name) },
    fetch: async ({ url }) => `network:${url}`,
    Request,
    URL,
  };
  vm.runInNewContext((await read("sw.js")).replaceAll("__VERSION__", "2"), context);
  // Sends an event and waits for everything that it sets off.
  const send = async (type, event = {}) => {
    let result;
    listeners[type]({ ...event, waitUntil: (work) => (result = work), respondWith: (work) => (result = work) });
    return result;
  };
  return { send, log, kept };
}

test("every file of the page is stored for offline use", async () => {
  const { send, log } = await runWorker();
  await send("install");
  const stored = log.requests.map(({ url }) => url);
  assert.equal(new Set(stored).size, stored.length);
  assert.ok(log.requests.every(({ cache }) => cache === "reload"), "none from the browser's own cache");
  const folder = fileURLToPath(root);
  const entries = await readdir(folder, { recursive: true, withFileTypes: true });
  const onDisk = entries
    .filter((entry) => entry.isFile())
    .map((entry) => path.relative(folder, path.join(entry.parentPath, entry.name)).replaceAll("\\", "/"));
  // The module is built separately and may not be there.
  const expected = new Set([...onDisk, "fishrod.wasm", "./"]);
  expected.delete("sw.js");
  assert.deepEqual([...stored].sort(), [...expected].sort());
});

test("a new version waits, and then replaces the old one", async () => {
  const { send, log, kept } = await runWorker({ "fishrod.1": [["app.js", "old"]], other: [] });
  await send("install");
  assert.equal(log.skipped, 0);
  assert.ok(kept.has("fishrod.1"), "the open page still needs it");
  await send("message", { data: "take over" });
  assert.equal(log.skipped, 1);
  await send("activate");
  assert.deepEqual([...kept.keys()].sort(), ["fishrod.2", "other"]);
  assert.equal(log.claimed, 1);
});

test("releases that cannot offer a reload are replaced at once", async () => {
  const { send, log, kept } = await runWorker({ "fishrod-0ad088e": [] });
  await send("install");
  assert.equal(log.skipped, 1);
  await send("activate");
  assert.deepEqual([...kept.keys()], ["fishrod.2"]);
});

test("the page only gets files of its own version", async () => {
  const { send } = await runWorker({ "fishrod.1": [["app.js", "old"]] });
  await send("install");
  const fetched = (url, method = "GET") => send("fetch", { request: { url, method } });
  assert.equal(await fetched("https://fishrod.example/app.js"), "fishrod.2:app.js");
  assert.equal(await fetched("https://fishrod.example/"), "fishrod.2:./");
  assert.equal(await fetched("https://fishrod.example/new.txt"), "network:https://fishrod.example/new.txt");
  // Not its business.
  assert.equal(await fetched("https://elsewhere.example/app.js"), undefined);
  assert.equal(await fetched("https://fishrod.example/app.js", "POST"), undefined);
});

test("nothing refers to a missing file", async () => {
  const { send, log } = await runWorker();
  await send("install");
  const known = new Set(log.requests.map(({ url }) => url));
  const html = await read("index.html");
  for (const [, file] of html.matchAll(/(?:src|href)="([^"#:]+)"/g)) assert.ok(known.has(file), `index.html: ${file}`);
  for (const module of [...known].filter((file) => file.endsWith(".js"))) {
    const source = await read(module);
    for (const [, file] of source.matchAll(/from "\.\/([^"]+)"/g)) assert.ok(known.has(file), `${module}: ${file}`);
  }
  // Every element that the script looks up is there.
  const script = await read("app.js");
  for (const [, id] of script.matchAll(/\$\("([^"]+)"\)/g)) assert.ok(html.includes(`id="${id}"`), `#${id}`);
});
