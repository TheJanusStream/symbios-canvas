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
the path in `CANVAS_SOCKET`, which must be absolute. A client connects, writes one call as one line of JSON (UTF-8,
ending in a newline), and reads one answer line back. A connection's first line is a call and the first line back is
its answer; whatever follows is the request's own matter. In version 1 nothing follows, and the connection ends with
the answer; an `events` call holds it open while it waits for that answer.

While it runs, the canvas holds a lock on a file beside its socket, the socket's path with `.lock` added, with its
process id written in it, so that one canvas at most listens there. A canvas that starts while another answers on
the socket ends at once; one that finds the lock held by a canvas that does not answer, such as one that is
stopping, waits for it, up to 10 seconds. A canvas that stops removes its socket in its last frame, lets the answers
still on their way go out, and lets go of the lock last. So from the moment a canvas is stopping, a client finds no
canvas on the socket, and once the lock is free, it can tell that the canvas has ended.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
{"ok": true, "result": {"board": "plan", "revision": 1, "created": true}}
```

## The call

| Field | What |
| --- | --- |
| `protocol` | The version the client speaks: 1. |
| `session` | The agent session the call comes from. Every call names one but `status`, `stop`, `describe`, `board_list` with `all`, `content_put` and `content_has`. |
| `request` | What the client asks: an object whose `command` names the request, with that request's fields. |

A field the call or its request does not have is refused (`bad_request`), so a misspelt field never passes
unnoticed. The one exception is in [Versions](#versions).

## The answer

`{"ok": true, "result": ...}` when the request worked, `{"ok": false, "error": {...}}` when it did not. The command
line prints the canvas's answer as it came, one object per command, and exits with 0 or 1. For a snapshot it prints
a result of its own, which names the file it wrote ([snapshot](#snapshot)), and so it does for the commands that are
its own, such as `canvas start`, which `canvas help` describes. Each request's result is shown under
[Every request](#every-request). An error has three fields, and a fourth for a document with problems:

| Field | What |
| --- | --- |
| `code` | The kind of failure, for an agent to match on: one of the codes below. |
| `message` | What went wrong. |
| `hint` | What to do next. |
| `problems` | For `bad_document` alone: each problem found, in the document's order, with `at`, where it is (`title`, `items[2]` for the third item, `layout`), `item`, the id of the item it is in where it has one, and its own `code`, `message` and `hint`. |

| Code | When |
| --- | --- |
| `unknown_command` | The command line has no such command. |
| `bad_arguments` | A command's arguments are missing, unknown or malformed, such as a size that is not `WIDTHxHEIGHT`. |
| `bad_request` | The canvas could not read the call: not a JSON object, or not the shape of any request. |
| `protocol_mismatch` | The canvas and the client speak different versions. |
| `older_canvas` | The running canvas is of an older build than the command line and lacks what the call uses, or may lack it: it could not read the call, or does not answer its request. The command line answers it in place of the canvas's refusal, from the canvas's [describe](#describe), and names what the canvas lacks where that shows it. |
| `not_running` | No canvas answers on the socket. |
| `session_required` | A request that needs a session came without one. |
| `bad_id` | A name breaks the rules for ids. |
| `no_such_board` | The session has no board of that id. |
| `no_such_item` | The board has no item of that id. |
| `no_such_revision` | The board has no revision of that number. |
| `no_such_content` | The canvas's store has no content of that hash, or only a copy the disk spoiled: put it with [content_put](#content_put), which mends a spoiled copy too. |
| `bad_content` | Content the canvas cannot show: an image that is neither PNG nor JPEG, or that does not decode, a table whose rows and columns disagree, a snapshot size out of range. |
| `bad_layout` | A layout the board cannot take: an empty row or column, a weight that is not a positive number, weights in one row or column that add up past what a number can hold, an item named twice or not on the board, rows and columns nested past the cap. |
| `too_large` | Content, a table, a title, a board's items, a layout, a patch's changes or a call line past its cap ([Content and limits](#content-and-limits)). |
| `bad_document` | A whole board or a patch, as [board_apply](#board_apply) or [board_patch](#board_patch) gives it, or the file of `canvas board apply` or `canvas board patch`, has problems, each listed in the error's `problems`; nothing was changed. |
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
- The same in every version: a connection's first line is a call and the first line back is its answer, and what
  follows is the request's own matter; `protocol` and `request.command` in a call; `status` and `stop`, and the
  `app` and `protocol` of the status result; the answer's `ok`, `result` and `error`, with `code`, `message` and
  `hint`.
- An addition never raises the number: a new kind, field, action, request or event kind. Only a change that a side
  of the other build would misread does. So the command line is often newer than the canvas that runs, as the kit
  grows while the canvas stays up, and a canvas refuses a call that uses what it lacks as a call it cannot read
  (`bad_request`), or a request it does not answer yet (`internal`). A canvas reads a call past the small line cap
  only for a request it knows to carry content, so a canvas from before `content_put`, `board_apply` or
  `board_patch` refuses a long one, unread, as too large (`too_large`).
- [describe](#describe) says what a canvas has. When the canvas refuses a call so, the command line asks it, and
  answers `older_canvas` in place of the refusal, with the canvas's own words, when the canvas lacks something the
  call uses, which it names. A canvas of an older build that could not read the call may lack what its description
  does not show, such as a request's own new field, and a canvas from before `describe` cannot say what it lacks:
  for either, `older_canvas` says that the canvas may lack what the call uses. Its hint names `canvas restart`, which
  starts the canvas that came with the command line; while boards are in use, a restart is the person's call.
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

A content travels once. [content_put](#content_put) keeps it in the canvas's store and answers its `hash`, and an
item names it by that hash from then on, on any board, in place of its bytes ([Items](#items)).
[content_has](#content_has) says which hashes the store lacks, so that a client sends only those; `canvas board apply`
does so for the files a board's document names, and then sends the whole board in one [board_apply](#board_apply),
and `canvas board patch` for the files a patch's puts name, before its one [board_patch](#board_patch). A
hash is 32 lowercase hexadecimal digits, the first 128 bits of the BLAKE3 hash of the bytes, so a client computes it
from its own files as the canvas does: a text's or a Markdown source's UTF-8, an image's file, and a table as the
JSON object of its `columns` and `rows`, which is what the crate's `Content::stored` writes.

| Limit | Value | Past it |
| --- | --- | --- |
| One piece of content: an image's file, a text, a table as JSON | 16 MiB | `too_large` |
| A table's columns | 1,000 | `too_large` |
| A table's cells, each row counting as one cell more; and the cells of all the tables one `board_apply` or `board_patch` carries in the call | 250,000 | `too_large` |
| An image, as it unpacks | 16,384 pixels a side, 50,000,000 pixels in all | `too_large` |
| A title, a caption, an image's words (`alt`), or a board's title | 4,096 bytes | `too_large` |
| A board's items, as every revision keeps them all | 1,000 | `too_large` for a new item |
| A layout's nodes: its rows, columns and items together | 4,096 | `too_large` |
| A layout's depth: its nodes from the outermost to an item, both counted | 32 | `bad_layout` |
| A patch's changes | 1,000 | `too_large` |
| An `item_put`, `content_put`, `board_apply` or `board_patch` line: an image at the cap in base64, and a mebibyte | 23,418,200 bytes | `too_large` |
| The line of any other call; the layout a `board_apply` carries, and the layouts of a `board_patch` together, as JSON | 1,048,576 bytes | `too_large` |
| An id | 64 bytes | `bad_id` |
| A snapshot's side | 16 to 4,096 pixels | `bad_content` |
| A snapshot's PNG | 16 MiB | `too_large` |
| Everything the canvas's store keeps: each content its boards show or a client put, once | 2 GiB | `store_full` |
| How long `events` waits | 110 seconds | waits 110 seconds |
| How long the canvas takes to answer a call, after the wait of an `events` call | 30 seconds | `internal` |
| The socket's path | 107 bytes | `bad_arguments` for `CANVAS_SOCKET`, `io` for the runtime directory |

The caps hold for calls. An answer has none: a board's answer describes its items rather than carrying them, and a
snapshot's PNG keeps to its cap. The canvas stops reading a call line, a table or a patch's changes where it passes
its cap, so none costs more than the cap to refuse; the tables of one `board_apply` or `board_patch` share one cap,
so that a call of many costs no more than a call of one.

## Items

Every item has an `id`, and may have a `title`, shown above it, and a `caption`, shown below. Its `content` is an
object whose `kind` names the kind, with that kind's fields. A put on an id the board already has replaces that
item, which keeps its place on the board and in the layout.

In place of the field that carries its content, or a table's `columns` and `rows`, a content can give `hash`: the
hash of a content the canvas's store holds, as [content_put](#content_put) answers it. The canvas reads it back from
its store and checks it as the kind, as it checks a content that comes in the call: a text must be UTF-8, an image
must decode, a table must read and keep to its caps. A hash the store lacks is `no_such_content`. Both at once are
refused (`bad_request`).

| Kind | Fields |
| --- | --- |
| `text` | `text`: shown as written. `hash`, optional: in place of `text`, a text the store holds. |
| `markdown` | `markdown`: rendered. `hash`, optional: in place of `markdown`, a source the store holds. |
| `image` | `image`: a PNG or JPEG file in base64. `hash`, optional: in place of `image`, a file the store holds. `alt`, optional: words that stand in for the image. |
| `table` | `columns`: the columns' names. `rows`: one cell per column in each row; a cell is `null`, `true` or `false`, a number, or a string. A whole number within 64 bits stays exact; any other number is read as the nearest 64-bit float. `hash`, optional: in place of `columns` and `rows`, a table the store holds. |

`canvas kinds` prints the running canvas's kinds as its answer to [describe](#describe) gives them, or the command
line's own when no canvas answers: the same fields with their types, each kind's limits, and what each kind shows.
Each kind and field also names `since`, the first build of the canvas that has it: a new kind or field never raises
the protocol number ([Versions](#versions)).

`board_get` answers items as the board holds them. It describes each item's content rather than carrying it, so
that a board's answer stays short: `hash` names the canvas's copy, 32 hexadecimal digits that are the same for the
same bytes, which an item can name in place of its content, and `size` is its length in bytes, a table's as the
JSON object of its `columns` and `rows`. The canvas keeps its own copy of everything its boards show, each content
once, so that a board survives its source changing or going away.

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

A weight is the node's share of its row's width against its siblings' weights: 1 when it is not given. In a column,
each node takes the height its content needs, one under another, as a board scrolls and so has no height to share;
a column keeps its nodes' weights for when it has one. Items the layout does not name follow below it, in the order
they were put. A board without a layout shows its items in one column. A row or column with no nodes, a weight that
is not a positive number, weights in one row or column that add up past what a number can hold, an item named twice
or not on the board, and a layout more than 32 nodes deep are refused with `bad_layout`; a layout of more than 4,096
nodes with `too_large`.
Removing an item takes it out of the layout too, with any row or column it leaves empty; a layout left with nothing
is the default again.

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

The canvas's versions, how long it has run, how many sessions and boards it holds, and its process id, for a person
who has to end a canvas that no longer answers. It needs no session and is answered whatever the version.

```json
{"protocol": 1, "request": {"command": "status"}}
{"ok": true, "result": {"app": "0.1.0", "protocol": 1, "uptime_secs": 5400, "sessions": 2, "boards": 3, "pid": 31337}}
```

### stop

Ends the canvas; its boards stay on disk. It needs no session and is answered whatever the version. The canvas
answers first and ends after that frame; `canvas stop` waits until it has ended before it prints the answer.

```json
{"protocol": 1, "request": {"command": "stop"}}
{"ok": true, "result": null}
```

### describe

What the canvas has: the requests it answers, the fields of an item, each kind with what it shows, its fields and
its limits, the fields of a layout's node, and its limits by name, in bytes, pixels, counts and seconds. It needs no
session. A request the protocol has that a build does not answer yet is left out of `requests`; this page shows a
canvas that answers them all. A client reads a description of another build leniently: it passes over keys it does
not know, as later builds add to it, and takes a list that is missing as one that says nothing. The answer, shortened
here to one field of an item, one kind and one field of a node:

```json
{"protocol": 1, "request": {"command": "describe"}}
{"ok": true, "result": {"build": "0.1.0", "protocol": 1, "requests": ["status", "stop", "describe", "board_new", "board_apply", "board_patch", "board_list", "board_get", "board_remove", "board_show", "item_put", "item_remove", "layout_set", "content_put", "content_has", "snapshot", "events"], "item": [{"name": "title", "type": "string", "required": false, "means": "a heading shown above the item, at most 4,096 bytes", "since": "0.1.0"}], "kinds": [{"kind": "text", "shows": "the text as written, in a fixed-width font; a very long text shows its beginning", "since": "0.1.0", "fields": [{"name": "text", "type": "string", "required": true, "means": "the text; or `hash` in its place", "since": "0.1.0"}, {"name": "hash", "type": "hash", "required": false, "means": "in place of `text`: the hash of a UTF-8 text the canvas's store holds, as `content_put` answers it, so that the content travels once", "since": "0.1.0"}], "limits": ["at most 16 MiB of UTF-8", "the whole call that carries it at most 23,418,200 bytes, an `item_put`, or a `board_apply` or `board_patch` with all else it carries, in which JSON writes each line end, tab, quote and backslash of the text in two bytes and each other control character in six"]}], "layout": [{"name": "item", "type": "id", "required": false, "means": "an item of the board, placed here; a node has exactly one of `row`, `column` and `item`", "since": "0.1.0"}], "limits": {"answer_secs": 30, "board_items": 1000, "content_bytes": 16777216, "id_bytes": 64, "image_pixels": 50000000, "image_side": 16384, "label_bytes": 4096, "layout_depth": 32, "layout_nodes": 4096, "line_bytes": 23418200, "patch_changes": 1000, "small_line_bytes": 1048576, "store_bytes": 2147483648, "table_cells": 250000, "table_columns": 1000, "wait_secs": 110}}}
```

### board_new

Makes a board. On an id the session already has, it gives that board the new title and answers `created: false`. A
new title is a change, and makes a revision; the title the board has already changes nothing.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}
{"ok": true, "result": {"board": "plan", "revision": 1, "created": true}}
```

