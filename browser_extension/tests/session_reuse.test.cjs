const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function setup({ mode = 'window', holdReplies = false, queue = [], disconnectedFirstTab = false, failNewChat = false,
  rereadText = '1. First\n2. Second', responseText = 'AI response', rereadFailure = false,
  acceptedThenDisconnected = false, holdReadiness = false, holdCreation = false, readinessFailure = false, rendererFailure = false, holdRenderer = false, holdLoading = false, holdRendererRelease = false } = {}) {
  const rendererEvents = [], rendererWaits = [], rendererReleaseWaits = [], loadDeadlines = [], attachedRenderers = new Set();
  const tabs = new Map();
  const sentTo = [];
  const windowsCreated = [];
  const closedWindows = [];
  const closedTabs = [];
  const replies = new Map();
  const readiness = new Map();
  const creations = [];
  const results = [];
  const aborted = [];
  const freshChats = [];
  const rereads = [];
  const stored = {};
  let messageListener;
  let created = 0;
  const event = () => { const listeners = new Set(); return {
    addListener(fn) { listeners.add(fn); }, removeListener(fn) { listeners.delete(fn); },
    emit(...args) { for (const fn of [...listeners]) fn(...args); }
  }; };
  const context = vm.createContext({
    URL, AbortController, console: { log() {}, warn() {}, error() {} },
    setTimeout(fn, ms) { if(holdLoading && ms===30000) loadDeadlines.push(fn); else if (ms <= 30000) queueMicrotask(fn); return 1; }, clearTimeout() {},
    fetch: async (url, options) => {
      if (url.endsWith('/result')) results.push(JSON.parse(options.body));
      return { ok: true, json: async () => {
        const task = queue.shift();
        return { protocol: "cutsub-browser-v1", has_task: !!task, task };
      } };
    },
    chrome: {
      debugger: {
        onDetach: event(),
        attach: async (target, protocol) => { rendererEvents.push(['attach', target.tabId, protocol]); if(typeof rendererFailure === 'function') rendererFailure(tabs.get(target.tabId)); if(rendererFailure || attachedRenderers.has(target.tabId)) throw Error('Another debugger is attached'); attachedRenderers.add(target.tabId); if(holdRenderer) await new Promise(resolve=>rendererWaits.push(resolve)); },
        sendCommand: async (target, method, params) => { rendererEvents.push(['command', target.tabId, method, params.enabled]); if(holdRendererRelease && params.enabled===false) await new Promise(resolve=>rendererReleaseWaits.push(resolve)); },
        detach: async target => { rendererEvents.push(['detach', target.tabId]); attachedRenderers.delete(target.tabId); context.chrome.debugger.onDetach.emit(target, 'canceled_by_user'); }
      },
      storage: { local: {
        get: async () => ({ ...stored, cutsub_run_mode: mode, cutsub_run_mode_version: 3, cutsub_bridge_token: 'a'.repeat(64) }),
        set: async data => Object.assign(stored, data)
      } },
      tabs: {
        onRemoved: event(),
        onUpdated: { addListener(fn) { if(!holdLoading) queueMicrotask(() => fn(created, { status: holdLoading ? 'loading' : 'complete' }, tabs.get(created))); }, removeListener() {} },
        get: async id => { if (!tabs.has(id)) throw Error('No tab'); return tabs.get(id); },
        query: async () => [...tabs.values()],
        update: async (id, changes) => { Object.assign(tabs.get(id), changes); return tabs.get(id); },
        create: async ({ url }) => {
          if (holdCreation) await new Promise(resolve => creations.push(resolve));
          const id = ++created;
          const tab = { id, windowId: 100, url, status: holdLoading ? 'loading' : 'complete' };
          tabs.set(id, tab);
          return tab;
        },
        remove: async id => { closedTabs.push(id); tabs.delete(id); },
        sendMessage: async (id, message) => {
          if (readinessFailure && message.action === 'PING') throw Error('The response port closed before readiness');
          if (holdReadiness && message.action === 'PING') return new Promise(resolve => readiness.set(id, resolve));
          if (message.action === 'CUTSUB_READ_REPLY') {
            rereads.push(message.task_id);
            if (rereadFailure) return { success: false, error: 'Cannot re-read same completed turn' };
            return { success: true, text: rereadText };
          }
          if (message.action === 'CUTSUB_NEW_CHAT') {
            freshChats.push(id);
            return { success: !failNewChat, error: failNewChat ? 'Cannot verify fresh chat' : '' };
          }
          if (message.action === 'CUTSUB_ABORT') aborted.push(id);
          if (message.action === 'CUTSUB_TRANSLATE') {
            if (disconnectedFirstTab && id === 1) throw Error('Receiving end does not exist');
            sentTo.push(id);
            if (acceptedThenDisconnected && sentTo.length === 1) throw Error("The response port closed after submission");
            if (holdReplies) return new Promise(resolve => replies.set(id, resolve));
          }
          return { success: true, text: responseText, completed: true, temporary_chat: true };
        }
      },
      scripting: { executeScript: async options => {
        if (options.files) { if (acceptedThenDisconnected) return []; throw Error('Receiving end does not exist'); }
        return [{ result: { reply_chars: 30, alerts: [] } }];
      } },
      windows: {
        onRemoved: event(),
        create: async options => {
          windowsCreated.push(options);
          if (holdCreation) await new Promise(resolve => creations.push(resolve));
          const id = ++created;
          const tab = { id, windowId: id, url: options.url, status: holdLoading ? 'loading' : 'complete' };
          tabs.set(id, tab);
          return { id, tabs: [tab] };
        },
        remove: async id => { closedWindows.push(id); tabs.delete(id); }
      },
      alarms: { create() {}, onAlarm: event() },
      runtime: { onInstalled: event(), onStartup: event(), onMessage: { addListener(fn) { messageListener = fn; } } }
    }
  });
  const source = fs.readFileSync(path.join(__dirname, '../background.js'), 'utf8');
  vm.runInContext(source.replace(/startPolling\(\);\s*$/, 'globalThis.bridgeTest = { handleTask, executeTask, pollCycle, activeTasks, handleCanceledIds, invalidateBridgeConnection };'), context);
  const task = (id, operation, platform = 'chatgpt') => context.bridgeTest.handleTask({
    id, type: 'translate', session_id: id, operation, platform, temporary_chat: true, prompt: 'Test'
  });
  return {
    rendererEvents, rendererWaits, rendererReleaseWaits, loadDeadlines, detachRenderer(id) { context.chrome.debugger.onDetach.emit({ tabId: id }, 'canceled_by_user'); },
    closeTab(id) { tabs.delete(id); context.chrome.tabs.onRemoved.emit(id, { isWindowClosing: false }); },
    closeWindow(id) { context.chrome.windows.onRemoved.emit(id); },
    task, tabs, sentTo, windowsCreated, closedWindows, closedTabs, replies, readiness, creations, results, aborted, stored, freshChats, rereads,
    created: () => created, runtimeMessage: (request, sender = { tab: { id: 1 } }, reply = () => {}) => messageListener(request, sender, reply), ...context.bridgeTest,
    progress: id => messageListener({ type: 'CUTSUB_PROGRESS', phase: 'generating', chars: 42 }, { tab: { id } }, () => {})
  };
}

