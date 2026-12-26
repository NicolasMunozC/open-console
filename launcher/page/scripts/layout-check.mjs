// Automatic layout check with headless Firefox (WebDriver BiDi, no extra deps).
// Builds the test-mode bundle (fake bridge) in a temp directory outside the
// repository, serves it locally under the production CSP, measures every screen
// at each product viewport and writes 1920x1080 screenshots to /tmp/oc-page-shots.
import { spawn } from 'node:child_process';
import { mkdtemp, rm, mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, extname, normalize, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

const root = fileURLToPath(new URL('..', import.meta.url));
const shotsDir = '/tmp/oc-page-shots';

const SIZES = [
  [1920, 1080],
  [1280, 720],
  [3840, 2160],
  [1920, 1200],
  [1024, 768],
  [2400, 1080],
];

const SCENARIOS = [
  { id: 'loading', query: '?screen=loading', expectScreen: 'loading' },
  { id: 'profiles', query: '?screen=profiles', expectScreen: 'profiles' },
  { id: 'opening_profile', query: '?screen=opening_profile', expectScreen: 'opening_profile' },
  { id: 'games', query: '?screen=games', expectScreen: 'games' },
  { id: 'opening_game', query: '?screen=opening_game', expectScreen: 'opening_game' },
  { id: 'playing', query: '?screen=playing', expectScreen: 'playing' },
  { id: 'waiting', query: '?screen=playing&waiting=1&source=1', expectScreen: 'playing' },
  { id: 'waiting_no_source', query: '?screen=playing&waiting=1', expectScreen: 'playing' },
  { id: 'menu', query: '?screen=menu', expectScreen: 'menu' },
  {
    id: 'closing_game',
    query: '?screen=closing_game',
    expectScreen: 'closing_game',
  },
  {
    id: 'closing_profile',
    query: '?screen=closing_profile',
    expectScreen: 'closing_profile',
  },
  {
    id: 'error',
    query: '?screen=error&code=profile_home_missing',
    expectScreen: 'error',
  },
  {
    id: 'confirmClose',
    query: '?screen=menu',
    expectScreen: 'menu',
    expectDialog: 'confirmClose',
    click: '[data-menu-item="close"]',
  },
  {
    id: 'confirmSwitch',
    query: '?screen=menu',
    expectScreen: 'menu',
    expectDialog: 'confirmSwitch',
    click: '[data-menu-item="switch"]',
  },
  {
    id: 'profiles_empty',
    query: '?screen=profiles&empty=profiles',
    expectScreen: 'profiles',
  },
  {
    id: 'profiles_long',
    query: '?screen=profiles&long=1',
    expectScreen: 'profiles',
  },
  {
    id: 'profiles_reconnecting_nopad',
    query: '?screen=profiles&connection=reconnecting&pad=off',
    expectScreen: 'profiles',
  },
  {
    id: 'games_empty',
    query: '?screen=games&empty=games',
    expectScreen: 'games',
  },
  {
    id: 'games_long',
    query: '?screen=games&long=1',
    expectScreen: 'games',
  },
  {
    id: 'games_100',
    query: '?screen=games&hundred=1',
    expectScreen: 'games',
  },
  {
    id: 'games_broken',
    query: '?screen=games&broken=1',
    expectScreen: 'games',
  },
  {
    id: 'games_english_long_nopad',
    query: '?screen=games&locale=en&long=1&connection=reconnecting&pad=off',
    expectScreen: 'games',
  },
  {
    id: 'playing_reconnecting',
    query: '?screen=playing&connection=reconnecting',
    expectScreen: 'playing',
  },
  {
    id: 'error_unknown',
    query: '?screen=error&code=unknown_code&retry=0',
    expectScreen: 'error',
  },
  {
    id: 'menu_english',
    query: '?screen=menu&locale=en',
    expectScreen: 'menu',
  },
];

const MEASURE = `JSON.stringify((() => {
  const problems = [];
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const visible = (el) => {
    const cs = getComputedStyle(el);
    if (cs.display === 'none' || cs.visibility === 'hidden' || Number(cs.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0.5 && r.height > 0.5;
  };
  const skipSelector = '.atmos, .veil, .hero-layer, .hero-fade, .gen-cover, .gen-hero, .hero-derived, .lock-badge, .glyph, svg, .prow-clip > *, .grow-clip > *';
  const allowedScroll = (el) => el.matches('.prow-clip, .grow-clip, .screen, .app, .page, .panel, .gtitle, .gdesc, .gmeta, .ginfo, .top, .hints, .foot-left, .p-main, .games-empty, .hero-cover-large');
  const isClamped = (el, cs) =>
    el.hasAttribute('data-clamp') ||
    cs.textOverflow === 'ellipsis' ||
    (cs.webkitLineClamp && cs.webkitLineClamp !== 'none');
  const all = document.querySelectorAll('body *');
  let checked = 0;
  for (const el of all) {
    if (el.closest(skipSelector) && !el.matches('.prow-clip, .grow-clip')) continue;
    if (!visible(el)) continue;
    checked++;
    const r = el.getBoundingClientRect();
    if (r.left < -1.5 || r.top < -1.5 || r.right > vw + 1.5 || r.bottom > vh + 1.5) {
      problems.push({
        kind: 'outside-viewport',
        el: el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\\s+/).join('.') : ''),
        rect: [Math.round(r.left), Math.round(r.top), Math.round(r.right), Math.round(r.bottom)],
      });
    }
    const cs = getComputedStyle(el);
    const leaf = el.children.length === 0 || ['BUTTON', 'P', 'H1', 'H2'].includes(el.tagName);
    const clips = cs.overflowX !== 'visible' || cs.overflowY !== 'visible';
    if (leaf && clips && !allowedScroll(el) && !isClamped(el, cs)) {
      if (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1) {
        problems.push({
          kind: 'content-overflow',
          el: el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\\s+/).join('.') : ''),
          scroll: [el.scrollWidth, el.scrollHeight],
          client: [el.clientWidth, el.clientHeight],
        });
      }
    }
  }
  const blockSelector = '.top, .hints, .foot-left, .brandline, .pad-note, .grow-clip, .ginfo, .gtitle, .gdesc, .gmeta, .prow-clip, .welcome, .p-empty, .pnotice, .panel, .panel > *, .btn-row, .btn-row > *, .crow, .crow > *, .mstack, .mstack > *, .launch-cover, .mark, .combo-note, .bar, .elapsed, .games-empty, .screen > h1, .screen > p, .screen > .kicker, .screen > .btn, .screen > .btn-row';
  const blocks = [];
  for (const el of document.querySelectorAll(blockSelector)) {
    if (el.closest(skipSelector) && !el.matches('.prow-clip, .grow-clip')) continue;
    if (!visible(el)) continue;
    const r = el.getBoundingClientRect();
    blocks.push({ el, r });
  }
  for (let i = 0; i < blocks.length; i++) {
    for (let j = i + 1; j < blocks.length; j++) {
      const a = blocks[i], b = blocks[j];
      if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
      const w = Math.min(a.r.right, b.r.right) - Math.max(a.r.left, b.r.left);
      const h = Math.min(a.r.bottom, b.r.bottom) - Math.max(a.r.top, b.r.top);
      if (w > 1.5 && h > 1.5) {
        const name = (el) => el.tagName.toLowerCase() + (typeof el.className === 'string' && el.className ? '.' + el.className.trim().split(/\\s+/).join('.') : '');
        problems.push({
          kind: 'overlap',
          a: name(a.el),
          b: name(b.el),
          size: [Math.round(w), Math.round(h)],
        });
      }
    }
  }
  const focused = document.querySelectorAll('.focused');
  if (focused.length > 1) problems.push({ kind: 'multiple-focus', count: focused.length });
  for (const el of focused) {
    if (!visible(el)) problems.push({ kind: 'hidden-focus' });
  }
  const infinite = (document.getAnimations ? document.getAnimations() : []).filter((a) => {
    const timing = a.effect && a.effect.getTiming ? a.effect.getTiming() : null;
    return timing && timing.iterations === Infinity && a.playState === 'running';
  });
  if (infinite.length) problems.push({ kind: 'constant-animation', count: infinite.length });
  let animated = 0;
  for (const el of all) {
    const cs = getComputedStyle(el);
    if (cs.animationName && cs.animationName !== 'none') animated++;
  }
  if (animated) problems.push({ kind: 'css-animation', count: animated });
  const root = document.querySelector('[data-screen]');
  return {
    problems,
    checked,
    screen: root ? root.getAttribute('data-screen') : null,
    dialog: root ? root.getAttribute('data-dialog') : null,
    focusedText: focused.length === 1 ? (focused[0].textContent || '').trim().slice(0, 40) : null,
  };
})())`;

function freePort() {
  return new Promise((res, rej) => {
    const s = createServer();
    s.on('error', rej);
    s.listen(0, '127.0.0.1', () => {
      const p = s.address().port;
      s.close(() => res(p));
    });
  });
}

async function serveStatic(dir) {
  const mime = {
    '.html': 'text/html; charset=utf-8',
    '.js': 'text/javascript; charset=utf-8',
    '.css': 'text/css; charset=utf-8',
    '.svg': 'image/svg+xml',
    '.png': 'image/png',
  };
  const server = createServer(async (req, res) => {
    try {
      const pathname = decodeURIComponent(new URL(req.url, 'http://127.0.0.1').pathname);
      const rel = normalize(pathname === '/' ? '/index.html' : pathname).replace(/^\/+/, '');
      const file = resolve(dir, rel);
      if (!file.startsWith(resolve(dir))) {
        res.writeHead(403);
        res.end();
        return;
      }
      const { readFile } = await import('node:fs/promises');
      const body = await readFile(file);
      res.writeHead(200, { 'Content-Type': mime[extname(file)] || 'application/octet-stream' });
      res.end(body);
    } catch {
      res.writeHead(404);
      res.end();
    }
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return { server, url: `http://127.0.0.1:${server.address().port}` };
}

async function launchFirefox(profileDir) {
  const child = spawn(
    'firefox',
    ['--headless', '--no-remote', '--profile', profileDir, '--remote-debugging-port', '0', 'about:blank'],
    { stdio: ['ignore', 'ignore', 'pipe'], env: { ...process.env, MOZ_HEADLESS: '1' } },
  );
  let wsUrl = null;
  let err = '';
  child.stderr.on('data', (d) => {
    const s = d.toString();
    err += s;
    const m = s.match(/WebDriver BiDi listening on (ws:\/\/[^\s]+)/);
    if (m) { wsUrl = m[1]; child.__wsUrl = wsUrl; }
  });
  const started = Date.now();
  while (!wsUrl && Date.now() - started < 20000) {
    if (child.exitCode !== null) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  if (!wsUrl) {
    child.kill('SIGKILL');
    throw new Error(`Firefox did not open its BiDi socket: ${err.slice(-400)}`);
  }
  return child;
}

async function connectBidi(wsUrl) {
  const ws = new WebSocket(wsUrl + '/session');
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = () => reject(new Error('WebSocket connection failed'));
  });
  let nextId = 0;
  const pending = new Map();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      pending.get(msg.id)(msg);
      pending.delete(msg.id);
    }
  };
  const send = (method, params = {}) =>
    new Promise((resolve) => {
      const id = ++nextId;
      pending.set(id, resolve);
      ws.send(JSON.stringify({ id, method, params }));
    });
  const call = async (method, params) => {
    const res = await send(method, params);
    if (res.type === 'error') {
      throw new Error(`${method}: ${res.error || res.message || JSON.stringify(res)}`);
    }
    return res.result;
  };
  return { ws, call };
}

