import { mount, unmount, flushSync, tick } from 'svelte';
import App from '../src/App.svelte';

export function baseState(overrides = {}) {
  const s = {
    version: 1,
    console: { name: 'TV comedor' },
    locale: 'es',
    connection: 'ok',
    screen: 'loading',
    profiles: [],
    games: [],
    pad: { connected: true },
    ...overrides,
  };
  return s;
}

export const sampleProfile = (over = {}) => ({
  id: 'alex',
  name: 'Alex',
  status: 'free',
  ...over,
});

export const sampleGame = (over = {}) => ({
  key: 'steam:332310',
  source: 'Steam',
  name: 'LEGO Worlds',
  installed: true,
  description: 'Explora mundos de piezas.',
  genres: ['Aventura'],
  developer: 'TT Games',
  images: {},
  ...over,
});

export function makeManualBridge() {
  let stateCb = null;
  let inputCb = null;
  let current = baseState();
  const actions = [];
  const bridge = {
    actions,
    current() {
      return current;
    },
    onState(cb) {
      stateCb = cb;
      return () => {
        if (stateCb === cb) stateCb = null;
      };
    },
    onInput(cb) {
      inputCb = cb;
      return () => {
        if (inputCb === cb) inputCb = null;
      };
    },
    send(action, arg) {
      actions.push(arg === undefined ? { action } : { action, arg });
    },
    push(state) {
      current = state;
      if (stateCb) stateCb(current);
    },
    merge(patch) {
      current = { ...current, ...patch };
      if (stateCb) stateCb(current);
    },
    input(name) {
      if (inputCb) inputCb(name);
    },
    clearActions() {
      actions.length = 0;
    },
  };
  return bridge;
}

export async function mountApp(bridge) {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const app = mount(App, { target, props: { bridge } });
  await tick();
  return {
    target,
    app,
    async sync(fn) {
      flushSync(fn);
      await tick();
    },
    async push(state) {
      flushSync(() => bridge.push(state));
      await tick();
    },
    async merge(patch) {
      flushSync(() => bridge.merge(patch));
      await tick();
    },
    async input(name) {
      flushSync(() => bridge.input(name));
      await tick();
    },
    async destroy() {
      await unmount(app);
      target.remove();
    },
  };
}

export const text = (root) => (root.textContent || '').replace(/\s+/g, ' ').trim();
