import { mount, unmount, flushSync, tick } from 'svelte';
import App from '../src/App.svelte';

export const defaultResponses = {
  status: { ready: true, rebuild_error: null, version: '0.1.0' },
  profiles: {
    profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
  },
  consoles: {
    consoles: [{ index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } }],
  },
  games: {
    games: [{ source: 'steam', id: '332310', name: 'LEGO Worlds', fully_installed: true, state: 'ready', reason: null }],
  },
};

export function makeManualBridge() {
  let connectionCb = null;
  let eventCb = null;
  let currentConnection = 'connecting';
  const requests = [];
  const responses = new Map();
  const failures = new Map();
  const handlers = new Map();
  const firewallCalls = [];
  let firewallHandler = null;
  let doctorCalls = 0;
  let doctorHandler = null;
  const doctorActionCalls = [];
  let doctorActionHandler = null;
  const defaultDoctorRun = {
    exit_code: 0,
    signal: null,
    stdout: 'ok\tconfig\tvalid\n',
    stderr: '',
    stdout_truncated: false,
    stderr_truncated: false,
  };

  function responseFor(op) {
    const key = op.op;
    if (responses.has(key)) {
      const value = responses.get(key);
      return typeof value === 'function' ? value(op) : value;
    }
    if (Object.hasOwn(defaultResponses, key)) return defaultResponses[key];
    return {};
  }

  const bridge = {
    requests,
    setResponse(op, value) {
      responses.set(op, value);
    },
    setFailure(op, error) {
      failures.set(op, error);
    },
    setHandler(op, handler) {
      handlers.set(op, handler);
    },
    clearHandler(op) {
      handlers.delete(op);
    },
    emitConnection(state) {
      currentConnection = state;
      if (connectionCb) connectionCb(state);
    },
    emitEvent(event) {
      if (eventCb) eventCb(event);
    },
    onConnection(cb) {
      connectionCb = cb;
      cb(currentConnection);
      return () => {
        if (connectionCb === cb) connectionCb = null;
      };
    },
    onEvent(cb) {
      eventCb = cb;
      return () => {
        if (eventCb === cb) eventCb = null;
      };
    },
    request(op) {
      requests.push(op);
      const key = op.op;
      if (handlers.has(key)) {
        return Promise.resolve().then(() => handlers.get(key)(op));
      }
      if (failures.has(key)) {
        const error = failures.get(key);
        return Promise.reject(typeof error === 'function' ? error(op) : error);
      }
      return Promise.resolve(responseFor(op));
    },
    firewallCalls,
    setFirewallHandler(handler) {
      firewallHandler = handler;
    },
    clearFirewallCalls() {
      firewallCalls.length = 0;
    },
    get doctorCalls() {
      return doctorCalls;
    },
    setDoctorHandler(handler) {
      doctorHandler = handler;
    },
    clearDoctorCalls() {
      doctorCalls = 0;
    },
    runDoctor() {
      doctorCalls += 1;
      if (doctorHandler) return Promise.resolve().then(() => doctorHandler());
      return Promise.resolve({ ...defaultDoctorRun });
    },
    doctorActionCalls,
    setDoctorActionHandler(handler) {
      doctorActionHandler = handler;
    },
    clearDoctorActionCalls() {
      doctorActionCalls.length = 0;
    },
    runDoctorAction(action) {
      doctorActionCalls.push(JSON.parse(JSON.stringify(action)));
      if (doctorActionHandler) return Promise.resolve().then(() => doctorActionHandler(action));
      if (action && action.id === 'firewall_check') {
        return Promise.resolve({
          kind: 'firewall_status',
          consoles: (action.consoles || []).map((console) => ({ console, state: 'closed' })),
        });
      }
      if (action && action.id === 'firewall_open') {
        return Promise.resolve({ kind: 'firewall_opened', consoles: action.consoles || [] });
      }
      return Promise.resolve({ kind: 'done' });
    },
    openFirewall(console) {
      firewallCalls.push(console);
      if (firewallHandler) return Promise.resolve().then(() => firewallHandler(console));
      return Promise.resolve(null);
    },
    clearRequests() {
      requests.length = 0;
    },
    emittedConnection() {
      return currentConnection;
    },
  };
  return bridge;
}

export function ops(requests) {
  return requests.map((request) => request.op);
}

export async function settle(rounds = 8) {
  for (let i = 0; i < rounds; i++) await Promise.resolve();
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
    async destroy() {
      await unmount(app);
      target.remove();
    },
  };
}

export const text = (root) => (root.textContent || '').replace(/\s+/g, ' ').trim();