async function main() {
  const scratch = await mkdtemp(join(tmpdir(), 'oc-page-layout-'));
  const buildDir = join(scratch, 'dist');
  const profileDir = join(scratch, 'profile');
  await mkdir(profileDir, { recursive: true });
  await mkdir(shotsDir, { recursive: true });

  let server;
  let ff;
  let bidi;
  const failures = [];
  try {
    await build({
      root,
      mode: 'test',
      logLevel: 'silent',
      build: { outDir: buildDir, emptyOutDir: true, write: true },
    });
    const served = await serveStatic(buildDir);
    server = served.server;
    const baseUrl = served.url;
    ff = await launchFirefox(profileDir);
    bidi = await connectFromChild(ff);
    const { call } = bidi;
    await call('session.new', { capabilities: {} });
    const tree = await call('browsingContext.getTree', {});
    const context = tree.contexts[0].context;

    const evaluate = async (expression) => {
      const res = await call('script.evaluate', {
        expression,
        target: { context },
        awaitPromise: true,
      });
      if (res.type === 'exception') {
        throw new Error(JSON.stringify(res.exceptionDetails || res));
      }
      return res.result?.value;
    };

    const waitFor = async (predicate, timeout = 5000) => {
      const start = Date.now();
      while (Date.now() - start < timeout) {
        const val = await evaluate(predicate);
        if (val) return val;
        await new Promise((r) => setTimeout(r, 40));
      }
      throw new Error(`Timed out waiting for: ${predicate}`);
    };

    const settle = async () => {
      await evaluate(
        'new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(() => resolve(1), 40))))',
      );
    };

    let checks = 0;
    for (const [w, h] of SIZES) {
      let sizeChecks = 0;
      await call('browsingContext.setViewport', { context, viewport: { width: w, height: h } });
      for (const scenario of SCENARIOS.filter((sc) => !process.env.ONLY || process.env.ONLY.split(',').includes(sc.id))) {
        const url = baseUrl + '/' + scenario.query;
        await call('browsingContext.navigate', { context, url, wait: 'complete' });
        await waitFor(
          `(() => { const root = document.querySelector('[data-screen]'); return !!root && root.getAttribute('data-screen') === ${JSON.stringify(scenario.expectScreen)} && root.getAttribute('data-dialog') === ''; })()`,
        );
        if (scenario.click) {
          await evaluate(`(() => { const el = document.querySelector(${JSON.stringify(scenario.click)}); if (!el) return false; el.click(); return true; })()`);
          await waitFor(
            `(() => { const root = document.querySelector('[data-screen]'); return !!root && root.getAttribute('data-dialog') === ${JSON.stringify(scenario.expectDialog)} && !!document.querySelector('[role="dialog"]'); })()`,
          );
        }
        await settle();
        const raw = await evaluate(MEASURE);
        const res = typeof raw === 'string' ? JSON.parse(raw) : raw;
        checks++;
        sizeChecks++;
        if (!res || res.problems.length > 0) {
          const detail = res && Array.isArray(res.problems) ? res.problems.slice(0, 8) : res || 'no measurement';
          failures.push({ scenario: scenario.id, size: `${w}x${h}`, problems: detail });
          console.log(`FAIL ${scenario.id} @ ${w}x${h}: ${JSON.stringify(detail)}`);
        }
        if (w === 1920 && h === 1080) {
          const shot = await call('browsingContext.captureScreenshot', { context });
          await writeFile(join(shotsDir, `${scenario.id}.png`), Buffer.from(shot.data, 'base64'));
        }
      }
      console.log(`checked ${sizeChecks} scenarios at ${w}x${h}`);
    }
    console.log(`layout checks: ${checks}, failures: ${failures.length}`);
    if (failures.length > 0) process.exitCode = 1;
  } finally {
    try {
      bidi?.ws?.close();
    } catch {}
    if (ff) {
      ff.kill('SIGKILL');
      await new Promise((r) => {
        ff.on('exit', r);
        setTimeout(r, 1500);
      });
    }
    if (server) {
      await new Promise((r) => server.close(r));
    }
    await rm(scratch, { recursive: true, force: true });
  }
}

async function connectFromChild(child) {
  // launchFirefox stores the discovered URL on a symbol-like property.
  const wsUrl = child.__wsUrl;
  if (!wsUrl) throw new Error('missing BiDi URL');
  return connectBidi(wsUrl);
}

main().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
