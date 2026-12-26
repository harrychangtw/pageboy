// Fetches a file as the page would, so its cookies and login go with it, and
// keeps the bytes on the page until they have been read. It says plainly why
// nothing came back.
(async () => {
  try {
    const response = await fetch(CARTE_URL, { credentials: "include" });
    const facts = {
      status: response.status,
      statusText: response.statusText,
      contentType: response.headers.get("content-type") ?? "",
      disposition: response.headers.get("content-disposition"),
    };
    if (!response.ok) return facts;
    if (Number(response.headers.get("content-length")) > CARTE_MAX) return { ...facts, tooLarge: Number(response.headers.get("content-length")) };
    const file = await response.blob();
    if (file.size > CARTE_MAX) return { ...facts, tooLarge: file.size };
    globalThis.__carteDownload = file;
    return { ...facts, size: file.size };
  } catch (error) {
    return { failed: String(error?.message ?? error) };
  }
})()
