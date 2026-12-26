# Pageboy

A context-efficient browser harness for agents that run on your own models. It works in the Chrome you already use, and
gives the agent a short menu to pick from instead of a whole page.

## How much context it costs

The same three steps on three test pages cost the main agent about 1.5k tokens per page with Pageboy. That is 3.9 and
6.2 times less than Playwright MCP and Chrome DevTools MCP on the form, 8.6 and 9.8 times less on the links page, and
123 and 72 times less on the 2,000-row table. Pageboy's 11 tool definitions are 1,349 tokens, against 4,720 and 8,444.
It is the lightest of the three scripted tools in tokens, but not the fastest on every call, and Claude in Chrome's
column is a lower bound whose table figure is cut.

The same three steps (open a page with a goal, act once, read the page again) were run with Pageboy, Playwright MCP,
Chrome DevTools MCP and Claude in Chrome on three test pages. Each step was one scripted call, not chosen by a model. The
numbers are the tokens the main agent then holds. For the first three columns that is the tool definitions once, then the three
results. Claude in Chrome's answers include the output lines of the timing scripts that were run beside each step.

| Page | Pageboy | Playwright MCP | Chrome DevTools MCP | Claude in Chrome |
| --- | ---: | ---: | ---: | ---: |
| Form | 1,495 | 5,882 | 9,284 | 750 |
| 150 links with a filter box | 1,606 | 13,748 | 15,782 | 9,151 |
| 2,000-row table with a filter box | 1,544 | 190,108 | 111,231 | 17,799, cut |

Claude in Chrome was called one step at a time, and its column counts each answer in full: the page text, the lines
that say what was done, and the list of open tabs. Three things differ from the other columns:

- Its tool definitions are not counted, because they were not saved, so each figure is a lower bound.
- "Cut" means its read of the table stopped at 50,000 of 262,385 characters, at about row 390 of 2,000. It did not
  read the whole table the other three did, and there was no second read of the table.
- Its second read of the links page is not smaller: the filter hides links instead of removing them, and the read
  keeps hidden elements.

It was driven through its MCP tools, as a terminal agent calls them. Its side panel agent was not measured.

The tool definitions alone are 1,357 tokens for Pageboy's 9 tools at the time (11 now), 4,720 for Playwright MCP's 25 and 8,444 for Chrome
DevTools MCP's 38.

The reader model is separate: what it reads of a page is not part of these figures.

Some things to keep in mind:

- The pages are synthetic and were served on the local machine: a form, a page of 150 links and a table of 2,000 rows.
- Pageboy's menus came from a stand-in reader that matches words, not a model. A real reader may pick more or fewer
  entries.
- Nothing was submitted on the form, because a required field was left empty.
- The counts come from one tokenizer (`o200k_base`), not from Claude's, so they are approximations. No model reasoning is
  counted.
- Measured on 2026-12-26 with a Pageboy built before `upload` and `search` were added, against
  Playwright MCP 0.0.88, Chrome DevTools MCP 1.17.0 and Claude in Chrome (extension 1.0.124, its MCP tools), and
  with Pageboy set not to send screenshots. A client that serializes tool definitions or results differently will
  count a little more or less.

Pageboy's whole flow takes about 0.6 s on each small page and 3.9 s on the 2,000-row table, where the other two take 0.8 s
at most. Its times are a lower bound, measured with a stand-in reader, and they do not say which tool is fastest from
start to finish. The timings are in [docs/benchmark.md](docs/benchmark.md).

The full write-up and the benchmark scripts are kept outside this repository.

## How it works

A Rust program talks to a small Chrome extension over the connection Chrome starts for it, and a fast reader model of
yours turns each page and the goal into a short menu in its own context. How the three parts share the work, and what
each may touch, is in [docs/architecture.md](docs/architecture.md).

## Set up