### board_apply

A whole board in one call: makes the board, or makes the session's board of that id what the call says, its
`title`, its `items` in their order and its `layout`, as one revision. An item the board has that the call leaves out
is taken off it. Without a `title` the board takes its id as its title; without a `layout` it shows its items in one
column. Each content comes in the call or is named by its hash ([Items](#items)), and the call is read past the
small line cap, as [item_put](#item_put) is; the tables it carries hold 250,000 cells together, and its layout
1,048,576 bytes of JSON ([Content and limits](#content-and-limits)). The board as it is already makes no revision:
the answer says `changed: false` and the revision as it was. With `"show": true` the board's tab comes to the front
inside the canvas once the call is done, as [board_show](#board_show) brings it, whether the board changed or not; a
call refused shows nothing.

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_apply", "board": "compare", "title": "Before and after", "items": [{"id": "intro", "title": "Two ways to go", "content": {"kind": "markdown", "markdown": "The hair round left **two** choices."}}, {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "hash": "b3c1f6e2a9d04c7e8f1a2b3c4d5e6f70", "alt": "the old hair, side view"}}, {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "hash": "0e7d91c4b2f35a6819e2d3c4b5a69788"}}], "layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}]}]}}}
{"ok": true, "result": {"board": "compare", "revision": 1, "created": true, "changed": true}}
```

The canvas checks the whole call before it changes anything. A call with problems changes nothing, not even the
title, and answers `bad_document` with every problem it found, each in its place, so that one try shows them all
([Failures, by example](#failures-by-example)). A store that is full or a disk that fails ends the call at once,
with that failure. The contents a call carries are kept in the store as they are checked, so those of a call with
problems may stay there, as a content a client put does.

`canvas board apply <board> --file <document>` reads a document, the request without its `command` and `board`, in
which a content may give `file`, a path read as `canvas item put --file` reads it, in place of its own field, such as
`{"kind": "image", "file": "before.png"}`. It sends with [content_put](#content_put) only the files the store lacks,
as [content_has](#content_has) says, and then the board in one call: the same document again sends no file and
makes no revision. It checks the document as the canvas does, with the crate's `document_problems`, and answers
`bad_document` before anything goes out, so that the canvas has left to find only what it alone can see: whether
an image decodes, and what a hash names in its store. `--show` asks for `show`. `--snapshot <path>` sends a
[snapshot](#snapshot) of the board once the board is applied, and adds to the result `snapshot`: what
`canvas snapshot` prints for it, `{"ok": true, "result": {"path": ...}}`, or `{"ok": false, "error": {...}}` when
there is no picture, which leaves the board applied. A refused document takes no picture. `canvas help board apply`
tells the rest. `canvas show <file>...` writes such a document from files, one item each, and applies it so, with
`show`; it takes `--snapshot` too.

### board_patch

Changes the session's board by a list of small changes in one call, applied in their order, together or not at all,
as one revision. Each change is an object of one key, which names it:

| Change | Does |
| --- | --- |
| `{"put": <item>}` | Puts an item as [item_put](#item_put) does: one of an id the board has replaces that item in its place, and a new one goes at the end. Its content comes in the call or is named by its hash. |
| `{"remove": "<item>"}` | Removes an item as [item_remove](#item_remove) does, from the layout too; one the board does not have is no failure. |
| `{"set": {"item": "<item>", ...}}` | Gives an item on the board new words: `title`, `caption`, and for an image `alt`, each a string, or `null` to take it away. A word left out stays as it is, and the item keeps its content and its place. |
| `{"layout": <node>}` | Sets the layout as [layout_set](#layout_set) does; `null` goes back to the default, one column. |
| `{"title": "..."}` | Sets the title on the board's tab. |

Each change meets the board as the changes before it left it, so a `set` or a `layout` may name an item that a `put`
before it puts. The call is read past the small line cap, as [board_apply](#board_apply) is: its tables hold 250,000
cells together, its layouts 1,048,576 bytes of JSON together, and it holds at most 1,000 changes
([Content and limits](#content-and-limits)). A patch that leaves the board as it was makes no revision: the answer
says `changed: false` and the revision as it was. `"show": true` brings the board's tab to the front once the patch is
made, as for [board_apply](#board_apply). A patch changes a board the session has; one it does not have is
`no_such_board`, and [board_apply](#board_apply) or [board_new](#board_new) makes one. A changed caption:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_patch", "board": "compare", "changes": [{"set": {"item": "after", "caption": "0.26.3"}}]}}
{"ok": true, "result": {"board": "compare", "revision": 2, "changed": true}}
```

