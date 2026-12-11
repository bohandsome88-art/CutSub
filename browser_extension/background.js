// Adapted 2026-11-29 from CapCap browser bridge (Apache-2.0); see NOTICE.
/**
 * CutSub Web AI Translator Bridge - Background Service Worker
 * Coordinates tasks between CutSub Desktop (127.0.0.1:18766) and Web AI platforms (ChatGPT & Gemini)
 */

const BRIDGE_BASE_URL = "http://127.0.0.1:18766";
const POLL_INTERVAL_MS = 1500;
const HEARTBEAT_INTERVAL_MS = 3000;
const TAB_LOAD_TIMEOUT_MS = 30000;
const BROWSER_WINDOW_WIDTH = 960;
const BROWSER_WINDOW_HEIGHT = 760;

// Connection and owned execution state are private to the extension worker.
let bridgeConnectionPromise = null;
let bridgeGeneration = 0;
let sessionTabs = {};
const sessionWindows = {};
const ownedTabs = new Set();
const pinnedWindows = {};
// Analysis/review and translation use different desktop provider instances.
// Retain the successful analysis tab so the next stage can take ownership.
const contextSessions = {};

// Polling lock and state
let isPolling = false;
const activeTasks = new Map();
const rendererGuards = new Map();
const MAX_ACTIVE_TASKS = 4;
const closedSessions = new Set();
let pollTimerId = null;

// Heartbeat lock and state
let isHeartbeating = false;
let heartbeatTimerId = null;

async function invalidateBridgeConnection() {
  bridgeGeneration++;
  for (const execution of activeTasks.values()) {
    execution.canceled = true;
    execution.cancel?.(new Error("CutSub connection replaced"));
  }
  for (const platform of Object.keys(contextSessions)) delete contextSessions[platform];
  await Promise.all(Object.keys(sessionTabs).map(id => closeIsolatedSession(id)));
}

async function connectBridgeAutomatically() {
  if (!bridgeConnectionPromise) {
    bridgeConnectionPromise = (async () => {
      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), 2500);
      try {
        const response = await fetch(`${BRIDGE_BASE_URL}/connect`, {
          method: "POST", signal: controller.signal,
          headers: { "X-CutSub-Extension": chrome.runtime.id, "X-CutSub-Protocol": "1" }
        });
        if (!response.ok) throw new Error("Cannot connect to CutSub");
        const data = await response.json();
        if (data.protocol !== "cutsub-browser-v1") throw new Error("CutSub browser protocol mismatch");
        if (!/^[a-f0-9]{64}$/i.test(data.token || "") || typeof data.instance !== "string" || !data.instance) {
          throw new Error("Invalid CutSub connection response");
        }
        const stored = await chrome.storage.local.get(["cutsub_bridge_instance"]);
        if (stored.cutsub_bridge_instance !== data.instance) {
          await invalidateBridgeConnection();
        }
        await chrome.storage.local.set({ cutsub_bridge_token: data.token, cutsub_bridge_instance: data.instance });
        return data.token;
      } finally {
        clearTimeout(timer);
      }
    })().finally(() => { bridgeConnectionPromise = null; });
  }
  return bridgeConnectionPromise;
}

async function bridgeFetch(path, options = {}, boundConnection = null) {
  if (boundConnection && boundConnection.generation !== bridgeGeneration) throw new Error("CutSub connection replaced");
  const stored = await chrome.storage.local.get(["cutsub_bridge_token"]);
  let token = boundConnection?.token || stored.cutsub_bridge_token;
  const method = (options.method || "GET").toUpperCase();
  if (!/^[a-f0-9]{64}$/i.test(token || "")) {
    if (method !== "GET") throw new Error("No active CutSub connection for this result");
    token = await connectBridgeAutomatically();
  }
  let requestGeneration;
  const send = credential => {
    if (boundConnection && boundConnection.generation !== bridgeGeneration) throw new Error("CutSub connection replaced");
    requestGeneration = bridgeGeneration;
    return fetch(`${BRIDGE_BASE_URL}${path}`, { ...options,
      headers: { ...(options.headers || {}), "X-CutSub-Token": credential, "X-CutSub-Protocol": "1" } });
  };
  let response = await send(token);
  if (response.status === 401) {
    const current = await chrome.storage.local.get(["cutsub_bridge_token"]);
    if (requestGeneration === bridgeGeneration && current.cutsub_bridge_token === token) {
      await invalidateBridgeConnection();
      await chrome.storage.local.set({ cutsub_bridge_token: "" });
    }
    // Only rejected reads may be retried. Never replay a submitted result.
    if (method === "GET") {
      const latest = await chrome.storage.local.get(["cutsub_bridge_token"]);
      token = /^[a-f0-9]{64}$/i.test(latest.cutsub_bridge_token || "")
        ? latest.cutsub_bridge_token : await connectBridgeAutomatically();
      response = await send(token);
    }
  }
  const connection = { generation: requestGeneration, token };
  const isCurrent = () => connection.generation === bridgeGeneration;
  return { ok: response.ok, status: response.status, connection, isCurrent, json: async () => {
    const data = await response.json();
    if (!isCurrent()) throw new Error("Discarded response from an obsolete CutSub connection");
    if (data.protocol !== "cutsub-browser-v1") throw new Error("CutSub browser protocol mismatch");
    return data;
  }};
}

// Track tab IDs for each translation session: session_id -> tabId

function stopBrowserExecution(execution, message) {
  if (execution.canceled || execution.resultPosted || execution.closed) return;
  execution.closed = true;
  execution.cancel?.(new Error(message));
}

function finishRendererRelease(guard) {
  if (rendererGuards.get(guard.tabId) === guard) rendererGuards.delete(guard.tabId);
  guard.resolveReleased?.();
  guard.resolveReleased = null;
}

