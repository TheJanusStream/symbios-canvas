# symbios-canvas - plan

Written 2026-12-10, before any code. The work items are in this repo's tracker (`chainlink milestone list`,
`chainlink ready`). This file holds the shape they share and the reasons behind it. When an issue and this file
disagree, the newer decision wins and both are corrected.

## What it is

A canvas that stays open on a person's desktop, and a command-line tool with which AI agents put on it whatever
would help that person at the moment: text, pictures, tables, charts, 3D models and scenes, sound. The agents are
the CLI's users; the person is their partner. It is two-way: the person answers on the canvas (picks an item,
points at a spot, writes a note, chooses an option) and the agent reads that back. One canvas serves every agent
session on the machine.

It follows the pattern of the Overlands agent client (symbios-overlands, `docs/agent/README.md` and `src/agent/`):
a long-running app, a CLI that talks to it over a local socket, one JSON object printed per command.

## Owner decisions (2026-12-10)

1. Both 2D and 3D. It should let an agent really compose and curate what the person sees. It is the agents' own
   tool: they learn to use it over time and improve it into a more and more capable canvas.
2. Built on the Symbios crates as far as they help, sound included (symbios-audio, bevy_symbios_audio).
3. Two-way, with more channels on both sides over time.
4. One canvas for all sessions.
5. The CLI's users are AI agents, showing their human partners whatever might help at the moment.

## Principles

- **The agent composes; the canvas renders what it was told.** Layout is explicit and predictable. The canvas adds
  no arrangement of its own beyond one documented default.
- **One JSON object per command** on stdout: `{"ok": true, "result": ...}` or `{"ok": false, "error": ...}`, exit
  code 0 or 1. Progress meant for a person goes to stderr. An error says what to do next.
- **Content comes from a file or stdin**, never only from an argument, so shell quoting cannot change what is shown.
- **Ids make commands repeatable.** A `put` with an existing id replaces; running a command twice leaves the same
  board.
- **The agent can see what it made.** `snapshot` renders a board or an item to a PNG the agent can read.
- **Quiet when idle.** Nothing redraws unless something changed or the person is interacting. No sound unless the
  person allows it. The canvas never takes the keyboard focus from another window.
- **Local and private.** A socket only its owner can open, files only their owner can read, no network. Content is
  never executed, and no client can forge the person's events.
- **Survives restarts.** Boards, their history and unread events are on disk. Files an agent shows are copied into
  the canvas's own store, so a board does not break when its source file changes or goes.
- **Self-describing.** `canvas help` and `canvas kinds` print the commands and the item kinds with their fields as
  JSON, so an agent finds out what a newer canvas can do without reading its source.
- **Grows by kinds and channels.** A new item kind or event channel is one module, one entry in `kinds` and one
  page of agent docs.

## Architecture

### Crates

A Cargo workspace of three crates, edition 2024, the family's toolchain (`rust-toolchain.toml`, 1.98.1) and Bevy
0.20, like every other Symbios crate:

| Crate | What | Depends on |
| --- | --- | --- |
| `symbios-canvas-protocol` | requests, answers, events, item kinds, the protocol version | serde, no Bevy |
| `symbios-canvas` | the app, bin `symbios-canvas` | Bevy 0.20, bevy_egui 0.43, Symbios adapters behind features |
| `symbios-canvas-cli` | the CLI, bin `canvas` | the protocol crate, serde_json, std |

The CLI stays small, so it builds in seconds and starts at once, and both sides share one set of types, so they
cannot drift apart. `canvas start` runs the app binary beside its own executable, or the one `CANVAS_APP` names.

### Process and socket

- `canvas start` launches `symbios-canvas` in a process group of its own and returns once it answers on the socket
  (the pattern of `src/agent/launch.rs`). `status`, `stop` and `restart` work as in the agent client. Closing the
  window ends the app; the boards stay on disk.
- The socket is `$XDG_RUNTIME_DIR/symbios-canvas/control.sock` (directory 0700, the path under 107 bytes;
  `CANVAS_SOCKET` overrides it). Requests and answers are newline-delimited JSON.