function misleadingTabs(host) {
  return [
    `https://example.org/?q=${host}`,
    `https://example.org/${host}/chat`,
    `https://${host}.evil.example/`,
    `https://evil.${host}/`,
    `https://${host}@evil.example/`,
    `not a URL (${host})`
  ].map((url, index) => ({ id: 90 + index, windowId: 100, url, status: 'complete' }));
}

for (const [platform, host] of [
  ['chatgpt', 'chatgpt.com'], ['chatgpt', 'chat.openai.com'], ['gemini', 'gemini.google.com']
]) {
  test(`${host}: foreground opening selects the real host and preserves misleading tabs`, async () => {
    const env = setup({ mode: 'foreground' });
    const falseTabs = misleadingTabs(host);
    for (const tab of falseTabs) env.tabs.set(tab.id, { ...tab });
    env.tabs.set(99, { id: 99, windowId: 100, url: `https://${host}/`, status: 'complete' });
    await env.handleTask({ id: 'open-real', type: 'open_tab', session_id: 'open-real', platform });
    assert.deepEqual(falseTabs.map(tab => env.tabs.get(tab.id)), falseTabs,
      'a site name in a path, query, username or other hostname must not navigate or activate that tab');
    assert.equal(env.tabs.get(99).active, true);
    assert.equal(env.created(), 0);
    assert.equal(env.results[0].success, true);
  });
}

for (const [platform, host, target] of [
  ['chatgpt', 'chatgpt.com', 'https://chatgpt.com/?temporary-chat=true'],
  ['gemini', 'gemini.google.com', 'https://gemini.google.com/app']
]) {
  test(`${platform}: foreground opening creates a tab when no allowed hostname exists`, async () => {
    const env = setup({ mode: 'foreground' });
    const falseTabs = misleadingTabs(host);
    for (const tab of falseTabs) env.tabs.set(tab.id, { ...tab });
    await env.handleTask({ id: 'open-new', type: 'open_tab', session_id: 'open-new', platform });
    assert.deepEqual(falseTabs.map(tab => env.tabs.get(tab.id)), falseTabs);
    assert.equal(env.created(), 1);
    assert.equal(env.tabs.get(1).url, target);
    assert.equal(env.results[0].success, true);
  });

  for (const mode of ['foreground', 'window']) {
    test(`${platform}/${mode}: a recorded session navigated to another host is replaced`, async () => {
      const env = setup({ mode });
      await env.task('same-session', 'batch', platform);
      const unrelated = { ...env.tabs.get(1), url: `https://example.org/?q=${host}` };
      env.tabs.set(1, { ...unrelated });
      await env.task('same-session', 'batch', platform);
      assert.deepEqual(env.tabs.get(1), unrelated);
      assert.equal(env.created(), 2);
      assert.deepEqual(env.sentTo, [1, 2]);
      assert.ok(env.results.every(row => row.success));
    });
  }

  for (const nextAction of ['open', 'translate']) {
    test(`${platform}: ${nextAction} replaces a pinned tab navigated to another host`, async () => {
      const env = setup({ mode: 'window' });
      await env.handleTask({ id: 'pin', type: 'open_tab', session_id: 'pin', platform });
      const unrelated = { ...env.tabs.get(1), url: `https://example.org/${host}` };
      env.tabs.set(1, { ...unrelated });
      if (nextAction === 'open') {
        await env.handleTask({ id: 'open-again', type: 'open_tab', session_id: 'pin', platform });
      } else {
        await env.task('translate-after-pin', 'batch', platform);
        assert.deepEqual(env.sentTo, [2]);
      }
      assert.deepEqual(env.tabs.get(1), unrelated);
      assert.equal(env.created(), 2);
      assert.ok(env.results.every(row => row.success));
    });
  }
}