async function releaseRenderer(execution) {
  const guard = execution.rendererGuard;
  if (!guard) return;
  guard.active = false;
  if (guard.releasing) return guard.releasing;
  // A late attach completes its own cleanup; cancellation need not wait for it.
  if (guard.attaching) return;
  if (!guard.attached) { finishRendererRelease(guard); return; }
  guard.attached = false;
  guard.releasing = (async () => {
    const target = { tabId: guard.tabId };
    try {
      await chrome.debugger.sendCommand(target, "Emulation.setFocusEmulationEnabled", { enabled: false }).catch(() => {});
      await chrome.debugger.detach(target).catch(() => {});
    } finally {
      finishRendererRelease(guard);
    }
  })();
  return guard.releasing;
}

function matchesPlatformUrl(url, platform) {
  try {
    const hostname = new URL(url).hostname;
    return platform === "chatgpt"
      ? ["chatgpt.com", "chat.openai.com"].includes(hostname)
      : platform === "gemini" && hostname === "gemini.google.com";
  } catch (_) {
    return false;
  }
}

async function verifiedTranslationTab(execution, platform, isCurrent) {
  const tab = await chrome.tabs.get(execution.tabId);
  if (!matchesPlatformUrl(tab.url, platform) || !isCurrent()) throw new Error("Translation browser tab is no longer available.");
  return tab;
}

async function protectRenderer(execution, platform, isCurrent) {
  const tab = await verifiedTranslationTab(execution, platform, isCurrent);
  execution.windowId = tab.windowId;
  // CapCap's input path does not require debugger access. Keep protection when
  // available, but do not block the editor because another debugger owns it.
  if (!chrome.debugger) return false;
  while (rendererGuards.has(tab.id)) {
    const previous = rendererGuards.get(tab.id);
    await (execution.interrupted ? Promise.race([previous.released, execution.interrupted]) : previous.released);
    if (!isCurrent()) throw new Error("Translation stopped while waiting for browser protection.");
  }
  const guard = { tabId: tab.id, active: true, attached: false, attaching: true, releasing: null };
  guard.released = new Promise(resolve => { guard.resolveReleased = resolve; });
  rendererGuards.set(tab.id, guard);
  execution.rendererGuard = guard;
  try {
    await chrome.debugger.attach({ tabId: tab.id }, "1.3");
    guard.attaching = false;
    guard.attached = true;
    if (!guard.active || !isCurrent()) throw new Error("Translation stopped before browser protection was ready.");
    // This changes renderer lifecycle, not the foreground Windows window.
    await chrome.debugger.sendCommand({ tabId: tab.id }, "Emulation.setFocusEmulationEnabled", { enabled: true });
    if (!guard.active || !isCurrent()) throw new Error("Translation stopped while preparing browser protection.");
  } catch (error) {
    guard.attaching = false;
    await releaseRenderer(execution);
    await verifiedTranslationTab(execution, platform, isCurrent);
    console.warn("[CutSub Bridge] Optional renderer protection unavailable; using the CapCap input path.");
    return false;
  }
}

if (chrome.debugger?.onDetach) {
  chrome.debugger.onDetach.addListener(source => {
    for (const execution of activeTasks.values()) {
      const guard = execution.rendererGuard;
      if (guard?.attached && guard.tabId === source.tabId) {
        guard.attached = false;
        guard.active = false;
        stopBrowserExecution(execution, "Browser renderer protection was removed. Start translation again.");
      }
    }
  });
}

// Clean up stale session tabs when closed
chrome.tabs.onRemoved.addListener((closedTabId) => {
  for (const execution of activeTasks.values()) {
    if (execution.tabId === closedTabId || sessionTabs[execution.sessionId] === closedTabId) stopBrowserExecution(execution, "Translation browser tab was closed.");
  }
  ownedTabs.delete(closedTabId);
  for (const [sessionId, tabId] of Object.entries(sessionTabs)) {
    if (tabId === closedTabId) {
      delete sessionTabs[sessionId];
      delete sessionWindows[sessionId];
      console.log(`[CutSub Bridge] Session tab closed: ${sessionId} -> tabId ${closedTabId}`);
    }
  }
  for (const [platform, pinned] of Object.entries(pinnedWindows)) {
    if (pinned && pinned.tabId === closedTabId) {
      delete pinnedWindows[platform];
      console.log(`[CutSub Bridge] Pinned tab closed: ${platform} -> tabId ${closedTabId}`);
    }
  }
});

// Clean up stale session windows when closed
if (chrome.windows && chrome.windows.onRemoved) {
  chrome.windows.onRemoved.addListener((closedWinId) => {
    for (const execution of activeTasks.values()) {
      if (execution.windowId === closedWinId || sessionWindows[execution.sessionId] === closedWinId) {
        stopBrowserExecution(execution, "Translation browser window was closed.");
      }
    }
    for (const [sessionId, winId] of Object.entries(sessionWindows)) {
      if (winId === closedWinId) {
        delete sessionWindows[sessionId];
        delete sessionTabs[sessionId];
        console.log(`[CutSub Bridge] Session window closed: ${sessionId} -> winId ${closedWinId}`);
      }
    }
    for (const [platform, pinned] of Object.entries(pinnedWindows)) {
      if (pinned && pinned.windowId === closedWinId) {
        delete pinnedWindows[platform];
        console.log(`[CutSub Bridge] Pinned window closed: ${platform} -> winId ${closedWinId}`);
      }
    }
  });
}

/**
 * Default to a separate window. Migrate the previous tab default once;
 * users can still explicitly choose a normal tab afterwards.
 */
async function getRunMode() {
  try {
    const res = await chrome.storage.local.get(["cutsub_run_mode", "cutsub_run_mode_version"]);
    if (res.cutsub_run_mode_version !== 3) {
      await chrome.storage.local.set({ cutsub_run_mode: "window", cutsub_run_mode_version: 3 });
      return "window";
    }
    return res.cutsub_run_mode === "foreground" ? "foreground" : "window";
  } catch (err) {
    return "window";
  }
}

/**
 * Update connection state and sync status in chrome.storage.local
 */
async function updateStoredStatus(connected, syncState = null) {
  try {
    const update = {
      connected,
      last_sync: Date.now()
    };
    if (syncState) {
      update.sync_state = syncState;
    }
    await chrome.storage.local.set(update);
  } catch (err) {
    console.warn("[CutSub Bridge] Error updating storage:", err);
  }
}

