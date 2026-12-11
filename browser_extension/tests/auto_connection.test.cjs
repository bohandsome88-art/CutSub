const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');

function client({ token = '', protocol = 'cutsub-browser-v1' } = {}) {
  const calls = [];
  const stored = { cutsub_bridge_token: token, cutsub_bridge_instance: token ? 'old-instance' : '' };
  const source = fs.readFileSync(path.join(__dirname, '../background.js'), 'utf8');
  const prefix = source.slice(0, source.indexOf('// Track tab IDs'));
  const context = vm.createContext({
    URL, AbortController, Error, setTimeout, clearTimeout,
    chrome: {
      runtime: { id: 'a'.repeat(32) },
      storage: { local: {
        get: async () => ({ ...stored }),
        set: async values => Object.assign(stored, values)
      } }
    },
    fetch: async (url, options = {}) => {
      calls.push({ url, options });
      if (url.endsWith('/connect')) return {
        ok: true, status: 200,
        json: async () => ({ protocol, token: 'a'.repeat(64), instance: 'current-instance' })
      };
      const authenticated = options.headers?.['X-CutSub-Token'] === 'a'.repeat(64);
      return { ok: authenticated, status: authenticated ? 200 : 401,
        json: async () => ({ protocol, has_task: false }) };
    }
  });
  vm.runInContext(prefix + ';globalThis.call=bridgeFetch;', context);
  return { call: context.call, calls, stored };
}

test('extension connects automatically and authenticates polling without a code', async () => {
  const c = client();
  assert.equal((await (await c.call('/poll')).json()).protocol, 'cutsub-browser-v1');
  assert.equal(c.calls.length, 2);
  assert.equal(c.calls[0].url, 'http://127.0.0.1:18766/connect');
  assert.equal(c.calls[0].options.method, 'POST');
  assert.equal(c.calls[0].options.headers['X-CutSub-Extension'], 'a'.repeat(32));
  assert.equal(c.calls[1].options.headers['X-CutSub-Token'], 'a'.repeat(64));
  assert.equal(c.calls[1].options.headers['X-CutSub-Protocol'], '1');
});

test('simultaneous heartbeat and polling share one automatic connection', async () => {
  const c = client();
  await Promise.all([c.call('/heartbeat'), c.call('/poll'), c.call('/status')]);
  assert.equal(c.calls.filter(call => call.url.endsWith('/connect')).length, 1);
});

test('an app restart refreshes a stale token before retrying a safe GET once', async () => {
  const c = client({ token: 'b'.repeat(64) });
  assert.equal((await c.call('/heartbeat')).ok, true);
  assert.deepEqual(c.calls.map(call => new URL(call.url).pathname), ['/heartbeat', '/connect', '/heartbeat']);
  assert.equal(c.stored.cutsub_bridge_instance, 'current-instance');
});

test('a rejected result is never replayed against a new app session', async () => {
  const c = client({ token: 'b'.repeat(64) });
  const response = await c.call('/result', { method: 'POST', body: '{"task_id":"old-task"}' });
  assert.equal(response.ok, false);
  assert.equal(c.calls.length, 1);
});

test('a pending result after disconnection cannot create a new connection', async () => {
  const c = client();
  await assert.rejects(c.call('/result', { method: 'POST', body: '{"task_id":"old-task"}' }), /connection/i);
  assert.equal(c.calls.length, 0);
});

test('another application protocol is refused before polling', async () => {
  const c = client({ protocol: 'capcap' });
  await assert.rejects(c.call('/poll'), /protocol/i);
  assert.equal(c.calls.length, 1);
});
