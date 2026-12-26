// The control page of Remote Mode: who is connected, who is in control, and the
// buttons that change it. What it shows and asks for is decided in background.js.

const $ = (id) => document.getElementById(id);
const ticks = new Map(); // what you ticked, by tab and site, kept while the list is drawn again
let shown = "";

const REASONS = {
  login: "The agent asks you to sign in.",
  two_factor: "The agent asks you for a second sign-in step.",
  passkey: "The agent asks you to use a passkey.",
  captcha: "The agent asks you to pass a robot check.",
  payment: "The agent asks you to deal with a payment.",
  other: "The agent asks you to take over.",
};
const ENDED = {
  you: "You disconnected it.",
  lost: "The connection was lost, or the agent's session ended.",
  isolation:
    "Pageboy could not make sure that the agent was cut off, so it disconnected. " +
    "Close the tabs it used, or restart Chrome, before you type anything private in them.",
};

async function ask(message) {
  const reply = await chrome.runtime.sendMessage(message);
  if (reply?.error) throw new Error(reply.error);
  return reply?.ok;
}

async function press(message) {
  $("error").textContent = "";
  try {
    await ask(message);
  } catch (e) {
    $("error").textContent = e.message;
  }
  await draw();
}

function button(text, message) {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = text;
  b.addEventListener("click", () => press(message));
  return b;
}

function row(tab, choosing) {
  const li = document.createElement("li");
  const label = document.createElement("label");
  const site = document.createElement("strong");
  const title = document.createElement("small");
  site.textContent = tab.origin;
  title.textContent = (tab.current ? "In use by the agent. " : "") + tab.title;
  if (choosing) {
    const key = `${tab.id} ${tab.origin}`;
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = ticks.get(key) ?? tab.ticked;
    box.dataset.tab = tab.id;
    box.dataset.origin = tab.origin;
    box.addEventListener("change", () => ticks.set(key, box.checked));
    li.append(box);
    box.id = `tab-${tab.id}`;
    label.htmlFor = box.id;
  }
  label.append(site, title);
  li.append(label, button("Go to tab", { ask: "show", tab: tab.id }));
  if (!choosing) li.append(button("Take back", { ask: "remove", tab: tab.id }));
  return li;
}

async function draw() {
  const { session, tabs, ended } = await ask({ ask: "state" });
  const phase = session?.phase ?? "none";
  const now = JSON.stringify({ session, tabs, ended });
  if (now === shown) return;
  shown = now;
  document.body.dataset.phase = phase;
  const [heading, about, main] = {
    none: ["Not connected", ended ? ENDED[ended.why] : "No agent on another computer is connected.", ""],
    pending: [
      "Allow this agent to use Chrome?",
      "Check that the code is the one your agent shows. It will act as you in the tabs it has, and in tabs it opens.",
      "Allow",
    ],
    active: ["The agent is in control", "Don't type anything private. Take over first.", "Take over"],
    stopping: ["Wait: cutting the agent off", "Don't type yet.", "Take over"],
    handoff: [
      "You are in control. Safe to type",
      `${REASONS[session?.reason] ?? ""} The agent sees and does nothing until you hand control back here. ` +
        "After that it can see and use the ticked tabs, signed in as you.",
      "Hand control back",
    ],
  }[phase];
  $("heading").textContent = heading;
  $("about").textContent = about.trim();
  $("who").hidden = !session;
  $("host").textContent = session?.host ?? "";
  $("code").textContent = session?.code ?? "";
  $("label").textContent = session?.label ?? "";
  $("list").hidden = !session || phase === "stopping";
  const choosing = phase === "pending" || phase === "handoff";
  $("list-title").textContent = choosing ? "Tabs the agent gets" : "Tabs the agent has";
  $("tabs").replaceChildren(...tabs.map((t) => row(t, choosing)));
  $("main").hidden = phase === "none";
  $("main").disabled = phase === "stopping";
  $("main").textContent = main;
  $("disconnect").hidden = phase === "none";
}

$("main").addEventListener("click", () => {
  if (document.body.dataset.phase === "active") return press({ ask: "takeOver" });
  const ticked = [...document.querySelectorAll("#tabs input:checked")];
  press({ ask: "grant", tabs: ticked.map((b) => ({ id: Number(b.dataset.tab), origin: b.dataset.origin })) });
});
$("disconnect").addEventListener("click", () => press({ ask: "disconnect" }));
$("add").addEventListener("click", () => press({ ask: "add" }));
chrome.runtime.onMessage.addListener((m) => {
  if (m.changed) draw();
});
chrome.tabs.onUpdated.addListener(() => draw());
chrome.tabs.onRemoved.addListener(() => draw());
draw();