You need Rust (the current stable version, which [rustup.rs](https://rustup.rs) installs and the tests run on)
and Chrome 125 or later. macOS and Linux work; Windows isn't supported.

1. Get the code and go into its folder:

   ```sh
   git clone https://github.com/harrychangtw/pageboy.git
   cd pageboy
   ```

   To download it without Git, use the **Code** button on GitHub and unpack the archive.

2. Build it and tell Chrome about it, from this folder:

   ```sh
   cargo install --path . --force
   pageboy install
   ```

   `cargo install` builds the program and copies it into `~/.cargo/bin`, which should be on your `PATH`. `--force`
   lets it replace a Pageboy that is already there, so run the same two commands again after `git pull` to update.
   To build it without installing it, run `cargo build --release`; step 6 then needs `target/release/pageboy`.

3. Open `chrome://extensions`, switch on **Developer mode**, press **Load unpacked** and choose the `extension` folder.

4. Set up your models. This works without them, only less well.

   ```sh
   cp config.example.toml ~/.pageboy/config.toml   # then put in your address and model name
   ```

   Remove the `[vision]` part if you have no model that can see. Keys stay in environment variables, and the file names
   the variable.

5. Check every link of the chain:

   ```sh
   pageboy doctor
   ```

6. Add it to Claude Code. `--env` passes your key along, so leave it out if your server needs none. Put the full
   path of the program where `$(which pageboy)` stands: `which` prints it after step 2, and without
   `cargo install` it is `target/release/pageboy` in this folder.

   ```sh
   claude mcp add pageboy --scope user --env PAGEBOY_READER_KEY="$PAGEBOY_READER_KEY" -- "$(which pageboy)" mcp


Pageboy was called Carte until December 2026. While `~/.pageboy` does not exist and `~/.carte` does, Pageboy uses
`~/.carte` instead and says so when it starts. To move over, copy your settings rather than starting from the example:

```sh
mkdir ~/.pageboy && cp ~/.carte/config.toml ~/.pageboy/config.toml
```

The rest of the move is in [docs/carte.md](docs/carte.md): the key variables, loading the extension again and the tab group.

## Using it

The agent opens tabs of its own, in a tab group called Pageboy. To let it use a tab you already have open, click Pageboy's
button in the toolbar while on that tab, and click again to take it back. Chrome shows a bar while a tab is being
driven. **Cancel** on that bar also takes the tab back.

| Tool | What it does |
| --- | --- |
| `open` | Opens an address in a new tab, or in the tab that `tab` names, and returns a menu for the goal. `back`, `forward` and `reload` stay in the tab |
| `menu` | A menu of the page as it is now. The page is read again only if it has changed, or with another goal, or when an earlier menu left something out and `look_for` says what |
| `act` | Click, type, select, press, hover, scroll, answer dialogs, on a menu number or a locator. Several steps in one call, so a form takes one |
| `read` | Answers a question about the page's text, in at most 2,000 characters, or returns the text in pieces: 12,000 characters by default, up to 50,000. On a JSON page, one node by JSON Pointer |
| `look` | A screenshot, only when asked for: the window, the whole page, or one menu entry or locator close up. Never more than 1,400 px on a side |
| `motion` | Does a step and reports in words what moved |
| `tabs` | Lists the shared tabs, and switches to or closes one |
| `js` | Runs JavaScript in the page, as the user, and returns its value as text |
| `download` | Saves a file the page fetches with its login, in `~/Downloads/Pageboy/` |
| `upload` | Puts files from your computer on a page's file field, as if picked by hand |
| `search` | Asks Google's AI mode, and returns the answer with up to ten sources |

The eleven descriptions come to under 6 KB, about 1,500 tokens. They say only what is needed to choose a tool and its
arguments. Printed by `cargo test sizes -- --nocapture`. The details of each tool are in [docs/tools.md](docs/tools.md).

## Things to know

- **It acts as you.** In a shared tab the agent can do whatever you could, and Pageboy doesn't ask before it buys, sends or
  deletes. Your agent's own permission prompts are the check on that. Put sites it must never touch in `[sites] block`.
- **Page text goes to your reader model.** Password fields are the exception: what's in them never leaves the browser.
- **JavaScript runs as the page.** `js` runs what your agent asks for, so it can do what the page's own scripts can:
  read what you see there, act as you, and change or send anything. Its value comes back as text, cut at 4,000
  characters unless asked otherwise, and whatever the page's scripts do meanwhile can interfere. Pageboy checks
  nothing of what is run; your agent's permission prompts are the check on it. The block list holds for the tab
  the code runs in, not for what the code itself fetches or opens.
- **Downloads use the tab's login.** `download` has the page fetch the file, so cookies go with it and nothing is
  sent anywhere else. Files land in `~/Downloads/Pageboy/`, readable by you only, and never replace one that is
  there. A file over the limit in `[download]` is refused, 200 MB by default.
- **Uploads give a page your files.** `upload` hands Chrome the paths your agent names, and Chrome gives the page their
  full contents, exactly as if you had picked them. Pageboy reads none of it and names no path in its answers, but
  any file your user can read can be sent, so your agent's permission prompts are the check on it. Nothing is set up in
  `config.toml` for it.
- **A locator reads the page again.** Each step with a locator reads the page once more, and that text stays in Pageboy:
  nothing more goes to a model. It only finds what is on the page at that moment, so a row a long list has not drawn
  yet cannot be found. Scroll first.
- **Pages can lie.** The reader is told to ignore instructions in pages, and it can only answer with things that are on
  the page. Its summary is still based on what the page says, and when it is longer than 600 characters it is cut
  at a sentence's end, or a word's end, when one of those is in its last half.
- **What goes to the models.** A menu for a page sends the page's text, up to 40,000 characters at a time and at
  most 4 times, to the reader. Asking `menu` again for a page that has not changed sends nothing: the menu made
  before is given again, with its numbers. Scrolling counts as a change. A screenshot is about 2,600 tokens, a menu
  with 12 entries about 900.
- **Tool search.** Claude Code normally holds MCP tools back until its model searches for them. Self-hosted servers may
  not know that format, so Pageboy asks to have its tools loaded from the start.
- **What Chrome lets Pageboy see.** The extension asks for `debugger`, `nativeMessaging`, `tabs`, `tabGroups`, `storage`
  and `alarms`. The debugger is attached only to tabs shared with the agent (or opened by it), to read the page and send
  mouse and keyboard input; every other tab is refused. Shared tabs sit in a tab group called "Pageboy", and the toolbar
  button, the Cancel bar or closing the tab takes them back.

## Limits of this version

- No dragging, and no reading of the console or network.
- `download` gets a file only as the page itself could: a server that lets the page show a file but not read it
  across sites (CORS) refuses, and Pageboy says so. One download may take at most 30 seconds per step.
- Chrome's own pages, the Web Store and local files are off limits.
- A locator finds only what is on the page now. A long list that draws rows as they scroll into view has to be scrolled
  before a far-off row can be found.
- Very large pages are slow. A table of 2,000 rows and 6,000 buttons takes about two seconds to read, nearly all of it
  spent inside Chrome.
- If Chrome stops the extension's worker, reconnecting can take up to 30 seconds.

```sh
mkdir ~/.pageboy && cp ~/.carte/config.toml ~/.pageboy/config.toml
```

Your settings keep naming the key variables they named before, such as `CARTE_READER_KEY`, so pass those along in step 5
until you rename them in the file. Load the `extension` folder again as in step 2, since the extension has a new name, and
add the server again under its new name as in step 5. Tabs shared before were in a tab group called "Carte"; Pageboy makes
its own group and leaves that one alone.

## Using it

The agent opens tabs of its own, in a tab group called Pageboy. To let it use a tab you already have open, click Pageboy's
button in the toolbar while on that tab, and click again to take it back. Chrome shows a bar while a tab is being
driven. **Cancel** on that bar also takes the tab back.

| Tool | What it does |
| --- | --- |
| `open` | Opens an address in a new tab, or in the tab that `tab` names, and returns a menu for the goal. `back`, `forward` and `reload` stay in the tab |
| `menu` | A menu of the page as it is now. The page is read again only if it has changed, or with another goal, or when an earlier menu left something out and `look_for` says what |
| `act` | Click, type, select, press, hover, scroll, answer dialogs, on a menu number or a locator. Several steps in one call, so a form takes one |
| `read` | Answers a question about the page's text, in at most 2,000 characters, or returns the text in pieces: 12,000 characters by default, up to 50,000. On a JSON page, one node by JSON Pointer |
| `look` | A screenshot, only when asked for: the window, the whole page, or one menu entry or locator close up. Never more than 1,400 px on a side |
| `motion` | Does a step and reports in words what moved |
| `tabs` | Lists the shared tabs, and switches to or closes one |
| `js` | Runs JavaScript in the page, as the user, and returns its value as text |
| `download` | Saves a file the page fetches with its login, in `~/Downloads/Pageboy/` |
| `upload` | Puts files from your computer on a page's file field, as if picked by hand |
| `search` | Asks Google's AI mode, and returns the answer with up to ten sources |

The eleven descriptions come to under 6 KB, about 1,500 tokens. They say only what is needed to choose a tool and its arguments; the longer explanations are in this README. Printed by `cargo test sizes -- --nocapture`.

### Working in several tabs

Each shared tab has an id, shown by `tabs`:

```
agent → tabs
      ← 1740123 (current) "Inbox" https://mail.example/
        1740189 "Order 42" https://shop.example/orders/42
```

- `open`, `menu`, `act`, `read`, `look`, `motion`, `tabs`, `js`, `download`, `upload` and `search` take a `tab` id, as text or a number. The call works in
  that tab, which is then the current one: a call that leaves `tab` out uses the current tab, so one call with `tab` is
  enough to move over, as `switch_to` is.
- A tab that isn't shared is refused, and the answer lists the ids that are. With several tabs shared, none current and
  no `tab`, the answer says the same, so the next call can name one.
- A `tab`, `switch_to` or `close` that is text and not a number, as `"seven"`, is refused as `"seven" is not a tab id: give a
  number from tabs`. In `act`, a `pick` that is not a number is refused as a menu number.
- `open` loads into the tab that `tab` names. With no `tab`, it opens a new tab whenever a tab is already shared, so
  it never writes over a page you had open; `new_tab: true` opens a new tab even when `tab` names one, and
  `new_tab: false` loads into the current tab when `tab` is left out. With no tab shared, it uses the one it opens.

### Searching without a web search of your own

A model on your own server often has no way to search the web. `search` asks Google's AI mode for it, in a tab chosen as
`open` chooses one: the tab that `tab` names, else a new tab whenever a tab is already shared.

```
agent → search  {"query": "Rust async tokio tutorial"}
      ← Tokio is the standard asynchronous runtime for Rust, providing the executor, I/O drivers, and task scheduler
        needed to run async/await code efficiently.
        1. Project Setup
        Create a new Cargo project and add Tokio to your Cargo.toml.
        ...

        Sources:
        Tutorial | Tokio - An asynchronous Rust runtime: https://www.google.com/goto?url=CAESWw...
```

- The query may be up to 500 characters. The answer is returned once it has stopped growing, after 15 seconds at most.
  Over 12,000 characters it is cut at a sentence's end and says so.
- A source is given as Google's own link to it, which opens the page. Google's page holds no other address for a source.
- When Google shows a robot check or asks for cookies first, or gives no answer, `search` says which it was and
  opens nothing and clicks nothing on that page. Ask the user to deal with it in the tab.
- Further questions to the same AI mode conversation are not sent: each `search` starts a new one.
- Google's page changes often. The reply is read by its shape, not by class names, and `search` is tried on the real
  page when it is changed.

### Checking motion without eyes

`motion` measures instead of looking. It notes where every element is on every frame, then works out what happened:

```
1. nav#drawer "Home Orders Settings": moves right 280 px, fast then slowing (ease-out),
   declared as CSS transition on transform, 400 ms, ease-out, 36 to 437 ms.
Smoothness: no frames dropped (one every 17 ms).
```

So a model that takes only text can still check a design's motion. For a canvas or video, where no element moves, it
reports which part of the picture changed and when. `frames: true` adds a strip of frames as one picture.

### Finding things after the page redraws

A menu number belongs to the elements of one menu. When a page redraws itself, as a long list does when it scrolls, a
step can name a thing by what it is instead:

```
act  [{"locator": {"role": "button", "name": "Send"}}, {"locator": {"text": "Order 42"}}]
```

- `locator` takes `role` and `name`, either or both, or `text`. `name` is matched whole first, then as a unique part
  of a name. `text` is a part of a name, of what a field holds, or of the row a thing is in. Matching ignores case.
- The locator is matched against the page as it is when its step runs, so it finds the new row after a redraw in the
  same call. A thing that is replaced on the way to it is found again, up to three times.
- Nothing matching, or more than one thing matching, is an error that names up to five near matches with their menu
  numbers. Pageboy never chooses between two.
- A locator is slower than a number, since the page is read again for it. Use numbers while they work.

With a number or a locator, a scroll step moves the area around that thing, a list or pane inside the page, not the
window:

```
act  [{"locator": {"text": "Order 42"}, "do": "scroll", "text": "down 3 rows"}]
Scrolled down 3 rows in ul#orders: 120 px down (3 rows at 40 px). In view: "Order 43" to "Order 49".
```

`down` or `up` moves one screen, `down N` or `up N` moves N rows, or N screens with `screens` after the number, and
`top` and `bottom` go to an end. A row is the usual height of the list's children, or 20 px where there are none. The
answer says how far the area moved and what is in view now. Without a number or a locator, the window scrolls as
before.

### Uploading files

`upload` puts files from your computer on a page's file field, as if you had picked them in the file dialog:

```
agent → upload  {"files": ["/Users/me/Documents/cv.pdf"], "pick": 4}
      ← Attached cv.pdf (48.2 KB) to file field label "Curriculum vitae".
```

- `files` holds full paths on your computer. A path that starts with `~/` means the home folder. A path that is not full,
  is not there, is a folder or can't be read is refused, and nothing reaches the page.
- `pick` is the menu number of the file field. When the field isn't drawn, as most pages draw their own button
  instead, its label is on the menu and stands for it. A locator works too, with the role `file field` and its name.
- A file field that takes several files takes them all. One that takes a single file is given one, or refused when more
  are named.
- When a pick or a locator names something else, as a button in the same form, Pageboy uses the one file field of that
  form, or of the nearest thing above it. If several could be meant, it refuses and lists them, and never chooses.
- The answer names each file and its size, and the field it went to. What the page does with the files is up to the
  page.

### Reading a large page or a JSON page

Without a question, `read` returns the page's text 12,000 characters at a time, and each answer ends with where to read
on: `from` starts at that character. `max_chars` raises or lowers the size of a piece, from 1,000 to 50,000. A larger
piece saves rounds, and costs more tokens for text you may not need.

```
read  {"path": "/files/0/name"}                     report-007.csv
read  {"path": "/files/12"}                         {"name": "report-012.csv", "size": 1444, ...}
read  {"path": "", "max_chars": 50000}              the whole document
```

- `path` is a [JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901) into a page whose text is JSON, as an API
  answers. The empty path is the whole document. A string comes back as it is; anything else in JSON form, on more
  lines, keys in the order the page has them.
- A page that is not JSON, or a path with no node, is an error that says what is there: the first keys, or how long
  the array is.
- A question and a path can't be given together. `from` counts from the start of the node the path names.
- When the reader answers a question with nothing, or with something that is not JSON, Pageboy asks it once more. A
  server that can't be reached or that answers with an error is not asked again. A reader that answers nothing every
  time is asked twice for each question.

## How much context it costs

The same three steps (open a page with a goal, act once, read the page again) were run with Pageboy, Playwright MCP,
Chrome DevTools MCP and Claude in Chrome on three test pages. Each step was one scripted call, not chosen by a model. The
numbers are the tokens the main agent then holds. For the first three columns that is the tool definitions once, then the three
results. Claude in Chrome's answers include the output lines of the timing scripts that were run beside each step.

| Page | Pageboy | Playwright MCP | Chrome DevTools MCP | Claude in Chrome |
| --- | ---: | ---: | ---: | ---: |
| Form | 1,495 | 5,882 | 9,284 | 750 |
| 150 links with a filter box | 1,606 | 13,748 | 15,782 | 9,151 |
| 2,000-row table with a filter box | 1,544 | 190,108 | 111,231 | 17,799, cut |

Claude in Chrome was called one step at a time, and its column counts each answer in full: the page text, the lines
that say what was done, and the list of open tabs. Three things differ from the other columns:

- Its tool definitions are not counted, because they were not saved, so each figure is a lower bound.
- "Cut" means its read of the table stopped at 50,000 of 262,385 characters, at about row 390 of 2,000. It did not
  read the whole table the other three did, and there was no second read of the table.
- Its second read of the links page is not smaller: the filter hides links instead of removing them, and the read
  keeps hidden elements.

It was driven through its MCP tools, as a terminal agent calls them. Its side panel agent was not measured.

The tool definitions alone are 1,357 tokens for Pageboy's 9 tools at the time (11 now), 4,720 for Playwright MCP's 25 and 8,444 for Chrome
DevTools MCP's 38.

The reader model is separate: what it reads of a page is not part of these figures.

Some things to keep in mind:

- The pages are synthetic and were served on the local machine: a form, a page of 150 links and a table of 2,000 rows.
- Pageboy's menus came from a stand-in reader that matches words, not a model. A real reader may pick more or fewer
  entries.
- Nothing was submitted on the form, because a required field was left empty.
- The counts come from one tokenizer (`o200k_base`), not from Claude's, so they are approximations. No model reasoning is
  counted.
- Measured on 2026-12-26 with a Pageboy built before `upload` and `search` were added, against
  Playwright MCP 0.0.88, Chrome DevTools MCP 1.17.0 and Claude in Chrome (extension 1.0.124, its MCP tools), and
  with Pageboy set not to send screenshots. A client that serializes tool definitions or results differently will
  count a little more or less.

### How long a call takes

The same three steps were timed in a later run, with Claude in Chrome left out of this table. That run used a
Pageboy build with all 11 tools. Each figure is the median of 5 rounds, in milliseconds, as measured by the program that made the call. "First view" is two calls for Playwright MCP
and Chrome DevTools MCP (open the page, then read it) and one call for Pageboy.

| Arm | Page | First view | Act | Second view | Whole flow |
| --- | --- | ---: | ---: | ---: | ---: |
| Pageboy | Form | 265 | 300 | 9 | 575 |
| Pageboy | 150 links with a filter box | 300 | 296 | 12 | 608 |
| Pageboy | 2,000-row table with a filter box | 1,265 | 2,364 | 237 | 3,866 |
| Playwright MCP | Form | 32 + 3 | 558 | 3 | 595 |
| Playwright MCP | 150 links with a filter box | 37 + 9 | 17 | 6 | 68 |
| Playwright MCP | 2,000-row table with a filter box | 451 + 194 | 48 | 78 | 765 |
| Chrome DevTools MCP | Form | 161 + 3 | 489 | 5 | 657 |
| Chrome DevTools MCP | 150 links with a filter box | 158 + 16 | 227 | 6 | 410 |
| Chrome DevTools MCP | 2,000-row table with a filter box | 194 + 437 | 282 | 83 | 998 |

Claude in Chrome was timed once per step, by the page itself. Opening the page, reading it and acting took 34,
67 and 10 + 84 ms on the form (its second read took 62 ms), 69, 123 and 9 on the links page (its second read took
64 ms), and 122, 155 and 13 on the table.

How to read this:

- **Pageboy is the lightest in tokens of the three scripted tools, but not the fastest on every call.** Its `act`
  takes about 300 ms even for one typed word, and 2.4 s on the table. Opening the table takes 1.3 s. Its whole flow takes about 0.6 s on each small page:
  close to the scripted tools on the form (0.6 s and 0.7 s) and slower on the links page (0.1 s and 0.4 s). On the
  table it takes 3.9 s, against 0.8 s and 1.0 s.
- **Pageboy's times are a lower bound.** They were measured with a stand-in reader that answers at once. A real
  reader model adds its own time to every figure.
- **No model's thinking time is in any figure**, and no model chose the calls.
- **The calls were timed on a laptop in use.** Playwright MCP and Chrome DevTools MCP kept one browser session open
  across the rounds, so their pages were already cached. Pageboy opened a new tab for each round.
- **Claude in Chrome's times are not comparable with the table.** They are one sample each, measured inside the page
  and without the trip back to the agent. So this table does not say which tool is fastest from start to finish.

The full write-up and the benchmark scripts are kept outside this repository.

## Things to know

- **It acts as you.** In a shared tab the agent can do whatever you could, and Pageboy doesn't ask before it buys, sends or
  deletes. Your agent's own permission prompts are the check on that. Put sites it must never touch in `[sites] block`.
- **Page text goes to your reader model.** Password fields are the exception: what's in them never leaves the browser.
- **JavaScript runs as the page.** `js` runs what your agent asks for, so it can do what the page's own scripts can:
  read what you see there, act as you, and change or send anything. Its value comes back as text, cut at 4,000
  characters unless asked otherwise, and whatever the page's scripts do meanwhile can interfere. Pageboy checks
  nothing of what is run; your agent's permission prompts are the check on it. The block list holds for the tab
  the code runs in, not for what the code itself fetches or opens.
- **Downloads use the tab's login.** `download` has the page fetch the file, so cookies go with it and nothing is
  sent anywhere else. Files land in `~/Downloads/Pageboy/`, readable by you only, and never replace one that is
  there. A file over the limit in `[download]` is refused, 200 MB by default.
- **Uploads give a page your files.** `upload` hands Chrome the paths your agent names, and Chrome gives the page their
  full contents, exactly as if you had picked them. Pageboy reads none of it and names no path in its answers, but
  any file your user can read can be sent, so your agent's permission prompts are the check on it. Nothing is set up in
  `config.toml` for it.
- **A locator reads the page again.** Each step with a locator reads the page once more, and that text stays in Pageboy:
  nothing more goes to a model. It only finds what is on the page at that moment, so a row a long list has not drawn
  yet cannot be found. Scroll first.
- **Pages can lie.** The reader is told to ignore instructions in pages, and it can only answer with things that are on
  the page. Its summary is still based on what the page says, and when it is longer than 600 characters it is cut
  at a sentence's end, or a word's end, when one of those is in its last half.
- **What goes to the models.** A menu for a page sends the page's text, up to 40,000 characters at a time and at
  most 4 times, to the reader. Asking `menu` again for a page that has not changed sends nothing: the menu made
  before is given again, with its numbers. Scrolling counts as a change. A screenshot is about 2,600 tokens, a menu
  with 12 entries about 900.
- **Tool search.** Claude Code normally holds MCP tools back until its model searches for them. Self-hosted servers may
  not know that format, so Pageboy asks to have its tools loaded from the start.
- **What Chrome lets Pageboy see.** The extension asks for `debugger`, `nativeMessaging`, `tabs`, `tabGroups`, `storage`
  and `alarms`. The debugger is attached only to tabs shared with the agent (or opened by it), to read the page and send
  mouse and keyboard input; every other tab is refused. Shared tabs sit in a tab group called "Pageboy", and the toolbar
  button, the Cancel bar or closing the tab takes them back.

## Limits of this version

- No dragging, and no reading of the console or network.
- `download` gets a file only as the page itself could: a server that lets the page show a file but not read it
  across sites (CORS) refuses, and Pageboy says so. One download may take at most 30 seconds per step.
- Chrome's own pages, the Web Store and local files are off limits.
- A locator finds only what is on the page now. A long list that draws rows as they scroll into view has to be scrolled
  before a far-off row can be found.
- Very large pages are slow. A table of 2,000 rows and 6,000 buttons takes about two seconds to read, nearly all of it
  spent inside Chrome.
- If Chrome stops the extension's worker, reconnecting can take up to 30 seconds.

## Working on it

```sh
cargo test                                                    # no browser needed
PAGEBOY_TEST_CHROME=/path/to/chrome cargo test -- --ignored     # drives a real one
```

The extension's icon is drawn once per size, in `extension/icon-16.svg`, `icon-32.svg`, `icon-48.svg` and
`icon-128.svg`, each on whole pixels with pure white strokes so that no size has grey, soft lines.
`tools/render-icons.sh "/path/to/Google Chrome for Testing"` renders the four PNGs with the same browser and
ImageMagick 7 (`magick`), after a change to a drawing.

The second needs Chrome for Testing or Chromium, since ordinary Chrome no longer loads extensions from the command line.
`npx @puppeteer/browsers install chrome@stable` gets one. The models in those tests are stand-ins that follow fixed
rules, and `search` in them asks a page of Pageboy's own, never Google.

The browser runs with no window, so the tests can run while someone is using the computer. Set
`PAGEBOY_TEST_CHROME_ARGS=--headed` to watch them in a window. Other flags are passed on to the browser, as
`--no-sandbox` when running as root; `xvfb-run` is for Linux without a screen.


How the icon is drawn and rendered, what CI runs, and which file holds what, is in [docs/developing.md](docs/developing.md).

## Where the ideas came from

Everything here was written for this project. These were read about first:
[Open Claude in Chrome](https://github.com/noemica-io/open-claude-in-chrome), for having Chrome start the native program
so that several agents can share one browser, and [chromewright](https://github.com/bnomei/chromewright), for tying
what an agent may point at to the page it was shown.

## Problems and ideas

Open an issue at [github.com/harrychangtw/pageboy/issues](https://github.com/harrychangtw/pageboy/issues). For a problem,
say which system and version of Chrome you have, what you asked for and what Pageboy answered. A web address that
shows the problem helps, and so does a page of your own that shows it, served from a local address. Please don't post
addresses or page text you want kept private.

## Licence

MIT. See [LICENSE](LICENSE).
