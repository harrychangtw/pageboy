# Remote Mode

An agent on a server uses the Chrome on your own computer, where you can see it. When a site wants you to sign in, you
take over, sign in by hand, and give control back.

```
server                                              your computer
Claude Code ──MCP──▶ pageboy mcp --remote           pageboy connect ──▶ Pageboy's extension ──▶ your tabs
                          │                              │      │
                          └── private socket ── ssh ─────┘      └──▶ reader model
```

Your computer makes the connection. It needs no SSH server (Remote Login on a Mac), and the server gets no key to it.
`pageboy connect` starts one program on the server over SSH, and the two pass tool calls and answers over that
program's input and output. No port, debugger, shell, agent or file is forwarded in either direction.

Nothing of this is on until you run `pageboy connect`. `pageboy mcp` works as it always did.

## Set up

Pageboy must be the same version on both computers.

1. On the server, build and install the program. It needs no Chrome, no extension and no config there.

   ```sh
   cargo install --path . --force
   claude mcp add pageboy --scope user -- "$(which pageboy)" mcp --remote
   ```

2. On your computer, set Pageboy up as in the [README](../README.md#set-up), steps 1 to 5. The reader and vision models,
   the block list and the rest of `config.toml` are the ones on your computer.

   After updating from a version without Remote Mode, run `cargo install` and `pageboy install` again, and press reload
   on Pageboy in `chrome://extensions`.

3. Still on your computer, name the server in `~/.ssh/config`. `pageboy connect` takes no SSH settings of its own.

   ```
   Host dev
     HostName dev.example.com
     User you
     IdentityFile ~/.ssh/id_ed25519
   ```

   Run `ssh dev` once by hand and check the host key it shows. `pageboy connect` refuses a server whose key is not known
   or has changed.

## Using it

1. On your computer:

   ```sh
   pageboy connect dev
   # if pageboy is not on the PATH of a command run over ssh:
   pageboy connect dev --program ~/.cargo/bin/pageboy
   ```

   An unquoted `~` is your own computer's home folder. Write `'~/.cargo/bin/pageboy'` for the server's.

2. Ask your agent for something in the browser. Its first call is answered with `approval_required` and a code of four
   digits, and Chrome opens Pageboy's control page.
3. Check the server and the code, tick the tabs it may have, and press **Allow**. It can open tabs of its own too.
4. The control page, also behind Pageboy's button in the toolbar, shows who is in control, the tabs the agent has with
   a button to go to each, and **Take over** and **Disconnect**. The badge says `SSH` or `YOU`.

To sign in somewhere, press **Take over**, or let the agent ask with `request_handoff`:

1. Wait until the page says **You are in control. Safe to type**. Until then what you type may still be seen.
2. Sign in, in Chrome itself. Going to another page, or a sign-in window opening and closing, changes nothing.
3. Tick the tabs to give back, look at their sites, and press **Hand control back**. A window that opened meanwhile is on
   the list, and not ticked.
4. The agent reads the page again and goes on. Its old menu numbers do nothing.

One connection is for one agent process. When either end goes, run `pageboy connect` again and allow it again.

## What the agent is told

| Answer starts with | Meaning |
| --- | --- |
| `not_connected` | No `pageboy connect` is waiting on this server, or another agent has it |
| `approval_required` | You have not allowed the session yet |
| `handoff_required` | You are in control |
| `reread_required` | Control came back, and it has to call `menu` or `open` before it acts |
| `disconnected` | The connection ended during the call, which may have been partly done |

`handoff_status` gives the present one, or `agent_in_control`, and nothing about any page. Calls are answered at once in
each of these states, not held until you are done.

`download` and `upload` are left out, since they name files on your computer and not on the agent's. `js` is left out
because a script left in a page would go on reading while you type there.

## How control changes hands

```
not connected ─▶ pending ─Allow─▶ agent in control ─Take over / request_handoff─▶ stopping ─▶ you are in control
                                        ▲                                             │              │
                                        └────────────── Hand control back ────────────┼──────────────┘
      any state ─ Disconnect, a lost connection, or no proof of isolation ─▶ not connected
```

The extension on your computer holds the state. The server can ask for a handoff and for the status, and there is no
message with which it could ask for control.

- **Stopping.** From the moment you press the button the extension refuses every request. `pageboy connect` drops the
  running call, the rest of its steps, and what was waiting. The debugger is taken off every tab. Only when all that is
  confirmed does the page say that it is safe to type. Without that within 5 seconds, the session is ended.
- **Late answers.** Each change of control has a new number, and requests carry it, so one from before is refused after.
  The extension is asked once more before each answer leaves your computer.
- **After the end.** Every tab the session had is taken back. That is also so after the extension restarts. A server or
  a computer that is silent for about 20 seconds, as when it sleeps, is taken to be gone.
- **Agents on your own computer** get no access while a remote agent is allowed.

## What you are trusting

- **After you hand back, the agent is you** in those tabs. It can read the account and act in it, and so can whoever
  controls your user on the server. It can also see what you left in a form that is still on the page.
- **It can open any address your computer can reach**, in a new tab, with your cookies: a site you are signed in to
  elsewhere in this Chrome, `localhost`, or your home network. Put what it must never touch in `[sites] block`.
- **It chooses the page you sign in on.** Check the address bar before you type.
- **What was sent before you took over is sent.** It can't be called back.
- **Root on the server**, and other programs of your user there, can use the connection as the agent does.
- The folder name on the control page is what the server says. The server's name and the code are not.

There is no screen sharing, no filling in of passwords, and no sharing of control between several agents.

## Checking it by hand

On two computers, a Mac with Chrome and a Linux server, with a test account:

1. On the Mac, switch Remote Login off (System Settings, General, Sharing). `nc -z localhost 22` fails.
2. On the server, with nothing connected, ask the agent to open a page: `not_connected`.
3. Run `pageboy connect dev`, ask again, compare the codes, and press **Allow**. The page opens in a visible tab.
4. Ask the agent which tabs it can see. Private tabs you did not tick are not among them.
5. Have the agent open a sign-in page and call `request_handoff`. Once it is safe, type a made-up text such as
   `canary-1234` in a field, sign in with a window that opens, and let it close. Meanwhile ask the agent to read the page:
   `handoff_required`.
6. Hand back. The agent goes on, signed in. Look for the made-up text in the agent's transcript, in the reader
   model's request log and in the output of `pageboy connect`: it is in none.
7. Do the same with **Take over** while the agent is working through many clicks. They stop, and don't go on later.
8. Repeat step 5 with a passkey, if you use one.
9. While connected, put the Mac to sleep for a minute. Afterwards the session is over, and a new one asks again.
10. Press **Disconnect** while the agent works, and reload the extension while it works. Both end the session.
11. Remove the server from `~/.ssh/known_hosts` and connect: refused.

What has been run so far, on 2026-12-27, all on one Linux computer with Chrome for Testing 159, headless:

- The browser tests named `remote_…`, which cover steps 2 to 7 and 10 with a stand-in for `ssh`.
- The same tests through a real OpenSSH server on the same computer, with all forwarding switched off in it, and step 11.
- The server's end left without a sign of life from the other computer: it gave up after 20 seconds.

**Not yet tried:** anything on macOS, two separate computers, a visible window, a real identity provider, a passkey, and
sleep (steps 1, 8 and 9).
