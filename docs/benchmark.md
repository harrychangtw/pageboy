# How long a call takes

Part of "How much context it costs" in the [README](../README.md#how-much-context-it-costs); the token tables are there.

# How long a call takes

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