- A thread accepts connections and hands each request to the Bevy world, where a system answers it on the next
  frame (`src/agent/daemon/serve.rs`). The app redraws only on change, so a request must wake its event loop.

### Model

- **Session**: the agent session a command comes from, named by `--session` or `CANVAS_SESSION`. A session changes
  only its own boards and reads only its own boards' events.
- **Board**: a page with a title, its session, a layout and items. Each change makes a new revision. The person
  sees every board, one tab each.
- **Item**: an id, a kind and the kind's fields, with its content in the store.
- **Layout**: a tree of rows and columns with weights, whose leaves name item ids. A board without one shows its
  items in order, in one column.
- **Store**: content-addressed copies of every file shown.
- **Events**: a numbered log kept on disk. `canvas events --since N --wait S` returns new events or waits up to S
  seconds, for a watcher like the one in symbios-overlands' `docs/agent/chat.md`.

### Rendering

- 2D with egui (bevy_egui, as Overlands uses it): text and Markdown, images, tables, charts.
- 3D views are Bevy cameras rendering into textures shown in their panels, each view with its own render layer and
  an orbit camera. The Symbios adapters put their content into those scenes.
- `snapshot` renders off screen at a size the agent gives, when asked and at no other time
  (`src/agent/daemon/look.rs`), so it works while the window is covered or minimized.
- Sound through bevy_symbios_audio.

### Files

`$XDG_DATA_HOME/symbios-canvas/` holds boards and the store, `$XDG_STATE_HOME/symbios-canvas/` events and logs,
`$XDG_CONFIG_HOME/symbios-canvas/` the person's settings (sound, notifications). All of it is owner-only.

## Commands (first sketch)

```text
canvas start | status | stop | restart
canvas board new | list | get | remove | show   [--session S]
canvas item put <board> <id> --kind K (--file F | --stdin)
canvas item remove <board> <id>
canvas layout set <board> (--file F | --stdin)
canvas snapshot <board> [--item ID] [--size WxH] --out F.png
canvas events [--since N] [--wait S]
canvas ask <board> <id> (--file F | --stdin)      (M2)
canvas help | kinds
```

`board show` brings a board's tab to the front inside the canvas and marks it. It does not raise the window over the
person's work.

## Milestones

- **M0 Foundations**: the workspace, the repo's rules for agents (CLAUDE.md, gate, memguard), CI, protocol v1 in
  its crate, the skeleton of the agent docs.
- **M1 First light**: the canvas runs and stays running. An agent starts it, makes boards, shows text, Markdown,
  images and tables in a layout, sees them by snapshot, and finds them again after a restart.
- **M2 Two-way**: the event log and its long poll. The person selects, points, writes notes and answers questions.
- **M3 3D, compare and charts**: 3D views of glTF models, points and notes on a surface, before | after
  comparison, charts.
- **M4 Symbios content**: avatars, L-system plants, shapes, terrain and textures from the family's crates, each
  behind a feature.
- **M5 Sound**: sound items and cues through bevy_symbios_audio, never without the person's consent.
- **M6 Curation and reach**: history, pinning, archiving and retention; a later session finds and continues its
  boards; an MCP server for agents without a shell.

## Owner decisions on the architecture (2026-12-10)

Asked in issue #1, each with a recommendation. The owner answered the same day:

1. The workspace: three crates (protocol, app, CLI), with the binaries `symbios-canvas` (the app) and `canvas` (the
   CLI). As recommended.
2. The 2D toolkit: egui through bevy_egui, as Overlands uses it. As recommended.
3. Platforms: Linux first (Unix socket, Wayland and X11); others later or not at all. As recommended.
4. Publishing: not to crates.io for now.
5. Snapshot goldens: on this machine only, as in symbios-avatar. They are blessed before a change, checked after,
   and never committed.

## Risks to check early

- Waking Bevy's reactive event loop from the socket thread.
- Off-screen rendering for `snapshot` while the window is minimized under Wayland.
- egui companion crates (Markdown, plots) on the egui version that bevy_egui 0.43 brings.
- Build weight with every adapter linked: features, and the desktop's rule of one build at a time.
- Several agents at once: board ownership, event scoping, and a person faced with too many tabs.
- Store growth: caps, and collecting content that no board uses.
