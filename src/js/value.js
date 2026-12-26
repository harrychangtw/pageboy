// Called on the element that was typed into. With `next`, sets the value of a
// field that can't be typed into, the way its own picker would. Returns what
// the field now holds.
function (next) {
  let e = this;
  if (!e.matches("input,textarea") && !e.isContentEditable) {
    e = e.querySelector("input,textarea,[contenteditable]") ?? e;
  }
  if (next != null) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(e, next);
    e.dispatchEvent(new Event("input", { bubbles: true }));
    e.dispatchEvent(new Event("change", { bubbles: true }));
  }
  return e.isContentEditable ? e.innerText : e.value ?? "";
}
