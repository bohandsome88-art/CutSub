const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { JSDOM } = require('jsdom');

test('the popup keeps the latest failure readable after the normal progress timeout', async () => {
  const dom = new JSDOM(fs.readFileSync(path.join(__dirname, '../popup.html'), 'utf8'), {
    url: 'chrome-extension://ibjhnbekbflnachedmijigciebeaihnl/popup.html', runScripts: 'outside-only'
  });
  const store = { connected: false, task_progress: {
    phase: 'error', message: 'Cannot verify fresh chat', at: Date.now() - 120000
  } };
  dom.window.chrome = {
    tabs: { query: async () => [], create: async () => {} },
    storage: { local: {
      get: async (keys, callback) => { callback?.(store); return store; },
      set: async values => Object.assign(store, values)
    }, onChanged: { addListener() {} } }
  };
  dom.window.fetch = async () => { throw new Error('Desktop is closed'); };
  dom.window.AbortController = AbortController;
  dom.window.setInterval = () => 1;
  try {
    dom.window.eval(fs.readFileSync(path.join(__dirname, '../popup.js'), 'utf8'));
    await new Promise(resolve => setImmediate(resolve));
    assert.match(dom.window.document.querySelector('#taskProgressLabel').innerText, /Cannot verify fresh chat/);
  } finally { dom.window.close(); }
});
