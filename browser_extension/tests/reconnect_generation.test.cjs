const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}

function setup({ hold = 'json' } = {}) {
  let liveInstance = 'old-instance';
  let created = 0;
  const token = () => (liveInstance === 'old-instance' ? 'a' : 'b').repeat(64);
  const stored = { cutsub_bridge_token: 'a'.repeat(64), cutsub_bridge_instance: 'old-instance' };
  const entered = deferred();
  const release = deferred();
  const tabs = new Map();
  const prompts = [];
  const results = [];
  const event = () => ({ addListener() {}, removeListener() {} });
  const oldTask = { id: 'old-instance-1', type: 'translate', operation: 'batch',
    session_id: 'old-instance:conversation', job_id: 'old-job', platform: 'chatgpt',
    prompt: 'Obsolete prompt', temporary_chat: true, isolated: true, timeout: 60 };
  const context = vm.createContext({
    URL, AbortController, console: { log() {}, warn() {}, error() {} },
    setInterval() { return 1; }, clearInterval() {},
    setTimeout(fn, ms) { if (ms <= 30000) queueMicrotask(fn); return 1; }, clearTimeout() {},
    fetch: async (url, options = {}) => {
      if (url.endsWith('/connect')) return { ok: true, status: 200,
        json: async () => ({ protocol: 'cutsub-browser-v1', token: token(), instance: liveInstance }) };
      const ok = options.headers?.['X-CutSub-Token'] === token();
      if (url.endsWith('/result')) results.push({ token: options.headers['X-CutSub-Token'], ...JSON.parse(options.body) });
      return { ok, status: ok ? 200 : 401, json: async () => {
        if (url.endsWith('/poll')) {
          if (hold === 'json') { entered.resolve(); await release.promise; }
          return { protocol: 'cutsub-browser-v1', has_task: true, task: oldTask, sync_state: { marker: 'old' } };
        }
        return { protocol: 'cutsub-browser-v1', sync_state: { marker: 'new' } };
      } };
    },
    chrome: {
      debugger: { onDetach: event(), attach: async()=>{}, sendCommand: async()=>{}, detach: async()=>{} },
      storage: { local: {
        get: async () => ({ ...stored, cutsub_run_mode: 'window', cutsub_run_mode_version: 3 }),
        set: async values => {
          if (hold === 'storage' && values.sync_state?.marker === 'old') { entered.resolve(); await release.promise; }
          Object.assign(stored, values);
        }
      } },
      tabs: {
        onRemoved: event(), onUpdated: event(),
        get: async id => tabs.get(id), query: async () => [...tabs.values()],
        update: async id => tabs.get(id), remove: async id => tabs.delete(id),
        create: async ({ url }) => { const tab = { id: ++created, windowId: created, url, status: 'complete' }; tabs.set(tab.id, tab); return tab; },
        sendMessage: async (id, message) => {
          if (hold === 'readiness' && message.action === 'PING') { entered.resolve(); await release.promise; }
          if (message.action === 'CUTSUB_TRANSLATE') prompts.push({ instance: liveInstance, prompt: message.prompt });
          return { success: true, text: '1. Translation', completed: true, temporary_chat: true };
        }
      },
      windows: {
        onRemoved: event(),
        create: async ({ url }) => { const tab = { id: ++created, windowId: created, url, status: 'complete' }; tabs.set(tab.id, tab); return { id: tab.windowId, tabs: [tab] }; },
        remove: async id => tabs.delete(id)
      },
      scripting: { executeScript: async () => [] },
      alarms: { create() {}, onAlarm: event() },
      runtime: { id: 'a'.repeat(32), onInstalled: event(), onStartup: event(), onMessage: event() }
    }
  });
  const source = fs.readFileSync(path.join(__dirname, '../background.js'), 'utf8');
  vm.runInContext(source.replace(/startPolling\(\);\s*$/, 'globalThis.api = { pollCycle, heartbeatCycle, executeTask, postResult };'), context);
  return { ...context.api, stored, prompts, results, entered, release, oldTask,
    restart() { liveInstance = 'new-instance'; } };
}

async function flush() {
  for (let i = 0; i < 12; i++) await new Promise(resolve => setImmediate(resolve));
}

for (const hold of ['json', 'storage']) {
  test(`a late old-instance poll held at ${hold} never submits after reconnect`, async () => {
    const env = setup({ hold });
    const poll = env.pollCycle();
    await env.entered.promise;
    env.restart();
    await env.heartbeatCycle();
    assert.equal(env.stored.cutsub_bridge_instance, 'new-instance');
    env.release.resolve();
    await poll;
    await flush();
    assert.equal(env.prompts.length, 0, 'an obsolete prompt was sent to the browser');
    assert.equal(env.results.filter(result => result.token === 'b'.repeat(64)).length, 0, 'an old result was retargeted to the new app');
  });
}

test('reconnect during readiness prevents a queued translation submission', async () => {
  const env = setup({ hold: 'readiness' });
  const execution = env.executeTask(env.oldTask, { generation: 0, token: 'a'.repeat(64) });
  await env.entered.promise;
  env.restart();
  await env.heartbeatCycle();
  env.release.resolve();
  await execution;
  await flush();
  assert.equal(env.prompts.length, 0);
  assert.equal(env.results.filter(result => result.token === 'b'.repeat(64)).length, 0);
});

test('an old execution cannot post its result with the new instance credential', async () => {
  const env = setup();
  env.restart();
  await env.heartbeatCycle();
  const accepted = await env.postResult('old-instance-1', true, 'Old translation', '',
    { completed: true, temporary_chat: true }, { generation: 0, token: 'a'.repeat(64) });
  assert.equal(accepted, false);
  assert.equal(env.results.length, 0, 'an old result used the new connection');
});