/**
 * Wait for a browser tab to complete loading
 */
function waitForTabLoad(tabId, timeoutMs = TAB_LOAD_TIMEOUT_MS, signal = null) {
  return new Promise((resolve, reject) => {
    let timer = null, settled = false;
    const finish = (error, tab) => {
      if (settled) return;
      settled = true;
      chrome.tabs.onUpdated.removeListener(listener);
      if (timer) clearTimeout(timer);
      signal?.removeEventListener("abort", aborted);
      if (error) reject(error); else resolve(tab);
    };
    const listener = (updatedTabId, changeInfo, tab) => {
      if (updatedTabId === tabId && changeInfo.status === "complete") finish(null, tab);
    };
    const aborted = () => finish(new Error("Translation stopped while browser tab was loading."));
    if (signal?.aborted) { aborted(); return; }
    chrome.tabs.onUpdated.addListener(listener);
    signal?.addEventListener("abort", aborted, { once: true });
    timer = setTimeout(async () => {
      try {
        const tab = await chrome.tabs.get(tabId);
        if (tab?.status === "complete") { finish(null, tab); return; }
      } catch (_) {}
      finish(new Error("Timeout waiting for tab " + tabId + " to load"));
    }, timeoutMs);
    chrome.tabs.get(tabId).then(tab => {
      if (tab?.status === "complete") finish(null, tab);
    }).catch(() => finish(new Error("Translation browser tab was closed before loading completed.")));
  });
}

/**
 * Probe readiness before dispatch; never replay a command with uncertain delivery.
 */
async function sendMessageWithInjection(tabId, message, canSend = () => true) {
  try {
    await chrome.tabs.sendMessage(tabId, { action: "PING" });
  } catch (initialErr) {
    if (!/Receiving end does not exist|Could not establish connection/i.test(String(initialErr))) throw initialErr;
    console.log(`[CutSub Bridge] Direct sendMessage failed, attempting injection for tab ${tabId}...`);
    try {
      await chrome.scripting.executeScript({
        target: { tabId },
        files: ["content.js"]
      });
      // Small pause to allow content script initialization
      await new Promise((r) => setTimeout(r, 300));
      await chrome.tabs.sendMessage(tabId, { action: "PING" });
    } catch (injectErr) {
      console.error(`[CutSub Bridge] Script injection and send failed for tab ${tabId}:`, injectErr);
      throw injectErr;
    }
  }
  if (!canSend()) throw new Error("Task canceled before submission");
  try {
    return await chrome.tabs.sendMessage(tabId, message);
  } catch (error) {
    if (message.action === "CUTSUB_TRANSLATE" &&
        /(?:message|response) (?:port|channel) closed|asynchronous response.*closed/i.test(String(error))) {
      // Submission may already have happened. The separate result message can
      // still complete this turn; replaying it would send the prompt twice.
      const interrupted = new Error(error.message || String(error));
      interrupted.awaitIndependentReply = true;
      throw interrupted;
    }
    throw error;
  }
}

/**
 * Find or create a matching tab for platform
 */
