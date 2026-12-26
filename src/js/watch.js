// Runs in a world of its own, so the page can't see it. On every frame it notes
// where each visible element is and how opaque it is, keeping only changes.
(() => {
  const MOST = 800;
  const watch = (globalThis.__pageboyWatch = { on: true, frames: [], tracks: new Map(), late: 0 });
  const describe = (e) => {
    const id = e.id ? `#${e.id}` : [...(e.classList ?? [])].slice(0, 2).map((c) => `.${c}`).join("");
    const text = (e.getAttribute("aria-label") || e.innerText || "").trim().replace(/\s+/g, " ").slice(0, 40);
    return [e.localName + id, text];
  };
  const add = (e, isNew) => {
    if (watch.tracks.has(e) || !(e instanceof Element)) return;
    if (watch.tracks.size >= MOST) return void watch.late++;
    if (["script", "style", "head", "meta", "link", "title", "br", "option"].includes(e.localName)) return;
    if (e.ownerSVGElement && !e.id) return;
    watch.tracks.set(e, { isNew, points: [] });
  };
  const near = (e) => {
    const r = e.getBoundingClientRect();
    return r.bottom > -innerHeight && r.top < innerHeight * 2;
  };
  for (const e of document.querySelectorAll("*")) if (near(e)) add(e, false);
  const observer = new MutationObserver((changes) => {
    for (const change of changes)
      for (const node of change.addedNodes)
        if (node instanceof Element) {
          add(node, true);
          for (const e of node.querySelectorAll("*")) add(e, true);
        }
  });
  observer.observe(document, { childList: true, subtree: true });

  const round = (n) => Math.round(n * 10) / 10;
  const start = performance.now();
  const step = (now) => {
    if (!watch.on) return;
    const t = round(now - start);
    watch.frames.push(t);
    for (const [e, track] of watch.tracks) {
      const last = track.points.at(-1);
      let next;
      if (!e.isConnected) {
        next = [t, 0, 0, 0, 0, 0];
      } else {
        const r = e.getBoundingClientRect();
        const style = getComputedStyle(e);
        const shown = r.width > 0 && r.height > 0 && style.visibility === "visible";
        next = [t, round(r.x), round(r.y), round(r.width), round(r.height), shown ? Math.round(style.opacity * 100) / 100 : 0];
      }
      if (!last || next.some((v, i) => i > 0 && v !== last[i])) track.points.push(next);
    }
    requestAnimationFrame(step);
  };
  requestAnimationFrame(step);

  // Called at the end. Sends back what changed, plus the ancestors that explain it.
  watch.finish = () => {
    watch.on = false;
    observer.disconnect();
    const order = [...watch.tracks.keys()];
    const index = new Map(order.map((e, i) => [e, i]));
    const parentOf = (e) => {
      for (let p = e.parentElement; p; p = p.parentElement) if (index.has(p)) return index.get(p);
      return null;
    };
    const tracks = [];
    order.forEach((e, i) => {
      const { isNew, points } = watch.tracks.get(e);
      if (points.length < 2 && !(isNew && points[0]?.[5] > 0)) return;
      const [name, text] = describe(e);
      tracks.push({ index: i, parent: parentOf(e), name, text, isNew, points });
    });
    const declared = document.getAnimations().slice(0, 40).map((a) => {
      const timing = a.effect?.getTiming?.() ?? {};
      const target = a.effect?.target;
      const frames = a.effect?.getKeyframes?.() ?? [];
      const skip = ["offset", "easing", "composite", "computedOffset"];
      return {
        target: target ? describe(target)[0] : "?",
        kind: a.constructor.name,
        name: a.animationName ?? a.transitionProperty ?? "",
        properties: [...new Set(frames.flatMap((f) => Object.keys(f)))].filter((k) => !skip.includes(k)),
        duration: Number(timing.duration) || 0,
        endless: timing.iterations === Infinity,
        easing: (timing.easing !== "linear" ? timing.easing : frames[0]?.easing) ?? "linear",
      };
    });
    return {
      frames: watch.frames,
      tracks: tracks.slice(0, 400),
      unwatched: watch.late,
      declared: [...declared, ...watch.seen.values()].slice(0, 60),
      epoch: performance.timeOrigin + start,
      width: innerWidth,
      height: innerHeight,
      reduced: matchMedia("(prefers-reduced-motion: reduce)").matches,
    };
  };

  // Transitions are gone from getAnimations() once they end, so collect as they start.
  watch.seen = new Map();
  for (const type of ["transitionrun", "animationstart"]) {
    document.addEventListener(
      type,
      (event) => {
        for (const a of event.target.getAnimations()) {
          const timing = a.effect.getTiming();
          const frames = a.effect.getKeyframes();
          const name = a.animationName ?? a.transitionProperty ?? "";
          const target = describe(event.target)[0];
          watch.seen.set(`${target} ${name}`, {
            target,
            kind: a.constructor.name,
            name,
            properties: [...new Set(frames.flatMap((f) => Object.keys(f)))].filter(
              (k) => !["offset", "easing", "composite", "computedOffset"].includes(k)),
            duration: Number(timing.duration) || 0,
            endless: timing.iterations === Infinity,
            easing: (timing.easing !== "linear" ? timing.easing : frames[0]?.easing) ?? "linear",
          });
        }
      },
      true,
    );
  }
  return true;
})()
