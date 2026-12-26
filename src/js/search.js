// Reads Google's AI mode once its reply has stopped growing. The page's class
// names change often, so only the shapes are relied on: the reply is the
// largest `main` area, a source is a link to `/goto`, and a citation chip is
// one of those with a name in `aria-label` and no text.
(async () => {
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));
  const links = (area) => [...area.querySelectorAll('a[href*="/goto"]')];
  const chip = (a) => !a.innerText.trim();
  const length = () => {
    const area = [...document.querySelectorAll('[role=main]')].sort((x, y) => y.innerText.length - x.innerText.length)[0];
    return area ? area.innerText.length : 0;
  };
  let last = -1, still = 0, waited = 0;
  while (waited < CARTE_WAIT) {
    await pause(300);
    waited += 300;
    const now = length();
    still = now > 0 && now === last ? still + 300 : 0;
    last = now;
    if (still >= 1500) break;
  }
  const area = [...document.querySelectorAll('[role=main]')].sort((x, y) => y.innerText.length - x.innerText.length)[0];
  if (!area) return { text: "", shown: document.body.innerText.slice(0, 400), links: [] };
  const all = links(area);
  const hidden = [];
  const hide = (e) => { if (e && !e.hasAttribute('hidden')) { e.setAttribute('hidden', ''); hidden.push(e); } };
  for (const e of area.querySelectorAll('script, style, noscript, button, [role=button], [role=link]')) hide(e);
  for (const a of all.filter(chip)) hide(a);
  // The list of sources: the part around a link that holds no chip. A link in the answer itself is left.
  for (const a of all) {
    let part = a;
    while (part.parentElement && part.parentElement !== area && !links(part.parentElement).some(chip)) part = part.parentElement;
    if (part !== a) hide(part);
  }
  let text;
  try {
    text = area.innerText;
  } finally {
    for (const e of hidden) e.removeAttribute('hidden');
  }
  return {
    text,
    shown: document.body.innerText.slice(0, 400),
    links: all.map((a) => ({ title: a.innerText.trim() || a.getAttribute('aria-label') || "", url: a.href, named: !chip(a) })),
  };
})()