A third figure, named by its hash, beside the two, and a new title:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_patch", "board": "compare", "changes": [{"put": {"id": "next", "caption": "0.26.4", "content": {"kind": "image", "hash": "5f1c0e9a7b3d2c4e6a8b0d1f3e5c7a92"}}}, {"layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}, {"item": "next"}]}]}}, {"title": "Three builds"}]}}
{"ok": true, "result": {"board": "compare", "revision": 3, "changed": true}}
```

The canvas checks every change before it changes anything. A patch with problems changes nothing and answers
`bad_document` with every problem it found, each at its change, `changes[1]` for the second
([Failures, by example](#failures-by-example)). Each change is checked as if those before it had worked, so that a
put with a problem is not told again as a problem of a later change that names its item.

`canvas board patch <board> --file <patch>` reads the list of changes, or the request without its `command` and
`board`, `{"changes": [...]}`. A put's content may give `file` in place of its own field, as in `canvas board apply`,
and only the files the store lacks are sent, before the patch; a patch that names no file is one call. It checks each
change as far as that can be told without the board, and answers `bad_document` before anything goes out; what needs
the board, whether an item is there and whether an image decodes, the canvas checks. `--show` asks for `show`, and
`--snapshot <path>` draws the board to that file once it is patched and adds `snapshot` to the result, as for
`canvas board apply`. `canvas item put`, `canvas item remove` and `canvas layout set` stay: each is a patch of one
change, with an answer of its own.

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

A board at its latest revision, or at `revision`. The canvas keeps every revision on disk, and an earlier one reads
back from there as it was; a revision past the latest is `no_such_revision`:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_get", "board": "plan", "revision": 6}}
{"ok": true, "result": {"board": "plan", "session": "s1", "title": "The plan", "revision": 6, "layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}]}]}, "items": [{"id": "intro", "title": "Two ways to go", "content": {"kind": "markdown", "hash": "4a7d1ed414474e40c3b2a19f0e5d6c7b", "size": 36}}, {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "hash": "b3c1f6e2a9d04c7e8f1a2b3c4d5e6f70", "format": "png", "size": 48213, "width": 1280, "height": 800, "alt": "the old hair, side view"}}, {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "hash": "0e7d91c4b2f35a6819e2d3c4b5a69788", "format": "png", "size": 51022, "width": 1280, "height": 800}}]}}
```