async function getOrCreateTabForPlatform(platform, sessionId, temporaryChat = true, foreground = false, isolated = false, execution = null) {
  const ensureActive = () => {
    if (execution && (execution.canceled || execution.closed || closedSessions.has(sessionId) || execution.connection.generation !== bridgeGeneration)) {
      throw new Error("Translation stopped while acquiring its browser tab.");
    }
  };
  const claim = (tabId, windowId) => {
    if (execution) { execution.tabId = tabId; execution.windowId = windowId; }
    ensureActive();
  };
  const waitForOwnedLoad = tabId => waitForTabLoad(tabId, TAB_LOAD_TIMEOUT_MS, execution?.abortController?.signal);
  const isChatGPT = platform === "chatgpt";
  const chatgptTempUrl = "https://chatgpt.com/?temporary-chat=true";
  const chatgptNormalUrl = "https://chatgpt.com/";
  const geminiUrl = "https://gemini.google.com/app";

  const targetUrl = isChatGPT
    ? (temporaryChat ? chatgptTempUrl : chatgptNormalUrl)
    : geminiUrl;

  const runMode = await getRunMode();
  const isForeground = foreground === true || runMode === "foreground";
  ensureActive();

  if (isForeground) {
    // 1. Check if session already has a recorded tab
    const existingTabId = sessionTabs[sessionId];
    if (existingTabId) {
      try {
        const existingTab = await chrome.tabs.get(existingTabId);
        if (existingTab && existingTab.url) {
          const matches = matchesPlatformUrl(existingTab.url, platform);
          if (matches) {
            claim(existingTab.id, existingTab.windowId);
            // If ChatGPT and requires temporary chat, ensure url has parameter
            if (isChatGPT && temporaryChat && !existingTab.url.includes("temporary-chat=true")) {
              await chrome.tabs.update(existingTab.id, { url: targetUrl, active: true });
              await waitForOwnedLoad(existingTab.id);
            } else {
              await chrome.tabs.update(existingTab.id, { active: true });
            }
            return existingTab.id;
          }
        }
      } catch (e) {
        ensureActive();
        // Tab no longer exists, clear stale mapping
        delete sessionTabs[sessionId];
        delete sessionWindows[sessionId];
      }
    }

    // 2. Look for any existing tab matching the platform domains
    const allTabs = isolated ? [] : await chrome.tabs.query({});
    for (const tab of allTabs) {
      if (matchesPlatformUrl(tab.url, platform)) {
        sessionTabs[sessionId] = tab.id;
        claim(tab.id, tab.windowId);
        if (isChatGPT && temporaryChat && !tab.url.includes("temporary-chat=true")) {
          await chrome.tabs.update(tab.id, { url: targetUrl, active: true });
          await waitForOwnedLoad(tab.id);
        } else {
          await chrome.tabs.update(tab.id, { active: true });
        }
        return tab.id;
      }
    }

    // 3. No existing tab found - create a new tab
    console.log(`[CutSub Bridge] Creating new tab for ${platform}: ${targetUrl}`);
    const newTab = await chrome.tabs.create({ url: targetUrl, active: true });
    ownedTabs.add(newTab.id);
    sessionTabs[sessionId] = newTab.id;
    claim(newTab.id, newTab.windowId);
    await waitForOwnedLoad(newTab.id);
    // Wait an extra 1.5s for initial Single-Page-App hydration
    await new Promise((r) => setTimeout(r, 1500));
    return newTab.id;
  }

  // --- Window Mode (default) ---
  // (a) If sessionTabs[sessionId] still exists and URL matches platform domain -> reuse it WITHOUT calling tabs.update active:true
  const existingTabId = sessionTabs[sessionId];
  if (existingTabId) {
    try {
      const existingTab = await chrome.tabs.get(existingTabId);
      if (existingTab && existingTab.url) {
        const matches = matchesPlatformUrl(existingTab.url, platform);
        if (matches) {
          claim(existingTab.id, existingTab.windowId);
          // If ChatGPT and requires temporary chat, ensure url has parameter
          if (isChatGPT && temporaryChat && !existingTab.url.includes("temporary-chat=true")) {
            await chrome.tabs.update(existingTab.id, { url: targetUrl });
            await waitForOwnedLoad(existingTab.id);
          }
          return existingTab.id;
        }
      }
    } catch (e) {
      ensureActive();
      // Tab no longer exists, clear stale mapping
      delete sessionTabs[sessionId];
      delete sessionWindows[sessionId];
    }
  }

  // (b) NEW: if pinnedWindows[platform] exists and its tab is still alive and matches the platform domain, reuse it WITHOUT focusing/activating anything, set sessionTabs[sessionId] = pinned tabId, and do NOT add it to sessionWindows (so it is not treated as extension-owned); apply the ChatGPT temp-chat navigation rule as today if the URL lacks temporary-chat=true (tabs.update url only, no active);
  const pinned = isolated ? null : pinnedWindows[platform];
  if (pinned && pinned.tabId) {
    try {
      const pinnedTab = await chrome.tabs.get(pinned.tabId);
      if (pinnedTab && pinnedTab.url) {
        const matches = matchesPlatformUrl(pinnedTab.url, platform);
        if (matches) {
          sessionTabs[sessionId] = pinnedTab.id;
          claim(pinnedTab.id, pinnedTab.windowId);
          if (isChatGPT && temporaryChat && !pinnedTab.url.includes("temporary-chat=true")) {
            await chrome.tabs.update(pinnedTab.id, { url: targetUrl });
            await waitForOwnedLoad(pinnedTab.id);
          }
          return pinnedTab.id;
        } else {
          delete pinnedWindows[platform];
        }
      }
    } catch (e) {
      ensureActive();
      delete pinnedWindows[platform];
    }
  }

  // (c) Otherwise create a new dedicated window:
  // Do NOT search for/reuse the user's existing gemini/chatgpt tabs in window mode.
  // Do NOT minimize the window (minimized windows are treated as hidden by Chrome and get throttled).
  console.log(`[CutSub Bridge] Creating dedicated window for ${platform}: ${targetUrl}`);
  let createdWindow = false;
  ensureActive();
  try {
    const win = await chrome.windows.create({
      url: targetUrl,
      type: "popup",
      focused: false,
      width: BROWSER_WINDOW_WIDTH,
      height: BROWSER_WINDOW_HEIGHT
    });
    createdWindow = true;
    sessionWindows[sessionId] = win.id;
    if (execution) execution.windowId = win.id;
    ensureActive();
    const tabId = (win.tabs && win.tabs[0] && win.tabs[0].id) ||
      (await chrome.tabs.query({ windowId: win.id }))[0]?.id;

    if (!tabId) {
      throw new Error("Created window did not return a valid tab");
    }

    sessionWindows[sessionId] = win.id;
    sessionTabs[sessionId] = tabId;
    claim(tabId, win.id);
    await waitForOwnedLoad(tabId);
    // Wait an extra 1.5s for initial Single-Page-App hydration
    await new Promise((r) => setTimeout(r, 1500));
    return tabId;
  } catch (winErr) {
    ensureActive();
    if (createdWindow) throw winErr;
    console.warn("[CutSub Bridge] chrome.windows.create failed, falling back to background tab:", winErr);
    // Fall back to creating a normal background tab
    const newTab = await chrome.tabs.create({ url: targetUrl, active: false });
    ownedTabs.add(newTab.id);
    sessionTabs[sessionId] = newTab.id;
    claim(newTab.id, newTab.windowId);
    await waitForOwnedLoad(newTab.id);
    await new Promise((r) => setTimeout(r, 1500));
    return newTab.id;
  }
}

/**
 * Post task execution result back to CutSub server
 */
async function postResult(taskId, success, text = "", error = "", verification = {}, connection = { generation: bridgeGeneration }) {
  try {
    const execution = activeTasks.get(taskId);
    if (!success && execution && (!execution.canceled || execution.failed) && connection.generation === bridgeGeneration) {
      // Keep the actual preparation/submission failure visible, never the prompt.
      await chrome.storage.local.set({ task_progress: { phase: "error", task_id: taskId,
        message: String(error || "Browser translation failed").slice(0, 500), at: Date.now() } }).catch(() => {});
    }
    const payload = {
      task_id: taskId,
      success: !!success,
      text: text || "",
      error: error || "",
      completed: verification.completed === true,
      temporary_chat: verification.temporary_chat === true
    };
    const response = await bridgeFetch("/result", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload)
    }, connection);
    return response.ok;
  } catch (err) {
    console.error("[CutSub Bridge] Failed to post task result:", err);
    return false;
  }
}

async function publishExecutionResult(execution, result) {
  if (!execution || execution.canceled || execution.closed || execution.resultPosted) return false;
  await releaseRenderer(execution);
  if (execution.canceled || execution.closed || execution.resultPosted) return false;
  const ok = await postResult(
    execution.id,
    result.success,
    result.text || "",
    result.error || result.diagnostics || "",
    result,
    execution.connection || { generation: bridgeGeneration }
  );
  if (ok) execution.resultPosted = true;
  return ok;
}

/**
 * Handle list of canceled task IDs from CutSub server
 */