test('tab diagnostics report only exact platform hostnames', async () => {
  const env = setup();
  env.tabs.set(90, { id: 90, url: 'https://example.org/?q=chatgpt.com' });
  env.tabs.set(91, { id: 91, url: 'https://gemini.google.com.evil.example/' });
  env.tabs.set(92, { id: 92, url: 'not a URL (chat.openai.com)' });
  const check = () => new Promise(resolve => env.runtimeMessage({ action: 'CHECK_TABS' }, {}, resolve));
  assert.deepEqual({ ...await check() }, {
    geminiOpen: false, chatgptOpen: false, geminiTabId: null, chatgptTabId: null
  });
  env.tabs.set(98, { id: 98, url: 'https://gemini.google.com/app' });
  env.tabs.set(99, { id: 99, url: 'https://chat.openai.com/' });
  assert.deepEqual({ ...await check() }, {
    geminiOpen: true, chatgptOpen: true, geminiTabId: 98, chatgptTabId: 99
  });
});

for (const platform of ['chatgpt', 'gemini']) {
  test(`${platform}: analysis, re-analysis and translation share one popup`, async () => {
    const env = setup();
    await env.task('analysis', 'context', platform);
    await env.task('review-again', 'context', platform);
    await env.task('translation', 'batch', platform);
    assert.equal(env.created(), 1);
    assert.deepEqual(env.sentTo, [1, 1, 1]);
    await env.handleTask({ id: 'cleanup', type: 'cleanup_session', session_id: 'translation', platform });
    assert.deepEqual(env.closedWindows, [1]);
  });
}

test('structured analysis re-reads the same turn once before a format retry', async () => {
  const rereadText = '{"segments":[{"narration":"Recap","cue_ids":[2]}]}';
  const env = setup({ rereadText });
  await env.executeTask({ id: 'recap', type: 'translate', session_id: 'recap-session',
    operation: 'summary', platform: 'chatgpt', json_reply_key: 'segments', prompt: 'Test' });
  assert.deepEqual(env.rereads, ['recap']);
  assert.equal(env.sentTo.length, 1);
  assert.equal(env.results[0].text, rereadText);
});

test('a closed analysis tab is replaced', async () => {
  const env = setup();
  await env.task('analysis', 'context');
  env.tabs.clear();
  await env.task('translation', 'batch');
  assert.equal(env.created(), 2);
  assert.deepEqual([...env.sentTo].sort(), [1, 2]);
});

test('analysis tabs are not transferred across platforms', async () => {
  const env = setup();
  await env.task('analysis', 'context', 'gemini');
  await env.task('translation', 'batch', 'chatgpt');
  assert.equal(env.created(), 2);
  assert.deepEqual([...env.sentTo].sort(), [1, 2]);
});

const flush = async () => { for (let i = 0; i < 80; i++) await Promise.resolve(); };
const batchTask = (id, platform = 'chatgpt') => ({
  id, type: 'translate', session_id: `session-${id}`, operation: 'batch',
  isolated: true, platform, temporary_chat: true, prompt: 'Test'
});

test('CapCap-sized background and pinned browser windows use 960 by 760 pixels', async () => {
  const background = setup({ mode: 'window' });
  await background.executeTask(batchTask('background-window'));
  assert.deepEqual(
    background.windowsCreated.map(({ width, height }) => [width, height]),
    [[960, 760]],
    'the translation popup must use the requested dimensions'
  );

  const pinned = setup({ mode: 'window' });
  await pinned.handleTask({
    id: 'open-pinned', type: 'open_tab', session_id: 'pinned',
    platform: 'chatgpt', temporary_chat: true
  });
  assert.deepEqual(
    pinned.windowsCreated.map(({ width, height }) => [width, height]),
    [[960, 760]],
    'the user-requested popup must use the requested dimensions'
  );
});

test('reply from the unfocused translation window reaches the desktop result bridge', async () => {
  const env = setup({ mode: 'window', holdReplies: true });
  const running = env.executeTask(batchTask('covered-window'));
  await flush();
  assert.equal(env.windowsCreated[0].focused, false);
  env.replies.get(1)({ success: true, text: '1. Answer', completed: true, temporary_chat: true });
  await running;
  assert.deepEqual(
    env.results.filter(result => result.task_id === 'covered-window').map(result => [result.success, result.text]),
    [[true, '1. Answer']]
  );
});

test('a completed reply is published proactively while the hidden response port is still open', async () => {
  const env = setup({ mode: 'window', holdReplies: true });
  const running = env.executeTask(batchTask('hidden-proactive'));
  await flush();
  env.runtimeMessage({
    type: 'CUTSUB_RESULT', task_id: 'hidden-proactive', success: true,
    text: '1. Answer', completed: true, temporary_chat: true
  });
  await flush();
  assert.deepEqual(
    env.results.filter(result => result.task_id === 'hidden-proactive').map(result => [result.success, result.text]),
    [[true, '1. Answer']],
    'the desktop must receive the answer before the long content-script response resolves'
  );
  env.replies.get(1)({ success: true, text: '1. Answer', completed: true, temporary_chat: true });
  await running;
  assert.equal(env.results.filter(result => result.task_id === 'hidden-proactive').length, 1);
});

