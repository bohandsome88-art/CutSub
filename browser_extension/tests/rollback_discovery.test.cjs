const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { JSDOM } = require('jsdom');

function load(html, platform='chatgpt') {
  const dom=new JSDOM(html,{url:platform==='chatgpt'?'https://chatgpt.com/?temporary-chat=true':'https://gemini.google.com/app',runScripts:'outside-only'});
  const window=dom.window;
  window.console={log(){},warn(){},error(){}};
  window.chrome={runtime:{onMessage:{addListener(){}},sendMessage(){return Promise.resolve();}}};
  let now=0;const timer=window.setTimeout.bind(window);
  window.Date.now=()=>now;
  window.setTimeout=(fn,ms)=>timer(()=>{now+=ms;fn();},0);
  const source=fs.readFileSync(path.join(__dirname,'../content.js'),'utf8');
  window.eval(source.replace(/\}\)\(\);\s*$/,'window.rollback={ChatGPT,Gemini}; })();'));
  for(const node of window.document.querySelectorAll('[contenteditable],textarea,button')) Object.defineProperty(node,'offsetWidth',{configurable:true,value:100});
  for(const node of window.document.querySelectorAll('[contenteditable]')) {
    Object.defineProperty(node,'isContentEditable',{configurable:true,value:true});
    Object.defineProperty(node,'innerText',{configurable:true,get(){return this.textContent;},set(value){this.textContent=value;}});
  }
  window.document.execCommand=(command,unused,text)=>{
    const node=window.document.activeElement;
    if(command==='delete')node.textContent='';
    if(command==='insertText')node.textContent=text;
    return true;
  };
  function reply() {
    const main=window.document.querySelector('main');
    main.innerHTML=platform==='chatgpt'?'<div data-message-author-role="user">1. Hello</div><article><div data-message-author-role="assistant"><div class="markdown">1. Xin chào</div></div><button aria-label="Copy response"></button></article>':'<user-query>1. Hello</user-query><model-response><message-content>1. Xin chào</message-content><button aria-label="Copy response"></button></model-response>';
    Object.defineProperty(main.querySelector('button'),'offsetWidth',{value:100});
  }
  return {dom,...window.rollback,reply};
}

test('rollback does not discover an unknown Message editor from its semantic label',async()=>{
  const env=load('<form><div contenteditable="true" aria-label="Message"></div><button type="submit">Send</button></form><main></main>');
  const doc=env.dom.window.document;let clicks=0;
  doc.querySelector('button').addEventListener('click',event=>{event.preventDefault();clicks++;doc.querySelector('[contenteditable]').textContent='';env.reply();});
  try {
    await assert.rejects(env.ChatGPT.typeAndSend('1. Hello'),/Không tìm thấy|composer/i);
    assert.equal(doc.querySelector('[contenteditable]').textContent,'');assert.equal(clicks,0);
  }finally{env.dom.window.close();}
});

test('rollback uses the first familiar editor instead of rejecting a ranking tie',async()=>{
  const env=load('<form><div class="ProseMirror" contenteditable="true" id="first"></div><button data-testid="send-button" type="button"></button></form><form><div class="ProseMirror" contenteditable="true" id="second"></div><button data-testid="send-button" type="button"></button></form><main></main>');
  const doc=env.dom.window.document;let sent='';let clicks=0;
  doc.querySelector('button').addEventListener('click',()=>{clicks++;sent=doc.querySelector('#first').textContent;doc.querySelector('#first').textContent='';env.reply();});
  try{assert.equal(await env.ChatGPT.typeAndSend('1. Hello'),'1. Xin chào');assert.equal(sent,'1. Hello');assert.equal(clicks,1);assert.equal(doc.querySelector('#second').textContent,'');}
  finally{env.dom.window.close();}
});

test('rollback uses the first familiar Send control instead of rejecting equal matches',async()=>{
  const env=load('<form><div id="prompt-textarea" contenteditable="true">1. Hello</div><button data-testid="send-button" type="button"></button><button data-testid="send-button" type="button"></button></form><main></main>');
  const doc=env.dom.window.document;const clicks=[0,0];
  [...doc.querySelectorAll('button')].forEach((button,index)=>button.addEventListener('click',()=>{clicks[index]++;doc.querySelector('[contenteditable]').textContent='';}));
  try{await env.ChatGPT.submitPrompt(doc.querySelector('[contenteditable]'));assert.deepEqual(clicks,[1,0]);}
  finally{env.dom.window.close();}
});

test('rollback restores the original Gemini Enter fallback when Send is absent',async()=>{
  const env=load('<form><div class="ql-editor" contenteditable="true"></div></form><main></main>','gemini');
  const composer=env.dom.window.document.querySelector('[contenteditable]');let enters=0;let sent='';
  composer.addEventListener('keydown',event=>{if(event.key==='Enter'){enters++;sent=composer.textContent;composer.textContent='';env.reply();}});
  try{assert.equal(await env.Gemini.typeAndSend('1. Hello','gemini',false),'1. Xin chào');assert.equal(enters,1);assert.equal(sent,'1. Hello');}
  finally{env.dom.window.close();}
});
