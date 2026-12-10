# The canvas protocol, version 1

The messages between the symbios-canvas app and its clients: the `canvas` command line, the tests, and later an MCP
server. They are defined in the `symbios-canvas-protocol` crate (`crates/protocol`), which the app and the command
line both build on, so the two cannot disagree about a message's shape. This page shows every request with its
answer. An agent does not write these itself: it runs `canvas`, which writes the requests and prints the answers.

A test in the crate reads this page: every call in a `json` block must be one the canvas reads, every answer must
fit the result of the call above it, and the tables of codes, kinds and limits must say what the crate says. A
`json printed` block shows what the command line prints in place of the canvas's answer.

## One line in, one line out

The app listens on a Unix socket that only its owner can open: `$XDG_RUNTIME_DIR/symbios-canvas/control.sock`, or
the path in `CANVAS_SOCKET`. A client connects, writes one call as one line of JSON (UTF-8, ending in a newline),
and reads one answer line back. Then the connection ends. An `events` call keeps it open while it waits.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
{"ok": true, "result": {"board": "plan", "revision": 1, "created": true}}
```

## The call

| Field | What |
| --- | --- |
| `protocol` | The version the client speaks: 1. |
| `session` | The agent session the call comes from. Every call names one but `status`, `stop` and `board_list` with `all`. |
| `request` | What the client asks: an object whose `command` names the request, with that request's fields. |

A field the call or its request does not have is refused (`bad_request`), so a misspelt field never passes
unnoticed. The one exception is in [Versions](#versions).

## The answer

`{"ok": true, "result": ...}` when the request worked, `{"ok": false, "error": {...}}` when it did not. The command
line prints the canvas's answer as it came, one object per command, and exits with 0 or 1. Only for a snapshot does
it print a result of its own, which names the file it wrote ([snapshot](#snapshot)). Each request's result is shown
under [Every request](#every-request). An error has three fields:

| Field | What |
| --- | --- |
| `code` | The kind of failure, for an agent to match on: one of the codes below. |
| `message` | What went wrong. |
| `hint` | What to do next. |

| Code | When |
| --- | --- |
| `unknown_command` | The command line has no such command. |
| `bad_arguments` | A command's arguments are missing, unknown or malformed, such as a size that is not `WIDTHxHEIGHT`. |
| `bad_request` | The canvas could not read the call: not a JSON object, or not the shape of any request. |
| `protocol_mismatch` | The canvas and the client speak different versions. |
| `not_running` | No canvas answers on the socket. |
| `session_required` | A request that needs a session came without one. |
| `bad_id` | A name breaks the rules for ids. |
| `no_such_board` | The session has no board of that id. |
| `no_such_item` | The board has no item of that id. |
| `no_such_revision` | The board has no revision of that number. |
| `bad_content` | Content the canvas cannot show: an image that is neither PNG nor JPEG, a table whose rows and columns disagree, a snapshot size out of range. |
| `bad_layout` | A layout the board cannot take: an empty row or column, a weight that is not a positive number, weights in one row or column that add up past what a number can hold, an item named twice or not on the board. |
| `too_large` | Content, a table or a call line past its cap ([Content and limits](#content-and-limits)). |
| `store_full` | The canvas's store has no room for more content. |
| `io` | A file could not be read or written. |
| `internal` | Something went wrong inside the canvas: a bug. |

## Versions

The protocol has one number, 1, which every call carries.

- The canvas reads a call's `protocol` before anything else. A call in another version is refused with
  `protocol_mismatch` before the rest is read, since its shape may be one this build does not know.
- `status` and `stop` are read from `protocol` and `request.command` alone, whatever the version, and the rest of
  their line is passed over, `session` included. A command line of another build can always see the canvas and stop
  it; that is what lets `canvas restart` start the canvas of its own build after a rebuild.
- The command line compares the `protocol` that `status` reports with its own, and refuses a canvas of another
  version with `protocol_mismatch` and the same hint.
- The same in every version: one call line and one answer line per connection; `protocol` and `request.command` in
  a call; `status` and `stop`, and the `app` and `protocol` of the status result; the answer's `ok`, `result` and
  `error`, with `code`, `message` and `hint`.
- A client reads answers leniently, as a canvas of another build may say more: it passes over keys it does not
  know, in the answer, its error and the status result; it takes a code it does not know as a failure it cannot
  handle by name (the crate reads it as `Code::Unknown`); and a status field besides `app` and `protocol` that the
  canvas leaves out reads as 0.

Before the first release, version 1 still changes where milestones M1 and M2 need it. From the first release on, a
change that a client of the other version would misread raises the number.

A call from a newer client, as the canvas answers it:

```text
{"protocol": 2, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
{"ok": false, "error": {"code": "protocol_mismatch", "message": "the running canvas speaks protocol 1 and this client protocol 2", "hint": "use the canvas command from the build the running canvas came from, or run `canvas restart` to start the canvas that came with this command"}}
```

## Ids

Sessions, boards and items are named by ids: 1 to 64 ASCII letters, digits, `-` and `_`, starting with a letter or
a digit. Case counts. `plan`, `fig-2`, `before_v1` and a UUID are ids; `a/b`, `.hidden`, `fig.png` and the empty
name are not (`bad_id`).

An agent chooses its own ids, so that running a command twice leaves the same board. Ids also name files on the
canvas's disk, which is why they leave no room for a path.

## Sessions

A session reaches only its own boards, and reads only its own boards' events. Two sessions can each have a board
named `plan`; each sees its own. The person sees every board, one tab each. The command line takes the session from
`--session` or `CANVAS_SESSION`.

## Content and limits

Content travels inside the call: a text or Markdown as a JSON string, a table as JSON, an image's file as base64
(the standard alphabet, padded; RFC 4648). The canvas never reads or writes a path a client names. The command line
reads `--file` or stdin and sends the bytes; for a snapshot, the canvas sends the PNG back and the command line
writes it to `--out`. A relative path therefore means the agent's own working directory, and the canvas keeps
nothing of a snapshot.

| Limit | Value | Past it |
| --- | --- | --- |
| One piece of content: an image's file, a text, a table as JSON | 16 MiB | `too_large` |
| A table's columns | 1,000 | `too_large` |
| A table's cells, each row counting as one cell more | 250,000 | `too_large` |
| An `item_put` line: an image at the cap in base64, and a mebibyte | 23,418,200 bytes | `too_large` |
| The line of any other call | 1,048,576 bytes | `too_large` |
| An id | 64 bytes | `bad_id` |
| A snapshot's side | 16 to 4,096 pixels | `bad_content` |
| A snapshot's PNG | 16 MiB | `too_large` |
| How long `events` waits | 110 seconds | waits 110 seconds |

The caps hold for calls. An answer has none: a board's answer describes its items rather than carrying them, and a
snapshot's PNG keeps to its cap. The canvas stops reading a call line, or a table, where it passes its cap, so
neither costs more than the cap to refuse.

## Items

Every item has an `id`, and may have a `title`, shown above it, and a `caption`, shown below. Its `content` is an
object whose `kind` names the kind, with that kind's fields. A put on an id the board already has replaces that
item, which keeps its place on the board and in the layout.

| Kind | Fields |
| --- | --- |
| `text` | `text`: shown as written. |
| `markdown` | `markdown`: rendered. |
| `image` | `image`: a PNG or JPEG file in base64. `alt`, optional: words that stand in for the image. |
| `table` | `columns`: the columns' names. `rows`: one cell per column in each row; a cell is `null`, `true` or `false`, a number, or a string. A whole number within 64 bits stays exact; any other number is read as the nearest 64-bit float. |

`board_get` answers items as the board holds them. It describes each item's content rather than carrying it, so
that a board's answer stays short: `hash` names the canvas's copy, and `size` is its length in bytes, a table's as
JSON.

| Kind | Fields in `board_get` |
| --- | --- |
| `text` | `hash`, `size`. |
| `markdown` | `hash`, `size`. |
| `image` | `hash`, `format` (`png` or `jpeg`), `size`, `width` and `height` in pixels, and `alt` when it has one. |
| `table` | `hash`, `size`, `columns`, and `rows`: how many rows it has. |

## Layouts

A board's layout is a tree of rows and columns whose leaves are items. Each node is an object with exactly one of
`row`, `column` or `item`, and may have a `weight`:

```json
{"row": [{"item": "before"}, {"item": "after"}]}
{"column": [{"item": "intro"}, {"row": [{"item": "figure", "weight": 2}, {"item": "legend"}]}]}
```

A weight is the node's share of its row's width, or of its column's height, against its siblings' weights: 1 when
it is not given. Items the layout does not name follow below it, in the order they were put. A board without a
layout shows its items in one column. A row or column with no nodes, a weight that is not a positive number, weights
in one row or column that add up past what a number can hold, and an item named twice or not on the board are
refused with `bad_layout`. Removing an item takes it out of the layout too, with any row or column it leaves empty;
a layout left with nothing is the default again.

## Events

An event is something the person did on a board:

```json
{"seq": 42, "time": 1765400000, "session": "s1", "board": "plan", "kind": "select", "payload": {"item": "after"}}
```

`seq` numbers the events from 1 over the log's whole life, across restarts. `time` is in seconds since the Unix
epoch. `kind` names what happened and `payload` carries its fields:

| Kind | Payload |
| --- | --- |
| `select` | `item`: the item the person picked. |
| `point` | `item`, `x`, `y`: a spot on the item, in its own units: pixels of the stored image, values of a chart. |
| `note` | `text`: what the person wrote. `item`, when the note is on an item rather than on the board. |
| `answer` | `question`: the id of the question an agent put. `answer`: the choice the person made, or what the person wrote. |

The person's channels arrive with milestone M2 and may grow before the first release. Only the canvas writes
events, from what the person does in its window. In the crate the event types serialize and never deserialize, so
no request can carry one: a client cannot make up something the person did.

## Every request

Each example is a call and its answer. The command line's own commands are in its `canvas help`.

### status

The canvas's versions, how long it has run, and how many sessions and boards it holds. It needs no session and is
answered whatever the version.

```json
{"protocol": 1, "request": {"command": "status"}}
{"ok": true, "result": {"app": "0.1.0", "protocol": 1, "uptime_secs": 5400, "sessions": 2, "boards": 3}}
```

### stop

Ends the canvas; its boards stay on disk. It needs no session and is answered whatever the version.

```json
{"protocol": 1, "request": {"command": "stop"}}
{"ok": true, "result": null}
```

### board_new

Makes a board. On an id the session already has, it gives that board the new title and answers `created: false`.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
{"ok": true, "result": {"board": "plan", "revision": 1, "created": true}}
```

### board_list

The session's own boards, in the order their tabs stand:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_list"}}
{"ok": true, "result": {"boards": [{"board": "plan", "session": "s1", "title": "The plan", "revision": 6, "items": 3}]}}
```

With `all`, every board with its session. It needs no session then:

```json
{"protocol": 1, "request": {"command": "board_list", "all": true}}
{"ok": true, "result": {"boards": [{"board": "plan", "session": "s1", "title": "The plan", "revision": 6, "items": 3}, {"board": "plan", "session": "s2", "title": "Road layout", "revision": 2, "items": 1}]}}
```

### board_get

A board at its latest revision, or at `revision`:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_get", "board": "plan", "revision": 6}}
{"ok": true, "result": {"board": "plan", "session": "s1", "title": "The plan", "revision": 6, "layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}], "weight": 3}]}, "items": [{"id": "intro", "title": "Two ways to go", "content": {"kind": "markdown", "hash": "4a7d1ed414474e40", "size": 36}}, {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "hash": "b3c1f6e2a9d04c7e", "format": "png", "size": 48213, "width": 1280, "height": 800, "alt": "the old hair, side view"}}, {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "hash": "0e7d91c4b2f35a68", "format": "png", "size": 51022, "width": 1280, "height": 800}}]}}
```

### board_remove

Removes a board. Removing one that is not there is no failure: it answers `removed: false`.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_remove", "board": "plan"}}
{"ok": true, "result": {"board": "plan", "removed": true}}
```

### board_show

Brings the board's tab to the front inside the canvas and marks it. It never raises the window over the person's
work.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_show", "board": "plan"}}
{"ok": true, "result": {"board": "plan"}}
```

### item_put

Puts an item on a board, replacing the item of the same id, which keeps its place. Markdown:

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_put", "board": "plan", "item": {"id": "intro", "title": "Two ways to go", "content": {"kind": "markdown", "markdown": "The hair round left **two** choices."}}}}
{"ok": true, "result": {"board": "plan", "item": "intro", "revision": 2, "replaced": false}}
```

An image, whose file is shortened here to its first 16 bytes:

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_put", "board": "plan", "item": {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "image": "iVBORw0KGgoAAAANSUhEUg==", "alt": "the old hair, side view"}}}}
{"ok": true, "result": {"board": "plan", "item": "before", "revision": 3, "replaced": false}}
```

A table:

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_put", "board": "plan", "item": {"id": "times", "content": {"kind": "table", "columns": ["build", "seconds", "gated"], "rows": [["0.26.1", 0.42, true], ["0.26.2", 0.19, null]]}}}}
{"ok": true, "result": {"board": "plan", "item": "times", "revision": 4, "replaced": false}}
```

### item_remove

Removes an item from a board, and from its layout, with any row or column it leaves empty. Removing one that is not
there is no failure: it answers `removed: false` and leaves the revision as it was.

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_remove", "board": "plan", "item": "times"}}
{"ok": true, "result": {"board": "plan", "item": "times", "revision": 5, "removed": true}}
```

### layout_set

Sets a board's layout. A `layout` of `null`, or none, goes back to the default, one column.

```json
{"protocol": 1, "session": "s1", "request": {"command": "layout_set", "board": "plan", "layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}], "weight": 3}]}}}
{"ok": true, "result": {"board": "plan", "revision": 6}}
```

### snapshot

Renders a board, or with `item` one item of it, off screen to a PNG at `size`, or at the canvas's own size when
none is given. It works while the window is covered or minimized. The answer carries the PNG, shortened here, and
the revision it shows:

```json
{"protocol": 1, "session": "s1", "request": {"command": "snapshot", "board": "plan", "size": {"width": 1280, "height": 800}}}
{"ok": true, "result": {"png": "iVBORw0KGgoAAAANSUhEUg==", "width": 1280, "height": 800, "revision": 6}}
```

The command line writes the PNG to the file it was given and prints, in place of that answer, the file's absolute
`path` with the rest, so that the picture's bytes never reach the agent's context:

```json printed
{"ok": true, "result": {"path": "/home/me/work/plan.png", "width": 1280, "height": 800, "revision": 6}}
```

### events

The session's events after `since`, oldest first. When there are none, it waits up to `wait_secs` for one, 110 at
most. `next` is what to pass as `since` next time. `dropped` counts the events after `since` that the log let go
unread, as it keeps only the newest. A `since` past the newest event, which a client can hold only when the
canvas's log was cleared, reads as 0, so that no event is missed.

```json
{"protocol": 1, "session": "s1", "request": {"command": "events", "since": 41, "wait_secs": 100}}
{"ok": true, "result": {"events": [{"seq": 42, "time": 1765400000, "session": "s1", "board": "plan", "kind": "select", "payload": {"item": "after"}}], "next": 42, "dropped": 0}}
```

## Failures, by example

A request that needs a session, without one:

```json
{"protocol": 1, "request": {"command": "board_get", "board": "plan"}}
{"ok": false, "error": {"code": "session_required", "message": "`board_get` needs a session, and the request names none", "hint": "pass --session with a name for this agent session, or set CANVAS_SESSION"}}
```

A board the session does not have:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_show", "board": "plans"}}
{"ok": false, "error": {"code": "no_such_board", "message": "the session has no board `plans`", "hint": "run `canvas board list` for the session's boards"}}
```