test('a proactive completed answer releases its worker without waiting for the old response port', async () => {
  const env = setup({ mode: 'window', holdReplies: true });
  const running = env.executeTask(batchTask('hidden-release'));
  await flush();
  env.runtimeMessage({
    type: 'CUTSUB_RESULT', task_id: 'hidden-release', success: true,
    text: '1. Answer', completed: true, temporary_chat: true
  });
  await flush();
  assert.equal(env.activeTasks.has('hidden-release'), false,
    'the finished hidden worker must release its slot for the next batch');
  await running;
  assert.deepEqual(env.closedWindows, [1]);
  assert.equal(env.results.filter(row => row.task_id === 'hidden-release').length, 1);
});

test('a proactive answer from another tab cannot replace the assigned worker reply', async () => {
  const env = setup({ mode: 'window', holdReplies: true });
  const running = env.executeTask(batchTask('assigned-only'));
  await flush();
  env.runtimeMessage({
    type: 'CUTSUB_RESULT', task_id: 'assigned-only', success: true,
    text: 'Wrong answer', completed: true, temporary_chat: true
  }, { tab: { id: 99 } });
  await flush();
  assert.equal(env.results.length, 0, 'only the assigned browser tab may return this task');
  env.replies.get(1)({ success: true, text: 'Right answer', completed: true, temporary_chat: true });
  await running;
  assert.deepEqual(env.results.map(row => row.text), ['Right answer']);
});

test('proactive structured output uses the same completed-turn reread before desktop delivery', async () => {
  const answer = '{"segments":[{"narration":"Recap","cue_ids":[2]}]}';
  const env = setup({ mode: 'window', holdReplies: true, rereadText: answer });
  const running = env.executeTask({ ...batchTask('hidden-json'), operation: 'summary', json_reply_key: 'segments' });
  await flush();
  env.runtimeMessage({
    type: 'CUTSUB_RESULT', task_id: 'hidden-json', success: true,
    text: 'Incomplete JSON', completed: true, temporary_chat: true
  });
  await flush();
  assert.deepEqual(env.results.map(row => row.text), [answer],
    'both result channels must use the shared output validation path');
  await running;
  assert.deepEqual(env.sentTo, [1], 'rereading must never submit the prompt again');
});
test('sequential cleanup aborts the active turn, rejects its late reply and preserves a borrowed tab', async () => {
  const env = setup({ mode: 'foreground', holdReplies: true });
  env.tabs.set(99, { id: 99, windowId: 100, url: 'https://chatgpt.com/?temporary-chat=true', status: 'complete' });
  const running = env.executeTask({ ...batchTask('sequential'), isolated: false, session_id: 'single-session', keep_open: false });
  await flush();
  assert.deepEqual(env.sentTo, [99]);
  await env.handleTask({ id: 'cleanup-single', type: 'cleanup_session', session_id: 'single-session', platform: 'chatgpt', close_owned: false });
  env.replies.get(99)({ success: true, text: 'late canceled result' });
  await running;
  assert.ok(env.aborted.includes(99), 'cleanup must stop the sequential page turn');
  assert.ok(env.tabs.has(99), 'the user tab must remain open');
  assert.equal(env.results.some(row => row.task_id === 'sequential' && row.success), false, 'a canceled sequential turn must not publish');
});

test('connection replacement preserves a borrowed single-session user tab', async () => {
  const env = setup({ mode: 'foreground' });
  env.tabs.set(99, { id: 99, windowId: 100, url: 'https://chatgpt.com/?temporary-chat=true', status: 'complete' });
  await env.executeTask({ ...batchTask('single'), isolated: false, keep_open: false });
  await env.invalidateBridgeConnection();
  assert.ok(env.tabs.has(99), 'reconnection may discard mappings but must not close the user tab');
  assert.equal(env.closedTabs.includes(99), false);
});

for (const platform of ['chatgpt', 'gemini']) {
  test(`${platform}: the first foreground worker can adopt an owned analysis tab`, async () => {
    const env = setup({ mode: 'foreground' });
    await env.task('analysis', 'context', platform);
    await env.executeTask({ ...batchTask('first', platform), keep_open: true });
    await env.executeTask({ ...batchTask('second', platform), keep_open: true });
    assert.equal(env.created(), 2, 'two workers must not leave a third owned analysis tab behind');
    assert.deepEqual(env.sentTo, [1, 1, 2]);
    await env.invalidateBridgeConnection();
    assert.equal(env.tabs.size, 0, 'all owned foreground tabs are released');
  });
}