function handleCanceledIds(ids) {
  if (!ids || !Array.isArray(ids)) return;
  for (const task of activeTasks.values()) {
    if (!ids.some(id => String(id) === String(task.id))) continue;
    task.canceled = true;
    task.cancel?.(new Error("Task canceled by CutSub"));
  }
}

/**
 * Independent heartbeat cycle to maintain connection liveness and receive cancellations
 */
async function heartbeatCycle() {
  if (isHeartbeating) return;
  isHeartbeating = true;

  try {
    const controller = new AbortController();
    const timeoutId = setTimeout(() => controller.abort(), 2500);

    const response = await bridgeFetch("/heartbeat?platforms=gemini,chatgpt", {
      method: "GET",
      signal: controller.signal
    });
    clearTimeout(timeoutId);

    if (response.ok) {
      const data = await response.json();
      await updateStoredStatus(true, data.sync_state || null);
      if (data && Array.isArray(data.canceled_task_ids)) {
        handleCanceledIds(data.canceled_task_ids);
      }
    } else {
      await updateStoredStatus(false);
    }
  } catch (err) {
    // Network errors occur naturally when CutSub is closed
    await updateStoredStatus(false);
  } finally {
    isHeartbeating = false;
  }
}

/**
 * Handle a received task from CutSub
 */
