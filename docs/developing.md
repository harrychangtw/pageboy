# Working on Pageboy

The test commands are in the [README](../README.md#working-on-it).

The extension's icon is drawn once per size, in `extension/icon-16.svg`, `icon-32.svg`, `icon-48.svg` and
`icon-128.svg`, each on whole pixels with pure white strokes so that no size has grey, soft lines.
`tools/render-icons.sh "/path/to/Google Chrome for Testing"` renders the four PNGs with the same browser and
ImageMagick 7 (`magick`), after a change to a drawing.

GitHub Actions runs all of it on every push to `main` and on every pull request: format, Clippy, the unit tests,
the release build and the browser tests headless, on Linux. The job stops at the first step that fails and is
limited to 15 minutes. Its summary gives the size of the `tools/list` reply.

| File | Holds |
| --- | --- |
| `extension/background.js` | The relay, the list of shared tabs, and who is in control in Remote Mode |
| `extension/control.*` | The control page of Remote Mode |
| `src/remote.rs` | `pageboy connect`: Remote Mode on the computer with the browser |
| `src/proxy.rs` | Remote Mode on the server: the agent's MCP proxy, and the socket it finds the browser at |
| `src/host.rs`, `src/link.rs` | The two ends of the connection |
| `src/browser.rs` | Tabs, frames, dialogs, waiting for a page to settle |
| `src/snapshot.rs` | Page to text and usable things |
| `src/menu.rs`, `src/model.rs` | The reader, its prompts, the check on its answers, and the rules |
| `src/act.rs` | Mouse and keyboard |
| `src/locator.rs` | Finding a thing by role, name or text on the page as it is now |
| `src/search.rs`, `src/js/search.js` | Asking Google's AI mode and reading its reply |
| `src/pointer.rs` | Picking one node out of a page that is JSON |
| `src/motion.rs`, `src/js/watch.js` | Measuring motion and putting it into words |
| `src/tools.rs`, `src/mcp.rs` | What the agent sees |
| `src/session.rs` | What the agent has been shown of each tab, and the menus kept for it |
