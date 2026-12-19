// Serves an exported site the way GitHub Pages does, to test it before it is
// published: under a path (BASE_PATH), /x answered by x.html or x/index.html,
// 404.html for an unknown address.
//
//   node scripts/serve-pages.mjs _site /HOSTRIX 4000
import { createServer } from 'node:http';
import { readFile, stat } from 'node:fs/promises';
import { extname, join, normalize } from 'node:path';

const root = process.argv[2] || '_site';
const base = (process.argv[3] || '').replace(/\/$/, '');
const port = Number(process.argv[4] || 4000);
const types = {
  '.html': 'text/html; charset=utf-8', '.css': 'text/css', '.js': 'text/javascript',
  '.json': 'application/json', '.webmanifest': 'application/manifest+json', '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml', '.png': 'image/png', '.xml': 'application/xml', '.txt': 'text/plain', '.ry': 'text/plain',
};

const isFile = (f) => stat(f).then((s) => s.isFile(), () => false);

createServer(async (req, res) => {
  let path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  if (base && path === base) { res.writeHead(301, { location: base + '/' }); return res.end(); }
  let file = null;
  if (!base || path.startsWith(base + '/')) {
    path = normalize(path.slice(base.length)).replace(/^(\.\.[/\\])+/, '');
    const f = join(root, path);
    for (const c of path.endsWith('/') ? [join(f, 'index.html')] : [f, f + '.html', join(f, 'index.html')]) {
      if (await isFile(c)) { file = c; break; }
    }
  }
  const status = file ? 200 : 404;
  file ||= join(root, '404.html');
  res.writeHead(status, { 'content-type': types[extname(file)] || 'application/octet-stream' });
  res.end(await readFile(file));
}).listen(port, () => console.log(`http://localhost:${port}${base}/`));