for (const platform of ['chatgpt', 'gemini']) {
  for (const mode of ['window', 'foreground']) {
    test(`${platform}/${mode}: parallel replies remain isolated and both sessions close`, async () => {
      const env = setup({ mode, holdReplies: true });
      // An existing user tab must not be used or closed by isolated workers.
      env.tabs.set(99, { id: 99, windowId: 100, url: platform === 'chatgpt' ? 'https://chatgpt.com/' : 'https://gemini.google.com/app' });
      const first = env.executeTask(batchTask('first', platform));
      const second = env.executeTask(batchTask('second', platform));
      await flush();
      assert.deepEqual([...env.sentTo].sort(), [1, 2]);
      env.progress(1);
      assert.equal(env.stored.task_progress.task_id, 'first');
      env.progress(2);
      assert.equal(env.stored.task_progress.task_id, 'second');
      env.progress(99);
      assert.equal(env.stored.task_progress.task_id, 'second');
      env.replies.get(2)({ success: true, text: 'second answer' });
      await second;
      assert.equal(env.activeTasks.size, 1);
      env.replies.get(1)({ success: true, text: 'first answer' });
      await first;
      assert.deepEqual(env.results.map(r => [r.task_id, r.text]), [['second', 'second answer'], ['first', 'first answer']]);
      assert.equal(env.tabs.size, 1);
      assert.ok(env.tabs.has(99));
      assert.ok(env.results.filter(row => row.task_id.startsWith('cleanup-')).every(row => row.success));
      assert.deepEqual(mode === 'window' ? env.closedWindows : env.closedTabs, [2, 1]);
    });
  }
}

test('polling starts at most four tasks and fills a freed slot', async () => {
  const queue = ['a', 'b', 'c', 'd', 'e'].map(id => batchTask(id));
  const env = setup({ holdReplies: true, queue });
  for (let i = 0; i < 4; i++) await env.pollCycle();
  await flush();
  await env.pollCycle();
  assert.equal(env.activeTasks.size, 4);
  assert.equal(queue.length, 1);
  assert.equal(env.created(), 4);
  env.replies.get(2)({ success: true, text: 'b answer' });
  await flush();
  await env.pollCycle();
  await flush();
  assert.equal(env.activeTasks.size, 4);
  assert.equal(queue.length, 0);
  assert.deepEqual([...env.sentTo].sort(), [1, 2, 3, 4, 5]);
  env.replies.get(1)({ success: true, text: 'a answer' });
  env.replies.get(3)({ success: true, text: 'c answer' });
  env.replies.get(4)({ success: true, text: 'd answer' });
  env.replies.get(5)({ success: true, text: 'e answer' });
  await flush();
  assert.equal(env.activeTasks.size, 0);
});

test('canceling one worker aborts its own tab and ignores a late answer', async () => {
  const env = setup({ holdReplies: true });
  const first = env.executeTask(batchTask('first'));
  const second = env.executeTask(batchTask('second'));
  await flush();
  env.handleCanceledIds(['first']);
  await first;
  assert.deepEqual(env.aborted, [1]);
  assert.equal(env.activeTasks.size, 1);
  assert.ok(env.tabs.has(2));
  env.replies.get(1)({ success: true, text: 'late answer' });
  env.replies.get(2)({ success: true, text: 'second answer' });
  await second;
  await flush();
  assert.deepEqual(env.results.map(r => [r.task_id, r.success]), [['first', false], ['second', true]]);
  assert.equal(env.tabs.size, 0);
});

test('a canceled worker never submits even when tab creation finishes later', async () => {
  const env = setup({ holdReplies: true });
  const task = env.executeTask(batchTask('first'));
  env.handleCanceledIds(['first']);
  await task;
  await flush();
  assert.deepEqual(env.sentTo, []);
  assert.equal(env.tabs.size, 0);
  assert.equal(env.results.length, 1);
  assert.equal(env.results[0].success, false);
});

test('only one parallel worker can claim the dedicated analysis conversation', async () => {
  const env = setup();
  await env.task('analysis', 'context');
  await Promise.all([env.handleTask(batchTask('first')), env.handleTask(batchTask('second'))]);
  assert.equal(env.created(), 2);
  assert.deepEqual(env.sentTo, [1, 1, 2]);
  assert.equal(env.tabs.size, 0);
});

test('a disconnected tab reports failure without recreating or resending', async () => {
  const env = setup({ disconnectedFirstTab: true });
  await env.executeTask(batchTask('first'));
  assert.equal(env.created(), 1);
  assert.deepEqual(env.closedWindows, [1]);
  assert.equal(env.tabs.size, 0);
  assert.equal(env.results.length, 1);
  assert.equal(env.results[0].success, false);
});

test('diagnostics inspect assigned tabs and leave unrelated tabs alone', async () => {
  const env = setup({ holdReplies: true });
  env.tabs.set(99, { id: 99, url: 'https://chatgpt.com/' });
  const running = env.executeTask(batchTask('first'));
  await flush();
  await env.executeTask({ id: 'diagnostic', type: 'diagnose_tasks' });
  const snapshot = JSON.parse(env.results[0].text);
  assert.equal(snapshot.length, 1);
  assert.equal(snapshot[0].task_id, 'first');
  assert.equal(snapshot[0].tab_id, 1);
  assert.equal(snapshot[0].reply_chars, 30);
  assert.deepEqual(env.sentTo, [1]);
  assert.ok(env.tabs.has(99));
  env.replies.get(1)({ success: true, text: 'answer' });
  await running;
});

