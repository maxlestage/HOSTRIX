// The service worker of the site: the pages work without network, and the site
// can be installed. installable.ry serves it at /sw.js and writes the four
// constants it reads above this text: PREFIX, CACHE, PRECACHE and OFFLINE.
// The browser only takes a script here: it is the one file not in Rythme.
//
// Pages come from the network first, from their copy when it is down, else the
// offline page of their language. The other files come from their copy at once,
// refreshed behind. Several sites share this address (maxlestage.github.io):
// only the caches whose name starts with PREFIX are read or deleted.

const BASE = new URL("./", self.location.href).pathname;

// A browser refuses to show a page from a copy that says it was redirected.
function plain(response) {
  if (!response.redirected) return response;
  return new Response(response.body, { status: response.status, headers: response.headers });
}

// "reload": the host lets the browser keep a file ten minutes, and an old copy
// must not enter a new cache.
async function fill() {
  const cache = await caches.open(CACHE);
  await Promise.all(PRECACHE.map(async (path) => {
    const response = await fetch(path, { cache: "reload" });
    if (!response.ok) throw new Error(`${path}: ${response.status}`);
    await cache.put(path, plain(response));
  }));
}

self.addEventListener("install", (event) => {
  event.waitUntil(fill().then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((names) => Promise.all(names.filter((name) => name.startsWith(PREFIX) && name !== CACHE).map((name) => caches.delete(name))))
      .then(() => self.clients.claim()),
  );
});

function keep(event, response) {
  if (!response.ok || response.type !== "basic") return;
  const copy = plain(response.clone());
  event.waitUntil(caches.open(CACHE).then((cache) => cache.put(event.request, copy)).catch(() => {}));
}

// The copy of a page, whether its address ends with a slash or not.
async function saved(path) {
  const cache = await caches.open(CACHE);
  const loose = { ignoreVary: true, ignoreSearch: true };
  const bare = path.replace(/[/]$/, "");
  return (await cache.match(path, loose)) || (await cache.match(bare, loose)) || cache.match(`${bare}/`, loose);
}

async function page(event, path) {
  try {
    const response = await fetch(event.request);
    keep(event, response);
    return response;
  } catch {
    const lang = path.slice(BASE.length).split(/[/]/)[0];
    return (await saved(path)) || (await saved(OFFLINE[lang] || OFFLINE.default)) || Response.error();
  }
}

async function file(event) {
  const cache = await caches.open(CACHE);
  const copy = await cache.match(event.request, { ignoreVary: true });
  const network = fetch(event.request).then((response) => {
    keep(event, response);
    return response;
  });
  if (!copy) return network;
  event.waitUntil(network.catch(() => {}));
  return copy;
}

self.addEventListener("fetch", (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin || !url.pathname.startsWith(BASE)) return;
  event.respondWith(request.mode === "navigate" ? page(event, url.pathname) : file(event));
});
