// Exports the presentation site (site/) as static files for GitHub Pages.
//
// Facile renders the pages on a server; GitHub Pages only serves files. So the
// site is served by `facile serve`, every page is read by following its links,
// and every file the pages and the service worker need is saved next to them.
// GitHub Pages serves a project at https://OWNER.github.io/REPO/, under a path:
// the addresses that start with "/" are moved under that path (BASE_PATH).
//
//   node scripts/export-site-static.mjs http://localhost:3000 _site /HOSTRIX
//
// /en is saved as en.html and en/index.html, / as index.html, and the page of an
// unknown address as 404.html: GitHub Pages finds them under the same addresses.
import { mkdir, writeFile, cp } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const server = (process.argv[2] || 'http://localhost:3000').replace(/\/$/, '');
const out = process.argv[3] || '_site';
const base = (process.argv[4] ?? process.env.BASE_PATH ?? '').replace(/\/$/, '');
const publicDir = join(dirname(fileURLToPath(import.meta.url)), '..', 'site', 'public');

// "/x" becomes BASE + "/x"; "//host" (another site) is left alone.
const under = (path) => (path.startsWith('/') && !path.startsWith('//') ? base + path : path);

function html(text) {
  return text
    .replace(/(\s(?:href|src|data-src|action|poster)=")(\/(?!\/)[^"]*)"/g, (_, a, p) => `${a}${under(p)}"`)
    .replace(/serviceWorker\.register\("(\/[^"]*)"/g, (_, p) => `serviceWorker.register("${under(p)}"`)
    .replace(/"href_matches":"(\/[^"]*)"/g, (_, p) => `"href_matches":"${under(p)}"`);
}

const css = (text) => text.replace(/url\((["']?)(\/(?!\/)[^)"']*)\1\)/g, (_, q, p) => `url(${q}${under(p)}${q})`);

// Facile's runtime names its files with constants: `const WASM_URL = "/_facile/..."`.
const js = (text) => text.replace(/"\/_facile\//g, `"${base}/_facile/`);

// The service worker: the lists of addresses at its top.
function worker(text) {
  return text.replace(/^(const (?:PRECACHE|NETWORK_ONLY|ACCOUNT_PAGES|OFFLINE) = )(.*);$/gm, (_, decl, value) =>
    decl + value.replace(/"(\/(?!\/)[^"]*)"/g, (__, p) => JSON.stringify(under(p))) + ';');
}

function manifest(text) {
  const m = JSON.parse(text);
  m.start_url = under(m.start_url || '/');
  m.scope = under(m.scope || '/');
  m.id = m.start_url;
  for (const icon of m.icons || []) icon.src = under(icon.src);
  return JSON.stringify(m);
}

const pages = new Map(); // path -> html
const files = new Set(['/robots.txt', '/sitemap.xml', '/manifest.webmanifest', '/sw.js']);

async function get(path, { allow404 = false } = {}) {
  const r = await fetch(server + path, { redirect: 'manual' });
  if (!(r.ok || (allow404 && r.status === 404))) throw new Error(`${path}: HTTP ${r.status}`);
  return r;
}

// The service worker names the files kept for offline use, and the offline page.
const sw = await (await get('/sw.js')).text();
const precache = JSON.parse((sw.match(/^const PRECACHE = (\[.*\]);$/m) || [, '[]'])[1]);

// The pages: from "/" and the pages of the service worker, every link of the
// site that is not a file.
const queue = ['/'];
for (const p of precache) (/^\/(_facile|static)\//.test(p) ? files.add(p) : queue.push(p));
while (queue.length) {
  const path = queue.shift();
  if (pages.has(path)) continue;
  const text = await (await get(path)).text();
  pages.set(path, text);
  for (const [, attr, raw] of text.matchAll(/\s(href|src|data-src)="(\/(?!\/)[^"#?]*)/g)) {
    const p = raw || '/';
    if (attr === 'href' && !/^\/(_facile|static)\//.test(p) && !/\.[a-z0-9]+$/i.test(p)) queue.push(p);
    else files.add(p);
  }
}

await mkdir(out, { recursive: true });
const save = async (rel, data) => {
  const file = join(out, rel);
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, data);
};

for (const [path, text] of pages) {
  const page = html(text);
  if (path === '/') await save('index.html', page);
  else {
    await save(path.slice(1) + '.html', page);
    await save(join(path.slice(1), 'index.html'), page);
  }
}

// The files of public/, all of them (og.png is only named by full addresses).
await cp(publicDir, join(out, 'static'), { recursive: true });

for (const path of files) {
  const r = await get(path);
  const type = r.headers.get('content-type') || '';
  if (path === '/sw.js') await save('sw.js', worker(await r.text()));
  else if (path === '/manifest.webmanifest') await save('manifest.webmanifest', manifest(await r.text()));
  else if (path.endsWith('.js') || type.includes('javascript')) await save(path.slice(1), js(await r.text()));
  else if (path.endsWith('.css') || type.includes('text/css')) await save(path.slice(1), css(await r.text()));
  else await save(path.slice(1), Buffer.from(await r.arrayBuffer()));
}

// The page of an unknown address, in French (the language at the root).
const missing = await get('/__page-introuvable__', { allow404: true });
await save('404.html', html(await missing.text()));

console.log(`${pages.size} pages and ${files.size} files exported to ${out} (base path "${base || '/'}")`);
for (const p of pages.keys()) console.log(`  ${p}`);
