// Called on a form field, or an element inside or around one. Focuses it and
// selects what it holds, so that typing replaces it. Says what kind it is.
function () {
  let e = this;
  if (!e.matches("input,textarea,select") && !e.isContentEditable) {
    e = e.querySelector("input,textarea,select,[contenteditable]") ?? e;
  }
  if (e.matches("select")) return "select";
  const typed = e.matches("textarea") || e.isContentEditable || (e.matches("input") &&
    ["text", "search", "email", "url", "tel", "password", "number", ""].includes(e.type));
  const set = e.matches("input") && ["date", "time", "month", "week", "datetime-local", "color", "range"].includes(e.type);
  if (!typed && !set) return "none";
  if (e.disabled) return "disabled";
  if (e.readOnly) return "readonly";
  e.focus();
  if (set) return "set";
  if (e.select) {
    e.select();
  } else {
    const range = document.createRange();
    range.selectNodeContents(e);
    const selection = getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }
  return "text";
}