for (const platform of ['chatgpt', 'gemini']) {
  for (const mode of ['window', 'foreground']) {
    test(`${platform}/${mode}: four workers reuse windows over three waves with fresh chats`, async () => {
      const env = setup({ mode, holdReplies: true });
      env.tabs.set(99, { id: 99, url: 'https://chatgpt.com/' });
      for (let wave = 0; wave < 3; wave++) {
        const jobs = Array.from({length: 4}, (_, i) => env.executeTask({
          ...batchTask(`wave-${wave}-${i}`, platform), session_id: `worker-${i}`,
          keep_open: true, new_chat: true
        }));
        await flush();
        assert.equal(env.created(), 4);
        assert.equal(env.activeTasks.size, 4);
        // Finish out of order. Each subsequent wave must use these same tabs.
        for (const id of [4, 2, 1, 3]) env.replies.get(id)({ success: true, text: 'answer' });
        await Promise.all(jobs);
        assert.equal(env.tabs.size, 5);
      }
      assert.equal(env.freshChats.length, 12);
      assert.equal(env.sentTo.length, 12);
      assert.equal(env.closedWindows.length + env.closedTabs.length, 0);
      for (let i = 0; i < 4; i++) await env.executeTask({
        id: `cleanup-${i}`, type: 'cleanup_session', session_id: `worker-${i}`, close_owned: true
      });
      assert.equal(env.tabs.size, 1);
      assert.ok(env.tabs.has(99));
    });
  }
}

test('a failed fresh-chat verification never sends the batch into old history', async () => {
  const env = setup({ failNewChat: true });
  await env.executeTask({ ...batchTask('first'), keep_open: true, new_chat: true });
  assert.equal(env.created(), 1);
  assert.equal(env.freshChats.length, 2); // UI attempt and same-tab navigation fallback.
  assert.deepEqual(env.sentTo, []);
  assert.equal(env.results[0].success, false);
  assert.equal(env.tabs.size, 0);
});

test('session cleanup cancels a busy worker and prevents late reopening/submission', async () => {
  const env = setup({ holdReplies: true });
  const task = { ...batchTask('first'), keep_open: true, new_chat: true };
  const running = env.executeTask(task);
  await flush();
  await env.executeTask({ id: 'cleanup', type: 'cleanup_session', session_id: task.session_id, close_owned: true });
  await running;
  env.replies.get(1)({ success: true, text: 'late' });
  await flush();
  assert.equal(env.tabs.size, 0);
  assert.equal(env.results.filter(r => r.task_id === 'first' && r.success).length, 0);
  await env.executeTask({ ...task, id: 'late-job' });
  assert.equal(env.tabs.size, 0);
  assert.equal(env.sentTo.length, 1);
});

test('malformed completed output is read again from the same task without resending', async () => {
  const env = setup();
  await env.executeTask({ ...batchTask('first'), expected_cues: 2 });
  assert.deepEqual(env.sentTo, [1]);
  assert.deepEqual(env.rereads, ['first']);
  assert.equal(env.results[0].text, '1. First\n2. Second');
});

test('verified numbered output is retained when rereading the completed reply fails', async () => {
  const env = setup({ responseText: '1. Verified first cue', rereadFailure: true });
  await env.executeTask({ ...batchTask('partial'), expected_cues: 2 });
  assert.deepEqual(env.sentTo, [1]);
  assert.deepEqual(env.rereads, ['partial']);
  assert.equal(env.results[0].success, true);
  assert.equal(env.results[0].text, '1. Verified first cue');
  assert.equal(env.results[0].completed, true);
  assert.equal(env.results[0].temporary_chat, true);
});

for (const platform of ['chatgpt','gemini']) {
  test(`${platform}: context from another native job is never reused`, async () => {
    const env=setup();
    const base={type:'translate',platform,temporary_chat:true,prompt:'Test',keep_open:true};
    await env.handleTask({...base,id:'a',session_id:'a',job_id:'job-a',operation:'context'});
    await env.handleTask({...base,id:'b',session_id:'b',job_id:'job-b',operation:'batch'});
    assert.equal(env.created(),2);
    assert.equal(env.results.at(-1).completed,true);
    assert.equal(env.results.at(-1).temporary_chat,true);
  });
}

test('an uncertain response-channel failure accepts the independent reply without replaying the submitted prompt', async () => {
  const env=setup({acceptedThenDisconnected:true});
  const running=env.executeTask(batchTask('once'));
  await flush();
  assert.equal(env.sentTo.length,1);
  assert.equal(env.results.length,0,'a closed response port is not proof the submitted turn failed');
  env.runtimeMessage({ type:'CUTSUB_RESULT',task_id:'once',success:true,text:'Recovered answer',completed:true,temporary_chat:true });
  await running;
  assert.deepEqual(env.results.map(row=>[row.success,row.text]),[[true,'Recovered answer']]);
  assert.equal(env.sentTo.length,1);
  assert.equal(env.activeTasks.size,0);
});

test('canceling after a response-channel failure still releases the worker', async () => {
  const env=setup({acceptedThenDisconnected:true});
  const running=env.executeTask(batchTask('canceled-port'));
  await flush();
  env.handleCanceledIds(['canceled-port']);
  await running;
  env.runtimeMessage({ type:'CUTSUB_RESULT',task_id:'canceled-port',success:true,text:'Late answer',completed:true,temporary_chat:true });
  await flush();
  assert.equal(env.sentTo.length,1);
  assert.equal(env.activeTasks.size,0);
  assert.equal(env.results.some(row=>row.success),false);
});

