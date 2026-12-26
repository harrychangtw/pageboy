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
  for (let e = up(this); e; e = up(e)) if (fits(e)) { box = e; break; }
  const root = document.scrollingElement;
  if (!box && fits(root)) box = root;
  if (!box) return { why: "nothing", top: 0, most: 0, row: 0, rows: 0, first: null, last: null };

  // The rows are the first lot of alike children at the top of the area, two or more.
  let list = box, kids = [];
  if (box !== root) {
    for (let depth = 0; depth < 4; depth++) {
      kids = [...list.children].filter((k) => k.getBoundingClientRect().height > 0);
      if (kids.length >= 2) break;
      const inner = [...list.children].map((k) => [k, k.children.length]).sort((a, b) => b[1] - a[1])[0];
      if (!inner || inner[1] === 0) { kids = []; break; }
      list = inner[0];
    }
    if (kids.length < 2) kids = [];
  }
  const heights = kids.map((k) => k.getBoundingClientRect().height).sort((a, b) => a - b);
  const row = heights.length ? heights[heights.length >> 1] : 20;

  if (kind !== "none") {
    const before = box.scrollTop;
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
    box: box === root ? null : describe(box),
    top: box.scrollTop,
    height: box.clientHeight,
    most: box.scrollHeight - box.clientHeight,
    row,
    rows: kids.length,
    first,
    last,
  };
}
