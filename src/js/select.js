// Called on a <select>. Picks the option with this label or value.
function (wanted) {
  const e = this.matches("select") ? this : this.querySelector("select");
  if (!e) return { error: "not a native drop-down" };
  const same = (a) => a.trim().replace(/\s+/g, " ").toLowerCase() === wanted.trim().replace(/\s+/g, " ").toLowerCase();
  const options = [...e.options];
  const option = options.find((o) => same(o.label)) ?? options.find((o) => same(o.value));
  if (!option) return { error: "no such option", options: options.map((o) => o.label).slice(0, 40) };
  if (option.disabled) return { error: "that option is disabled" };
  e.focus();
  if (e.multiple) option.selected = true;
  else e.value = option.value, e.selectedIndex = option.index;
  e.dispatchEvent(new Event("input", { bubbles: true }));
  e.dispatchEvent(new Event("change", { bubbles: true }));
  return { chosen: option.label };
}