test('response-channel failure during readiness fails before any translation is submitted', async () => {
  const env=setup({readinessFailure:true});
  await env.executeTask(batchTask('no-readiness'));
  assert.equal(env.sentTo.length,0);
  assert.equal(env.results.at(-1).success,false);
  assert.equal(env.activeTasks.size,0);
});

test('canceling during readiness never submits a prompt afterward', async () => {
  const env = setup({ holdReadiness: true });
  const pending = env.executeTask(batchTask('before-send'));
  await flush();
  assert.ok(env.readiness.has(1));
  env.handleCanceledIds(['before-send']);
  env.readiness.get(1)({ status: 'ok' });
  await pending;
  await flush();
  assert.deepEqual(env.sentTo, []);
});

for (const mode of ['window', 'foreground']) {
  for (const stop of ['cancel', 'reconnect']) {
    test(`${mode}: ${stop} during sequential creation disposes the late owned resource`, async () => {
      const env = setup({ mode, holdCreation: true });
      const running = env.executeTask({ ...batchTask('late-created'), isolated: false, keep_open: false });
      await flush();
      assert.equal(env.creations.length, 1);
      if (stop === 'reconnect') await env.invalidateBridgeConnection();
      else await env.handleTask({ id: 'close-pending', type: 'cleanup_session', session_id: 'session-late-created', platform: 'chatgpt', close_owned: false });
      env.creations.shift()();
      await running;
      await flush();
      assert.deepEqual(env.sentTo, [], 'a canceled acquisition must never submit');
      assert.equal(env.tabs.size, 0, 'an owned resource created after cancellation must be released');
      assert.deepEqual(mode === 'window' ? env.closedWindows : env.closedTabs, [1]);
    });
  }
}


test('closing a translating tab fails promptly instead of waiting for its reply timeout', async () => {
  const env = setup({ holdReplies: true });
  const running = env.executeTask(batchTask('closed-tab'));
  await flush();
  try {
    assert.deepEqual(env.sentTo, [1]);
    env.closeTab(1);
    await flush();
    assert.equal(env.activeTasks.size, 0, 'closed tab still occupies a translation slot');
    assert.equal(env.results.length, 1);
    assert.equal(env.results[0].success, false);
    assert.match(env.results[0].error, /closed/i);
  } finally {
    env.replies.get(1)?.({ success: false, error: 'cleanup' });
    await running;
  }
});

test('closing one worker window fails only that worker and preserves another conversation', async () => {
  const env = setup({ holdReplies: true });
  const first = env.executeTask(batchTask('closed-window'));
  const second = env.executeTask(batchTask('other-window'));
  await flush();
  try {
    assert.equal(env.activeTasks.size, 2);
    env.closeWindow(1);
    await flush();
    assert.equal(env.activeTasks.size, 1, 'the closed worker was not released independently');
    assert.equal(env.results.find(r => r.task_id === 'closed-window')?.success, false);
    assert.equal(env.results.some(r => r.task_id === 'other-window'), false);
    env.replies.get(2)({ success: true, text: '1. Other reply', completed: true, temporary_chat: true });
    await flush();
    assert.equal(env.results.find(r => r.task_id === 'other-window')?.text, '1. Other reply');
  } finally {
    for (const reply of env.replies.values()) reply({ success: false, error: 'cleanup' });
    await Promise.all([first, second]);
  }
});


test('renderer protection spans the pending reply and releases without stealing browser focus', async () => {
 const env=setup({holdReplies:true});
 const running=env.executeTask(batchTask('protected-renderer'));
 await flush();
 try {
  assert.deepEqual(env.rendererEvents,[['attach',1,'1.3'],['command',1,'Emulation.setFocusEmulationEnabled',true]]);
  assert.deepEqual(env.sentTo,[1]);
  assert.equal(env.windowsCreated[0].focused,false);
  env.replies.get(1)({success:true,text:'1. Answer',completed:true,temporary_chat:true});
  await running;
  assert.equal(env.results[0].success,true);
  assert.deepEqual(env.rendererEvents.at(-1),['detach',1]);
  assert.equal(env.results.length,1,'own renderer cleanup must not fail an already completed task');
 }finally{env.replies.get(1)?.({success:false,error:'cleanup'});await running;}
});

test('CapCap input continues after optional renderer attach refusal and preserves the other debugger',async()=>{
 const env=setup({rendererFailure:true});
 await env.executeTask(batchTask('attach-refused'));
 assert.equal(env.sentTo.length,1,'optional renderer protection blocked the CapCap input path');
 assert.equal(env.results[0].success,true);
 assert.equal(env.rendererEvents.some(e=>e[0]==='detach'),false,'must not detach someone else debugger');
});

test('a user removing renderer protection terminates only the matching pending task',async()=>{
 const env=setup({holdReplies:true});
 const running=env.executeTask(batchTask('renderer-detached'));
 await flush();
 try{
  env.detachRenderer(1); await flush();
  assert.equal(env.activeTasks.size,0);
  assert.equal(env.results[0]?.success,false);
  assert.match(env.results[0]?.error||'',/protection|debugger|renderer/i);
 }finally{env.replies.get(1)?.({success:false,error:'cleanup'});await running;}
});

