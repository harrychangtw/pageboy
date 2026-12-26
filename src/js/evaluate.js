// Runs what the agent asked for and hands back its value as text. `value` is
// awaited, so promises are kept. What can't be turned into JSON is turned into
// a string. The text is cut in the page, so a huge value never crosses the
// connection whole.
(async () => {
  const show = (value) => {
    if (typeof value === "string") return value;
    try {
      return JSON.stringify(value) ?? String(value);
    } catch {
      return String(value);
    }
  };
  let whole;
  try {
    whole = show(await (PAGEBOY_EXPRESSION));
  } catch (error) {
    return { error: String(error?.stack ?? error) };
  }
  // A lone half of a character can't be sent, so it becomes its replacement.
  whole = whole.toWellFormed();
  if (whole.length <= PAGEBOY_MAX) return { text: whole };
  // By characters, not by code units, so nothing is cut in half.
  return { text: Array.from(whole).slice(0, PAGEBOY_MAX).join(""), cut: true, total: whole.length };
})()
