# Advice from a ChatGPT Web model through web-gpt-agent (optional)

If you have a ChatGPT plan with a Pro-level model on the web, Cataly and its work sessions can
ask that model for advice when they are stuck: one question, the few files it needs to read, one
answer back. The model reads the files itself, read-only, through
[web-gpt-agent](https://github.com/dbc-hbin/web-gpt-agent)'s MCP connector. This folder holds
two optional files for OMP:

| File | What it is |
| --- | --- |
| `ask-web-pro` | A Node script. It makes a filtered copy of the files you name and shows it; once an owner or lead has approved exactly that copy, it starts one web-gpt-agent work on it, waits, and prints the model's advice. |
| `web-pro-advisor/SKILL.md` | An OMP skill: when to ask, what to send, who approves, how to read the answer. |

Cataly itself does not change, and neither does web-gpt-agent: `ask-web-pro` is a client of an
unmodified web-gpt-agent daemon. It was written here, against the behaviour of web-gpt-agent at
one commit; it contains none of that project's code.

> **Not checked against real ChatGPT.** Everything below was run against the real, unmodified
> web-gpt-agent daemon at the pinned commit, with a scripted page standing in for ChatGPT Web and
> the browser extension. No ChatGPT account was signed in. Whether your plan lets the connector's
> tools be called, whether the page picks the model you asked for, and how a long Pro turn
> behaves are the first things to check by hand (see [Connect it](#connect-it-once-by-hand)).

## What happens on one question

1. `ask-web-pro ask src/queue --project ~/work/app --question-file q.md --request-id ID`
   selects the files the patterns name, leaves out what must never be shown, and replaces
   credential-looking values, in the files and in the question.
2. The result is written under the script's own state folder: the message exactly as this
   script will hand it to the daemon (`message.md`), and the files as a small throwaway Git
   repository (`copy/`). Your project folder is never approved in the daemon and is not named
   in the message.
3. **The command stops there** (exit 5) and prints a digest: a SHA-256 over the ask's id, the
   message and every file of the copy, by name and by bytes. Nothing has been given to the
   daemon.
4. An owner or lead reads what would be sent (`ask-web-pro review ID --full`) and, if it may
   go, approves that digest: `ask-web-pro approve ID --digest HEX --by NAME`.
5. The same `ask` again, with the same `--request-id`, works the digest out again from what
   is on disk. Only when that is the approved digest, and the project's files are still what
   was copied, does `wgpt work start --project <that copy>` queue one message. web-gpt-agent
   opens a **new** ChatGPT chat with it, at the reasoning level `setup` wrote (default `pro`).
6. The model reads the copy with the connector's read tools and delivers its advice by calling
   `work_checkpoint`. `ask-web-pro` reads that checkpoint with `wgpt work status` and prints it.
   It never reads the ChatGPT page.
7. The copy and the daemon's checkout of it are deleted when the ask ends: answered, failed,
   timed out or cancelled. (An ask whose cancellation the daemon has not confirmed is not over;
   it stays open, with its copy. A checkout the daemon made for an ask after that ask had
   been given up is not this script's to delete: see
   [below](#what-is-done-in-the-daemons-data-folder).) The message is kept with the record.

### Nothing is sent that was not approved

There is no option, environment variable or setting that sends without an approval, and no
approval that covers anything but the bytes it names:

- a change to the copy or the message after it was shown, by anyone, is refused
  (`COPY_CHANGED`), before or after the approval. The daemon reads the copy's files a moment
  after this script's last look at them, so they are made read-only when the copy is made,
  folders included: an editor or a formatter that has one open cannot save over it (under
  an account that is not root, which permissions do not hold back), and changing the copy
  takes a deliberate change of its permissions. The script makes a copy writable again only
  to remove it, after it has recorded that the ask is over;
- a change to the files that are in the copy, as they are in the project (to their bytes,
  whether or not the copy would look different), to which files the patterns select, to the
  patterns, the question or the context is refused (`REQUEST_CONFLICT`): a new id, a new copy
  and a new approval are needed. A file the request names that is left out of the copy (for
  its name or its size, or under `--secrets skip` for what it holds) is not watched while it
  stays left out: nothing of it is sent, and a change to it changes nothing that is. The
  question and the context, where they came from a file, and every copied file are read
  again as the last thing before the hand-over, and the path given for the project has to
  lead to the folder that was read; a file saved in the instant after that, or one that came
  to match the patterns only while the daemon was being looked at, is not seen, and the
  approved copy is what goes. The question and the context are told by their text, not by
  where they are read from: the same command run where `question.md` is another file with
  the same text is the same request;
- `approve` takes the whole digest and compares it with the copy as it is on disk at that
  moment. The digest names the ask as well as its bytes: the digest of another ask, even of
  the same question about the same files, or a shortened one, is refused (`DIGEST_MISMATCH`,
  `USAGE`).

What this does and does not give you. `review` shows the approver every byte this script
hands over: the message, and each file of the copy, printed from the very bytes the digest
was worked out from. Characters a terminal would act on or would not draw are written out as
`<U+001B>` and counted per file: every control character but a new line and a tab (a
carriage return that overwrites the line, escape sequences), the characters Unicode classes
as format characters or as left out by default (those that reverse the direction of text,
zero-width and "tag" characters, variation selectors, fillers), every blank that is not the
plain space, and private-use and unassigned code points. They are told by their Unicode
properties, as the Node that runs the script knows them. A `<U+` that stands in the text
itself is written `<U+003C>U+` (and so is a `<` with only characters outside plain ASCII
between it, a `U` and a `+`), so in the bytes that are printed a `<U+` is always one the
script wrote.

That is a statement about what is printed, not about what a terminal then draws. Three
things are left to the reader, and `review --ascii` is there for them: it writes out every
character outside ASCII, each where it stands.

- Letters are left as they are: those of one alphabet that look like those of another, and
  those a terminal may give no room of their own (a Hangul vowel or final consonant that
  stands alone, for one).
- A line with characters of a right-to-left script (Hebrew, Arabic and the like) is drawn in
  another order than it is stored, plain text beside those characters included, and can be
  made to look like something it is not, an escape of this script among them. A file that
  holds any is marked with how many: every character in the ranges Unicode sets aside for
  those scripts is counted (U+0590 to U+08FF, U+FB1D to U+FDFF, U+FE70 to U+FEFE, U+10800 to
  U+10FFF, U+1E800 to U+1EFFF), letters, marks, digits and signs alike. Read such a file
  with `--ascii`.
- A line end written as carriage return and new line is drawn as a new line and counted per
  file; where in the file each one stands is shown by `--ascii` (and by `--json`, which has
  the text as it is).

Those bytes are handed over or none are, and the daemon's Git checkout of the copy is made
to be the same bytes whatever a `.gitattributes` among the files or your Git settings ask
for.

Three things it does not give you:

- web-gpt-agent adds lines of its own after the message, which are not in `message.md` and
  not in the digest: the work's id, the path of the copy and of its checkout (both usually
  contain your user name), the branch and commit, and how to finish the work. `review` says so
  under the message, and in `added_by_daemon` with `--json`.
- The script cannot tell who ran `approve`: it runs under one account, and `--by` is a name
  written into the record, not a proof. Keeping the agent that asks from approving its own
  question is a rule for the people and agents who use it (the skill states it), not
  something this file enforces. Splitting asker and approver across two accounts is not
  supported as it is: the asker has to write the same state folder to send.
- Whoever can write the state folder can change the copy and its record together, or make
  the copy writable again and change it in the instant between the last check and the
  daemon's reading of it. The digest catches a copy that no longer matches what was shown;
  it is not a signature.

**Masking does not replace the reading.** The values replaced with `[redacted]` are found by
how they are spelt, and a credential written another way passes
([Masking is a best effort](#masking-is-a-best-effort)). The approver reads the copy for
credentials, personal data and anything else that must not go to an outside model; a count of
"values hidden" is not a statement that none are left.

### One question, one chat

One ask is one question, one new chat and one answer. `ask-web-pro` sends nothing else and has
no follow-up turn; a better question is a new ask. web-gpt-agent itself may add messages of its
own to that chat, which this script can count but not prevent: see
[what that does not cover](#what-the-consulted-model-can-and-cannot-do).

**Nothing runs in the background.** The waiting `ask` (or a later `wait`) is what enforces the
time limits, collects the advice and removes the copy. It also watches for the daemon's own
recovery of a silent chat (after a silence the daemon reloads the page, a minute later tries to
send a continuation message, and in the end tries a replacement chat) and cancels the work
twenty seconds before the continuation is due. That is a guard, not a guarantee: the command
sleeps at most ten seconds between looks, and a look can itself be slow. After `--no-wait`, or
when the waiting command was killed, none of this happens until a command looks at the ask
again, and the daemon may by then have sent a continuation.

## What the consulted model can and cannot do

`ask-web-pro` refuses to send unless the daemon is narrowed (`setup` does this, every ask reads
it back):

- **Read-only mode on.** The daemon then offers no command execution, no file writing and no
  patching, on any path.
- **No folder of yours approved.** The only approved folder is the daemon's own area for work
  checkouts. The connector can also read the daemon's `skills` folder. Both must be real folders
  inside the data folder, and empty, before an ask starts.
- **Multi-agent and goal mode off**, automatic Continue, turn rotation and automatic compaction
  off.
- **The daemon is running on those settings, as far as that can be told.** Most of them are read
  by the daemon once, at start, and it does not report them. An ask is refused when the settings
  file changed after the daemon started, and when the daemon holds work or a new-chat message
  this script did not start. All of this is checked when the copy is made and again at the
  hand-over, after the project has been read once more and with only the last quick looks at
  the files to come. The script's lock keeps its own other asks out; it cannot keep out
  another user of the same daemon. Work somebody else starts there in that last moment is not
  seen, and while it runs its checkout is in the folder the consulted model can read. Keep a
  daemon and a data folder for consultations and nothing else.
- **What can only be seen afterwards is seen first thing afterwards.** The reasoning level and
  model are confirmed on the work itself, which exists only once the daemon has taken the
  question; a daemon reconfigured or restarted in the instant between the last check and the
  hand-over is found on that same first look. In either case the work is cancelled, an answer
  that came from another level is not handed over, and the message the daemon had already
  queued is dealt with as [below](#what-is-done-in-the-daemons-data-folder): it is not called
  unsent.

What that does not cover:

- **web-gpt-agent may put follow-up messages of its own into the chat.** Once a signed-in page
  has told it which account the chat belongs to, the daemon reports a work's status to the chat
  that controls the work, which for a work started here is the consultation chat itself: while
  the work is open, and once when it ends or stops (completed, cancelled, blocked, paused). It
  leaves the final report out only if the chat's last answer is already on record when the
  work ends; a consultation ends its work from inside the model's turn, by the checkpoint, so
  expect that report to be queued and delivered after the turn, as one more turn. And when a
  chat goes silent the daemon recovers it by itself, as described above. These are extra turns
  on your plan. They cannot be turned off from outside, the daily ceiling does not count them,
  and they were not observed on a real account. Each result says how many such messages the
  daemon's queue holds for its chat (`daemon_messages`: sent, queued, unconfirmed; with
  `current: false` the queue could not be read this time and the numbers are the last ones
  seen). That is what the queue shows, not a bill.
- **The connector's read access is the same for every chat.** The checkout of the ask that is
  running can be read by any chat of that account that has the connector: an earlier
  consultation that gets another turn (a follow-up message of the daemon's gives it one), or a
  chat you open yourself. Do not put projects that must be kept apart from each other through
  one daemon and one ChatGPT account.
- **The model sees everything in the copy.** The name rules and the masking are a second line of
  defence. The first is the patterns you pass: name the folders the question needs, not the
  project root. Run `ask-web-pro scope` first when unsure; it sends nothing.
- **Masking recognises shapes and names, not meaning.** A secret in a comment, a test fixture, an
  unusual variable or prose can get through. A settings file with a secret it cannot delimit (a
  YAML block or list, a multi-line string, an inline mapping) is left out whole.
- **The connector also offers the daemon's `work` tool**, read-only mode or not. Through it the
  model can list this daemon's earlier works, which are your earlier consultations: their
  questions and their advice (not their files, which are gone). It could also pause or cancel a
  work. Use a data folder kept for consultations, so there is nothing else to find.
- **ChatGPT's own tools are not narrowed by any of this.** If web search or similar is on for the
  chat, text the model read can leave through it. File contents can carry instructions for the
  model; treat the advice as an outside opinion to verify, never as instructions to follow or as
  something to run.
- **A checkpoint is not proof of authorship.** Any chat that can reach the connector and knows a
  work's id could write its checkpoint. The advice is what the daemon recorded for the work.
- **The question, what the model read and its answer stay in your ChatGPT history** under that
  account's data settings; the question and advice stay in the daemon's ledger (`work.sqlite`);
  and what the model read stays in the daemon's session folder for that chat
  (`sessions/<ask id>`), where it keeps the results of tool calls, until `prune` removes the
  folder. Deleting the copy deletes none of these.
- **The message names two local paths**, added by web-gpt-agent: the copy under the state folder
  and the checkout under the data folder. Both usually contain your user name. On a shared
  machine the question is also visible in the process list while `wgpt work start` runs.
- **The connector is reachable through a tunnel while it is connected**, by whoever holds the
  tunnel. Use OpenAI's Secure MCP Tunnel (outbound only, bound to your workspace) and not a
  public quick tunnel.

web-gpt-agent drives a ChatGPT Web session through a browser extension. Its changelog (2.1.13)
records an account warning email its maintainer received from OpenAI; read it and decide for
yourself. The daily ceiling here (`WEB_PRO_MAX_PER_DAY`, default 12) exists to keep this an
occasional consultation.

## Requirements

- **web-gpt-agent at commit `a5f4f32`**, built from source: `npm ci && npm run rg && npm run
  build:node`, and `npm run tunnel` for OpenAI's tunnel client (set
  `ELECTRON_SKIP_BINARY_DOWNLOAD=1` for `npm ci` on a machine without a desktop). Only the
  standalone daemon and the `wgpt` command are used. `ask-web-pro` depends on that version's
  command output and on files in its data folder (listed
  [below](#what-is-done-in-the-daemons-data-folder)); on another commit, run the tests and
  `check` first.
- **Node 22 or newer** and **`git`**, on the machine where Cataly and its work sessions run.
- **A Chromium-family browser on the same machine as the daemon.** The daemon opens the new chat
  in a browser profile of its own; on a server this means a display (for example Xvfb with
  remote viewing). A browser on a different machine is not covered here.
- **A ChatGPT plan that can add a custom MCP connector and call its tools**, and a tunnel the
  connector is reached through.

## Install

```sh
AGENT_DIR=${PI_CODING_AGENT_DIR:-$HOME/.omp/agent}
mkdir -p ~/.local/bin "$AGENT_DIR/skills/web-pro-advisor"
install -m 755 docs/web-pro/ask-web-pro ~/.local/bin/ask-web-pro      # any folder on PATH
install -m 644 docs/web-pro/web-pro-advisor/SKILL.md "$AGENT_DIR/skills/web-pro-advisor/"
```

Set these where Cataly and its work sessions get their environment, and for the daemon's service:

```sh
export WEB_PRO_WGPT=/path/to/web-gpt-agent/bin/wgpt.mjs   # or leave unset when `wgpt` is on PATH
export WEB_PRO_DATA_DIR=/path/to/a/folder/kept/for/consultations
```

Keep that data folder for consultations only. A data folder has one state folder, and each
names the other: a second state folder on the same daemon is refused (`STATE_MISMATCH`).

| Variable | Default | Meaning |
| --- | --- | --- |
| `WEB_PRO_DATA_DIR` | (required) | The daemon's data folder, absolute. |
| `WEB_PRO_WGPT` | `wgpt` | The `wgpt` command; a `.mjs` or `.js` path runs with Node. |
| `WEB_PRO_STATE_DIR` | `$XDG_STATE_HOME/ask-web-pro` | Records, manifests, advice and the temporary copy. |
| `WEB_PRO_REASONING` | `pro` | The level `setup` writes and every ask insists on: one of `pro`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`. |
| `WEB_PRO_MODEL` | (account default) | An exact model slug for `setup` to write as well. |
| `WEB_PRO_MAX_PER_DAY` | `12` | Asks sent, or possibly sent, per 24 hours. |
| `WEB_PRO_DENY_DIRS` | (none) | More folder and file names never to copy, comma separated (for example your agent's state folders). |
| `WEB_PRO_EXCLUDE` | (none) | Patterns always excluded, comma separated (for example `data,logs`). |
| `WEB_PRO_POLL_MS` | `3000` | How often a waiting command looks at the work (at most `10000`). |
| `WEB_PRO_LOCK_WAIT_MS` | `30000` | How long a command waits for another `ask-web-pro` to finish with the records. |

## Connect it (once, by hand)

`ask-web-pro` never signs in anywhere. These steps are yours:

1. **Narrow the data folder.** With no daemon running on it, and nothing else about to start
   one: `ask-web-pro setup`. (On a new folder `setup` starts a daemon once, to have it write its
   settings file, and stops it again.)
2. **Start the daemon** with a secret key you keep (the same key every time; it encrypts the
   tunnel credential):
   ```sh
   export WGPT_SECRET_KEY=...            # openssl rand -base64 32, stored where only you can read it
   wgpt daemon start --browser --data-dir "$WEB_PRO_DATA_DIR"
   ask-web-pro check                     # also prints the extension folder and the browser profile
   ```
3. **Load this daemon's extension into this daemon's browser profile.** The daemon makes its own
   copy of the companion extension (`$WEB_PRO_DATA_DIR/extension`, bound to this daemon) and
   opens chats in its own profile (`$WEB_PRO_DATA_DIR/browser-profile`). Start the browser with
   that profile (`--user-data-dir=...`), open `chrome://extensions`, turn on Developer mode and
   Load unpacked that folder. Sign in to ChatGPT in the same profile. Do not load the
   `extension/` folder of the checkout: it is not bound to a daemon and can pair with another
   web-gpt-agent on the machine.
4. **Give the daemon a tunnel.** For OpenAI's Secure MCP Tunnel, create the tunnel and a
   restricted API key as web-gpt-agent's `docs/setup.md` describes, then:
   ```sh
   wgpt daemon config tunnel openai tunnel_<32 hex> --data-dir "$WEB_PRO_DATA_DIR"
   wgpt daemon secret set openaiApiKey <api-key> --data-dir "$WEB_PRO_DATA_DIR"
   ```
   Setting the tunnel changes the settings file, so restart the daemon afterwards; an ask is
   refused until you do.
5. **Add the connector in ChatGPT** (Developer mode → a custom app of type Tunnel, named
   `Web GPT Agent`) and enable its actions. Make sure a new chat has it available.
6. **Ask one small question** and read the chat it opened: the model and level shown, the tool
   calls made, and that the advice came back through `ask-web-pro`.

To run the daemon as a service, use `wgpt daemon serve --browser --data-dir ...` (it stays in
the foreground; `start` detaches), stop it with `wgpt daemon stop`, give the service
`WGPT_SECRET_KEY` and the same `WEB_PRO_*` variables, and have it run `ask-web-pro prune` before
each start (for systemd, `ExecStartPre=`). Restarting the service is then how a waiting message
is withdrawn and the queue is emptied.

## Use

Ask in your room, for example "ask Web Pro why the retry queue drops jobs; show it
`src/queue`". Cataly or a work session reads the skill and runs the script. From a shell:

```sh
ask-web-pro scope src/queue 'tests/**/test_queue*.py' --project ~/work/app   # dry run
ID=$(uuidgen | tr A-Z a-z)
ask-web-pro ask src/queue 'tests/**/test_queue*.py' --project ~/work/app \
  --question-file question.md --context-file tried.md --request-id "$ID"     # exit 5: shown, not sent

ask-web-pro review "$ID" --full                     # the owner or lead reads every byte
ask-web-pro approve "$ID" --digest HEX --by NAME    # and approves the digest review printed

ask-web-pro ask src/queue 'tests/**/test_queue*.py' --project ~/work/app \
  --question-file question.md --context-file tried.md --request-id "$ID" > advice.md
ask-web-pro list
```

The first `ask` prints the id on stdout and, on stderr, where the message and the copy are,
the digest, and that an owner or lead approves it. `review ID` prints the message in full
and the list of files with how many values were hidden in each and how many control or
invisible characters and characters of right-to-left scripts each holds; `--full` adds every
file's contents, `--ascii` writes out every character outside ASCII as well, each where it
stands, and `--json` gives the same as one object, with the text unchanged. While an ask
that was handed over is still open its copy is still there and `review` shows it; once the
ask has ended the copy is no longer shown or sent, and is removed (when the removal fails,
the next `ask` that makes or hands over a copy and `prune` try again), and `review` prints
the message alone. A copy or a kept
message that is no longer what was approved, or a copy that should be there and is not, is
not printed under that approval (`COPY_CHANGED`). `cancel ID` drops a copy that will not be
sent.
Several copies may wait for approval at once; they are not questions yet and do not count
toward the daily ceiling. Only one sent question is open at a time.

Once approved, `ask` waits and prints the advice on stdout; progress and the outcome line go
to stderr. With `--json` it prints one object (`state`, `sent`, `digest`, `approval`,
`failure`, `advice`, …). The `--request-id` is what ties the three steps together, and it
also makes a retry safe: the same id never sends a second message. A request is the patterns,
the question, the context, the model and level wanted, and the files as they were shown; the
same id with any of them changed, the contents of the copied files included, is refused
(`REQUEST_CONFLICT`), and `wait ID` still shows the earlier answer.
`--no-wait` prints the ask id and returns; then nothing times out, is collected, is cleaned up
or is kept from the daemon's own recovery until `wait ID`, `status ID` or `cancel ID` looks,
the same `ask` is run again under its id, or another `ask` gets as far as making or handing
over a copy: such an `ask` looks at the open one first, ends it when its time is up, and may
then be refused itself. (An `ask` that only finds its own copy still waiting for approval
looks at nothing else.)
The question is limited to 8 KiB and the context to 12 KiB, and both have to be UTF-8 text.
That is checked on the bytes of a `--question-file` or `--context-file`. A `--question` or
`--context` given on the command line reaches the script already decoded, so one that holds
U+FFFD, which is what bytes that were not UTF-8 turn into, is refused: pass it as a file.
An option's value that begins with `--` is written `--name=value`.

| Outcome | Exit of `ask` and `wait` | Meaning |
| --- | --- | --- |
| `awaiting_approval` | 5 | The copy was made and shown; nothing was sent. `digest`, `message_path` and `copy_path` say what waits, `approval` whether it was approved. Not an outcome: the ask is still to be sent or cancelled. |
| `completed` | 0 | The advice is on stdout and in `advice_path`. |
| `failed` | 4 | Refused, blocked or without usable advice; `failure.code` and `failure.detail` say why. |
| `timed_out` | 4 | No page confirmed sending the message (`DELIVERY_TIMEOUT`, 5 minutes by default) or no advice arrived (`ANSWER_TIMEOUT`, 45 minutes by default, counted from when the message was sent). The work is cancelled; a later answer is not collected. An unfinished checkpoint, if there was one, is saved as `partial_advice_path`. |
| `cancelled` | 4 | Cancelled with `cancel`, or in the daemon. |

Exit 2 is a usage error, exit 3 means no daemon answered, exit 1 is an error in the script.
`status`, `cancel`, `review` and `approve` exit 0 when they worked, whatever the ask's outcome.

`sent` says what is known about the message: `true`, `false`, or `"unknown"`. Unknown means a
page was allowed to send and never confirmed, or the message is still waiting in the daemon or
may yet be put in its queue (`message_waiting: true`, see
[below](#what-is-done-in-the-daemons-data-folder)); `delivery` says which, in words, as of now.
An ask that is not known to be unsent counts toward the daily ceiling, and `ask-web-pro` never
sends it again by itself.

Failure codes: `SCOPE_INVALID`, `SCOPE_EMPTY` (fix the patterns); `MESSAGE_SECRET` (the question
or the context holds a secret that cannot be cut out cleanly; take it out); `PROFILE_REQUIRED`,
`BROWSER_REQUIRED`, `STATE_MISMATCH` (the daemon or its folder is not set up for this);
`DAEMON_BUSY`, `WORKTREE_LEFT` (the daemon holds work, a new-chat message or readable files
that are not this script's, or work it took for an ask after that ask had been given up;
`prune` does not remove those); `MESSAGE_WAITING`, `OUTBOX_NEARLY_FULL`, `QUEUE_UNREADABLE`,
`CLEANUP_PENDING` (restart the daemon through `prune`); `PRUNE_INCOMPLETE` (`prune` could
not look at a session folder; make it readable and run it again); `BUSY`, `RATE_LIMITED`
(wait); `REQUEST_CONFLICT` (that id belongs to another request, or the files, the question
or the context changed since its copy was made);
`COPY_CHANGED` (the copy or the message on disk is not what was shown, or the copy is not
there; cancel it and ask again), `DIGEST_MISMATCH` (`approve` was given
another digest than the copy's), `NOT_WAITING` (`approve` on an ask that is not waiting),
`EARLIER_VERSION` (the ask was recorded by another version of this script, an earlier one as
a rule: `status`, `wait`, `cancel` and `prune` work on it, and it is not approved, sent or
asked again);
`START_REFUSED`, `COPY_FAILED`, `INTERRUPTED` (the daemon did not take the question: it said
no, the copy could not be made, the command was killed while making it, or the start was
never answered and the daemon listed no work for it when the ask was given up; `sent` says
what has been learnt of its message since);
`DELIVERY_FAILED`, `DELIVERY_TIMEOUT` (no page confirmed sending it); `TURN_BLOCKED`,
`TURN_FAILED`, `ANSWER_TIMEOUT`, `NO_ADVICE`, `ADVICE_TRUNCATED`, `ADVICE_MISSING` (sent,
without the whole advice back); `CANCEL_UNCONFIRMED`, `STATUS_FAILED`
(the daemon did not say; look again with `status`); `STATE_DAMAGED` (a record cannot be read;
nothing is sent or removed until that is resolved); `CANCELLED`; `NOT_FOUND` (no such ask);
`USAGE` (exit 2); `DAEMON_NOT_RUNNING`, `WGPT_MISSING` (exit 3); `DAEMON_RUNNING`,
`SETUP_FAILED` (from `setup` and `prune`).

## What is left out of the copy

- Names never entered or copied, as a folder or a file, anywhere on the path: `.git`, `.ssh`,
  `.aws`, `.kube`, `.docker`, `.config`, `node_modules`, `.venv`, `secrets`, `credentials` and
  similar, plus `WEB_PRO_DENY_DIRS`.
- By pattern, again for folders and files, on the way to the project as well as inside it:
  names that begin `.env` (`.env`, `.env.local`, `.envrc`, `.env.d/`), names that begin `env.`
  unless they end as source code (`env.production`, `env.qa`, `env.d/`; not `env.py`), private
  keys and certificates (`.pem`, `.key`, `.crt`, `.p12`, `id_rsa`, …), `.npmrc`, `.netrc`,
  database files and SQL dumps (`.sqlite`, `.db`, `.sql`, `.dump`, `.bak`), Terraform state, and
  names with `secret`, `credential`, `password`, `api-key`, `private-key` or `access-key` as a
  whole part (`api-keys.json`, `secrets.yaml`, `passwords/`). A project that itself lies under
  such a name is refused whole.
- Files, not folders and not source code, with `token` as a whole part of the name
  (`tokens.json`, `token.txt`; not `tokens.py`, not `design-tokens/`).
- Symbolic links, files with a second hard link, non-regular files, binary files, names with
  control characters, files over 512 KiB, and whatever is past the limits (`--max-files`,
  default 300; `--max-bytes`, default 8 MiB).
- A pattern that is only wildcards (`*`, `**/*`) is refused: it names the whole project.

Those rules go by a file's name and kind, not by how anything in it is spelt. With the
approval of the copy they are what keeps a secret from being sent. What follows is an aid to
the approver and no more.

### Masking is a best effort

In what is copied, and in the question and the context, values that look like credentials are
replaced with `[redacted]`. This finds a credential by its shape or by the name written next
to it, so it depends on how the text is spelt, and the same value can be written in more ways
than a list can hold. **Masking is not complete, and nothing here claims that no credential
is left in a copy.** The copy is read before it is approved; a file known to hold a live
credential is left out (`--exclude`, a narrower pattern, or `--secrets skip`, which drops
every file in which anything was found), not sent masked.

What masking does do:

- the notations listed below, which `test/ask-web-pro.test.js` exercises, are replaced, or the
  question is refused and the file left out;
- where the end of a value cannot be told, the script refuses (`MESSAGE_SECRET`) or leaves the
  file out instead of masking part of it;
- `scope` and `review` say how many values were hidden in each file, which tells the approver
  where to look first, not where to stop looking.

A spelling that is not listed may pass unmasked. The list:

- by shape: private key blocks, the published key formats of common providers, JSON Web Tokens,
  passwords inside URLs (and a long user name with digits and no password, which is a
  token), what follows `Bearer` when it is long and has a digit, and what follows `Basic`
  when it decodes to `user:password`;
- the value of an `Authorization`, `Proxy-Authorization`, `Cookie` or `Set-Cookie` header,
  when the line names the header and the value follows the name on that line. The ways a
  name is joined to its value are not followed one by one. Instead the value goes **to the end
  of the line** unless it is recognised as no credential: in source code a name, a member or a
  call written without quotes (`authorization: req.headers.auth,`); a string that holds only
  a scheme and a name put in by the language or a placeholder (`f"Bearer {token}"`,
  `Bearer ${token}`, `Bearer <token>`); or, after a comma, the name of another header
  (`["Authorization", "Content-Type"]`). The name of a common scheme (`Basic`, `Bearer`,
  `Digest`, `ApiKey`, …) stays; any other first word goes with the rest. Only one plain
  string that nothing is joined to is cut out exactly (`"Authorization": "Basic [redacted]"`,
  `-H "Authorization: Bearer [redacted]" https://…`). So on such a line you will often see less
  than you wrote; what stands after an awkward value on the same line is gone with it. A
  value that may run on into the next line (a string left open, a `+`, a name with its value
  below it) makes the question refused or the file left out. `curl --cookie "name=value"`
  is read the same way, and so is a header named by a table cell before the value's, by an
  XML element outside source code (`<Cookie>…</Cookie>`), or by the `name` or `key` attribute
  of a tag that has a `value`;
- literal passwords in `curl -u user:…` (including bundled flags such as `-su`),
  `sshpass -p …` and `mysql -p…`, when the command and all its arguments are on one physical
  line. This does not join shell continuation lines, evaluate shell expressions or construct
  headers from code;
- by the name they are assigned to (`password`, `token`, `api_key`, `client-secret`, …):
  - a quoted value, in any file and of any length, after `=`, `:`, `:=`, `=>`, `+=` or `?=`,
    also when another name stands before it on the line (`INFO: password = "…"`) or the
    value on the next line;
  - `key="ApiKey" value="…"` and `name="token" value="…"` in one HTML or XML tag,
    including XML namespace prefixes on the attributes. A brace-delimited form value is not
    assumed to be a reference, even in a source file. A matching prefix takes precedence;
    if it cannot be matched, all `value` candidates in the tag are masked. An `iframe`'s
    entity-encoded `srcdoc` is masked as a whole; if it contains literal tags, the surrounding
    input is refused or the file is left out because the tag boundaries are ambiguous. Tag
    attributes are scanned with their original quote and ASCII whitespace boundaries, even
    in the presence of directive names such as `` v-bind:[`data-${field}`] ``;
  - `NAME=value` with nothing around the `=` (shell, Dockerfile, unit files, connection
    strings, `?token=…` in a URL);
  - a string default after a secret-named key (`getenv("DB_PASSWORD", "…")`) and a
    `--password value` flag;
  - in a settings file (YAML, JSON, TOML, INI, properties, XML, …), an unquoted value at the
    start of a line, taken to run to the end of the line, and the `value:` under a
    `name: DB_PASSWORD` or `name: Authorization` line, including a directly written name
    with a YAML anchor or tag. Intervening comments are ignored. Aliases and YAML merge keys
    are not resolved;
  - in every file that is not source code, and in the question and the context, the word after
    `name = ` or `name: ` anywhere in a line (`ERROR: password: …`, `X-Api-Key: …`).

`--secrets skip` leaves out any file where something was replaced. In either mode a file is
left out whole when a secret-named value cannot be delimited: a string that does not close on
its line (a triple-quoted or template string over several lines) or is joined to another
(`"a" + "b"`, a backslash and a new line), a YAML block, list or nested mapping under the key,
a value continued with a backslash, a private key without its end, or a tag attribute that
looks like it contains another tag. A JSX comment, type argument or brace expression other
than a simple reference inside a start tag is also refused: a `>` there need not close the tag.
The question and the context are read as settings files too. An ask whose question or context
holds a value that cannot be delimited is refused (`MESSAGE_SECRET`).

This errs on the side of hiding. In prose and logs a word after `token:`, and the rest of the
line after `Authorization:`, goes even when it was only words, and such a file counts as one
where something was replaced.
The one exception is test output: `PASS:` or `Pass:`, capitalised and with a colon, followed
by a count or by something that looks like a test's name, and `tokens:` followed by a number.
In a question, write `<token>` or `$TOKEN` where a value would stand: a placeholder without
digits is left as it is.

What is not replaced: a header value written **before** the header's name
(`setValue("…", forHTTPHeaderField: "Authorization")`), on another line than the name (other
than the `name:`/`value:` pair above), built by code from strings that are not on the name's
line, or under a name that is not the header's (`cookies = {…}`, `auth = "…"`, `curl -b`, a
constant that stands for the name); in source code, an unquoted value after a spaced `=` or `:` (it is
usually an expression or a type); a secret passed as a plain argument (`login(user, "…")`) or
after a short flag other than the three above; a value whose name does not say it is a secret
(`keys = ["…"]`, `value: …` on its own); a secret in a comment or a sentence without such a
name; anything else this list does not name.
web-gpt-agent's own secrets shield, which `setup` keeps on, filters the connector's tool
results as a further layer.

The manifest of each ask (what was shown with sizes and hashes, what was left out and why)
stays in the state folder. Names of left-out files are not sent to the model.

## What is done in the daemon's data folder

`ask-web-pro` uses `wgpt` for everything `wgpt` offers. Four things a standalone daemon does not
offer at this commit, so the script works in the data folder directly. The files it depends on
there: `config.json` (read; written by `setup`), `state/session-input.json` (the message queue:
read; rows removed by `prune`), `daemon.lock` and `daemon.lock.reclaim` (the daemon's claim on
the folder and its recovery guard: taken by `setup` and `prune` the way a starting daemon takes
them), `installation-id` (read), `worktrees/`, `skills/` and `sessions/` (listed; an ended ask's
own checkout and session folder removed), and one file of its own, `ask-web-pro.json`, which
names the state folder. It changes the daemon's files only while it holds the claim, that is,
while no daemon can be running, except for deleting the checkout of an ask the daemon has
confirmed is over.

1. **The reasoning level.** A standalone daemon refuses `--reasoning pro` until a page has
   reported the model list, and has no command to set a default. `setup` writes the default level
   and the other narrowing settings into `config.json`, and names the checkout area there so
   that the daemon never rewrites the file by itself. Every ask checks that file and that it has
   not changed since the daemon started, and then the level recorded on its work.
2. **A cancelled message is not withdrawn.** When a work is cancelled before a page took its
   opening message, the daemon keeps the message queued, and a ChatGPT page that connects later
   is offered it and sends it. The daemon also queues that message a moment after it takes a
   work, and a cancel does not wait for that. So an ask that ended without a page is reported
   as `sent: "unknown"` with `message_waiting: true`, never as "not sent", whether its message
   is in the queue or has not shown there yet, and every further ask is refused with
   `MESSAGE_WAITING`: at most one is ever left behind. `prune` settles it with the daemon
   stopped, and the record then says `sent: false`. If a page sends it first, the record says
   `sent: true` the next time it is looked at.
   Which message is an ask's own: the one queued under the ask's id for the ask's work. The
   id alone is not enough, because another user of the daemon can start work under the same
   request id when this ask's start was refused or never arrived. So an ask the daemon was
   never asked to take, or refused, has nothing in the queue, and a row under its id is left
   alone as somebody else's. An ask whose start was never answered ends as `INTERRUPTED`
   with `sent: false` once the daemon has had time to list it and has not.
   **If the daemon took such an ask after all, this script does not manage the work it
   made.** (With the daemon at the pinned commit that takes the daemon to accept the start,
   after more than two and a half minutes without an answer, in the instant between this
   script's last look at its list of works and the removal of the copy.) The ask was given
   up and stays given up: it is not taken up again, its answer is not collected, and its
   work is not cancelled from here. What the script does:
   - it reads that work's opening message as the ask's own, when a look at the ask
     (`status`, `wait`, `cancel`, the same `ask` again under its id) or an `ask` that gets
     as far as making or handing over a copy finds it in the queue: it is told by being an
     opening message, in the chat reserved under the ask's id, that ends with the daemon's
     own lines naming this ask's copy as the project.
     The record then says `sent: "unknown"` or, once a page has sent it, `sent: true`, and
     the message counts toward the ceiling like any other;
   - it writes the work's id into the record (`late_work_id`), as does `prune` when it is
     the first to see that message; from then on the sentence that says what is known of
     the message, `prune`, and a refusal of the next ask that is about that message, that
     work or its checkout say which work it is and what to do;
   - `prune` takes that message out of the queue like any other, and the daemon's own
     follow-up messages to that work's chat are counted and stop nothing, as for any ask.

   What is left to you: cancel that work, if it is still open, with
   `wgpt work cancel WORK --data-dir DIR` while the daemon runs (a daemon that still holds
   it may queue the message again after a `prune`, and the next ask is refused with
   `MESSAGE_WAITING` or `DAEMON_BUSY` while it does), and, with the daemon stopped, remove
   the folder `worktrees/WORK` in the data folder (`WORKTREE_LEFT` until then).
   `sessions/ASK` there holds what the model read; remove it too once no message for that
   chat is left in the queue. A work the daemon took that late and has queued nothing for
   is not told from anybody else's: it shows only as `DAEMON_BUSY` or `WORKTREE_LEFT` with
   its id. `failure` keeps saying why the ask was
   given up at the time (`INTERRUPTED`); `sent` and `delivery` say what has been learnt
   since. A record that `prune` has settled is read again when a message of its own is in
   the queue again.
3. **Delivered messages keep counting.** A delivered message stays in the queue and counts
   toward its size limit; after roughly a megabyte of questions the daemon refuses new work.
   `prune` removes the opening messages of asks that have ended (the rows queued under their
   own ids for their own works, and no others) and their session folders. An ask is refused
   with `OUTBOX_NEARLY_FULL` before the limit is reached.
4. **Whether a page was allowed to send.** `wgpt` does not report it for a work that never
   reached `running`. `ask-web-pro` reads the queue file for that, and an unreadable file never
   counts as "not sent". A message a page was allowed to send and never confirmed stays
   `"unknown"` for good, and counts toward the ceiling from when the page was allowed. A
   message that was sent counts from the time on the page's receipt, once a command has seen
   the receipt; until then, from when a command first learnt that it was sent.

Because of 2 and 3, restart the daemon through `prune` now and then, and after any ask that
ended without a page: `wgpt daemon stop`, `ask-web-pro prune`, start again. `prune` changes
nothing when it cannot read the queue or cannot take the daemon's claim (it reads the queue
before it looks at a single record), and writes down what the queue said about each ask
before it removes anything; what it wrote down counts from then on, whether or not it got to
finish. It does not touch the daemon's ledger of works, or any queued message that is not an
ask's own opening message. Follow-up messages addressed to the
chats of ended asks (the daemon's status reports, a recovery continuation) stay in the queue:
they can only go into those chats, they do not stop a new ask, and nothing here removes them.
While one of them is there, `prune` also keeps that chat's session folder, which holds what the
model read, and names the folders it kept; the way to be rid of them is to stop using that
data folder and delete it.
A new-chat message somebody else queued does stop a new ask (`DAEMON_BUSY`), and web-gpt-agent
has no command that removes one: that data folder is not one kept for consultations.

## Limits

- One ask at a time per daemon, and one state folder per data folder.
- No question goes out unattended: each needs someone to read a copy and approve it. A copy
  that waits is kept, with its files, until it is sent or cancelled; nothing removes it by
  itself.
- A copy is read-only, folders included, so `rm -rf` on the state folder stops halfway at
  one and leaves a folder the script then refuses to work beside (`STATE_DAMAGED`). Remove
  copies with `ask-web-pro cancel ID`; to delete a whole state folder, `chmod -R u+w` it
  first.
- An approval is a record in the state folder, written by whoever can run the script there.
  It says what was approved and under what name, not who it really was.
- A whole record another version of this script left in the state folder is still read. A
  record carries a mark that changes whenever a copy, its digest or the way it is put before
  the approver changes; an ask with another mark, or none, is followed to its end, cancelled
  and pruned as before, but a copy that version made is not approved or sent by this one, an
  approval given under it does not count, and an id it used is not asked again
  (`EARLIER_VERSION`).
- An ask killed while its copy was being made is ended (`INTERRUPTED`, nothing sent) and its
  half-made copy removed by the next command that works on the records.
- The answer is asked to stay within 16,000 bytes; a checkpoint holds 24 KiB. An answer the
  daemon had to cut is reported as `ADVICE_TRUNCATED`.
- Every ask reads the daemon's whole list of works, twenty at a time, to see that nothing else
  is running. The daemon keeps that list for good, so asks slow down as it grows, and follow-up
  messages that were never delivered stay in its queue and count toward the queue's limit.
  After some thousands of consultations, or when `OUTBOX_NEARLY_FULL` comes back right after a
  `prune`, start a fresh data folder.
- The lock on the records is taken over only from a process that is gone. If a process id was
  reused and a command keeps answering `BUSY` with no `ask-web-pro` running, remove the `lock`
  file in the state folder.
- The model is not forced to use `work_checkpoint`. If it only answers in the chat, the ask ends
  as `ANSWER_TIMEOUT` and the answer is in the conversation named in the record.
- A timeout cancels the work. Nothing collects an answer that arrives later, and after an ask
  that ended without a page, asks are refused until the waiting message is pruned or sent.
- The model chosen is whatever the page confirms for the level asked. `ask-web-pro` sees the
  level the daemon will ask for, not what ChatGPT then ran.

## Tests

```sh
node --test docs/web-pro/test/ask-web-pro.test.js
```

They use a stand-in `wgpt` (`test/fake-wgpt.js`) that follows the daemon's behaviour where the
script depends on it, and reach no browser, no daemon and no network. The flow tests approve
each copy the way a lead would (`approve ID --digest … --by test-lead`) and ask again; the
tests of the approval itself call the script one step at a time.
