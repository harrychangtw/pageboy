// Called on an element with (sign, kind, n): scrolls the area around it that
// scrolls, by n rows or one screen or to an end, and says how the area sits.
// With kind "none" it moves nothing and only says.
function (sign, kind, n) {
  const up = (e) => e.parentElement ?? e.getRootNode()?.host ?? null;
  const fits = (e) => {
    if (!e || e.clientHeight === 0 || e.scrollHeight <= e.clientHeight + 1) return false;
    const y = getComputedStyle(e).overflowY;
    return y === "auto" || y === "scroll";
  };
  let box = null;
  // The area found before, as the element this is called on may have been redrawn since.
  const kept = kind === "none" && window.__pageboyArea;
  // Only for a thing inside that area, or one redrawn since. An area kept from an earlier step can be another pane's.
  if (kept?.isConnected && (!this.isConnected || kept.contains(this))) box = kept;
  if (!box) for (let e = up(this); e; e = up(e)) if (fits(e)) { box = e; break; }
  const root = document.scrollingElement;
  if (!box && fits(root)) box = root;
  if (kind === "none") delete window.__pageboyArea;
  else window.__pageboyArea = box;
  if (!box) delete window.__pageboyArea;
  if (!box) return { why: "nothing", before: null, top: 0, height: 0, most: 0, row: 0, rows: 0, first: null, last: null };

  // The rows are the first lot of alike children at the top of the area, two or more.
  let kids = [];
  if (box !== root) {
    // The rows are the largest lot of children on the way down, so a pane made of a heading and a list gives the list.
    let level = box;
    for (let depth = 0; depth < 4; depth++) {
      const children = [...level.children].filter((k) => k.getBoundingClientRect().height > 0);
      if (children.length > kids.length) kids = children;
      const inner = [...level.children].map((k) => [k, k.children.length]).sort((a, b) => b[1] - a[1])[0];
      if (!inner || inner[1] === 0) break;
      level = inner[0];
    }
    if (kids.length < 2) kids = [];
  }
  const heights = kids.map((k) => k.getBoundingClientRect().height).sort((a, b) => a - b);
  const row = heights.length ? heights[heights.length >> 1] : 20;

  let before = null;
  if (kind !== "none") {
    before = box.scrollTop;
    // An area set to scroll smoothly would still be on its way when this is read.
    const style = box.style.scrollBehavior;
    box.style.scrollBehavior = "auto";
    const far = { screen: box.clientHeight * 0.85, rows: n * row, edge: 1e7 }[kind];
    box.scrollTop = before + sign * far;
    box.style.scrollBehavior = style;
  }

  const area = box.getBoundingClientRect();
  const words = (k) =>
    (k.getAttribute("aria-label") || k.innerText || k.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40);
  let first = null, last = null;
  kids.forEach((k, i) => {
    const r = k.getBoundingClientRect();
    if (r.bottom > area.top + 1 && r.top < area.bottom - 1) {
      if (first === null) first = [i + 1, words(k)];
      last = [i + 1, words(k)];
    }
  });
  const describe = (e) => {
    const id = e.id ? `#${e.id}` : e.classList?.length ? `.${e.classList[0]}` : "";
    const label = (e.getAttribute("aria-label") || "").trim().slice(0, 30);
    return `${e.localName}${id}${label ? ` "${label}"` : ""}`;
  };
  return {
    why: null,
    before,
    box: box === root ? null : describe(box),
    top: box.scrollTop,
    height: box.clientHeight,
    most: box.scrollHeight - box.clientHeight,
    row,
    first,
    last,
  };
}
