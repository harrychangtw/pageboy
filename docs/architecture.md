# How Pageboy works

A short summary is in the [README](../README.md#how-it-works).

```
Claude Code ──MCP──▶ pageboy ──socket──▶ pageboy (started by Chrome) ──native messaging──▶ extension ──▶ your tabs
                       │
                       └──▶ reader model: page + goal in, menu out. A fresh context every time.
```

- **The extension** is a relay, a few hundred lines of JavaScript. Chrome has no way for Rust to call its extension
  functions directly, so this part can't be Rust. It holds the list of tabs you share, and refuses everything else.
  In [Remote Mode](remote.md) it also holds who is in control.
- **The program** is one Rust binary that holds everything else. It joins Chrome's layout snapshot with its
  accessibility tree, asks the reader, checks the answer, and sends real mouse and keyboard input.
- **The reader** is a fast model of yours. It sees the page and the goal, never the agent's conversation. It answers with
  numbers, and names on the menu come from Chrome, so it can't mislabel or invent a button. Without a reader, or when it
  fails, plain rules make the menu, and the menu says so.
