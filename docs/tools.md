# The tools in detail

How each of Pageboy's tools behaves in the cases the one-line descriptions in the [README](../README.md) leave out.
Line lengths are the same as the README's; nothing here adds a feature.

## Working in several tabs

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

## Searching without a web search of your own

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

## Checking motion without eyes

`motion` measures instead of looking. It notes where every element is on every frame, then works out what happened:

```
1. nav#drawer "Home Orders Settings": moves right 280 px, fast then slowing (ease-out),
   declared as CSS transition on transform, 400 ms, ease-out, 36 to 437 ms.
Smoothness: no frames dropped (one every 17 ms).
```

So a model that takes only text can still check a design's motion. For a canvas or video, where no element moves, it
reports which part of the picture changed and when. `frames: true` adds a strip of frames as one picture.

## Finding things after the page redraws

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

## Uploading files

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

## Reading a large page or a JSON page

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