async function handleTask(task, currentTask = { id: task.id, tabId: null }) {
  currentTask.connection ||= { generation: bridgeGeneration };
  const taskCurrent = () => !currentTask.canceled && !currentTask.closed && currentTask.connection.generation === bridgeGeneration;
  const postTaskResult = (id, success, text = "", error = "", verification = {}) =>
    currentTask && id === currentTask.id
      ? publishExecutionResult(currentTask, { success, text, error, ...verification })
      : postResult(id, success, text, error, verification, currentTask.connection);
  let retainSession = false;
  console.log(`[CutSub Bridge] Handling task: id=${task.id}, type=${task.type}, platform=${task.platform}`);

  try {
    if (task.type === "diagnose_tasks") {
      // Read only the tabs already assigned to active bridge jobs.
      const snapshots = [];
      for (const execution of activeTasks.values()) {
        if (!execution.tabId || execution.canceled) continue;
        try {
          const results = await chrome.scripting.executeScript({
            target: { tabId: execution.tabId },
            func: () => {
              const selectors = '[data-markdown-text-style="assistant-message"], [data-dil-response], [data-message-author-role="assistant"], [data-turn="assistant"], div.agent-turn, model-response';
              const reply = [...document.querySelectorAll(selectors)].at(-1);
              const ancestors = [];
              for (let node = reply, depth = 0; node && depth < 12 && node !== document.body; node = node.parentElement, depth++) {
                ancestors.push({ tag: node.tagName, attributes: [...node.attributes].map(a => [a.name, a.value]),
                  buttons: [...node.querySelectorAll('button, [role="button"]')].map(b => ({
                    label: b.getAttribute('aria-label'), testid: b.getAttribute('data-testid') || b.getAttribute('data-test-id'),
                    text: b.innerText?.slice(0, 120), width: b.offsetWidth, height: b.offsetHeight,
                  })) });
              }
              const turn = reply?.closest('article, model-response') || reply?.closest('[data-chatgpt-selection-message-id]')?.parentElement?.parentElement || reply?.parentElement?.parentElement;
              return { url: location.href, title: document.title.slice(0, 120), readyState: document.readyState,
                visibility: document.visibilityState, has_focus: document.hasFocus(),
                reply_chars: reply?.innerText?.length || 0, ancestors,
                turn_html: turn?.outerHTML?.slice(0, 90000) || '',
                alerts: [...document.querySelectorAll('[role="alert"]')].map(el => el.innerText?.slice(0, 500)),
              };
            }
          });
          snapshots.push({ task_id: execution.id, tab_id: execution.tabId, ...results[0]?.result });
        } catch (error) {
          snapshots.push({ task_id: execution.id, error: error.message });
        }
      }
      await postTaskResult(task.id, true, JSON.stringify(snapshots));
      return;
    }
    if (task.type === "open_tab") {
      const platform = task.platform;
      const isChatGPT = platform === "chatgpt";
      const temporaryChat = task.temporary_chat !== false;
      const chatgptTempUrl = "https://chatgpt.com/?temporary-chat=true";
      const chatgptNormalUrl = "https://chatgpt.com/";
      const geminiUrl = "https://gemini.google.com/app";
      const targetUrl = isChatGPT
        ? (temporaryChat ? chatgptTempUrl : chatgptNormalUrl)
        : geminiUrl;

      const runMode = await getRunMode();
      let tabId;

      if (runMode === "foreground") {
        tabId = await getOrCreateTabForPlatform(platform, task.session_id || "default", temporaryChat, true);
      } else {
        // Window Mode (default)
        const pinned = pinnedWindows[platform];
        let reused = false;
        if (pinned && pinned.tabId) {
          try {
            const existingTab = await chrome.tabs.get(pinned.tabId);
            if (existingTab && existingTab.url) {
              const matches = matchesPlatformUrl(existingTab.url, platform);
              if (matches) {
                if (isChatGPT && temporaryChat && !existingTab.url.includes("temporary-chat=true")) {
                  await chrome.tabs.update(existingTab.id, { url: targetUrl });
                  await waitForTabLoad(existingTab.id);
                }
                const winId = pinned.windowId || existingTab.windowId;
                if (winId && chrome.windows && chrome.windows.update) {
                  try {
                    await chrome.windows.update(winId, { focused: true });
                  } catch (e) {
                    // Window update might fail if window closed
                  }
                }
                tabId = existingTab.id;
                reused = true;
              }
            }
          } catch (e) {
            // Tab no longer exists
          }
          if (!reused) {
            delete pinnedWindows[platform];
          }
        }

        if (!reused) {
          console.log(`[CutSub Bridge] Creating dedicated pinned window for ${platform}: ${targetUrl}`);
          try {
            const win = await chrome.windows.create({
              url: targetUrl,
              type: "popup",
              focused: true,
              width: BROWSER_WINDOW_WIDTH,
              height: BROWSER_WINDOW_HEIGHT
            });
            const createdTabId = (win.tabs && win.tabs[0] && win.tabs[0].id) ||
              (await chrome.tabs.query({ windowId: win.id }))[0]?.id;

            if (!createdTabId) {
              throw new Error("Created window did not return a valid tab");
            }

            tabId = createdTabId;
            pinnedWindows[platform] = { windowId: win.id, tabId };
            await waitForTabLoad(tabId);
            // Wait an extra 1.5s for initial Single-Page-App hydration
            await new Promise((r) => setTimeout(r, 1500));
          } catch (winErr) {
            console.warn("[CutSub Bridge] chrome.windows.create failed in open_tab, falling back to tab:", winErr);
            const newTab = await chrome.tabs.create({ url: targetUrl, active: true });
            tabId = newTab.id;
            pinnedWindows[platform] = { windowId: newTab.windowId || null, tabId };
            await waitForTabLoad(tabId);
            await new Promise((r) => setTimeout(r, 1500));
          }
        }
      }

      if (currentTask && currentTask.id === task.id) {
        currentTask.tabId = tabId;
      }
      await postTaskResult(task.id, true, "opened");
      return;
    }

    if (task.type === "cleanup_session") {
      const sessionId = task.session_id;
      // Sequential sessions can borrow a user tab. They still need the same
      // cancellation/tombstone protection as isolated workers, without closing it.
      closedSessions.add(sessionId);
      if (closedSessions.size > 1000) closedSessions.delete(closedSessions.values().next().value);
      for (const execution of activeTasks.values()) {
        if (execution.id !== task.id && execution.sessionId === sessionId) handleCanceledIds([execution.id]);
      }
      if (task.close_owned) {
        await closeIsolatedSession(sessionId);
        await postTaskResult(task.id, true, "cleaned");
        return;
      }

      // If dedicated window exists for this session, remove window and skip old reset logic
      if (sessionId && sessionWindows[sessionId]) {
        const winId = sessionWindows[sessionId];
        const tabId = sessionTabs[sessionId];
        if (currentTask && currentTask.id === task.id) {
          currentTask.tabId = tabId || null;
        }
        delete sessionWindows[sessionId];
        delete sessionTabs[sessionId];
        try {
          await chrome.windows.remove(winId);
        } catch (e) {
          // Window may already be closed
        }
        await postTaskResult(task.id, true, "cleaned");
        return;
      }

      const isChatGPT = task.platform === "chatgpt";
      const temporaryChat = task.temporary_chat !== false;
      const tabId = sessionId ? sessionTabs[sessionId] : null;
      if (currentTask && currentTask.id === task.id) {
        currentTask.tabId = tabId || null;
      }

      // Else if the session tab is a pinned tab -> do NOT close it; reset it to a clean chat
      const pinned = pinnedWindows[task.platform];
      const isPinnedTab = tabId && ((pinned && pinned.tabId === tabId) ||
        Object.values(pinnedWindows).some((p) => p && p.tabId === tabId));
      if (isPinnedTab) {
        if (sessionId) {
          delete sessionTabs[sessionId];
        }
        if (isChatGPT) {
          try {
            await chrome.tabs.update(tabId, { url: "https://chatgpt.com/?temporary-chat=true" });
          } catch (_) {}
        } else {
          try {
            await sendMessageWithInjection(tabId, { action: "CUTSUB_CLEANUP_CHAT" });
          } catch (e) {
            try {
              await chrome.tabs.update(tabId, { url: "https://gemini.google.com/app" });
            } catch (_) {}
          }
        }
        await postTaskResult(task.id, true, "cleaned");
        return;
      }

      // Otherwise keep the old logic
      if (temporaryChat && tabId) {
        if (!isChatGPT) {
          // Gemini cleanup: send message to clean up or reset
          try {
            await sendMessageWithInjection(tabId, { action: "CUTSUB_CLEANUP_CHAT" });
          } catch (e) {
            // Reset url to clean view as fallback
            try {
              await chrome.tabs.update(tabId, { url: "https://gemini.google.com/app" });
            } catch (_) {}
          }
        } else {
          // ChatGPT: Reset to clean temporary chat
          try {
            await chrome.tabs.update(tabId, { url: "https://chatgpt.com/?temporary-chat=true" });
          } catch (_) {}
        }
      }

      await postTaskResult(task.id, true, "cleaned");
      return;
    }

    if (task.type === "translate") {
      await chrome.storage.local.set({ task_progress: { phase: "preparing", task_id: task.id,
        platform: task.platform, at: Date.now() } }).catch(() => {});
      const temporaryChat = task.temporary_chat !== false;
      const sessionId = task.session_id || "default";

      const runTranslate = async () => {
        if (!taskCurrent() || closedSessions.has(sessionId)) throw new Error("Task canceled before submission");
        const savedContext = contextSessions[task.platform];
        const context = task.operation === "summary" || (savedContext && savedContext.jobId !== task.job_id) ? null : savedContext;
        // Claim synchronously before chrome.tabs.get yields, so two workers
        // cannot take over the same analysis conversation.
        if (context) delete contextSessions[task.platform];
        if (context && context.sessionId !== sessionId && context.temporaryChat === temporaryChat) {
          const contextTabId = sessionTabs[context.sessionId];
          if (contextTabId) {
            try {
              const tab = await chrome.tabs.get(contextTabId);
              const matches = matchesPlatformUrl(tab.url, task.platform);
              if (matches && (!task.isolated || sessionWindows[context.sessionId] || ownedTabs.has(contextTabId))) {
                sessionTabs[sessionId] = contextTabId;
                if (sessionWindows[context.sessionId]) {
                  sessionWindows[sessionId] = sessionWindows[context.sessionId];
                }
                delete sessionTabs[context.sessionId];
                delete sessionWindows[context.sessionId];
              }
            } catch (_) {
              // Closed or navigated away: normal creation below will recover.
            }
          }
          delete contextSessions[task.platform];
        }
        const tabId = await getOrCreateTabForPlatform(task.platform, sessionId, temporaryChat, false, !!task.isolated, currentTask);
        if (currentTask && currentTask.id === task.id) {
          currentTask.tabId = tabId;
        }
        if (!taskCurrent() || closedSessions.has(sessionId)) throw new Error("Task canceled before submission");

        await protectRenderer(currentTask, task.platform, taskCurrent);
        await verifiedTranslationTab(currentTask, task.platform, taskCurrent);

        if (task.new_chat) {
          let fresh = await sendMessageWithInjection(tabId, {
            action: "CUTSUB_NEW_CHAT", platform: task.platform, temporary_chat: temporaryChat
          });
          if (!fresh?.success) {
            // If the site's New chat control changed, navigate in the SAME tab.
            // A verified empty chat is required before sending any prompt.
            const url = task.platform === "chatgpt"
              ? (temporaryChat ? "https://chatgpt.com/?temporary-chat=true" : "https://chatgpt.com/")
              : "https://gemini.google.com/app";
            await chrome.tabs.update(tabId, { url });
            await waitForTabLoad(tabId);
            fresh = await sendMessageWithInjection(tabId, {
              action: "CUTSUB_NEW_CHAT", platform: task.platform, temporary_chat: temporaryChat
            });
          }
          if (!fresh?.success) throw new Error(fresh?.error || "Cannot verify a fresh chat. No prompt was sent.");
          if (!taskCurrent() || closedSessions.has(sessionId)) throw new Error("Task canceled before submission");
        }

        const proactiveReply = new Promise(resolve => {
          currentTask.receiveContentResult = resolve;
        });
        let resp;
        try {
          resp = await Promise.race([sendMessageWithInjection(tabId, {
            action: "CUTSUB_TRANSLATE",
            prompt: task.prompt,
            platform: task.platform,
            temporary_chat: temporaryChat,
            session_id: sessionId,
            task_id: task.id,
            json_reply_key: task.json_reply_key
          }, () => taskCurrent() && !closedSessions.has(sessionId)).catch(error => {
            if (error.awaitIndependentReply) return proactiveReply;
            throw error;
          }), proactiveReply]);
        } finally {
          currentTask.receiveContentResult = null;
        }

        if (!resp) {
          throw new Error("No response received from page content script");
        }
        return resp;
      };

      let response = await runTranslate();
      if (response.success && task.json_reply_key) {
        const hasExpectedJson = text => {
          try {
            const data = JSON.parse(text || "");
            return data !== null && Object.prototype.hasOwnProperty.call(data, task.json_reply_key);
          } catch (_) {
            return false;
          }
        };
        if (!hasExpectedJson(response.text)) {
          // Give the same completed turn one more read before CutSub considers
          // sending a format retry. Keep the original text if re-reading fails.
          try {
            const reread = await sendMessageWithInjection(currentTask.tabId, {
              action: "CUTSUB_READ_REPLY", task_id: task.id, platform: task.platform
            });
            if (reread?.success && hasExpectedJson(reread.text)) {
              response = {
                ...response, ...reread,
                diagnostics: `json_reread=true initial_chars=${String(response.text || "").length} ${reread.diagnostics || ""}`
              };
            }
          } catch (_) { /* The desktop parser can still read the original response. */ }
        }
      } else if (response.success && task.expected_cues > 0) {
        const ids = [...String(response.text || '').matchAll(/^\s*(\d+)\.\s+/gm)].map(match => Number(match[1]));
        const valid = ids.length === task.expected_cues && ids.every((id, index) => id === index + 1);
        if (!valid) {
          // Read the SAME completed turn once more, without resending a prompt.
          try {
            const reread = await sendMessageWithInjection(currentTask.tabId, {
              action: "CUTSUB_READ_REPLY", task_id: task.id, platform: task.platform
            });
            if (reread?.success) {
              reread.diagnostics = `reread=true initial_chars=${String(response.text || '').length} initial_numbered_lines=${ids.length} expected_cues=${task.expected_cues} ${reread.diagnostics || ''}`;
              response = { ...response, ...reread };
            }
          } catch (_) { /* Keep the completed response for numbered partial recovery. */ }
        }
      }

      if (!taskCurrent()) return;
      retainSession = !!task.keep_open && !!response.success;
      if (response.success && task.operation === "context") {
        contextSessions[task.platform] = { sessionId, temporaryChat, jobId: task.job_id };
      } else if (task.operation !== "context" && task.operation !== "summary") {
        delete contextSessions[task.platform];
      }
      if (taskCurrent()) await postTaskResult(task.id, response.success, response.text, response.error || response.diagnostics, response);
      return;
    }

    // Unknown task type
    await postTaskResult(task.id, false, "", `Unknown task type: ${task.type}`);
  } catch (err) {
    console.error(`[CutSub Bridge] Error executing task ${task.id}:`, err);
    if (taskCurrent()) await postTaskResult(task.id, false, "", err.message || String(err));
  } finally {
    await releaseRenderer(currentTask);
    if ((task.isolated && !retainSession) || currentTask.canceled || !taskCurrent() || closedSessions.has(task.session_id)) {
      await closeIsolatedSession(task.session_id);
    }
  }
}

