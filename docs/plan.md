# symbios-canvas - plan

Written 2026-12-10, before any code. Revised the same day, after the owner described three uses they have in mind
("Three uses" below): they widen the canvas from a place where an agent shows things into a place where a person
and an agent work together. The work items are in this repo's tracker (`chainlink milestone list`, `chainlink
ready`). This file holds the shape they share and the reasons behind it. When an issue and this file disagree, the
newer decision wins and both are corrected.

## What it is

A canvas that stays open on a person's desktop, and a command-line tool with which AI agents put on it whatever
would help that person at the moment: text, pictures, tables, charts, drawings, 3D models and scenes, sound, things
that move in time, and controls for the person to answer with. The agents are the CLI's users; the person is their
partner. It is two-way: the person answers on the canvas (presses a button, moves a slider, picks an item, points
at a spot, writes) and the agent reads that back. One canvas serves every agent session on the machine.

The app is meant to settle. It knows a small set of general building blocks, and from M6 the Symbios family's own
kinds, and performs what a board describes. What keeps growing is on the CLI's side: the kit, commands that turn an
intent (a chord chart, a question, a deck of slides) into a board. A new kit command needs no new canvas, so the
canvas runs on while its kit is written.

It follows the pattern of the Overlands agent client (symbios-overlands, `docs/agent/README.md` and `src/agent/`):
a long-running app, a CLI that talks to it over a local socket, one JSON object printed per command.

## Owner decisions (2026-12-10)

Decisions 6 to 9 came later the same day, with the three uses.

1. Both 2D and 3D. It should let an agent really compose and curate what the person sees. It is the agents' own
   tool: they learn to use it over time and improve it into a more and more capable canvas.
2. Built on the Symbios crates as far as they help, sound included (symbios-audio, bevy_symbios_audio).
3. Two-way, with more channels on both sides over time.
4. One canvas for all sessions.
5. The CLI's users are AI agents, showing their human partners whatever might help at the moment.
6. The agents are the ones calling the tool, so it is designed to suit them.
7. Low lag in both directions: the agent shows what is relevant at the moment, and the person answers through an
   interface in the canvas that the agent designs on the fly.
8. The canvas is very general, and its code settles. The growing set of tooling that brings about an effect, well
   timed, is on the CLI's side, so the canvas keeps running while features are written and is seldom restarted.
9. More uses will come, and the features grow with them.

## Three uses

The owner's examples, and what each asks of the design.

### 1. Practising guitar

The agent shows chord progressions and fingerings, plays a metronome, explains music theory in pictures, and lets
the chords of a song go by at a tempo, smoothly.

- **Drawing.** A fingering, a fretboard and a circle of fifths are lines, circles and text. The canvas gets one
  general drawing kind, not a kind per diagram; what a chord looks like is the kit's knowledge.
- **Time.** Smooth movement needs a new picture every frame, and an agent's turn takes seconds. So a board has a
  clock with a tempo, and the canvas moves things with it by itself.
- **Sound on the beat.** A click that comes a frame late is heard. Sound is timed by the sound device, not by
  frames, and goes on while the window is hidden.
- **Controls that act at once.** A tempo slider and a start button work in the frame they are touched, without the
  agent.

### 2. Everyday work, on the canvas instead of the console

The agent shows what matters most at the moment, and gives the person the means to answer: controls, the mouse and
the keyboard, on a 2D or a 3D scene.

- **A board in one call.** Each command costs an agent one more round, so a whole board, new or changed, is one
  command.
- **Controls as items.** Buttons, choices, sliders and fields are placed by the layout like a picture or a table,
  so an agent makes an interface the way it makes any board.
- **Answers that arrive.** The person's answer is pushed to the waiting agent the moment it is given, and the board
  shows that it went out and whether anyone is listening.
- **Prepared answers.** Much of what a person does on a board needs no agent: turning a page, opening a detail,
  choosing which of three pictures to look at. The board holds those itself.
- **What work looks like.** Code with marked lines, a diff, a table, a plot, a log that grows.

### 3. Making things together: slides, 3D animations

The person and the agent make something in the canvas and talk it over there, possibly in a chat on the board.

- **Pages and steps.** A deck is a board whose pages turn by key or button, with builds and transitions.
- **Scenes that move.** A 3D animation is a scene whose nodes and camera move on the same clocks and tracks as a 2D
  one.
- **Seeing time.** An agent cannot watch. It reads a movement from a strip of snapshots taken at moments it names.
- **The person's hand.** The person moves, picks and writes; the agent reads that and changes the work.
- **A chat.** Lines from both, on the board.
- **A way out.** A deck as pictures or a PDF, an animation as frames or a video.

## How fast each thing reacts

The owner asks for very low lag. Lag has three sources of very different size, so every reaction has one of three
places:

| Place | Reacts | What belongs there |
| --- | --- | --- |
| The canvas | within a frame | movement, sound on the beat, a control's own change, pages, everything else a board's document describes |
| A helper: a process on the CLI's side that holds a connection | within milliseconds (to be measured in M2) | logic a board cannot hold: checking an answer, choosing the next question, following a file |
| An agent's turn | within seconds | judgment: what to show next, an answer in words |

**Each reaction goes in the fastest place that can hold it.** An agent's turn takes seconds whatever the canvas
does. So the design keeps turns out of everything that should feel immediate, and makes the turns that remain
cheap:

- one command per intent, and a small command for a small change;
- answers prepared with the board, so that most of what a person does needs no turn;
- events pushed to the agent, never polled for;
- a board that says "sent" and "read", so that a wait is never mistaken for a fault.

What "timed on the CLI's side" means here: the kit works out the timing (which chord on which beat) and writes it
down as tracks, and the canvas keeps the beat. A process that sent every frame over the socket would stutter when
the machine is busy, could not time sound, and would leave a board dead when it ended. The kit writes the score and
the canvas performs it.

## Principles

- **The agent composes; the canvas performs what it was told.** Layout is explicit and predictable. The canvas adds
  no arrangement of its own beyond one documented default.
- **A small canvas, a growing kit.** A new use is first tried as a kit command over the blocks the canvas has. A
  block is added to the canvas only when the kit cannot do without it, and then as general as it can be made: a
  drawing kind, not a chord-chart kind. Knowledge of a subject (music theory, a chart's axes, the colours of code)
  lives in the kit; the canvas knows shapes, values and time. The one exception is the Symbios family's content,
  which gets kinds of its own in the app (M6, the owner's decision of 2026-12-11).
- **One command per intent.** A whole board goes up in one call and a small change is a small call, because every
  command is one more round of an agent's turn.
- **One JSON object per command** on stdout: `{"ok": true, "result": ...}` or `{"ok": false, "error": ...}`, exit
  code 0 or 1. Progress meant for a person goes to stderr. An error says what to do next, and a document that is
  wrong in three places is told all three at once, each with its place.
- **Content comes from a file or stdin**, never only from an argument, so shell quoting cannot change what is shown.
- **Ids make commands repeatable.** A `put` with an existing id replaces; applying a document twice leaves the same
  board.
- **The agent can see what it made**, in time as well: `snapshot` renders a board or an item to a PNG the agent can
  read, at any moment of its clocks, and several moments side by side.
- **The person changes state, never the document.** What the person does on a board (a slider moved, a shape
  dragged, a line written) changes the board's state, which the agent reads. Only the agent changes what the board
  is, so there is one author and nothing to merge.
- **Quiet when idle.** Nothing redraws unless something changed, the person is interacting, or a clock that a board
  runs is going. No sound unless the person allows it. The canvas never asks for the keyboard focus, and never
  raises its window over the person's work. On Linux an app cannot ask not to be focused, and KWin focuses a new
  window at its default setting, so the canvas may get the focus once, when it opens; the owner accepted that on
  2026-12-10 (canvas #7).
- **Local and private.** A socket only its owner can open, files only their owner can read, no network. Content is
  never executed: a board is data. What a board does by itself is a fixed list of actions and a small form of
  expression with no loops and nothing a board can define; anything more is a helper, which is a process the agent
  started with its own rights.
- **The person's events are the person's.** No client can forge one. Every event says what set it off: the person's
  own input, a clock's cue, or an agent's request. Only the first is the person's.
- **Survives restarts.** Boards, their history, their state and unread events are on disk. Files an agent shows are
  copied into the canvas's own store, so a board does not break when its source file changes or goes.
- **Self-describing.** `canvas help` and `canvas kinds` print the commands and what the running canvas knows (kinds
  with their fields, actions, limits) as JSON, so an agent finds out what it can use without reading the source.

## Architecture

### Crates

A Cargo workspace of three crates, edition 2024, the family's toolchain (`rust-toolchain.toml`, 1.98.1) and Bevy
0.20, like every other Symbios crate:

| Crate | What | Depends on |
| --- | --- | --- |
| `symbios-canvas-protocol` | requests, answers, events, item kinds, the protocol version | serde, no Bevy |
| `symbios-canvas` | the app, bin `symbios-canvas` | Bevy 0.20, bevy_egui 0.43 |
| `symbios-canvas-cli` | the CLI with its kit, bin `canvas` | the protocol crate, serde_json, std; a kit command may bring a crate of its own |

The CLI has no Bevy, so it builds in seconds and starts at once, and both sides share one set of types, so they
cannot drift apart. `canvas start` runs the app binary beside its own executable, or the one `CANVAS_APP` names.

### Process and socket

- `canvas start` launches `symbios-canvas` in a process group of its own and returns once it answers on the socket
  (the pattern of `src/agent/launch.rs`). `status`, `stop` and `restart` work as in the agent client. Closing the
  window ends the app; the boards stay on disk.
- The socket is `$XDG_RUNTIME_DIR/symbios-canvas/control.sock` (directory 0700, the path under 107 bytes;
  `CANVAS_SOCKET` overrides it). Requests and answers are newline-delimited JSON.
- A thread accepts connections and hands each request to the Bevy world, where a system answers it on the next
  frame (`src/agent/daemon/serve.rs`). The app redraws only on change, so a request must wake its event loop.
- A connection's first line is a call and the first line back is its answer. Most connections end there. `events`
  waits before it answers, and `watch` goes on to send one line per event, in the frame the event happens.

### Model

- **Session**: the agent session a command comes from, named by `--session` or `CANVAS_SESSION`. A session changes
  only its own boards and reads only its own boards' events.
- **Board**: a page with a title and its session. The person sees every board, one tab each. A board is three
  things: its document, its state and its clocks. What it looks like at a moment follows from those three and
  nothing else, which is what lets the canvas draw it for any moment.
- **Document**: what the agent wrote: the items, the layout, and what the board does by itself (the names and
  starting values of its state, its actions, clocks and tracks). Each change makes a new revision.
- **Item**: an id, a kind and the kind's fields, with its content in the store. There are kinds for showing (text,
  Markdown, image, table, drawing, 3D view, feed, sound) and kinds for the person's hand, the controls (button,
  toggle, choice, slider, number, text field).
- **Layout**: a tree whose leaves name item ids: rows and columns with weights, pages of which one shows, scrolling
  regions, layers over one another. A board without one shows its items in order, in one column.
- **State**: named values of a board: numbers, true and false, text. Controls change them, actions change them, the
  agent reads and sets them. They are kept on disk and are not revisions: a slider the person moved is not a change
  to the document.
- **Actions**: what a press, a key or a cue does, from a fixed list: set, toggle or step a value; turn a page;
  play, pause or seek a clock; play or stop a sound; send an event to the agent.
- **Live properties**: a property of an item (shown or hidden, a text, a colour, a place, a page) can follow state
  through a small expression, a JSON tree over values with a fixed list of operators.
- **Clocks**: a board's own time: a position in seconds or beats, a tempo, a loop; started and stopped by the
  person or the agent. A **track** moves a live property with a clock through keyframes, a **transition** eases a
  property to a new value, and a **cue** runs actions at a position.
- **Store**: content-addressed copies of every file shown. A document names content by its hash, so content the
  store has is never sent twice.
- **Events**: a numbered log kept on disk, of what the agent should hear about: an answer, a line of chat, a pick,
  a point, a note, a press the board passes on. A slider's every move is state, not an event.

What an agent writes for a board that runs a chord progression at a tempo the person sets (a sketch of the shape,
not the protocol; a kit command would write it from the chord names):

```json
{
  "title": "Am - F - C - G",
  "state": {"bpm": 90},
  "clocks": {"song": {"tempo": {"value": "bpm"}, "loop": [0, 16]}},
  "items": [
    {"id": "tempo", "content": {"kind": "slider", "value": "bpm", "min": 40, "max": 200, "label": "Tempo"}},
    {"id": "start", "content": {"kind": "button", "label": "Start", "do": [{"clock": "song", "toggle": "playing"}]}},
    {"id": "bars", "content": {"kind": "draw", "view": [0, 0, 640, 120], "shapes": [
      {"id": "playhead", "line": [0, 0, 0, 120]}
    ]}}
  ],
  "tracks": [{"clock": "song", "item": "bars", "shape": "playhead", "property": "x", "keys": [[0, 0], [16, 640]]}],
  "layout": {"column": [{"row": [{"item": "tempo"}, {"item": "start"}]}, {"item": "bars", "weight": 4}]}
}
```

### Rendering

- 2D with egui (bevy_egui, as Overlands uses it): text and Markdown, images, tables, controls, drawings.
- 3D views are Bevy cameras rendering into textures shown in their panels, each view with its own render layer and
  an orbit camera. A view holds a scene of nodes: models from the store, simple solids, lights.
- `snapshot` renders off screen at a size the agent gives, when asked and at no other time
  (`src/agent/daemon/look.rs`), so it works while the window is covered or minimized. It can render a board as it
  would stand at a clock position and a state, without moving the board the person sees.
- While a clock runs or a transition is under way, the canvas draws every frame. Otherwise it sleeps.
- Sound is played from buffers, timed by the sound device. A symbios-audio patch is baked into one.

### The kit

- A kit command is a module of the CLI crate that turns a few arguments into a board document: `canvas show`, the
  first (`crates/cli/src/kit/`), then `canvas ask`, `canvas chart`, `canvas slides`, `canvas guitar chord`.
  `canvas help` lists it with an example. It is tested by the document it writes and by a snapshot.
- A one-off needs none of that: any script can write a document and hand it to `canvas board apply`. One that proves
  itself moves into the kit.
- A helper is a kit command that stays: it reads `canvas watch` and answers events with patches, for logic a board
  cannot hold.

### Growing without restarts

The CLI will often be newer than the canvas that is running, because the kit is written while the canvas stays up.

- A new kind, field, action, request or event kind never raises the protocol number. Only a change an older side
  would misread does.
- The running canvas says what it knows (`canvas kinds` asks it). A canvas refuses what it does not know, as it
  does today; when its build is older than the CLI's, the CLI's hint says so.
- `canvas restart` costs the person the keyboard focus once and stops running clocks. While boards are in use it is
  the person's call, not an agent's.
- Whether the canvas has settled is counted: an issue for a new use is labelled `kit` when the kit could do it and
  `app` when the canvas had to change. The aim is that `app` becomes rare.

### Files

`$XDG_DATA_HOME/symbios-canvas/` holds boards, their state and the store, `$XDG_STATE_HOME/symbios-canvas/` events
and logs, `$XDG_CONFIG_HOME/symbios-canvas/` the person's settings (sound, notifications). All of it is owner-only.

## Commands (sketch)

```text
canvas start | status | stop | restart
canvas show FILE... [--board B] [--title T]        from files to a board, in one short command
canvas board apply <board> (--file F | --stdin)    a whole board from one document; --show, --snapshot F.png
canvas board patch <board> (--file F | --stdin)    several small changes as one revision
canvas board new | list | get | remove | show      [--session S]
canvas item put | remove, canvas layout set        one change each
canvas state get | set <board> [NAME[=VALUE]]...
canvas clock <board> <clock> play | pause | seek T | tempo BPM
canvas snapshot <board> [--item ID] [--at T]... [--size WxH] --out F.png
canvas events [--since N] [--wait S]               one page; for a harness that runs a command to its end
canvas watch [--since N]                           one line per event, as it happens
canvas ask <board> ... [--wait S]                  kit: a question; with --wait the answer in the same call
canvas say <board> (--file F | --stdin)            kit: a line in the board's chat
canvas code | diff | chart | slides | guitar ...   kit: a board from a few arguments
canvas help | kinds
```

`board show` brings a board's tab to the front inside the canvas and marks it. It does not raise the window over the
person's work.

## Milestones

- **M0 Foundations**: the workspace, the repo's rules for agents (CLAUDE.md, gate, memguard), CI, protocol v1 in
  its crate, the skeleton of the agent docs.
- **M1 First light**: the canvas runs and stays running. An agent starts it, puts up a whole board in one call
  (text, Markdown, images and tables in a layout), sees it by snapshot, and finds it again after a restart. A CLI
  newer than the running canvas is told what that canvas knows.
- **M2 Two-way**: events pushed as they happen; board state, controls, actions and live properties; pages,
  scrolling and layers; styled text and code; questions, chat, picks, points and notes; a board shows that an
  answer went out and whether its session is listening; the lag is measured. Use 2 works from here.
- **M3 Drawing and time**: the drawing kind, clocks, tracks and transitions, snapshot at a moment; in the kit,
  charts, slides and the guitar boards; the helper pattern. Use 1 works without sound, and use 3 in 2D.
- **M4 Sound**: sound items, cues on the beat timed by the sound device, the metronome, optional chimes; never
  without the person's consent. Use 1 is whole.
- **M5 3D**: scenes of models and solids in views, points and notes on a surface, nodes and cameras that move on
  tracks, linked views for before | after. Use 3 works in 3D.
- **M6 Symbios content**: avatars, L-system plants, shapes, terrain, textures and synth patches from the family's
  crates, each a kind of the app's own behind its Cargo feature (#26), by the owner's decision of 2026-12-11.
- **M7 Curation and reach**: history, pinning, archiving and retention; a later session finds and continues its
  boards; decks and animations exported; an MCP server for agents without a shell.

The order follows what stands on what: state before controls, controls before actions, drawing and clocks before
tracks, tracks before sound on the beat. Use 2 comes first because its parts are the ones the other two stand on.

## Owner decisions on the architecture (2026-12-10)

Asked in issue #1, each with a recommendation. The owner answered the same day:

1. The workspace: three crates (protocol, app, CLI), with the binaries `symbios-canvas` (the app) and `canvas` (the
   CLI). As recommended.
2. The 2D toolkit: egui through bevy_egui, as Overlands uses it. As recommended.
3. Platforms: Linux first (Unix socket, Wayland and X11); others later or not at all. As recommended.
4. Publishing: not to crates.io for now.
5. Snapshot goldens: on this machine only, as in symbios-avatar. They are blessed before a change, checked after,
   and never committed.

## Design choices of this revision (Claude's, 2026-12-10)

The owner asked for a design that suits the agents who call the tool. These are that design's choices, not the
owner's words, and the owner can overrule each:

1. A board is a document, a state and clocks, and the person changes only the state.
2. Movement is described, not driven: the kit writes tracks against a clock and the canvas plays them. No process
   sends frames.
3. No scripting language in the canvas. A board's own behaviour is a fixed list of actions and expressions without
   loops; more than that is a helper on the CLI's side. A script in the canvas would make it general at once, but
   content would run inside the person's long-lived window, a board could stall it, and an agent could no longer
   tell from a document what a board will do. To be looked at again if helpers prove too clumsy.
4. The kit is a set of modules in the CLI crate, not a fourth crate, until its size asks for one.
5. Content travels once, by hash; a board document is small and can be applied again and again.
6. The protocol number stays through additions, so that a newer CLI works with the canvas that is running.

## Owner decisions (2026-12-11)

Asked in chat, each with a recommendation; the owner answered the same day. Decisions 1 and 2 are not the ones
recommended.

1. **Whose words count in a chat on the canvas: the console's.** A line the person types into a session's chat
   counts as the console does, confirmations included: a "yes" there confirms a step as one on the console would
   (a harness's own permission prompt still waits on the console). A line in another session's chat is data to
   every other session. Recommended was the person's word, with anything destructive or outward-facing still
   confirmed on the console. The rule is in `docs/agent/README.md`. What follows for the chat (#45), as Claude's
   design: only the person writes a line, so no request, board, control or action sets or prefills the chat's
   field, and a line arrives as an event of its own, never as an `answer`; the field names the session it speaks
   to, because a line sent to the wrong board now has full effect.
2. **Symbios content: in the app.** The family's content (avatars, L-system plants, shapes, terrain, textures,
   synth patches) gets kinds of its own in the app, each behind its Cargo feature (#26): it is live in the window,
   with no export step. The owner accepts that a move in one of those crates means rebuilding and restarting the
   canvas. Boards survive a restart (#13) and the CLI learns what the running canvas knows (#38), so a restart
   costs the person a moment and nothing else; while boards are in use, it is the person's call. Recommended were
   files from the kit (glTF, PNG, WAV), with an adapter only for what cannot travel as a file.
3. **Which use first: use 2, everyday work.** The milestones keep their order, as recommended.
4. **Confirmed as M1 built them:** the caps (4,096 bytes for a title, caption or alt; 1,000 items a board; a layout
   of 4,096 nodes and 32 deep; 250,000 table cells a call; 1,000 changes a patch); the version rule for `since`
   (after a release, the first change that adds a kind or a field raises the workspace version to the next build,
   or to a pre-release of it, and the owner chooses the number released); and two dependency changes (serde_json's
   `raw_value` feature, and serde used directly by the CLI).

## Open decisions (the owner's)

None open (2026-12-11).

## Not planned, noted

- Listening: the guitar through a microphone (a tuner, "did the chord ring"). A new channel from the person, with a
  consent rule of its own.
- A canvas reached over a network, or by more than one person.

## Risks to check early

- Waking Bevy's reactive event loop from the socket thread.
- Off-screen rendering for `snapshot` while the window is minimized under Wayland. Checked with the owner at the
  window on 2026-12-11 (#14): snapshots kept answering, each in the same time, while it was minimized, then covered.
- A hidden Wayland window is sent no frames: clocks and sound must not depend on frames drawn.
- Sound on the beat: how late a click is when bevy_audio starts it from a frame, measured from a recording, before
  choosing between scheduling ahead and baking the coming bars into one buffer.
- The drawing kind's renderer: egui's painter fills convex paths only (epaint 0.36.2, `PathShape`); filled concave
  shapes need a tessellator.
- egui companion crates (Markdown, plots) on the egui version that bevy_egui 0.43 brings.
- The family's Bevy crates on the app's Bevy version: every kind of M6 links one, so the canvas moves to a new Bevy
  only together with them, or with that kind's feature off. All are on Bevy 0.20 today (2026-12-11).
- The cost of drawing every frame while a clock runs, against the idle figures of #7.
- The building blocks proving too few, so that each new use changes the canvas after all: the count of `app` and
  `kit` issues shows it.
- The expression form growing into a language one operator at a time.
- An agent's own turn stays the slowest part of every exchange, whatever the canvas does.
- A document applied while the person is typing in one of its fields: state and the cursor must survive it.
- Revisions piling up when a helper patches a board many times a minute.
- Several agents at once: board ownership, event scoping, and a person faced with too many tabs.
- Store growth: caps, and collecting content that no board uses.
