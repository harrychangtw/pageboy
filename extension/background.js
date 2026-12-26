// Pageboy's extension is a relay. It holds two pieces of state, the connection to
// the native program and the list of tabs you share, and enforces one rule:
// nothing reaches a tab that isn't on that list. Everything else is in Rust.

const HOST = "dev.pageboy.bridge";
const PROTOCOL = 1;
const CDP_VERSION = "1.3";

let port = null;
let retryMs = 1000;
const attached = new Set();

// ---- shared tabs ---------------------------------------------------------

// Kept in session storage so they survive the worker being restarted, and are
// forgotten when the browser closes.
let shared = null;
async function sharedTabs() {
  if (!shared) {
    const saved = await chrome.storage.session.get("shared");
    shared ??= new Set(saved.shared ?? []);
  }
  return shared;
}

async function share(tabId, group = true) {
  (await sharedTabs()).add(tabId);
  await chrome.storage.session.set({ shared: [...shared] });
  await chrome.action.setBadgeText({ tabId, text: "ON" }).catch(() => {});
  if (group) await addToGroup(tabId).catch(() => {}); // cosmetic only
}

async function unshare(tabId) {
  if (!(await sharedTabs()).delete(tabId)) return;
  await chrome.storage.session.set({ shared: [...shared] });
  await chrome.action.setBadgeText({ tabId, text: "" }).catch(() => {});
  await detach(tabId);
  send({ event: "tab_gone", tab: tabId });
}

async function addToGroup(tabId) {
  const tab = await chrome.tabs.get(tabId);
  const [group] = await chrome.tabGroups.query({ title: "Pageboy", windowId: tab.windowId });
  const groupId = await chrome.tabs.group(group ? { tabIds: tabId, groupId: group.id } : { tabIds: tabId });
  if (!group) await chrome.tabGroups.update(groupId, { title: "Pageboy", color: "orange" });
}

chrome.action.onClicked.addListener(async (tab) => {
  if ((await sharedTabs()).has(tab.id)) {
    await unshare(tab.id);
    await chrome.tabs.ungroup(tab.id).catch(() => {});
  } else {
    await share(tab.id);
    send({ event: "tab_shared", tab: tab.id });
  }
});

chrome.tabs.onRemoved.addListener((tabId) => unshare(tabId));

// A page the agent is using may open a new tab. The agent needs it to go on.
chrome.tabs.onCreated.addListener(async (tab) => {
  if (tab.openerTabId === undefined || !(await sharedTabs()).has(tab.openerTabId)) return;
  if (!attached.has(tab.openerTabId)) return; // you opened it, not the agent
  await share(tab.id);
  send({ event: "tab_opened", tab: tab.id, opener: tab.openerTabId, url: tab.pendingUrl ?? tab.url ?? "" });
});

// ---- debugger ------------------------------------------------------------

async function attach(tabId) {
  if (attached.has(tabId)) return;
  try {
    await chrome.debugger.attach({ tabId }, CDP_VERSION);
  } catch (e) {
    // After a worker restart Chrome still counts us as attached.
    const ours = await chrome.debugger
      .sendCommand({ tabId }, "Runtime.evaluate", { expression: "1" })
      .then(() => true, () => false);
    if (!ours) throw e;
  }
  attached.add(tabId);
}

async function detach(tabId) {
  if (attached.delete(tabId)) await chrome.debugger.detach({ tabId }).catch(() => {});
}

chrome.debugger.onEvent.addListener((source, method, params) => {
  send({ event: "cdp", tab: source.tabId, session: source.sessionId, method, params });
});

chrome.debugger.onDetach.addListener((source, reason) => {
  attached.delete(source.tabId);
  // "Cancel" on Chrome's debugging bar means stop, so the tab is no longer shared.
  if (reason === "canceled_by_user") unshare(source.tabId);
  else send({ event: "detached", tab: source.tabId, reason });
});

// ---- requests from the native program -------------------------------------

async function requireShared(tabId) {
  if (!(await sharedTabs()).has(tabId)) {
    throw new Error(`tab ${tabId} is not shared with the agent`);
  }
}

const describe = (t) => ({ tab: t.id, title: t.title ?? "", url: t.pendingUrl || t.url || "", active: t.active });

const ops = {
  async hello() {
    return { protocol: PROTOCOL, version: chrome.runtime.getManifest().version };
  },
  async cdp({ tab, session, method, params }) {
    await requireShared(tab);
    await attach(tab);
    const target = session ? { tabId: tab, sessionId: session } : { tabId: tab };
    return (await chrome.debugger.sendCommand(target, method, params ?? {})) ?? {};
  },
  async tabs_list() {
    const ids = await sharedTabs();
    return (await chrome.tabs.query({})).filter((t) => ids.has(t.id)).map(describe);
  },
  async tab_open({ url }) {
    const hasWindow = (await chrome.windows.getAll({ windowTypes: ["normal"] })).length > 0;
    const tab = hasWindow
      ? await chrome.tabs.create({ url, active: true })
      : (await chrome.windows.create({ url })).tabs[0];
    await share(tab.id);
    return describe(tab);
  },
  async tab_show({ tab }) {
    await requireShared(tab);
    return describe(await chrome.tabs.update(tab, { active: true }));
  },
  async tab_close({ tab }) {
    await requireShared(tab);
    await chrome.tabs.remove(tab);
    return {};
  },
  // No agent is connected any more, so take Chrome's debugging bar away.
  async idle() {
    await Promise.all([...attached].map(detach));
    return {};
  },
};

async function handle({ id, op, ...args }) {
  try {
    if (!Object.hasOwn(ops, op)) throw new Error(`unknown request ${op}`);
    send({ id, ok: await ops[op](args) });
  } catch (e) {
    send({ id, error: String(e?.message ?? e) });
  }
}

// ---- connection to the native program --------------------------------------

function send(message) {
  try {
    port?.postMessage(message);
  } catch (e) {
    if (message.id !== undefined) port?.postMessage({ id: message.id, error: `reply could not be sent: ${e.message}` });
  }
}

function connect() {
  if (port) return;
  const p = chrome.runtime.connectNative(HOST);
  port = p;
  p.onMessage.addListener((m) => {
    retryMs = 1000;
    handle(m);
  });
  p.onDisconnect.addListener(() => {
    const why = chrome.runtime.lastError?.message ?? "closed";
    if (port === p) port = null;
    console.info(`pageboy: native program not connected (${why})`);
    for (const tabId of [...attached]) detach(tabId);
    setTimeout(connect, retryMs);
    retryMs = Math.min(retryMs * 2, 30000);
  });
}

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
chrome.alarms.create("reconnect", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
connect();
