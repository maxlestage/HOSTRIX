// The dashboard, installed: its files are kept, so that it opens without the
// network and says the server cannot be reached. What the API answers is
// never kept here: it holds what only a signed-in person may read. Who asks
// for it, in their account, keeps a little of it on their device, erased when
// they sign out (src/offline.rs).
const CACHE = "hostrix-dashboard-v1";
const FILES = [
  "./",
  "dashboard.css",
  "start.js",
  "hostrix_dashboard.js",
  "hostrix_dashboard_bg.wasm",
  "manifest.webmanifest",
  "icons/icon.svg",
  "icons/icon-192.png",
];

// The same paths as hostrixd keeps for the API.
const ofTheApi = (path) =>
  path === "/health" || path === "/v1" || path.startsWith("/v1/") ||
  path === "/api" || path.startsWith("/api/");

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches.open(CACHE).then((cache) => cache.addAll(FILES)).then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((names) => Promise.all(names.filter((n) => n !== CACHE).map((n) => caches.delete(n))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin || ofTheApi(url.pathname)) {
    return;
  }
  // The network first: a server that was updated shows its new dashboard at
  // once. Without the network, what was kept.
  event.respondWith(
    fetch(request)
      .then((response) => {
        // Not an address with a question: the way back from the provider
        // one signs in with holds its answer.
        if (response.ok && !url.search) {
          const copy = response.clone();
          caches.open(CACHE).then((cache) => cache.put(request, copy));
        }
        return response;
      })
      .catch(() =>
        caches.match(request).then((kept) =>
          kept || (request.mode === "navigate" ? caches.match("./") : Response.error())),
      ),
  );
});
