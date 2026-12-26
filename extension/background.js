// Pageboy's extension is a relay. It holds two pieces of state, the connection to
// the native program and the list of tabs you share, and enforces one rule:
// nothing reaches a tab that isn't on that list. Everything else is in Rust.
//
// While an agent on another computer is connected (Remote Mode), it also holds
// who is in control. Only the control page can give control to that agent.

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
    const saved = await chrome.storage.session.get(["shared", "remote"]);
    // This worker was restarted during a remote session, which is over. So is what was shared with it.
    if (saved.remote && !shared) {
      await chrome.storage.session.set({ remote: false, shared: [] });
      await Promise.all((saved.shared ?? []).map((tabId) => chrome.debugger.detach({ tabId }).catch(() => {})));
      saved.shared = [];
    }
    shared ??= new Set(saved.shared ?? []);
  }
  return shared;
}

async function share(tabId, group = true) {
  (await sharedTabs()).add(tabId);
  await chrome.storage.session.set({ shared: [...shared] });
  await chrome.action.setBadgeText({ tabId, text: held() ? "YOU" : "ON" }).catch(() => {});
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

chrome.tabs.onRemoved.addListener((tabId) => {
  remote?.offered.delete(tabId);
  unshare(tabId);
});

// A page the agent is using may open a new tab. The agent needs it to go on.
chrome.tabs.onCreated.addListener(async (tab) => {
  if (tab.openerTabId === undefined) return;
  const known = (await sharedTabs()).has(tab.openerTabId) || remote?.offered.has(tab.openerTabId);
  if (!known) return;
  // Opened while you are in control, as a sign-in window is. It is yours until you tick it when handing back.
  if (held()) {
    remote.offered.set(tab.id, false);
    return changed();
  }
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
    if (!(await answers(tabId))) throw e;
  }
  attached.add(tabId);
}

const answers = (tabId) =>
  chrome.debugger.sendCommand({ tabId }, "Runtime.evaluate", { expression: "1" }).then(() => true, () => false);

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
    return { protocol: PROTOCOL, remote: 1, version: chrome.runtime.getManifest().version };
  },
  async cdp({ tab, session, method, params, client, check }) {
    await requireShared(tab);
    check();
    await attach(tab);
    check();
    if (client === remote?.client && remote.tab !== tab) {
      remote.tab = tab;
      changed();
    }
    const target = session ? { tabId: tab, sessionId: session } : { tabId: tab };
    return (await chrome.debugger.sendCommand(target, method, params ?? {})) ?? {};
  },
  async tabs_list() {
    const ids = await sharedTabs();
    return (await chrome.tabs.query({})).filter((t) => ids.has(t.id)).map(describe);
  },
  async tab_open({ url, check }) {
    const hasWindow = (await chrome.windows.getAll({ windowTypes: ["normal"] })).length > 0;
    const tab = hasWindow
      ? await chrome.tabs.create({ url, active: true })
      : (await chrome.windows.create({ url })).tabs[0];
    check();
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

// Requests that are being worked on, for whoever has to wait until none is.
const underWay = new Set();

async function handle({ id, op, ...args }) {
  // Requests are numbered `<client>:<n>`, and the native program checks that nobody uses another's.
  const client = id.split(":")[0];
  const check = () => allow(client, op, args.epoch);
  const work = (async () => {
    if (!Object.hasOwn(ops, op)) throw new Error(`unknown request ${op}`);
    check();
    const ok = await ops[op]({ ...args, client, check });
    check(); // what was read before you took over stays here
    return ok;
  })();
  underWay.add(work);
  try {
    send({ id, ok: await work });
  } catch (e) {
    send({ id, error: String(e?.message ?? e) });
  } finally {
    underWay.delete(work);
  }
}

// ---- Remote Mode: who is in control ---------------------------------------

// pending: connected, and waiting for you to allow it. active: the agent is in
// control. stopping: you took over, and the agent is being cut off. handoff: it
// is cut off, and you are in control. ended: being cleaned up. No session is
// null.
//
// Kept in memory alone, so that a restarted worker has no session to go on with.
let remote = null;
let ended = null; // why the last session ended, for the control page
const ISOLATE_MS = 5000;
const REASONS = ["login", "two_factor", "passkey", "captcha", "payment", "other"];

const held = () => remote?.phase === "stopping" || remote?.phase === "handoff";

/// Throws unless this client may make this request now.
function allow(client, op, epoch) {
  if (client === "host" || op === "hello") return;
  if (client === remote?.client) {
    if (op.startsWith("remote_")) return;
    // The number goes up each time control changes hands, so a request from before then is refused.
    if (remote.phase !== "active" || epoch !== remote.epoch) throw new Error("handoff_required");
    return;
  }
  if (epoch !== undefined) throw new Error("the remote session is over");
  if (remote && remote.phase !== "pending") throw new Error("An agent on another computer is connected to this browser.");
}

function changed() {
  const text = !remote ? "" : { pending: "?", active: "SSH" }[remote.phase] ?? "YOU";
  chrome.action.setBadgeText({ text }).catch(() => {});
  chrome.action.setPopup({ popup: remote ? "control.html" : "" }).catch(() => {});
  for (const tabId of shared ?? []) {
    chrome.action.setBadgeText({ tabId, text: held() ? "YOU" : "ON" }).catch(() => {});
  }
  chrome.runtime.sendMessage({ changed: true }).catch(() => {}); // no control page is open
}

async function showControl() {
  const url = chrome.runtime.getURL("control.html");
  const open = await chrome.runtime.getContexts({ contextTypes: ["TAB"], documentUrls: [url] });
  if (open.length) await chrome.windows.update(open[0].windowId, { focused: true });
  else await chrome.windows.create({ url, type: "popup", width: 440, height: 620 });
}

/// You take over. "Safe to type" is only shown once nothing can reach a page any more.
async function takeOver(reason) {
  const session = remote;
  if (session?.phase !== "active") return;
  session.phase = "stopping"; // from here on every request is refused
  session.epoch += 1;
  session.reason = reason;
  const stopped = new Promise((resolve) => (session.stopped = resolve));
  send({ event: "remote", phase: "paused", epoch: session.epoch });
  changed();
  let timer;
  const late = new Promise((_, reject) => (timer = setTimeout(() => reject(new Error("too slow")), ISOLATE_MS)));
  try {
    await Promise.race([Promise.all([stopped, letGo()]), late]);
  } catch {
    if (remote === session) {
      await endRemote("isolation");
      port?.disconnect(); // the native program ends with this, and every agent's connection with it
      lostPort();
    }
    return;
  } finally {
    clearTimeout(timer);
  }
  if (remote !== session || session.phase !== "stopping") return;
  session.phase = "handoff";
  changed();
}

/// Takes the debugger off every tab, and makes sure of it.
async function letGo() {
  const release = async (tabId) => {
    attached.delete(tabId);
    const failed = await chrome.debugger.detach({ tabId }).then(() => false, () => true);
    // It fails on a tab that was not attached, which is fine.
    if (failed && (await answers(tabId))) throw new Error(`tab ${tabId} is still attached`);
    send({ event: "detached", tab: tabId, reason: "handoff" });
  };
  await Promise.all([...new Set([...attached, ...(await sharedTabs())])].map(release));
  // A request that was past its check may just have attached one again.
  await Promise.allSettled([...underWay]);
  await Promise.all([...attached].map(release));
}

const originOf = (tab) => {
  try {
    const url = new URL(tab.pendingUrl || tab.url || "about:blank");
    return url.protocol === "about:" ? "about:blank" : url.origin;
  } catch {
    return "";
  }
};
const usable = (tab) => /^(https?:|about:blank$)/.test(tab.pendingUrl || tab.url || "about:blank");

/// You let the agent have control, of these tabs and no others.
async function grant(tabs) {
  const session = remote;
  const from = session?.phase;
  if (from !== "pending" && from !== "handoff") throw new Error("There is nothing to allow right now.");
  for (const { id, origin } of tabs) {
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab || !usable(tab)) throw new Error("One of those tabs can't be used any more.");
    if (originOf(tab) !== origin) throw new Error("A tab has moved to another site. Check the list again.");
    if (!shared.has(id) && !session.offered.has(id)) throw new Error("That tab was not on the list.");
  }
  if (remote !== session || session.phase !== from) throw new Error("The connection changed meanwhile.");
  const chosen = new Set(tabs.map((t) => t.id));
  await chrome.storage.session.set({ remote: true });
  for (const tabId of [...shared]) if (!chosen.has(tabId)) await unshare(tabId);
  for (const tabId of chosen) await share(tabId);
  if (remote !== session || session.phase !== from) {
    for (const tabId of chosen) await unshare(tabId);
    throw new Error("The connection changed meanwhile.");
  }
  session.offered.clear();
  session.epoch += 1;
  session.phase = "active";
  session.reason = null;
  if (!chosen.has(session.tab)) session.tab = null;
  send({ event: "remote", phase: "active", epoch: session.epoch });
  changed();
}

