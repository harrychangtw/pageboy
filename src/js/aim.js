// Called on an element. Finds a point where a real click would land on it, or
// says what is in the way. Positions are relative to the element's own frame.
function () {
  const describe = (e) => {
    const name = (e.getAttribute?.("aria-label") || e.innerText || "").trim().replace(/\s+/g, " ").slice(0, 60);
    const id = e.id ? `#${e.id}` : e.classList?.length ? `.${e.classList[0]}` : "";
    return `${e.localName}${id}${name ? ` "${name}"` : ""}`;
  };
  const up = (e) => e.parentNode ?? e.host ?? null;
  const within = (inner, outer) => {
    for (let e = inner; e; e = up(e)) if (e === outer) return true;
    return false;
  };
  const labels = [...(this.labels ?? [])];
  const lands = (hit) => {
    if (within(hit, this) || labels.some((l) => within(hit, l))) return true;
    // The rounded corner or padding of a control that wraps this element.
    const wrapper = hit.closest?.("a,button,label,summary,[role=button],[role=link]");
    return !!wrapper && hit === wrapper && within(this, wrapper);
  };
  // Shadow roots around the element, outermost first. A page can close these to
  // scripts, but an element inside can still name its own.
  const roots = [];
  for (let r = this.getRootNode(); r.host; r = r.host.getRootNode()) roots.unshift(r);
  const hitAt = (x, y) => {
    let hit = document.elementFromPoint(x, y);
    for (const root of roots) if (hit === root.host) hit = root.elementFromPoint(x, y) ?? hit;
    while (hit?.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  };
  let covering = null;
  let anyArea = false;
  for (const target of [this, ...labels]) {
    for (const r of [...target.getClientRects()].slice(0, 4)) {
      if (r.width < 1 || r.height < 1) continue;
      anyArea = true;
      for (const [fx, fy] of [[0.5, 0.5], [0.2, 0.5], [0.8, 0.5], [0.5, 0.2], [0.5, 0.8], [0.08, 0.15], [0.92, 0.85]]) {
        const x = r.left + r.width * fx;
        const y = r.top + r.height * fy;
        if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) continue;
        const hit = hitAt(x, y);
        if (hit && lands(hit)) return { x, y };
        if (hit) covering ??= describe(hit);
      }
    }
  }
  return { covering, anyArea };
}
