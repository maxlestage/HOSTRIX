// Everything from a phone, for the demonstrations. The dashboard in Chromium,
// on a screen of 390 × 844 points, touched and typed in as a person would.
// Run by scripts/demonstrate.py:
//
//   node scripts/demonstrate-phone.cjs first  PORT PICTURES LINK
//   node scripts/demonstrate-phone.cjs back   PORT PICTURES
//
// first: the link of the installer makes the first account, then the repository
// of the shop is chosen on the GitHub page and deployed.
// back: signed in, the shop is put back to its version before.
//
// PORT: where the port 443 of the server is reached on this machine. The page
// says what it draws in `hostrixDrawn` when `hostrixSay` is set (web.rs).
const { chromium } = require('playwright');

const [, , what, port, pictures, link] = process.argv;
const EMAIL = 'owner@example.com', PASSWORD = 'correct horse battery staple';
const HOME = 'https://hostrix.example.test', PATIENCE = Number(process.env.PATIENCE || 1);

(async () => {
  const browser = await chromium.launch({
    // Everything is on this machine: no proxy on the way.
    args: ['--no-proxy-server', `--host-resolver-rules=MAP *.example.test 127.0.0.1:${port}`],
  });
  const context = await browser.newContext({
    // The authority of the certificates is that of the trial.
    ignoreHTTPSErrors: true, viewport: { width: 390, height: 844 }, hasTouch: true, locale: 'en-GB',
  });
  await context.addInitScript(() => { window.hostrixSay = true; });
  const page = await context.newPage();
  let shots = 0;
  const shot = (name) => page.screenshot({ path: `${pictures}/${what}-${++shots}-${name}.png` });
  const drawn = () => page.evaluate(() => JSON.parse(window.hostrixDrawn || '[]'));

  // The text `wanted` once it is on the screen, scrolled to if it must be.
  const find = async (wanted, { within = 60, last = false } = {}) => {
    const until = Date.now() + within * PATIENCE * 1000;
    const is = typeof wanted === 'string' ? (text) => text === wanted : (text) => wanted.test(text);
    for (let turn = 0; Date.now() < until; turn++) {
      const found = (await drawn()).filter((one) => is(one.text) && one.y > 4 && one.y < 840);
      if (found.length) return last ? found[found.length - 1] : found[0];
      if (turn % 4 === 3) {
        // Down, screen after screen, then from the top again.
        await page.mouse.move(195, 600);
        await page.mouse.wheel(0, turn % 40 === 39 ? -9000 : 420);
      }
      await page.waitForTimeout(250);
    }
    await shot('lost');
    throw new Error(`${wanted} is not on the screen: ${JSON.stringify((await drawn()).map((one) => one.text))}`);
  };
  // The same, once it moves no more: what the server answers pushes it down.
  const settled = async (wanted, options) => {
    for (let before = await find(wanted, options); ;) {
      await page.waitForTimeout(400);
      const now = await find(wanted, options);
      if (now.x === before.x && now.y === before.y) return now;
      before = now;
    }
  };
  const touch = async (wanted, options) => {
    const one = await settled(wanted, options);
    await page.touchscreen.tap(one.x, one.y);
    await page.waitForTimeout(400);
  };
  // Types in the field under the label.
  const write = async (label, text) => {
    const one = await settled(label);
    await page.mouse.click(195, one.y + 28);
    await page.waitForTimeout(200);
    await page.keyboard.type(text, { delay: 15 });
    await page.waitForTimeout(200);
  };

  if (what === 'first') {
    await page.goto(link);
    await write('E-mail', EMAIL);
    await write('Name', 'Max');
    await write('Password', PASSWORD);
    await write('The password again', PASSWORD);
    await shot('account');
    await touch('Make the account');
    await find(/^Max · /);
    await shot('signed-in');
    await touch('Menu');
    await touch('GitHub');
    await shot('github');
    await find('acme/shop');
    await touch('Deploy');
    await find('Create and deploy');
    await shot('new');
    await touch('Create and deploy');
  } else {
    await page.goto(HOME);
    await write('E-mail', EMAIL);
    await write('Password', PASSWORD);
    await touch('Sign in', { last: true });
    await find(/^Max · /);
    await page.goto(`${HOME}/#open=app/shop`);
    await shot('shop');
    await touch('Go back');
    await touch(/^v\d+ · /);
    await shot('back');
    await touch('Do it');
  }
  await page.waitForTimeout(1500);
  await shot('end');
  await browser.close();
})().catch((error) => { console.error(error); process.exit(1); });
