// The site in Chromium: every page in the three languages, at phone and desktop
// widths. Fails on any horizontal scrolling, any element that sticks out of the
// screen, and any error in the console. The islands are woken up by scrolling.
//   node tests/browser/site.cjs http://localhost:3000
const { chromium } = require('playwright');

const base = process.argv[2] || 'http://localhost:3000';
const pages = ['/', '/en', '/es', '/roadmap', '/en/roadmap', '/legal', '/en/legal', '/es/privacy', '/en/offline', '/es/nada'];
const widths = [320, 375, 430, 768, 1280];

(async () => {
  const browser = await chromium.launch();
  let problems = 0;
  for (const path of pages) {
    for (const width of widths) {
      const page = await browser.newPage({ viewport: { width, height: 800 } });
      const errors = [];
      page.on('pageerror', e => errors.push(e.message));
      page.on('console', m => {
        if (m.type() === 'error' && !m.text().includes('status of 404')) errors.push(m.text());
      });
      await page.goto(base + path, { waitUntil: 'networkidle' });
      const height = await page.evaluate(() => document.documentElement.scrollHeight);
      for (let y = 0; y < height; y += 700) {
        await page.evaluate(y => window.scrollTo(0, y), y);
        await page.waitForTimeout(30);
      }
      await page.waitForTimeout(800);
      const r = await page.evaluate(() => {
        const vw = document.documentElement.clientWidth;
        const sw = Math.max(document.documentElement.scrollWidth, document.body.scrollWidth);
        const out = [];
        for (const el of document.querySelectorAll('body *')) {
          if (out.length > 5) break;
          const rc = el.getBoundingClientRect();
          if (rc.width === 0 || (rc.right <= vw + 1 && rc.left >= -1)) continue;
          if (getComputedStyle(el).position === 'fixed') continue;
          let a = el.parentElement, clipped = false;
          while (a && a !== document.body) {
            const cs = getComputedStyle(a);
            if (cs.overflowX !== 'visible' || cs.position === 'fixed') {
              const ar = a.getBoundingClientRect();
              if (ar.right <= vw + 1 && ar.left >= -1) { clipped = true; break; }
            }
            a = a.parentElement;
          }
          if (!clipped) out.push(`${el.tagName.toLowerCase()}.${el.className} (${Math.round(rc.left)} → ${Math.round(rc.right)})`);
        }
        return { vw, sw, out };
      });
      const ok = r.sw <= r.vw && r.out.length === 0 && errors.length === 0;
      if (!ok) problems++;
      console.log(`${ok ? '✓' : '✗'} ${path} at ${width}px` +
        (r.sw > r.vw ? ` — scrolls horizontally (${r.sw} > ${r.vw})` : '') +
        (r.out.length ? ` — sticks out: ${r.out.join(', ')}` : '') +
        (errors.length ? ` — console: ${errors.join(' / ')}` : ''));
      await page.close();
    }
  }
  await browser.close();
  console.log(problems ? `${problems} problem(s)` : 'No horizontal scrolling, no console error.');
  process.exit(problems ? 1 : 0);
})();