/// The session is over, for whatever reason. Its tabs are taken back, so nothing of it is left to go on with.
async function endRemote(why) {
  const session = remote;
  if (!session || session.phase === "ended") return;
  const allowed = session.phase !== "pending"; // else the tabs are still only your local agents'
  session.phase = "ended"; // nobody may do anything until the tabs are taken back
  ended = { why };
  send({ event: "remote", phase: "ended", epoch: session.epoch });
  try {
    for (const tabId of allowed ? [...(await sharedTabs())] : []) {
      await unshare(tabId);
      await chrome.tabs.ungroup(tabId).catch(() => {});
    }
    await chrome.storage.session.set({ remote: false });
  } finally {
    remote = null;
    changed();
  }
}

Object.assign(ops, {
  async remote_start({ client, host, label, code }) {
    if (remote) throw new Error("Another remote session is already connected to this browser.");
    remote = { client, host, label, code, epoch: 0, phase: "pending", offered: new Map(), tab: null, reason: null };
    ended = null;
    await sharedTabs();
    changed();
    await showControl();
    return {};
  },
  // The agent asks you to take over. It can't ask for control back.
  async remote_handoff({ reason }) {
    // Only once: the window must not come up again while you type.
    if (remote.phase === "active") {
      takeOver(REASONS.includes(reason) ? reason : "other").then(showControl).catch(() => {});
    }
    return {};
  },
  // The program on this computer has dropped what it was doing for the agent.
  async remote_stopped({ epoch }) {
    if (epoch === remote.epoch) remote.stopped?.();
    return {};
  },
  // Asked right before an answer leaves this computer, so that you have the last word on each.
  async release() {
    return {};
  },
  // From the native program: this client's connection has closed.
  async gone({ client, left }) {
    if (client === "host" && left === remote?.client) await endRemote("lost");
    return {};
  },
});

