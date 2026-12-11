const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { JSDOM } = require('jsdom');

function load(html, platform = 'chatgpt') {
  const dom = new JSDOM(html, {
    url: platform === 'chatgpt' ? 'https://chatgpt.com/?temporary-chat=true' : 'https://gemini.google.com/app',
    runScripts: 'outside-only'
  });
  const { window } = dom;
  const progress = [];
  let listener;
  window.console = { log() {}, warn() {}, error() {} };
  window.chrome = { runtime: {
    onMessage: { addListener(fn) { listener = fn; } },
    sendMessage(message) { progress.push(message); return Promise.resolve(); }
  } };
  let clock = 0;
  const timeout = window.setTimeout.bind(window);
  window.Date.now = () => clock;
  window.setTimeout = (fn, ms) => timeout(() => { clock += ms; fn(); }, 0);
  const source = fs.readFileSync(path.join(__dirname, '../content.js'), 'utf8');
  window.eval(source.replace(/\}\)\(\);\s*$/, 'window.parity = { ChatGPT, Gemini, waitForElement }; })();'));
  for (const node of window.document.querySelectorAll('textarea, [contenteditable], button')) {
    Object.defineProperty(node, 'offsetWidth', { configurable: true, value: 120 });
  }
  for (const node of window.document.querySelectorAll('[contenteditable]')) {
    Object.defineProperty(node, 'isContentEditable', { configurable: true, value: true });
    Object.defineProperty(node, 'innerText', { configurable: true,
      get() { return this.textContent; }, set(value) { this.textContent = value; } });
  }
  window.document.execCommand = (command, unused, text) => {
    const editor = window.document.activeElement;
    if (command === 'delete') editor.textContent = '';
    if (command === 'insertText') editor.textContent = text;
    return true;
  };
  return { dom, ...window.parity, progress,
    dispatch: message => new Promise(resolve => listener(message, {}, resolve)) };
}

for (const item of [
  { platform: 'chatgpt', html: '<div class="ProseMirror" contenteditable="true"></div>' },
  { platform: 'chatgpt', html: '<textarea data-id="root"></textarea>' },
  { platform: 'gemini', html: '<div class="ql-editor" contenteditable="true"></div>' }
]) test(`${item.platform}: recognizes the unlabeled editor supported by CapCap: ${item.html}`, async () => {
  const env = load(`<form>${item.html}<button type="submit">Send</button></form>`, item.platform);
  try {
    const api = item.platform === 'chatgpt' ? env.ChatGPT : env.Gemini;
    assert.equal(await env.waitForElement(api.composerSelectors),
      env.dom.window.document.querySelector('[contenteditable], textarea'));
  } finally { env.dom.window.close(); }
});

for (const platform of ['chatgpt', 'gemini']) {
  test(`${platform}: full new-chat, prompt and completed-reply message flow follows CapCap`, async () => {
    const editor = platform === 'chatgpt' ? '<div class="ProseMirror" contenteditable="true"></div>' : '<div class="ql-editor" contenteditable="true"></div>';
    const button = platform === 'chatgpt' ? 'id="composer-submit-button"' : 'class="send-button"';
    const env = load(`<chat-window class="is-temporary-chat"></chat-window><form>${editor}<button ${button} type="button"></button></form><main></main>`, platform);
    const document = env.dom.window.document;
    let clicks = 0, sent = '';
    try {
      document.querySelector('button').addEventListener('click', () => {
        clicks++;
        const composer = document.querySelector('[contenteditable]');
        sent = composer.innerText;
        composer.textContent = '';
        document.querySelector('main').innerHTML = platform === 'chatgpt'
          ? '<div data-message-author-role="user">1. Hello</div><article><div data-message-author-role="assistant"><div class="markdown">1. Xin chào</div></div><button aria-label="Copy response"></button></article>'
          : '<user-query>1. Hello</user-query><model-response><message-content>1. Xin chào</message-content><button aria-label="Copy response"></button></model-response>';
        Object.defineProperty(document.querySelector('main button'), 'offsetWidth', { value: 120 });
      });
      const fresh = await env.dispatch({ action: 'CUTSUB_NEW_CHAT', platform, temporary_chat: true });
      assert.equal(fresh.success, true, fresh.error);
      const result = await env.dispatch({ action: 'CUTSUB_TRANSLATE', platform,
        task_id: 'parity-task', temporary_chat: true, prompt: '1. Hello' });
      assert.equal(result.success, true, result.error);
      assert.equal(sent, '1. Hello');
      assert.equal(clicks, 1);
      assert.equal(result.text, '1. Xin chào');
      assert.equal(result.completed, true);
      assert.equal(result.temporary_chat, true);
    } finally { env.dom.window.close(); }
  });
}

test('ChatGPT temporary route does not wait for an optional translated banner', async () => {
  const env = load('<form><div id="prompt-textarea" contenteditable="true"></div><button id="composer-submit-button"></button></form>');
  try { await env.ChatGPT.ensureTemporaryChat(1000); }
  finally { env.dom.window.close(); }
});

test('a visible explicit off-state is not accepted as temporary mode', () => {
  const env = load('<button data-testid="temporary-chat-button" aria-pressed="false"></button>');
  try { assert.equal(env.ChatGPT.isTemporaryChat(), false); }
  finally { env.dom.window.close(); }
});


for (const label of ['Temporary Chat', 'Cuộc trò chuyện tạm thời']) {
  test(`an aria-labelled ${label} off-button is enabled before temporary mode is accepted`, async () => {
    const env = load(`<button aria-label="${label}" aria-pressed="false"></button>`);
    const button = env.dom.window.document.querySelector('button');
    let clicks = 0;
    button.addEventListener('click', () => { clicks++; button.setAttribute('aria-pressed', 'true'); });
    try {
      assert.equal(env.ChatGPT.isTemporaryChat(), false);
      await env.ChatGPT.ensureTemporaryChat(1000);
      assert.equal(clicks, 1);
      assert.equal(env.ChatGPT.isTemporaryChat(), true);
    } finally { env.dom.window.close(); }
  });
}

test('a task intended for ChatGPT never edits a Gemini page', async () => {
  const env = load('<chat-window class="is-temporary-chat"></chat-window><form><div class="ProseMirror" contenteditable="true"></div><button id="composer-submit-button" type="button" disabled></button></form>', 'gemini');
  try {
    const result = await env.dispatch({ action: 'CUTSUB_TRANSLATE', platform: 'chatgpt', temporary_chat: false,
      task_id: 'wrong-host', prompt: 'DO NOT INSERT' });
    assert.equal(result.success, false);
    assert.match(result.error, /platform|site|tab/i);
    assert.equal(env.dom.window.document.querySelector('[contenteditable]').textContent, '');
  } finally { env.dom.window.close(); }
});