async function closeIsolatedSession(sessionId) {
  const winId = sessionWindows[sessionId];
  const tabId = sessionTabs[sessionId];
  delete sessionWindows[sessionId];
  delete sessionTabs[sessionId];
  try {
    if (winId) await chrome.windows.remove(winId);
    else if (tabId && ownedTabs.has(tabId)) await chrome.tabs.remove(tabId);
  } catch (_) { /* User may have already closed it. */ }
  if (tabId) ownedTabs.delete(tabId);
}

async function executeTask(task, connection = { generation: bridgeGeneration }) {
  if (connection.generation !== bridgeGeneration) return;
  const execution = { id: task.id, sessionId: task.session_id, tabId: null, canceled: false, resultPosted: false, cancel: null, connection, abortController: new AbortController() };
  activeTasks.set(task.id, execution);
  let timer;
  const canceled = new Promise((_, reject) => { execution.cancel = error => { execution.abortController.abort(); reject(error); }; });
  execution.interrupted = canceled;
  const timeoutMs = (Number(task.timeout) || 240) * 1000 + 15000;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`Task timed out after ${timeoutMs}ms`)), timeoutMs);
  });
  try {
    await Promise.race([handleTask(task, execution), canceled, timeout]);
  } catch (error) {
    // User cancellation and obsolete instances stay quiet. Actual execution
    // failures remain diagnosable even though their page work must be aborted.
    execution.failed = !execution.canceled && connection.generation === bridgeGeneration;
    execution.canceled = true;
    execution.abortController.abort();
    if (execution.tabId) {
      await chrome.tabs.sendMessage(execution.tabId, { action: "CUTSUB_ABORT" }).catch(() => {});
    }
    if (task.isolated) await closeIsolatedSession(task.session_id);
    await postResult(task.id, false, "", error.message || String(error), {}, connection);
  } finally {
    clearTimeout(timer);
    await releaseRenderer(execution);
    activeTasks.delete(task.id);
    if (activeTasks.size === 0) {
      const stored = await chrome.storage.local.get(["task_progress"]).catch(() => ({}));
      if (stored.task_progress?.phase !== "error") {
        await chrome.storage.local.set({ task_progress: { phase: "idle", at: Date.now() } }).catch(() => {});
      }
    }
  }
}

