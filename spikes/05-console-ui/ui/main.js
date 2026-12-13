// Spike 05: game grid placeholder (S4) + both gamepad paths side by side.
// Everything the page sees is also sent to the app's stdout via ui_log, so the
// spike can be verified from the slot log without looking at the screen.
const T = window.__TAURI__;
const invoke = (cmd, args) => (T ? T.core.invoke(cmd, args) : Promise.resolve());
const report = (msg) => invoke('ui_log', { msg }).catch(() => {});

const games = ['Valheim', 'Hades', 'Celeste', 'Stardew Valley', 'Rocket League', 'Portal 2',
  'Hollow Knight', 'Dead Cells', 'Cuphead', 'Terraria', 'Overcooked 2', 'Brawlhalla'];
const grid = document.getElementById('grid');
games.forEach((g) => { const d = document.createElement('div'); d.className = 'tile'; d.textContent = g; grid.appendChild(d); });
let focus = 0;
function move(dx, dy) {
  const cols = 4; const n = games.length;
  let x = focus % cols + dx, y = Math.floor(focus / cols) + dy;
  x = Math.max(0, Math.min(cols - 1, x)); y = Math.max(0, Math.min(Math.ceil(n / cols) - 1, y));
  focus = Math.min(n - 1, y * cols + x); paint();
}
function paint() { [...grid.children].forEach((t, i) => t.classList.toggle('focus', i === focus)); }
paint();

const logEl = document.getElementById('log');
function show(line) {
  const li = document.createElement('li'); li.textContent = line; logEl.prepend(li);
  while (logEl.children.length > 14) logEl.lastChild.remove();
  report(line);
}

document.addEventListener('keydown', (e) => {
  const k = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
  if (k) move(...k);
  show('key ' + e.key);
});

// --- Path 1: W3C Gamepad API (WebKitGTK -> libmanette) ---
const apiEl = document.getElementById('api');
const hasApi = typeof navigator.getGamepads === 'function';
report('loaded isSecureContext=' + window.isSecureContext + ' getGamepads=' + hasApi + ' ua=' + navigator.userAgent);
window.addEventListener('gamepadconnected', (e) => show('gamepadconnected ' + e.gamepad.index + ' ' + e.gamepad.id + ' mapping=' + e.gamepad.mapping));
window.addEventListener('gamepaddisconnected', (e) => show('gamepaddisconnected ' + e.gamepad.index + ' ' + e.gamepad.id));
const prev = {};
function pollApi() {
  let pads = [];
  try { pads = hasApi ? [...navigator.getGamepads()].filter(Boolean) : []; } catch (err) { apiEl.textContent = 'error: ' + err; }
  apiEl.innerHTML = '';
  if (!hasApi) apiEl.textContent = 'navigator.getGamepads no existe';
  else if (!pads.length) apiEl.textContent = '0 mandos (WebKit los muestra tras pulsar un botón)';
  for (const p of pads) {
    const d = document.createElement('div'); d.className = 'pad';
    const pressed = p.buttons.map((b, i) => (b.pressed ? i : null)).filter((i) => i !== null);
    d.textContent = '#' + p.index + ' ' + p.id + '\n  mapping=' + (p.mapping || '-') + ' botones=' + p.buttons.length + ' ejes=' + p.axes.length +
      '\n  pulsados=[' + pressed.join(',') + '] ejes=[' + p.axes.map((a) => a.toFixed(2)).join(',') + ']';
    apiEl.appendChild(d);
    const was = prev[p.index] || { b: [], a: [] };
    p.buttons.forEach((b, i) => { if (b.pressed !== !!was.b[i]) { show('api #' + p.index + ' button ' + i + (b.pressed ? ' down' : ' up')); if (b.pressed) apiNav(i); } });
    p.axes.forEach((a, i) => { const s = Math.round(a); if (s !== (was.a[i] || 0)) { show('api #' + p.index + ' axis ' + i + ' = ' + a.toFixed(2)); if (i < 2 && s) move(i === 0 ? s : 0, i === 1 ? s : 0); } });
    prev[p.index] = { b: p.buttons.map((b) => b.pressed), a: p.axes.map((a) => Math.round(a)) };
  }
  requestAnimationFrame(pollApi);
}
function apiNav(i) { const m = { 12: [0, -1], 13: [0, 1], 14: [-1, 0], 15: [1, 0] }[i]; if (m) move(...m); }
requestAnimationFrame(pollApi);
let lastCount = -1, lastFocus = '';
setInterval(() => {
  const n = hasApi ? [...navigator.getGamepads()].filter(Boolean).length : -1;
  if (n !== lastCount) { report('api getGamepads count=' + n); lastCount = n; }
  // WebKitGTK only feeds gamepad input to a focused view in an active window.
  const f = 'hasFocus=' + document.hasFocus() + ' visibility=' + document.visibilityState;
  if (f !== lastFocus) { report(f); lastFocus = f; }
}, 1000);

// --- Path 2: evdev read by the Rust side, delivered as Tauri events ---
const evdevEl = document.getElementById('evdev');
const evPads = {};
function paintEvdev() {
  const keys = Object.keys(evPads);
  evdevEl.innerHTML = '';
  if (!keys.length) evdevEl.textContent = '0 mandos';
  for (const k of keys) { const d = document.createElement('div'); d.className = 'pad'; d.textContent = k + ' ' + evPads[k]; evdevEl.appendChild(d); }
}
if (T) {
  T.event.listen('pad', ({ payload: e }) => {
    if (e.kind === 'connected') { evPads[e.path] = e.name; paintEvdev(); show('evdev connected ' + e.path + ' ' + e.name); }
    else if (e.kind === 'disconnected') { delete evPads[e.path]; paintEvdev(); show('evdev disconnected ' + e.path); }
    else if (e.kind === 'button') {
      show('evdev ' + e.path + ' button 0x' + e.code.toString(16) + ' = ' + e.value);
      // BTN_DPAD_UP..RIGHT (0x220..0x223)
      const m = { 0x220: [0, -1], 0x221: [0, 1], 0x222: [-1, 0], 0x223: [1, 0] }[e.code];
      if (m && e.value) move(...m);
    } else if (e.kind === 'axis' && (e.code === 16 || e.code === 17) && e.value) {
      move(e.code === 16 ? Math.sign(e.value) : 0, e.code === 17 ? Math.sign(e.value) : 0); // ABS_HAT0X/Y
    }
  }).then(() => report('evdev listener ready'));
  invoke('evdev_pads').then((m) => { Object.assign(evPads, m || {}); paintEvdev(); });
} else paintEvdev();

setInterval(() => { document.getElementById('clock').textContent = new Date().toLocaleTimeString(); }, 1000);
// First frame: two rAFs after load means the page has been painted once.
requestAnimationFrame(() => requestAnimationFrame(() => report('first-frame')));
