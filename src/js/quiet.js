// Resolves once the document is interactive and nothing has been added, removed
// or retitled for QUIET ms. Gives up after 2.5 s, as some pages never stop.
new Promise((done) => {
  let timer;
  const finish = () => {
    observer.disconnect();
    clearTimeout(timer);
    clearTimeout(limit);
    done(true);
  };
  const restart = () => {
    clearTimeout(timer);
    timer = setTimeout(() => (document.readyState === "loading" ? restart() : finish()), QUIET);
  };
  const observer = new MutationObserver(restart);
  const limit = setTimeout(finish, 2500);
  observer.observe(document, { childList: true, subtree: true, characterData: true });
  restart();
});