/**
 * Main polling cycle to fetch tasks and sync state from CutSub
 */
async function pollCycle() {
  if (isPolling || activeTasks.size >= MAX_ACTIVE_TASKS) return;
  isPolling = true;

  try {
    const controller = new AbortController();
    const timeoutId = setTimeout(() => controller.abort(), 2500);

    const response = await bridgeFetch("/poll", {
      method: "GET",
      signal: controller.signal
    });
    clearTimeout(timeoutId);

    if (response.ok) {
      const data = await response.json();
      await updateStoredStatus(true, data.sync_state || null);

      if (!response.isCurrent()) return;

      if (data && Array.isArray(data.canceled_task_ids)) {
        handleCanceledIds(data.canceled_task_ids);
      }

      if (data.has_task && data.task) {
        // Release the poll lock immediately; another poll can fill the second slot.
        void executeTask(data.task, response.connection).catch(err => console.error("[CutSub Bridge] Task failed:", err));
      }
    } else {
      await updateStoredStatus(false);
    }
  } catch (err) {
    // Network errors occur naturally when CutSub is closed
    await updateStoredStatus(false);
  } finally {
    isPolling = false;
  }
}

/**
 * Start or resume polling loop
 */
function startPolling() {
  if (pollTimerId) clearInterval(pollTimerId);
  pollTimerId = setInterval(pollCycle, POLL_INTERVAL_MS);
  pollCycle();

  if (heartbeatTimerId) clearInterval(heartbeatTimerId);
  heartbeatTimerId = setInterval(heartbeatCycle, HEARTBEAT_INTERVAL_MS);
  heartbeatCycle();
}

// Alarm keep-alive for Manifest V3 Service Worker lifecycle
chrome.alarms.create("cutsub_keepalive", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === "cutsub_keepalive") {
    startPolling();
  }
});

// Extension lifecycle hooks
chrome.runtime.onInstalled.addListener(() => {
  console.log("[CutSub Bridge] Extension installed/updated.");
  startPolling();
});

chrome.runtime.onStartup.addListener(() => {
  console.log("[CutSub Bridge] Extension starting up.");
  startPolling();
});

// Runtime message listener for popup.js interactions and content script progress
chrome.runtime.onMessage.addListener((request, sender, sendResponse) => {
  if (request && request.type === "CUTSUB_RESULT") {
    const execution = [...activeTasks.values()].find(task => String(task.id) === String(request.task_id));
    if (!execution || execution.canceled || execution.tabId !== sender.tab?.id ||
        typeof execution.receiveContentResult !== "function") return false;
    // Complete the same wait as sendResponse so validation, slot release and
    // session cleanup still run when the covered page's response port stalls.
    execution.receiveContentResult(request);
    sendResponse({ ok: true });
    return false;
  }

  if (request && request.type === "CUTSUB_PROGRESS") {
    const execution = [...activeTasks.values()].find(task => task.tabId === sender.tab?.id);
    if (!execution || execution.canceled) return false;
    const progressData = {
      phase: request.phase || "idle",
      chars: typeof request.chars === "number" ? request.chars : 0,
      generating: !!request.generating,
      platform: request.platform || null,
      message: request.message || null,
      task_id: execution.id,
      at: Date.now()
    };
    chrome.storage.local.set({ task_progress: progressData }).catch(() => {});
    return false;
  }

  if (request.action === "CHECK_TABS") {
    (async () => {
      try {
        const tabs = await chrome.tabs.query({});
        const geminiTab = tabs.find((t) => matchesPlatformUrl(t.url, "gemini"));
        const chatgptTab = tabs.find((t) => matchesPlatformUrl(t.url, "chatgpt"));
        sendResponse({
          geminiOpen: !!geminiTab,
          chatgptOpen: !!chatgptTab,
          geminiTabId: geminiTab ? geminiTab.id : null,
          chatgptTabId: chatgptTab ? chatgptTab.id : null
        });
      } catch (e) {
        sendResponse({ geminiOpen: false, chatgptOpen: false, error: e.message });
      }
    })();
    return true; // Keep channel open for async response
  }

  if (request.action === "OPEN_TAB") {
    (async () => {
      try {
        const platform = request.platform;
        const temporaryChat = request.temporary_chat !== false;
        const targetUrl =
          platform === "chatgpt"
            ? (temporaryChat ? "https://chatgpt.com/?temporary-chat=true" : "https://chatgpt.com/")
            : "https://gemini.google.com/app";

        const tab = await chrome.tabs.create({ url: targetUrl, active: true });
        sendResponse({ success: true, tabId: tab.id });
      } catch (e) {
        sendResponse({ success: false, error: e.message });
      }
    })();
    return true;
  }

  if (request.action === "TRIGGER_POLL") {
    pollCycle().then(() => sendResponse({ success: true }));
    return true;
  }
});

// Immediately kick off polling upon background script execution
startPolling();
