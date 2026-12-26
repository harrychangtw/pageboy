// The file inputs a thing stands for, each with what it is called; or, given
// its place in that list, one of them. A thing stands for a file input when it
// is one, when it is the label of one, or when it sits in the same form, or in
// the nearest thing above it, as one of them. The page itself is not searched.
function (which) {
  const isFile = (e) => !!e && e.tagName === 'INPUT' && e.type === 'file';
  const in_ = (root) => Array.from(root.querySelectorAll('input[type=file]'));
  let found = [];
  if (isFile(this)) {
    found = [this];
  } else {
    const label = this.closest('label');
    const control = label && label.control;
    if (isFile(control)) {
      found = [control];
    } else {
      const form = this.closest('form');
      if (form) {
        found = in_(form);
      } else {
        for (let e = this; e && found.length === 0 && e !== document.body; e = e.parentElement) found = in_(e);
      }
    }
  }
  if (which >= 0) return found[which] || null;
  const tidy = (s) => s.replace(/\s+/g, ' ').trim();
  return found.map((e) => {
    const label = Array.from(e.labels || []).map((l) => tidy(l.textContent)).filter(Boolean).join(' ');
    return { label: label.slice(0, 100), name: e.name || '', id: e.id || '', multiple: e.multiple, disabled: e.matches(':disabled') };
  });
}