// What the control page asks for. No web page can send these: the extension runs no scripts in pages.
const controls = {
  async state() {
    const ids = await sharedTabs();
    const now = remote?.phase === "ended" ? null : remote;
    const { client, stopped, offered, ...session } = now ?? { offered: new Map() };
    const describeTab = (t) => ({
      id: t.id, title: t.title ?? "", origin: originOf(t), ticked: offered.get(t.id) ?? ids.has(t.id), current: t.id === now?.tab,
    });
    const tabs = (await chrome.tabs.query({})).filter((t) => (ids.has(t.id) || offered.has(t.id)) && usable(t));
    return { session: now && session, tabs: tabs.map(describeTab), ended };
  },
  grant: ({ tabs }) => grant(tabs),
  takeOver: () => takeOver(null),
  disconnect: () => endRemote("you"),
  async show({ tab }) {
    const { windowId } = await chrome.tabs.update(tab, { active: true });
    await chrome.windows.update(windowId, { focused: true });
  },
  // Offers the tab you are looking at. The agent gets it at once only while it is in control.
  async add() {
    const { id: windowId } = await chrome.windows.getLastFocused({ windowTypes: ["normal"] });
    const [tab] = await chrome.tabs.query({ active: true, windowId });
    if (!remote || remote.phase === "ended" || !tab || !usable(tab)) throw new Error("That tab can't be shared.");
    if (remote.phase === "active") {
      await share(tab.id);
      send({ event: "tab_shared", tab: tab.id });
    } else remote.offered.set(tab.id, true);
    changed();
  },
  async remove({ tab }) {
    remote?.offered.delete(tab);
    await unshare(tab);
    await chrome.tabs.ungroup(tab).catch(() => {});
    changed();
  },
};

chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (sender.id !== chrome.runtime.id || !sender.url?.startsWith(chrome.runtime.getURL("control.html"))) return;
  if (!Object.hasOwn(controls, message.ask)) return;
  controls[message.ask](message).then((ok) => reply({ ok }), (e) => reply({ error: String(e?.message ?? e) }));
  return true; // the reply comes later
});

// ---- connection to the native program --------------------------------------

function send(message) {
  // While you are in control, nothing that happens in a page is passed on.
  if (held() && (message.event === "cdp" || message.event === "tab_opened")) return;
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
    if (port !== p) return;
    console.info(`pageboy: native program not connected (${why})`);
    lostPort();
  });
}

function lostPort() {
  port = null;
  endRemote("lost");
  for (const tabId of [...attached]) detach(tabId);
  setTimeout(connect, retryMs);
  retryMs = Math.min(retryMs * 2, 30000);
}

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
chrome.alarms.create("reconnect", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
sharedTabs().then(changed); // puts right what a worker that was stopped left behind
connect();
