// Reads Google's AI mode once its reply has stopped growing. The page's class
// names change often, so only the shapes are relied on: the reply is the
// largest `main` area, and every source is a link to `/goto`: one per entry
// in the list of sources, or a chip inside the answer.
(async () => {
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));
  const links = (area) => [...area.querySelectorAll('a[href*="/goto"]')];
  const length = () => {
    const area = [...document.querySelectorAll('[role=main]')].sort((x, y) => y.innerText.length - x.innerText.length)[0];
    return area ? area.innerText.length : 0;
  };
  // Before the reply starts, the page holds only the question and a label, which may stand still while Google
  // thinks. So the reply counts as done only once it has grown and then held still.
  let last = -1, still = 0, waited = 0, grown = false;
  while (waited < PAGEBOY_WAIT) {
    await pause(300);
    waited += 300;
    const now = length();
    grown = grown || (last >= 0 && now > last);
    still = now > 0 && now === last ? still + 300 : 0;
    last = now;
    if (grown && still >= 2500) break;
  }
  const area = [...document.querySelectorAll('[role=main]')].sort((x, y) => y.innerText.length - x.innerText.length)[0];
  if (!area) return { text: "", shown: document.body.innerText.slice(0, 400), links: [] };
  const hidden = [];
  // What is hidden goes at the end, as text is still being read from the page until then.
  const hide = (e) => {
    if (e) hidden.push([e, e.style.display]);
  };
  const hideAll = () => {
    for (const [e, display] of hidden) e.style.setProperty("display", "none", "important");
    return () => {
      for (const [e, display] of hidden) e.style.display = display;
    };
  };
  const plain = (e) => (e.children.length === 0 && /^\[Highlight (start|end)\]$/.test(e.textContent.trim()));
  // Controls that are not part of a sentence go. A citation chip is a button with a link in it, and a term of
  // the sentence that opens a source is an inline button: both stay.
  for (const e of area.querySelectorAll('script, style, noscript, button, [role=button], [role=link], a[href^="#"]')) {
    // A term of the sentence acts as a button and is inline; other controls are not part of a sentence.
    const inline = e.getAttribute("role") === "button" && getComputedStyle(e).display.startsWith("inline");
    if (!links(e).length && !inline) hide(e);
  }
  for (const e of area.querySelectorAll('span, div')) if (plain(e)) hide(e);
  // An entry of the list of sources says more than a chip: several lines of words around its link. So a box is
  // the list when every child of it is such an entry. A chip's link sits in a button; an entry's does not.
  const entryOf = (link) => {
    // A link inside a button is a citation chip in the answer.
    if (link.closest("button, [role=button]")) return null;
    for (let part = link.parentElement, depth = 0; part && part !== area && depth < 5; part = part.parentElement, depth++) {
      const words = [...part.querySelectorAll("a[href*='/goto']")].reduce((out, a) => out + a.innerText.length, 0);
      const text = part.innerText.trim();
      if (text.length - words < 40 || !text.includes("\n")) continue;
      const list = part.parentElement;
      // A list has several entries; the answer's own box has one body.
      if (list !== area && list.children.length > 1 && [...list.children].every((c) => links(c).length)) return [part, list];
    }
    return null;
  };
  const sources = [];
  const labels = [];
  for (const a of links(area)) {
    const entry = entryOf(a);
    if (entry) {
      const [part, list] = entry;
      // An entry names its site first, then its page, then a note on it.
      const lines = part.innerText.split("\n").map((l) => l.trim()).filter(Boolean);
      const title = a.innerText.trim() || a.getAttribute("aria-label") || lines[Math.min(1, lines.length - 1)];
      const known = sources.find((s) => s.url === a.href);
      if (known) known.title = title.split("\n")[0];
      else sources.push({ title: title.split("\n")[0], url: a.href });
      hide(list);
      continue;
    }
    // A chip in the answer names its site, which is dropped from the answer when it stands on a line of its own.
    // The name is dropped from the answer when it stands on a line of its own.
    const label = a.innerText.trim() || a.getAttribute("aria-label") || "";
    if (label) {
      labels.push(label);
      if (!sources.some((s) => s.url === a.href)) sources.push({ title: label, url: a.href });
    }
  }
  let text;
  const restore = hideAll();
  try {
    text = area.innerText;
  } finally {
    restore();
  }
  return {
    text,
    shown: document.body.innerText.slice(0, 400),
    links: sources.filter((s) => s.title),
    labels,
    // True when the wait ran out while the reply was still growing.
    growing: waited >= PAGEBOY_WAIT && still < 2500,
  };
})()