test('cancel while renderer attach is pending never sends a prompt and releases a late attachment',async()=>{
 const env=setup({holdRenderer:true,holdReplies:true});
 const running=env.executeTask(batchTask('cancel-attach'));
 await flush();
 try{
  assert.equal(env.sentTo.length,0,'prompt sent before renderer protection was established');
  env.handleCanceledIds(['cancel-attach']);await running;
  for(const release of env.rendererWaits)release();await flush();
  assert.equal(env.sentTo.length,0);
  assert.equal(env.activeTasks.size,0);
  assert.equal(env.rendererEvents.filter(e=>e[0]==='detach').length,1);
 }finally{for(const release of env.rendererWaits)release();for(const reply of env.replies.values())reply({success:false,error:'cleanup'});env.handleCanceledIds(['cancel-attach']);await running;}
});


test('closing a browser during initial loading never recreates it or submits a late prompt',async()=>{
 const env=setup({holdLoading:true,holdReplies:true});
 const running=env.executeTask(batchTask('close-loading'));
 await flush();
 try{
  assert.equal(env.created(),1);
  env.closeTab(1);env.closeWindow(1);await flush();
  assert.equal(env.activeTasks.size,0,'closed loading browser still owns a worker');
  assert.equal(env.results[0]?.success,false);
  for(const deadline of [...env.loadDeadlines])deadline();await flush();
  assert.equal(env.created(),1,'closing the window must never create a fallback tab');
  assert.deepEqual(env.sentTo,[]);
 }finally{env.handleCanceledIds(['close-loading']);for(const deadline of [...env.loadDeadlines])deadline();for(const reply of env.replies.values())reply({success:false,error:'cleanup'});await running;}
});

test('a retained conversation becomes reusable only after its renderer detach completes',async()=>{
 const env=setup({holdReplies:true,holdRendererRelease:true});
 const first=env.executeTask({...batchTask('release-first'),session_id:'retained',keep_open:true});
 await flush();
 let second;
 try{
  env.replies.get(1)({success:true,text:'1. First',completed:true,temporary_chat:true});await flush();
  assert.equal(env.rendererReleaseWaits.length,1);
  assert.equal(env.results.length,0,'desktop was told to reuse a still-attached browser tab');
  env.rendererReleaseWaits.shift()();await first;
  second=env.executeTask({...batchTask('release-next'),session_id:'retained',keep_open:true});await flush();
  assert.deepEqual(env.sentTo,[1,1]);
  assert.equal(env.created(),1);
  env.replies.get(1)({success:true,text:'1. Next',completed:true,temporary_chat:true});await flush();
  env.rendererReleaseWaits.shift()();await second;
  assert.deepEqual(env.results.map(r=>[r.task_id,r.success]),[['release-first',true],['release-next',true]]);
 }finally{for(const release of env.rendererReleaseWaits)release();for(const reply of env.replies.values())reply({success:false,error:'cleanup'});env.handleCanceledIds(['release-first','release-next']);await first;if(second)await second;}
});


test('a failed fresh-chat step remains visible after the task releases its worker', async () => {
  const env = setup({ failNewChat: true });
  await env.executeTask({ ...batchTask('fresh-failed'), new_chat: true });
  assert.equal(env.sentTo.length, 0);
  assert.equal(env.results[0].success, false);
  assert.equal(env.stored.task_progress.phase, 'error');
  assert.match(env.stored.task_progress.message, /fresh chat/i);
});

test('a new translation replaces the previous task error before waiting for its reply', async () => {
  const env = setup({ holdReplies: true });
  env.stored.task_progress = { phase: 'error', message: 'Previous failure', task_id: 'old' };
  const running = env.executeTask(batchTask('next-attempt'));
  await flush();
  try {
    assert.notEqual(env.stored.task_progress.phase, 'error');
    assert.equal(env.stored.task_progress.task_id, 'next-attempt');
  } finally {
    env.replies.get(1)?.({ success: true, text: '1. Done', completed: true, temporary_chat: true });
    await running;
  }
});


test('navigation during refused renderer attachment never submits on the other platform', async () => {
  const env = setup({ rendererFailure: tab => { tab.url = 'https://gemini.google.com/app'; } });
  await env.executeTask(batchTask('changed-during-attach', 'chatgpt'));
  assert.equal(env.sentTo.length, 0);
  assert.equal(env.results[0].success, false);
  assert.match(env.results[0].error, /tab|platform/i);
});

test('a closed translation tab keeps its failure visible after releasing its worker', async () => {
  const env = setup({ holdReplies: true });
  const running = env.executeTask(batchTask('close-diagnostic'));
  await flush();
  env.closeTab(1);
  await running;
  assert.equal(env.results[0].success, false);
  assert.equal(env.stored.task_progress.phase, 'error');
  assert.match(env.stored.task_progress.message, /closed/i);
});

test('explicit user cancellation does not leave a misleading failure diagnostic', async () => {
  const env = setup({ holdReplies: true });
  const running = env.executeTask(batchTask('cancel-diagnostic'));
  await flush();
  env.handleCanceledIds(['cancel-diagnostic']);
  await running;
  assert.notEqual(env.stored.task_progress.phase, 'error');
});
