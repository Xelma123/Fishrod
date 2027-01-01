// Keeps the whole page on the device, so that it opens and plays without a
// connection, like an installed app.
//
// Every file is stored when the worker installs, and the page only ever gets
// files from this one store: all of the same version. The deployment replaces
// __VERSION__ with the commit it builds, so each release has a worker and a
// store of its own. A new worker stores the new files and then waits. It takes
// over when no page of the old version is open any more, or when the player
// agrees to reload (see `keepOffline` in app.js), and deletes the old store.

const VERSION = "__VERSION__";
const PREFIX = "fishrod.";
const CACHE = PREFIX + VERSION;
// The stores of releases up to 0.2.0, whose page cannot offer a reload. Their
// successor takes over at once, as it always has.
const OLD_PREFIX = "fishrod-";

const PIECES = ["K", "Q", "R", "B", "N", "P"].flatMap((type) => [`pieces/w${type}.svg`, `pieces/b${type}.svg`]);

const FILES = [
  "./",
  "index.html",
  "style.css",
  "analysis.js",
  "app.js",
  "board.js",
  "brilliant.m4a",
  "chess.js",
  "dom.js",
  "engine.js",
  "engine-worker.js",
  "evaluation.js",
  "fishrod.js",
  "fishrod.wasm",
  "game.js",
  "graph.js",
  "importer.js",
  "lesson.js",
  "levels.js",
  "library.js",
  "moves.js",
  "pgn.js",
  "report.js",
  "review.js",
  "score.js",
  "shelf.js",
  "sound.js",
  "stores.js",
  "study.js",
  "trainer.js",
  "tree.js",
  "words.js",
  "manifest.webmanifest",
  "img/logo-96.png",
  "img/favicon-32.png",
  "img/apple-touch-icon.png",
  "img/icon-192.png",
  "img/icon-512.png",
  "img/icon-maskable-512.png",
  ...PIECES,
];

async function store() {
  const cache = await caches.open(CACHE);
  // From the server, not from the browser's own cache, which may still hold
  // files of the last release.
  await cache.addAll(FILES.map((file) => new Request(file, { cache: "reload" })));
  const names = await caches.keys();
  if (names.some((name) => name.startsWith(OLD_PREFIX))) await self.skipWaiting();
}

async function takeOver() {
  const names = await caches.keys();
  const outdated = names.filter(
    (name) => name !== CACHE && (name.startsWith(PREFIX) || name.startsWith(OLD_PREFIX))
  );
  await Promise.all(outdated.map((name) => caches.delete(name)));
  // On the very first visit, so that this visit works offline already.
  await self.clients.claim();
}

// The stored file if there is one, the network otherwise.
async function answer(request) {
  const cache = await caches.open(CACHE);
  return (await cache.match(request, { ignoreSearch: true })) ?? fetch(request);
}

self.addEventListener("install", (event) => event.waitUntil(store()));
self.addEventListener("activate", (event) => event.waitUntil(takeOver()));
self.addEventListener("message", (event) => {
  if (event.data === "take over") self.skipWaiting();
});
self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET" || new URL(request.url).origin !== self.location.origin) return;
  event.respondWith(answer(request));
});