### board_remove

Removes a board, with every revision of it. Removing one that is not there is no failure: it answers
`removed: false`.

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

Puts an item on a board, replacing the item of the same id, which keeps its place. A put that changes nothing, the
same item put again, makes no revision: it answers `replaced: true` and the revision as it was. Markdown:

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

The same image on another board, named by its hash, which [content_put](#content_put) answered: nothing but the
hash travels, and the board holds the item as if the file had come in the call:

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_put", "board": "review", "item": {"id": "before", "caption": "0.26.1", "content": {"kind": "image", "hash": "b3c1f6e2a9d04c7e8f1a2b3c4d5e6f70", "alt": "the old hair, side view"}}}}
{"ok": true, "result": {"board": "review", "item": "before", "revision": 2, "replaced": false}}
```

### item_remove

Removes an item from a board, and from its layout, with any row or column it leaves empty. Removing one that is not
there is no failure: it answers `removed: false` and leaves the revision as it was.

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_remove", "board": "plan", "item": "times"}}
{"ok": true, "result": {"board": "plan", "item": "times", "revision": 5, "removed": true}}
```

### layout_set

Sets a board's layout. A `layout` of `null`, or none, goes back to the default, one column. Every item the layout
names must be on the board. The layout the board has already makes no revision, and the answer gives the revision
as it was.

```json
{"protocol": 1, "session": "s1", "request": {"command": "layout_set", "board": "plan", "layout": {"column": [{"item": "intro"}, {"row": [{"item": "before"}, {"item": "after"}]}]}}}
{"ok": true, "result": {"board": "plan", "revision": 6}}
```

### content_put

Keeps a content in the canvas's store and answers its `hash` and `size`, so that items name it by its hash from then
on, on any board, without sending it again. `bytes` are the content as the store keeps it for its kind, in base64: a
text's or a Markdown source's UTF-8, an image's file, a table as the JSON object of its `columns` and `rows`. The
canvas checks them as a kind when an item names them, not here. A content the store holds already is not written
again, and a copy of it the disk spoiled is mended. The store is the canvas's, not a session's, so it needs no
session. An image, its file shortened here to its first 16 bytes:

```json
{"protocol": 1, "request": {"command": "content_put", "bytes": "iVBORw0KGgoAAAANSUhEUg=="}}
{"ok": true, "result": {"hash": "b3c1f6e2a9d04c7e8f1a2b3c4d5e6f70", "size": 48213}}
```

`canvas content put --kind <kind>` reads a file or stdin as `canvas item put` does, a table from CSV or JSON, and
sends it as the kind's content is kept.

### content_has

Which of `hashes` the canvas's store lacks, each once, in the order asked: the contents to send with
[content_put](#content_put) before items name them. A copy the disk spoiled counts as lacking, so that the client
sends it again. It needs no session.

```json
{"protocol": 1, "request": {"command": "content_has", "hashes": ["b3c1f6e2a9d04c7e8f1a2b3c4d5e6f70", "0e7d91c4b2f35a6819e2d3c4b5a69788"]}}
{"ok": true, "result": {"lacking": ["0e7d91c4b2f35a6819e2d3c4b5a69788"]}}
```

### snapshot

Renders a board, or with `item` one item of it, off screen to a PNG, when it is asked and at no other time. The
board is drawn as the window draws the board in front, without the tabs: its heading, the line that says where it
comes from, and its items as its layout places them, from the top. One item is drawn alone, with its title and
caption. The picture is drawn at the window's scale, so that its text is as large as the person sees it, and in the
window's theme, at `size` (16 to 4096 pixels a side) or, when none is given, at the window's size, each side at
most 4096: 1280x800 when the window reports none, as a minimized one may. It shows the board as it was when the call
came, and it works while the window is covered or minimized.

Pictures are taken one at a time, in the order they came. One that cannot be drawn within 20 s of its call is
refused with `internal`, and one whose PNG would pass the content cap with `too_large`. A canvas without a window
or a renderer (`CANVAS_HEADLESS=1`, which is for tests) draws nothing and refuses every snapshot with `internal`,
saying so. One started with `CANVAS_HEADLESS=render`, for tests that look at pixels, renders without a window: its
pictures are what a window of their size would show, at 1 pixel per point and in the dark theme, and 1280x800 when
the call names no size. The canvas keeps no copy. The answer carries the PNG, shortened here, and the revision it
shows:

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

An item that names a content the store lacks:

```json
{"protocol": 1, "session": "s1", "request": {"command": "item_put", "board": "plan", "item": {"id": "after", "content": {"kind": "image", "hash": "0e7d91c4b2f35a6819e2d3c4b5a69788"}}}}
{"ok": false, "error": {"code": "no_such_content", "message": "the canvas's store has no content `0e7d91c4b2f35a6819e2d3c4b5a69788`", "hint": "put it first: `canvas content put` keeps a content and prints its hash, and `canvas content has` says which hashes the store lacks"}}
```

A whole board with two problems, an item that names a content the store lacks and a layout that names an item the
call does not have, both in one answer:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_apply", "board": "compare", "items": [{"id": "intro", "content": {"kind": "markdown", "markdown": "Two ways to go."}}, {"id": "after", "content": {"kind": "image", "hash": "0e7d91c4b2f35a6819e2d3c4b5a69788"}}], "layout": {"row": [{"item": "before"}, {"item": "after"}]}}}
{"ok": false, "error": {"code": "bad_document", "message": "the document has 2 problems, and nothing was changed; the first: items[1]: the canvas's store has no content `0e7d91c4b2f35a6819e2d3c4b5a69788`", "hint": "`problems` lists each, with where it is in the document (`at`), and what to do about it: fix them all, and send the document again", "problems": [{"at": "items[1]", "item": "after", "code": "no_such_content", "message": "the canvas's store has no content `0e7d91c4b2f35a6819e2d3c4b5a69788`", "hint": "put it first: `canvas content put` keeps a content and prints its hash, and `canvas content has` says which hashes the store lacks"}, {"at": "layout", "code": "bad_layout", "message": "the layout names the item `before`, which the document does not have", "hint": "add that item to the document's items, or leave it out of the layout"}]}}
```

A patch with two problems, a `set` of an item the board does not have and a layout that names it, both in one
answer:

```json
{"protocol": 1, "session": "s1", "request": {"command": "board_patch", "board": "compare", "changes": [{"set": {"item": "legend", "caption": "Read left to right"}}, {"layout": {"row": [{"item": "before"}, {"item": "legend"}]}}]}}
{"ok": false, "error": {"code": "bad_document", "message": "the patch has 2 problems, and nothing was changed; the first: changes[0]: board `compare` has no item `legend`", "hint": "`problems` lists each, with where it is in the patch (`at`), and what to do about it: fix them all, and send the patch again", "problems": [{"at": "changes[0]", "item": "legend", "code": "no_such_item", "message": "board `compare` has no item `legend`", "hint": "put it on the board first, before this change in a patch or with `canvas item put`; `canvas board get compare` lists the board's items"}, {"at": "changes[1]", "code": "bad_layout", "message": "the layout names the item `legend`, which board `compare` does not have", "hint": "put that item on the board first, or leave it out of the layout; `canvas board get compare` lists the board's items"}]}}
```
