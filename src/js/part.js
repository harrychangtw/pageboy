// Reads part of the fetched file, as base64, before it is given up.
(async () => {
  const file = globalThis.__pageboyDownload;
  if (!file) throw new Error("the page no longer holds the file");
  const data = await new Promise((done, failed) => {
    const reader = new FileReader();
    reader.onload = () => done(reader.result);
    reader.onerror = () => failed(reader.error);
    reader.readAsDataURL(file.slice(PAGEBOY_FROM, PAGEBOY_TO));
  });
  return { size: file.size, data: data.slice(data.indexOf(",") + 1) };
})()
