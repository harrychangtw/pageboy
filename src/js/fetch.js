// Fetches a file as the page would, so its cookies and login go with it, and
// keeps the bytes on the page until they have been read. It says plainly why
// nothing came back. The bytes are counted as they arrive, so a file too large
// is dropped before it is held whole.
(async () => {
  delete globalThis.__pageboyDownload;
  try {
    const response = await fetch(PAGEBOY_URL, { credentials: "include" });
    const facts = {
      status: response.status,
      statusText: response.statusText,
      url: response.url,
      contentType: response.headers.get("content-type") ?? "",
      disposition: response.headers.get("content-disposition"),
    };
    if (!response.ok) return facts;
    // A length the server tells up front saves reading the rest.
    const told = Number(response.headers.get("content-length"));
    if (told > PAGEBOY_MAX) return { ...facts, tooLarge: told };
    const parts = [];
    let size = 0;
    const reader = response.body.getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.length;
      if (size > PAGEBOY_MAX) {
        await reader.cancel();
        return { ...facts, tooLarge: size };
      }
      parts.push(value);
    }
    globalThis.__pageboyDownload = new Blob(parts);
    return { ...facts, size };
  } catch (error) {
    return { failed: String(error?.message ?? error) };
  }
})()
