//! The commands: what each one runs, and what it prints.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use symbios_canvas_protocol::{
    Answer, Bytes, Call, Code, Content, ContentHash, ContentLacking, Failure, Id, Item,
    PROTOCOL_VERSION, Problem, Request, Size, SnapshotSaved, SnapshotTaken, State, StateRead,
    StateType, StateValue, check_label, socket_path,
};

use crate::Env;
use crate::client::{self, Refusal, Reply};
use crate::document::Document;
use crate::kit::{Kit, Written, show};
use crate::known::{self, Described};
use crate::words::{Takes, Words, id, refused};
use crate::{content, document, launch};

/// What a command prints: one JSON object, and whether the command worked, which the exit code follows.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// An answer of the command line's own.
    Made(Answer),
    /// The canvas's answer, printed as it came, so that whatever a canvas of another build says is passed on whole.
    Passed(Reply),
}

impl Output {
    /// Whether the command worked.
    pub fn is_ok(&self) -> bool {
        match self {
            Self::Made(answer) => answer.is_ok(),
            Self::Passed(reply) => reply.answer.is_ok(),
        }
    }

    /// The line to print, without its newline.
    pub fn line(&self) -> Result<String, serde_json::Error> {
        match self {
            Self::Made(answer) => serde_json::to_string(answer),
            Self::Passed(reply) => Ok(reply.line.clone()),
        }
    }

    /// The answer, as it reads.
    pub fn answer(&self) -> &Answer {
        match self {
            Self::Made(answer) => answer,
            Self::Passed(reply) => &reply.answer,
        }
    }
}

impl From<Result<Value, Refusal>> for Output {
    fn from(result: Result<Value, Refusal>) -> Self {
        match result {
            Ok(value) => Self::Made(Answer::Done(value)),
            Err(Refusal::Made(failure)) => Self::Made(Answer::Failed(failure)),
            Err(Refusal::Passed { line, failure }) => Self::Passed(Reply {
                line,
                answer: Answer::Failed(failure),
            }),
        }
    }
}

impl From<Result<Reply, Failure>> for Output {
    fn from(result: Result<Reply, Failure>) -> Self {
        match result {
            Ok(reply) => Self::Passed(reply),
            Err(failure) => Self::Made(Answer::Failed(failure)),
        }
    }
}

/// What a command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
    Help,
    Start,
    Status,
    Stop,
    Restart,
    Kit(Kit),
    Board(OnBoard),
    Apply,
    Patch,
    Item(OnItem),
    Layout,
    State(OnState),
    Content(OnContent),
    Snapshot,
    Kinds,
}

/// What a state command does with the state of one of the session's boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnState {
    Get,
    Set,
}

/// What a content command does with the canvas's store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnContent {
    Put,
    Has,
}

/// What an item command does with an item on one of the session's boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnItem {
    Put,
    Remove,
}

/// What a board command does with the session's boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnBoard {
    New,
    List,
    Get,
    Remove,
    Show,
}

/// One command: what it takes, what it does and an example of it, as `canvas help` says, and what it runs.
struct Command {
    takes: Takes,
    does: &'static str,
    /// A whole command line, as a shell takes it; a test reads each through the command's own words.
    example: &'static str,
    runs: Runs,
}

/// The option every board command takes: the agent session it acts for.
pub(crate) const SESSION: &str = "session";

/// The option of a command that changes a board which asks for a picture of the board once it is changed, written
/// to the file it names, in the same command ([`Look`]).
pub(crate) const SNAPSHOT: &str = "snapshot";

/// The commands this build has, in the order `canvas help` lists them.
static COMMANDS: [Command; 22] = [
    Command {
        takes: Takes {
            name: "help",
            usage: "canvas help [<command>]",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "print the commands this canvas has, as JSON, each with an example, or the ones a name begins with, \
               such as `canvas help board`; `-h` or `--help` after a command prints that command's",
        example: "canvas help board",
        runs: Runs::Help,
    },
    Command {
        takes: Takes {
            name: "start",
            usage: "canvas start",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "start the canvas when none runs, and print its status, with `started` and, when this command started \
               it, its `log`; a canvas that runs already is left as it is",
        example: "canvas start",
        runs: Runs::Start,
    },
    Command {
        takes: Takes {
            name: "status",
            usage: "canvas status",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "print the running canvas's versions, uptime, sessions, boards and process id",
        example: "canvas status",
        runs: Runs::Status,
    },
    Command {
        takes: Takes {
            name: "stop",
            usage: "canvas stop",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "end the running canvas, whose boards stay on disk, and wait until it has ended",
        example: "canvas stop",
        runs: Runs::Stop,
    },
    Command {
        takes: Takes {
            name: "restart",
            usage: "canvas restart",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "stop the running canvas, whatever its build, and start the one beside this command line; the \
               person sees the window close and open again",
        example: "canvas restart",
        runs: Runs::Restart,
    },
    Command {
        takes: show::TAKES,
        does: show::DOES,
        example: show::EXAMPLE,
        runs: Runs::Kit(Kit::Show),
    },
    Command {
        takes: Takes {
            name: "board new",
            usage: "canvas board new <board> --title <title> [--session <session>]",
            arguments: &["<board>"],
            values: &["title", SESSION],
            flags: &[],
        },
        does: "make a board for the session, or give the session's board of that id a new title",
        example: "canvas board new plan --title \"The plan\"",
        runs: Runs::Board(OnBoard::New),
    },
    Command {
        takes: Takes {
            name: "board apply",
            usage: "canvas board apply <board> (--file <path> | --stdin) [--show] [--reset-state] [--snapshot <path>] \
                    [--session <session>]",
            arguments: &["<board>"],
            values: &["file", SNAPSHOT, SESSION],
            flags: &["stdin", "show", "reset-state"],
        },
        does: "make one of the session's boards what a document says, in one call: the JSON {\"title\": ..., \
               \"items\": [<item>, ...], \"layout\": <node>, \"state\": {\"<name>\": <value>, ...}}, read from a file \
               or stdin, each part optional. An item \
               is as `item_put` carries it, such as {\"id\": \"intro\", \"caption\": \"...\", \"content\": \
               {\"kind\": \"markdown\", \"markdown\": \"...\"}}, and its content may name a file in place of its \
               own field, such as {\"kind\": \"image\", \"file\": \"figure.png\", \"alt\": \"...\"}, read as `item \
               put --file` reads it, a relative path from the directory the command runs in; `canvas kinds` lists \
               each kind's fields, and `layout set` a layout's. A board the session lacks is made, the items the \
               document does not name are removed, and a board without a title takes its id. `state` declares the \
               names of the board's state, each with its starting value, a number, true or false, or a string, whose \
               type the name keeps: a name the board has a value of that type for keeps its value, a new one starts \
               from its starting value, and a name not declared goes; with --reset-state every value starts again \
               from its starting value. `state get` and `state set` read and set the values. A file is sent only \
               when the canvas's store lacks it, so the same document again sends no file, makes no revision and \
               leaves the values as they are. A document with problems changes nothing: the failure, \
               `bad_document`, lists each with its place. With --show, the board's tab comes to the front inside \
               the canvas in the same call, as `board show` brings it. With --snapshot <path>, the board is drawn \
               once it is applied, as `canvas snapshot` draws it, and the answer adds `snapshot`: what `canvas \
               snapshot` prints, which says why when there is no picture; the board stays applied either way",
        example: "canvas board apply review --file review.json --show --snapshot review.png",
        runs: Runs::Apply,
    },
    Command {
        takes: Takes {
            name: "board patch",
            usage: "canvas board patch <board> (--file <path> | --stdin) [--show] [--snapshot <path>] \
                    [--session <session>]",
            arguments: &["<board>"],
            values: &["file", SNAPSHOT, SESSION],
            flags: &["stdin", "show"],
        },
        does: "change one of the session's boards by a list of small changes, in one call: the JSON [<change>, \
               ...], read from a file or stdin, each change an object of one key, applied in their order, \
               together or not at all, as one revision. {\"put\": <item>} puts an item as `board apply` reads \
               one, its content naming a file if it likes; {\"remove\": \"<item>\"} removes one; {\"set\": \
               {\"item\": \"<item>\", \"caption\": \"...\"}} gives an item on the board a new `title`, \
               `caption` or, for an image, `alt`, null taking one away; {\"layout\": <node>} sets the layout, \
               null the default; {\"title\": \"...\"} sets the board's title; {\"state\": {\"<name>\": <value>, \
               ...}} declares names of the board's state with their starting values as `board apply` does, null \
               declaring a name no more. Each change meets the board as those before it left it. A file is sent only when the canvas's store lacks it. A patch that \
               changes nothing makes no revision; one with problems changes nothing: the failure, \
               `bad_document`, lists each at its change. With --show, the board's tab comes to the front inside \
               the canvas in the same call, as `board show` brings it, and with --snapshot <path> the board is \
               drawn to that file once it is patched and the answer adds `snapshot`, as for `board apply`",
        example: "canvas board patch review --file patch.json",
        runs: Runs::Patch,
    },
    Command {
        takes: Takes {
            name: "board list",
            usage: "canvas board list [--all] [--session <session>]",
            arguments: &[],
            values: &[SESSION],
            flags: &["all"],
        },
        does: "list the session's boards, or with --all every board with its session, in the order of their tabs",
        example: "canvas board list --all",
        runs: Runs::Board(OnBoard::List),
    },
    Command {
        takes: Takes {
            name: "board get",
            usage: "canvas board get <board> [--revision <n>] [--session <session>]",
            arguments: &["<board>"],
            values: &["revision", SESSION],
            flags: &[],
        },
        does: "print one of the session's boards: its title, revision, layout and items; with --revision, an older \
               revision of it",
        example: "canvas board get plan --revision 3",
        runs: Runs::Board(OnBoard::Get),
    },
    Command {
        takes: Takes {
            name: "board remove",
            usage: "canvas board remove <board> [--session <session>]",
            arguments: &["<board>"],
            values: &[SESSION],
            flags: &[],
        },
        does: "remove one of the session's boards; removing one that is not there is no failure",
        example: "canvas board remove plan",
        runs: Runs::Board(OnBoard::Remove),
    },
    Command {
        takes: Takes {
            name: "board show",
            usage: "canvas board show <board> [--session <session>]",
            arguments: &["<board>"],
            values: &[SESSION],
            flags: &[],
        },
        does: "bring the board's tab to the front inside the canvas and mark it, without raising the window over the \
               person's work",
        example: "canvas board show plan",
        runs: Runs::Board(OnBoard::Show),
    },
    Command {
        takes: Takes {
            name: "item put",
            usage: "canvas item put <board> <item> --kind <kind> (--file <path> | --stdin | --hash <hash>) \
                    [--title <title>] [--caption <caption>] [--alt <alt>] [--session <session>]",
            arguments: &["<board>", "<item>"],
            values: &["kind", "file", "hash", "title", "caption", "alt", SESSION],
            flags: &["stdin"],
        },
        does: "put an item on one of the session's boards, its content read from a file or stdin, or named with \
               --hash as a content the canvas's store holds, which `canvas content put` keeps; a put on an item the \
               board has replaces it in its place. `canvas kinds` lists the kinds",
        example: "canvas item put plan intro --kind markdown --file intro.md --title \"Where we are\"",
        runs: Runs::Item(OnItem::Put),
    },
    Command {
        takes: Takes {
            name: "item remove",
            usage: "canvas item remove <board> <item> [--session <session>]",
            arguments: &["<board>", "<item>"],
            values: &[SESSION],
            flags: &[],
        },
        does: "remove an item from one of the session's boards, and from its layout; removing one that is not \
               there is no failure",
        example: "canvas item remove plan intro",
        runs: Runs::Item(OnItem::Remove),
    },
    Command {
        takes: Takes {
            name: "layout set",
            usage: "canvas layout set <board> (--file <path> | --stdin | --default) [--session <session>]",
            arguments: &["<board>"],
            values: &["file", SESSION],
            flags: &["stdin", "default"],
        },
        does: "arrange the items of one of the session's boards in rows and columns, as JSON read from a file or \
               stdin. A node is {\"row\": [<node>, ...]}, {\"column\": [<node>, ...]} or {\"item\": \"<item>\"}, \
               each with an optional \"weight\", 1 when not given, by which a row's nodes share its width: \
               {\"row\": [{\"item\": \"before\"}, {\"item\": \"after\"}]} is a two-up. The items the layout \
               does not name follow below it; `--default` goes back to one column",
        example: "canvas layout set plan --file layout.json",
        runs: Runs::Layout,
    },
    Command {
        takes: Takes {
            name: "state get",
            usage: "canvas state get <board> [<name>...] [--session <session>]",
            arguments: &["<board>", "[<name>...]"],
            values: &[SESSION],
            flags: &[],
        },
        does: "print the values of the state of one of the session's boards now, every one or those named, each a \
               number, true or false, or text. A board declares the names of its state, each with its starting \
               value, in its document's `state` (`board apply`) or in a patch's `state` change; a name it does not \
               declare is refused, `no_such_state`, with every such name. Values are no revision: `board get` shows \
               the starting values the document declares, and this the values now",
        example: "canvas state get song bpm key",
        runs: Runs::State(OnState::Get),
    },
    Command {
        takes: Takes {
            name: "state set",
            usage: "canvas state set <board> (<name>=<value>... | --file <path> | --stdin) [--session <session>]",
            arguments: &["<board>", "[<name>=<value>...]"],
            values: &["file", SESSION],
            flags: &["stdin"],
        },
        does: "set values of the state of one of the session's boards, together or not at all: as words, each \
               NAME=VALUE, its value read as the type of its name, which the command line asks the canvas for \
               first: a number such as 120 or 0.5, true or false, or text, everything after the first `=` as \
               written; or as the JSON object {\"<name>\": <value>, ...}, read from a file or stdin and sent as \
               typed. Each name must be one the board's document declares, and each value of the type of its \
               starting value; values with a problem change nothing. As words, a name the board does not declare is \
               refused, `no_such_state`, with every such name, by the `state_get` that asks for the types, and the \
               first word that does not read as its name's type, `bad_arguments`, before the values are sent; from \
               a file or stdin the canvas's failure, `bad_document`, lists every problem at its value, such as \
               `values.bpm`. A text holds at most 65,536 bytes, and the \
               board's values at most 1,048,576 bytes of text together. Values are no revision: the board's \
               revision stays, its tab is not marked, and `changed` says whether a value changed",
        example: "canvas state set song bpm=120 key=\"A minor\"",
        runs: Runs::State(OnState::Set),
    },
    Command {
        takes: Takes {
            name: "content put",
            usage: "canvas content put --kind <kind> (--file <path> | --stdin)",
            arguments: &[],
            values: &["kind", "file"],
            flags: &["stdin"],
        },
        does: "keep a content in the canvas's store, read from a file or stdin and checked as its kind, as `item \
               put` reads it, and print its hash and size; `item put --hash` then names it on any board without \
               sending it again. A content the store holds already is not written again. The store is the \
               canvas's, so it names no session",
        example: "canvas content put --kind image --file figure.png",
        runs: Runs::Content(OnContent::Put),
    },
    Command {
        takes: Takes {
            name: "content has",
            usage: "canvas content has <hash>...",
            arguments: &["<hash>..."],
            values: &[],
            flags: &[],
        },
        does: "print which of these hashes the canvas's store lacks, each once, in the order given: the contents to \
               put before items name them",
        example: "canvas content has 4a7d1ed414474e40c3b2a19f0e5d6c7b",
        runs: Runs::Content(OnContent::Has),
    },
    Command {
        takes: Takes {
            name: "snapshot",
            usage: "canvas snapshot <board> --out <path> [--item <item>] [--size <width>x<height>] \
                    [--session <session>]",
            arguments: &["<board>"],
            values: &["out", "item", "size", SESSION],
            flags: &[],
        },
        does: "draw one of the session's boards, or with --item one item of it, off screen as the window draws the \
               board in front, write it as a PNG to the file --out names, and print the file's absolute path, its \
               size and the board's revision it shows. It is drawn at the window's scale and in its theme, from \
               the top, at the window's size or at --size, 16 to 4096 pixels a side, and works while the window is \
               covered or minimized. The file is the agent's: the canvas keeps no copy, and a file there already \
               is replaced",
        example: "canvas snapshot plan --out plan.png --size 1280x800",
        runs: Runs::Snapshot,
    },
    Command {
        takes: Takes {
            name: "kinds",
            usage: "canvas kinds",
            arguments: &[],
            values: &[],
            flags: &[],
        },
        does: "print what the running canvas knows, as it describes itself, or what the canvas that came with \
               this command line knows when none answers: every kind an item can be, with what it shows, its fields \
               and their types, its limits, the first build that has it, and what `item put` reads it from with \
               the options it takes; the fields of an item and of a layout's node; the requests it answers and its \
               limits; and what only this command line knows",
        example: "canvas kinds",
        runs: Runs::Kinds,
    },
];

/// Runs one command line as the system gives it, without the program's name. Every word a command takes is text,
/// so a word that is not UTF-8 is refused.
pub fn run_os(args: impl IntoIterator<Item = OsString>, env: &Env) -> Output {
    let mut words = Vec::new();
    for (number, word) in (1..).zip(args) {
        match word.into_string() {
            Ok(word) => words.push(word),
            Err(word) => {
                return Output::Made(Answer::Failed(Failure::new(
                    Code::BadArguments,
                    format!(
                        "word {number} of the command line is not UTF-8: `{}`",
                        word.to_string_lossy()
                    ),
                    "give every word of the command line as UTF-8 text",
                )));
            }
        }
    }
    run(&words, env)
}

/// Runs one command line, given without the program's name.
pub fn run(args: &[String], env: &Env) -> Output {
    if matches!(
        args.first().map(String::as_str),
        None | Some("help" | "--help" | "-h")
    ) {
        let named: Vec<&str> = args
            .iter()
            .skip(1)
            .map(String::as_str)
            .filter(|word| !matches!(*word, "-h" | "--help"))
            .collect();
        return Output::Made(help(&named));
    }
    let read =
        find(args).and_then(|(command, rest)| Ok((command, Words::read(&command.takes, rest)?)));
    let (command, words) = match read {
        Ok(read) => read,
        Err(failure) => return Output::Made(Answer::Failed(failure)),
    };
    if words.asks_help() {
        let named: Vec<&str> = command.takes.name.split(' ').collect();
        return Output::Made(help(&named));
    }
    match command.runs {
        Runs::Help => Output::Made(help(&[])),
        Runs::Start => launch::start(env).into(),
        Runs::Status => status(env).into(),
        Runs::Stop => launch::stop(env).into(),
        Runs::Restart => launch::restart(env).into(),
        Runs::Kit(kit) => from_kit(kit, &words, env).into(),
        Runs::Board(on) => board(on, &command.takes, &words, env).into(),
        Runs::Apply => looked(apply(&command.takes, &words, env)),
        Runs::Patch => looked(patch(&command.takes, &words, env)),
        Runs::Item(on) => item(on, &command.takes, &words, env).into(),
        Runs::Layout => layout(&command.takes, &words, env).into(),
        Runs::State(on) => state(on, &command.takes, &words, env).into(),
        Runs::Content(on) => in_store(on, &command.takes, &words, env).into(),
        Runs::Snapshot => snapshot(&command.takes, &words, env).into(),
        Runs::Kinds => {
            let described = match socket_path(|name| env.var(name)) {
                Ok(socket) => known::describe(&socket),
                Err(failure) => Described::Failed(failure),
            };
            Output::Made(Answer::Done(content::kinds(&described)))
        }
    }
}

/// The command `args` begin with, and the words after its name.
fn find(args: &[String]) -> Result<(&'static Command, &[String]), Failure> {
    for command in &COMMANDS {
        let name: Vec<&str> = command.takes.name.split(' ').collect();
        if args.len() >= name.len() && args.iter().zip(&name).all(|(arg, word)| arg == word) {
            return Ok((command, &args[name.len()..]));
        }
    }
    let first = args.first().map_or("", String::as_str);
    // A group, such as `board`, names the commands it has.
    let group: Vec<&str> = COMMANDS
        .iter()
        .filter_map(|command| command.takes.name.strip_prefix(first)?.strip_prefix(' '))
        .collect();
    if group.is_empty() {
        return Err(Failure::new(
            Code::UnknownCommand,
            format!("this canvas has no command `{first}`"),
            "run `canvas help` for the commands it has",
        ));
    }
    let hint = format!(
        "`{first}` takes one of: {}; run `canvas help` for the commands it has",
        group.join(", ")
    );
    Err(match args.get(1) {
        Some(second) => Failure::new(
            Code::UnknownCommand,
            format!("this canvas has no command `{first} {second}`"),
            hint,
        ),
        None => Failure::new(
            Code::UnknownCommand,
            format!("`{first}` needs one of: {}", group.join(", ")),
            hint,
        ),
    })
}

/// Sends `call` to the canvas on `socket`, and gives its answer as it came; or, when the canvas refused the call for
/// something it lacks, the failure that says what, and how to get a canvas that has it ([`known::lacking`]).
fn ask(socket: &Path, call: &Call) -> Result<Reply, Failure> {
    let reply = client::call(socket, call)?;
    if let Answer::Failed(refusal) = &reply.answer
        && let Some(lacking) = known::lacking(socket, call, refusal)
    {
        return Err(lacking);
    }
    Ok(reply)
}

/// `canvas status`: the canvas's answer as it came, once its protocol is known to be this command line's.
fn status(env: &Env) -> Result<Reply, Failure> {
    let socket = socket_path(|name| env.var(name))?;
    let reply = client::call(&socket, &Call::new(None, Request::Status))?;
    if let Answer::Done(status) = &reply.answer {
        client::check_protocol(status)?;
    }
    Ok(reply)
}

/// A board command: its request, for the session that `--session` or `CANVAS_SESSION` names, and the canvas's
/// answer as it came. A command line the request cannot be made from is refused before any call.
fn board(on: OnBoard, takes: &Takes, words: &Words, env: &Env) -> Result<Reply, Failure> {
    let board = || id("board", words.argument(0));
    let request = match on {
        OnBoard::New => {
            let title = words.value("title").ok_or_else(|| {
                refused(
                    takes,
                    "`board new` needs --title, the title on the board's tab".to_owned(),
                )
            })?;
            check_label("title", title)?;
            Request::BoardNew {
                board: board()?,
                title: title.to_owned(),
            }
        }
        OnBoard::List => Request::BoardList {
            all: words.flag("all"),
        },
        OnBoard::Get => Request::BoardGet {
            board: board()?,
            revision: words
                .value("revision")
                .map(|word| {
                    // Digits only: `parse` would take `+3` as well.
                    word.bytes()
                        .all(|byte| byte.is_ascii_digit())
                        .then(|| word.parse().ok())
                        .flatten()
                        .ok_or_else(|| {
                            refused(
                                takes,
                                format!(
                                    "`--revision` is a revision number such as 3, not `{word}`"
                                ),
                            )
                        })
                })
                .transpose()?,
        },
        OnBoard::Remove => Request::BoardRemove { board: board()? },
        OnBoard::Show => Request::BoardShow { board: board()? },
    };
    let session = match on {
        // Every session's boards need no session: one the surroundings name is not read, so that a stale
        // `CANVAS_SESSION` cannot stand in the way. One given on the line is still checked.
        OnBoard::List if words.flag("all") => words
            .value(SESSION)
            .map(|name| id("session", name))
            .transpose()?,
        _ => session(words, env)?,
    };
    let socket = socket_path(|name| env.var(name))?;
    ask(&socket, &Call::new(session, request))
}

/// `canvas board apply`: the document read and checked, with the files its items name ([`document::read`]), and
/// applied ([`apply_read`]), for the session that `--session` or `CANVAS_SESSION` names, with the canvas's answer as
/// it came, and the picture `--snapshot` asks for ([`Look`]).
fn apply(takes: &Takes, words: &Words, env: &Env) -> Result<(Reply, Option<Look>), Failure> {
    let board = id("board", words.argument(0))?;
    let path = document_path(takes, words)?;
    let session = apply_session(&board, words, env)?;
    let socket = socket_path(|name| env.var(name))?;
    let look = Look::asked(words, &socket, &session, &board)?;
    let document = document::read(path, env)?;
    let asks = Asks {
        show: words.flag("show"),
        reset_state: words.flag("reset-state"),
    };
    let reply = apply_read(&socket, session, board, document, asks, env)?;
    Ok((reply, look))
}

/// What a `board_apply` asks of the canvas beside its document: the board's tab brought to the front, and every value
/// of the board's state started again.
#[derive(Debug, Clone, Copy, Default)]
struct Asks {
    show: bool,
    reset_state: bool,
}

/// The picture `--snapshot` asks for, of the board a command changed, once it is changed: drawn by the canvas on
/// `socket` for `session`, as `canvas snapshot` draws it, and written to `out`. It is a call of its own, after the
/// change: a session's boards are its own, so nothing comes between the two but the agent's own calls, and the
/// picture's `revision` says which revision it shows.
struct Look {
    socket: PathBuf,
    session: Id,
    board: Id,
    out: PathBuf,
}

impl Look {
    /// The picture `words` ask for with `--snapshot`, once a file can be written where it names ([`writable`]);
    /// `None` without it. It is checked before any call, so that a path no file can be written to changes nothing.
    fn asked(
        words: &Words,
        socket: &Path,
        session: &Id,
        board: &Id,
    ) -> Result<Option<Self>, Failure> {
        words
            .value(SNAPSHOT)
            .map(|out| {
                Ok(Self {
                    socket: socket.to_owned(),
                    session: session.clone(),
                    board: board.clone(),
                    out: writable(out)?,
                })
            })
            .transpose()
    }

    /// Takes the picture, and gives what `canvas snapshot` prints for it, which says why when there is none: a
    /// canvas's refusal as it came, so that a code or a field this build does not know keeps its name.
    fn take(&self) -> Value {
        let request = Request::Snapshot {
            board: self.board.clone(),
            item: None,
            size: None,
        };
        match picture(&self.socket, Some(self.session.clone()), request, &self.out) {
            Ok(saved) => json!(Answer::Done(saved)),
            Err(Refusal::Made(failure)) => json!(Answer::Failed(failure)),
            // INTENTIONAL: the line was read as an answer already, so it reads as JSON; should it not, the failure
            // read from it stands in.
            Err(Refusal::Passed { line, failure }) => {
                serde_json::from_str(&line).unwrap_or_else(|_| json!(Answer::Failed(failure)))
            }
        }
    }
}

/// What a command that changes a board prints: the canvas's answer as it came, or, with `--snapshot` and the change
/// done, its result with `snapshot` added: what `canvas snapshot` prints for the picture ([`Look::take`]), whether or
/// not there is one, for the change stands either way. A refused change takes no picture, and a result that is not an
/// object, which no canvas gives, is passed on as it came.
fn looked(made: Result<(Reply, Option<Look>), Failure>) -> Output {
    match made {
        Err(failure) => Output::Made(Answer::Failed(failure)),
        Ok((reply, None)) => Output::Passed(reply),
        Ok((Reply { line, answer }, Some(look))) => match answer {
            Answer::Done(Value::Object(mut fields)) => {
                fields.insert(SNAPSHOT.to_owned(), look.take());
                Output::Made(Answer::Done(Value::Object(fields)))
            }
            answer => Output::Passed(Reply { line, answer }),
        },
    }
}

/// A kit command ([`crate::kit`]): the document it writes from its words, read and checked as `board apply` reads a
/// file's ([`document::read_text`]), and applied as `board apply` applies it ([`apply_read`]), for the session that
/// `--session` or `CANVAS_SESSION` names, which is checked before the kit command opens any file, as is the file
/// `--snapshot` names. Once the board is applied, the answer is the canvas's with the fields the kit command adds, and
/// `snapshot` for the picture `--snapshot` asks for ([`Look`]); any other answer, and a result that is not an object,
/// which no canvas gives, is the canvas's as it came.
fn from_kit(kit: Kit, words: &Words, env: &Env) -> Result<Value, Refusal> {
    let board = kit.board(words)?;
    let session = apply_session(&board, words, env)?;
    let socket = socket_path(|name| env.var(name))?;
    let look = Look::asked(words, &socket, &session, &board)?;
    let Written {
        document,
        show,
        adds,
    } = kit.write(words)?;
    let document = document::read_text(&document.to_string(), env)?;
    let asks = Asks {
        show,
        ..Asks::default()
    };
    let mut result = apply_read(&socket, session, board, document, asks, env)?.into_result()?;
    if let Value::Object(fields) = &mut result {
        fields.extend(adds);
        if let Some(look) = look {
            fields.insert(SNAPSHOT.to_owned(), look.take());
        }
    }
    Ok(result)
}

/// The session a board is applied for: the one `--session` or `CANVAS_SESSION` names. Without one, nothing is read or
/// sent, as the board would be refused after every file went: the refusal is the canvas's own.
fn apply_session(board: &Id, words: &Words, env: &Env) -> Result<Id, Failure> {
    let request = Request::BoardApply {
        board: board.clone(),
        title: None,
        items: Vec::new(),
        layout: None,
        state: State::new(),
        show: false,
        reset_state: false,
    };
    Call::new(session(words, env)?, request)
        .require_session()
        .cloned()
}

/// `board` made what `document` says, for `session`, as `board apply` makes it: the contents the canvas's store lacks
/// put there, each once, and no other, and the board applied in one call, with what `asks` says, with the canvas's
/// answer as it came. A refusal on the way, such as a store that is full, is the answer, and the board is left as it
/// was.
fn apply_read(
    socket: &Path,
    session: Id,
    board: Id,
    document: Document,
    asks: Asks,
    env: &Env,
) -> Result<Reply, Failure> {
    if let Some(refusal) = put_lacking(socket, &document.files, env, Failure::document)? {
        return Ok(refusal);
    }
    let request = Request::BoardApply {
        board,
        title: document.title,
        items: document.items,
        layout: document.layout,
        state: document.state,
        show: asks.show,
        reset_state: asks.reset_state,
    };
    ask(socket, &Call::new(Some(session), request))
}

/// `canvas board patch`: the patch read and checked as far as that can be told without the board, with the files its
/// puts name ([`document::read_patch`]); the contents the canvas's store lacks put there, as for `board apply`; and
/// the patch in one call, for the session that `--session` or `CANVAS_SESSION` names, with the canvas's answer as
/// it came, and the picture `--snapshot` asks for ([`Look`]).
fn patch(takes: &Takes, words: &Words, env: &Env) -> Result<(Reply, Option<Look>), Failure> {
    let board = id("board", words.argument(0))?;
    let path = document_path(takes, words)?;
    let session = Call::new(
        session(words, env)?,
        Request::BoardPatch {
            board: board.clone(),
            changes: Vec::new(),
            show: false,
        },
    )
    .require_session()?
    .clone();
    let socket = socket_path(|name| env.var(name))?;
    let look = Look::asked(words, &socket, &session, &board)?;
    let patch = document::read_patch(path, env)?;
    if let Some(refusal) = put_lacking(&socket, &patch.files, env, Failure::patch)? {
        return Ok((refusal, look));
    }
    let request = Request::BoardPatch {
        board,
        changes: patch.changes,
        show: words.flag("show"),
    };
    let reply = ask(&socket, &Call::new(Some(session), request))?;
    Ok((reply, look))
}

/// Where `board apply` and `board patch` read their document: the file `--file` names, or stdin for `--stdin`.
fn document_path<'a>(takes: &Takes, words: &'a Words) -> Result<Option<&'a str>, Failure> {
    match source(takes, words)? {
        Source::File(path) => Ok(Some(path)),
        Source::Stdin => Ok(None),
        Source::Hash(_) => Err(refused(
            takes,
            format!(
                "`{}` reads a document, and names none by its hash",
                takes.name
            ),
        )),
    }
}

/// Puts in the canvas's store, each once, the contents of `files` that it lacks, as `content_has` says, and no
/// other: `None` once they are there, or the canvas's answer that refused one on the way, such as a store that is
/// full, which is then the command's answer. A file that changed since it was read is a problem at its place,
/// which `problems` says as the document's or the patch's.
fn put_lacking(
    socket: &Path,
    files: &[document::Named],
    env: &Env,
    problems: fn(Vec<Problem>) -> Failure,
) -> Result<Option<Reply>, Failure> {
    if files.is_empty() {
        return Ok(None);
    }
    let hashes = files.iter().map(|file| file.hash.clone()).collect();
    let reply = ask(socket, &Call::new(None, Request::ContentHas { hashes }))?;
    let Answer::Done(result) = &reply.answer else {
        return Ok(Some(reply));
    };
    let lacking: ContentLacking = serde_json::from_value(result.clone()).map_err(|error| {
        Failure::new(
            Code::Internal,
            format!("the canvas's answer to `content_has` does not read: {error}"),
            "this is a bug in the canvas or in this command line: report it with the command",
        )
    })?;
    for hash in &lacking.lacking {
        // A hash the canvas names that was not asked about is passed over: nothing here holds it.
        let Some(file) = files.iter().find(|file| file.hash == *hash) else {
            continue;
        };
        let bytes = file
            .stored(env)
            .map_err(|problem| problems(vec![problem]))?;
        let put = Request::ContentPut {
            bytes: Bytes(bytes),
        };
        let reply = ask(socket, &Call::new(None, put))?;
        if !reply.answer.is_ok() {
            return Ok(Some(reply));
        }
    }
    Ok(None)
}

/// An item command: its request, for the session that `--session` or `CANVAS_SESSION` names, and the canvas's
/// answer as it came. A put's content is read and checked here, and a command line the request cannot be made from
/// is refused before any call.
fn item(on: OnItem, takes: &Takes, words: &Words, env: &Env) -> Result<Reply, Failure> {
    let board = id("board", words.argument(0))?;
    let item = id("item", words.argument(1))?;
    let request = match on {
        OnItem::Put => {
            let kind = words.value("kind").ok_or_else(|| {
                refused(
                    takes,
                    format!(
                        "`item put` needs --kind, one of {}",
                        Content::KINDS.join(", ")
                    ),
                )
            })?;
            let from = source(takes, words)?;
            // The words first, which cost nothing to check, then the content, which is read.
            for what in ["title", "caption", "alt"] {
                if let Some(label) = words.value(what) {
                    check_label(what, label)?;
                }
            }
            let alt = words.value("alt");
            let content = match from {
                Source::File(path) => content::load(kind, Some(path), alt, env)?,
                Source::Stdin => content::load(kind, None, alt, env)?,
                Source::Hash(hash) => content::named(kind, hash, alt)?,
            };
            Request::ItemPut {
                board,
                item: Item {
                    id: item,
                    title: words.value("title").map(str::to_owned),
                    caption: words.value("caption").map(str::to_owned),
                    content,
                },
            }
        }
        OnItem::Remove => Request::ItemRemove { board, item },
    };
    let session = session(words, env)?;
    let socket = socket_path(|name| env.var(name))?;
    ask(&socket, &Call::new(session, request))
}

/// Where a command reads a content from: `--file`, `--stdin`, or, for a command that takes it, `--hash`, which names
/// one the canvas's store holds.
enum Source<'a> {
    File(&'a str),
    Stdin,
    Hash(&'a str),
}

/// The one source of a content that `words` give, of those the command takes.
fn source<'a>(takes: &Takes, words: &'a Words) -> Result<Source<'a>, Failure> {
    let given: Vec<Source<'a>> = [
        words.value("file").map(Source::File),
        words.flag("stdin").then_some(Source::Stdin),
        words.value("hash").map(Source::Hash),
    ]
    .into_iter()
    .flatten()
    .collect();
    let takes_hash = takes.values.contains(&"hash");
    let options = if takes_hash {
        "--file, --stdin and --hash"
    } else {
        "--file and --stdin"
    };
    let mut given = given.into_iter();
    match (given.next(), given.next()) {
        (Some(source), None) => Ok(source),
        (Some(_), Some(_)) => Err(refused(
            takes,
            format!(
                "`{}` takes one of {options}, and was given more",
                takes.name
            ),
        )),
        (None, _) => Err(refused(
            takes,
            format!(
                "`{}` needs its content: {}",
                takes.name,
                if takes_hash {
                    "--file <path>, --stdin, or --hash <hash>"
                } else {
                    "--file <path>, or --stdin"
                }
            ),
        )),
    }
}

/// A content command, for the canvas's store, which is no session's: `content put` keeps a content read and checked
/// as its kind, as `item put` reads it, and `content has` asks which hashes the store lacks.
fn in_store(on: OnContent, takes: &Takes, words: &Words, env: &Env) -> Result<Reply, Failure> {
    let request = match on {
        OnContent::Put => {
            let kind = words.value("kind").ok_or_else(|| {
                refused(
                    takes,
                    format!(
                        "`content put` needs --kind, one of {}: the content is checked as its kind, and kept as an \
                         item of the kind keeps it",
                        Content::KINDS.join(", ")
                    ),
                )
            })?;
            let content = match source(takes, words)? {
                Source::File(path) => content::load(kind, Some(path), None, env)?,
                Source::Stdin => content::load(kind, None, None, env)?,
                Source::Hash(_) => {
                    return Err(refused(
                        takes,
                        "`content put` reads a content, and names none by its hash".to_owned(),
                    ));
                }
            };
            Request::ContentPut {
                bytes: Bytes(content.stored()?.into_owned()),
            }
        }
        OnContent::Has => Request::ContentHas {
            hashes: words
                .arguments_from(0)
                .iter()
                .map(|word| {
                    word.parse::<ContentHash>().map_err(|error| {
                        let mut failure = Failure::from(error);
                        failure.message = format!("`{word}` is not a hash: {}", failure.message);
                        failure
                    })
                })
                .collect::<Result<_, _>>()?,
        },
    };
    let socket = socket_path(|name| env.var(name))?;
    ask(&socket, &Call::new(None, request))
}

/// `canvas snapshot`: the picture the canvas takes of one of the session's boards, or of one item of it, for the
/// session that `--session` or `CANVAS_SESSION` names, written to the file `--out` names; and, in place of the
/// canvas's answer, which carries the picture, the file it was written to ([`SnapshotSaved`]). A command line the
/// request cannot be made from, or an `--out` no file can be written to, is refused before any call.
fn snapshot(takes: &Takes, words: &Words, env: &Env) -> Result<Value, Refusal> {
    let board = id("board", words.argument(0))?;
    let out = words.value("out").ok_or_else(|| {
        refused(
            takes,
            "`snapshot` needs --out, the file to write the PNG to".to_owned(),
        )
    })?;
    let item = words
        .value("item")
        .map(|name| id("item", name))
        .transpose()?;
    let size = words.value("size").map(str::parse::<Size>).transpose()?;
    if let Some(size) = &size {
        size.check()?;
    }
    let out = writable(out)?;
    let session = session(words, env)?;
    let socket = socket_path(|name| env.var(name))?;
    picture(
        &socket,
        session,
        Request::Snapshot { board, item, size },
        &out,
    )
}

/// The picture `request`, a `snapshot`, asks the canvas on `socket` for, written to `out` ([`write_whole`]); and, in
/// place of the canvas's answer, which carries the picture, the file it was written to ([`SnapshotSaved`]).
fn picture(
    socket: &Path,
    session: Option<Id>,
    request: Request,
    out: &Path,
) -> Result<Value, Refusal> {
    let result = ask(socket, &Call::new(session, request))?.into_result()?;
    let taken: SnapshotTaken = serde_json::from_value(result).map_err(|error| {
        Failure::new(
            Code::Internal,
            format!("the canvas's answer to `snapshot` does not read: {error}"),
            "this is a bug in the canvas or in this command line: report it with the command",
        )
    })?;
    write_whole(out, &taken.png.0)?;
    Ok(json!(SnapshotSaved {
        path: out.to_string_lossy().into_owned(),
        width: taken.width,
        height: taken.height,
        revision: taken.revision,
    }))
}

/// The file `out` names, as an absolute path, once a file can be written there: its directory is there, and it is
/// no directory itself.
fn writable(out: &str) -> Result<PathBuf, Failure> {
    let cannot = |why: &str| {
        Failure::new(
            Code::Io,
            format!("cannot write the snapshot to `{out}`: {why}"),
            "name a file in a directory that is there; a relative path starts in the directory the command runs in",
        )
    };
    if out.ends_with(std::path::MAIN_SEPARATOR) {
        return Err(cannot("it names a directory"));
    }
    let path = std::path::absolute(out).map_err(|error| cannot(&error.to_string()))?;
    if path.is_dir() {
        return Err(cannot("it is a directory"));
    }
    match path.parent() {
        Some(dir) if dir.is_dir() => Ok(path),
        _ => Err(cannot("its directory is not there")),
    }
}

/// Writes `bytes` to `path` whole: to a file beside it first, which then takes its name, so that the file is never
/// seen half written, and one there already is replaced only by a whole picture.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let beside = path.with_file_name(format!(".{name}.{}.part", std::process::id()));
    let written = fs::write(&beside, bytes).and_then(|()| fs::rename(&beside, path));
    if written.is_err() {
        // INTENTIONAL: the file beside may never have been made; then there is nothing to clear away.
        let _ = fs::remove_file(&beside);
    }
    written.map_err(|error| {
        Failure::new(
            Code::Io,
            format!(
                "could not write the snapshot to {}: {error}",
                path.display()
            ),
            "check that the directory can be written to, then ask again: the canvas keeps no copy",
        )
    })
}

/// `canvas layout set`: the layout read from a file or stdin, its shape checked here, or with `--default` none,
/// for the session that `--session` or `CANVAS_SESSION` names, and the canvas's answer as it came.
fn layout(takes: &Takes, words: &Words, env: &Env) -> Result<Reply, Failure> {
    let board = id("board", words.argument(0))?;
    let layout = match (
        words.value("file"),
        words.flag("stdin"),
        words.flag("default"),
    ) {
        (Some(path), false, false) => content::layout(Some(path), env)?,
        (None, true, false) => content::layout(None, env)?,
        (None, false, true) => None,
        (None, false, false) => {
            return Err(refused(
                takes,
                "`layout set` needs the layout: --file <path> or --stdin, or --default for one column"
                    .to_owned(),
            ));
        }
        _ => {
            return Err(refused(
                takes,
                "`layout set` takes one of --file, --stdin and --default".to_owned(),
            ));
        }
    };
    let session = session(words, env)?;
    let socket = socket_path(|name| env.var(name))?;
    ask(
        &socket,
        &Call::new(session, Request::LayoutSet { board, layout }),
    )
}

/// A state command, for the session that `--session` or `CANVAS_SESSION` names, with the canvas's answer as it came:
/// `state get` asks for the values of a board's state, every one or those named; `state set` sets values, given as
/// NAME=VALUE words, each read as the type of its name, which the canvas is asked for first ([`typed`]), or as a JSON
/// object read from a file or stdin and sent as typed ([`document::read_values`]). A command line the request cannot
/// be made from is refused before any call, and so is a value that does not read as its name's type.
fn state(on: OnState, takes: &Takes, words: &Words, env: &Env) -> Result<Reply, Failure> {
    let board = id("board", words.argument(0))?;
    let given = words.arguments_from(1);
    let session = session(words, env)?;
    let request = match on {
        OnState::Get => Request::StateGet {
            board,
            names: given
                .iter()
                .map(|word| id("name", word))
                .collect::<Result<_, _>>()?,
        },
        OnState::Set => {
            let from = match (given.is_empty(), words.value("file"), words.flag("stdin")) {
                (false, None, false) => None,
                (true, Some(path), false) => Some(Some(path)),
                (true, None, true) => Some(None),
                (true, None, false) => {
                    return Err(refused(
                        takes,
                        "`state set` needs the values: NAME=VALUE words, --file <path>, or --stdin"
                            .to_owned(),
                    ));
                }
                _ => {
                    return Err(refused(
                        takes,
                        "`state set` takes one of NAME=VALUE words, --file and --stdin".to_owned(),
                    ));
                }
            };
            let named = match from {
                None => named_values(takes, given)?,
                Some(_) => Vec::new(),
            };
            // Nothing is read or asked without a session, which the canvas would refuse the values for.
            let set = Request::StateSet {
                board: board.clone(),
                values: State::new(),
            };
            Call::new(session.clone(), set).require_session()?;
            let socket = socket_path(|name| env.var(name))?;
            let values = match from {
                Some(path) => document::read_values(path, env)?,
                None => {
                    let types = Request::StateGet {
                        board: board.clone(),
                        names: named.iter().map(|(name, _)| name.clone()).collect(),
                    };
                    let reply = ask(&socket, &Call::new(session.clone(), types))?;
                    let Answer::Done(result) = &reply.answer else {
                        return Ok(reply);
                    };
                    let read: StateRead =
                        serde_json::from_value(result.clone()).map_err(|error| {
                            Failure::new(
                                Code::Internal,
                                format!("the canvas's answer to `state_get` does not read: {error}"),
                                "this is a bug in the canvas or in this command line: report it with the command",
                            )
                        })?;
                    typed(named, &read.state)?
                }
            };
            return ask(
                &socket,
                &Call::new(session, Request::StateSet { board, values }),
            );
        }
    };
    let socket = socket_path(|name| env.var(name))?;
    ask(&socket, &Call::new(session, request))
}

/// The NAME=VALUE words of a `state set`, each name an id given once, with its value's word as written: everything
/// after the first `=`.
fn named_values(takes: &Takes, words: &[String]) -> Result<Vec<(Id, String)>, Failure> {
    let mut named: Vec<(Id, String)> = Vec::with_capacity(words.len());
    for word in words {
        let Some((name, value)) = word.split_once('=') else {
            return Err(refused(
                takes,
                format!("`{word}` gives no value: write each as NAME=VALUE, such as bpm=120"),
            ));
        };
        let name = id("name", name)?;
        if named.iter().any(|(given, _)| *given == name) {
            return Err(refused(takes, format!("`{name}` is given twice")));
        }
        named.push((name, value.to_owned()));
    }
    Ok(named)
}

/// Each NAME=VALUE word's value read as the type of its name, as `declared`, the board's values now, have it: a
/// number as a finite number, true or false as `true` or `false`, and text as written. A value that does not read as
/// its type, or past its caps, is refused before it is sent, with its name and its type.
fn typed(named: Vec<(Id, String)>, declared: &State) -> Result<State, Failure> {
    let mut values = State::new();
    for (name, word) in named {
        let Some(now) = declared.get(&name) else {
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "the canvas's answer to `state_get` lacks `{name}`, which it was asked for"
                ),
                "this is a bug in the canvas or in this command line: report it with the command",
            ));
        };
        let not_of_type = |wanted: &str| {
            Failure::new(
                Code::BadArguments,
                format!(
                    "`{name}` is {}, and `{word}` is not",
                    now.type_of().a_value()
                ),
                format!(
                    "write {wanted}: a name keeps the type of the starting value its document declares, and `canvas \
                     state get` prints the values with their types"
                ),
            )
        };
        let value = match now.type_of() {
            StateType::Number => word
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(StateValue::Number)
                .ok_or_else(|| not_of_type("a number such as 120 or 0.5"))?,
            StateType::Bool => match word.as_str() {
                "true" => StateValue::Bool(true),
                "false" => StateValue::Bool(false),
                _ => return Err(not_of_type("true or false")),
            },
            StateType::Text => StateValue::Text(word.clone()),
        };
        value.check(name.as_str())?;
        values.insert(name, value);
    }
    Ok(values)
}

/// The agent session a board command acts for: `--session`, or else a `CANVAS_SESSION` that is set, or none,
/// which the canvas refuses for a request that needs one.
fn session(words: &Words, env: &Env) -> Result<Option<Id>, Failure> {
    let named = match words.value(SESSION) {
        Some(name) => Some(name.to_owned()),
        None => env
            .var("CANVAS_SESSION")
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty()),
    };
    named.map(|name| id("session", &name)).transpose()
}

/// The commands this build has, with what each does: every one, or those whose name begins with the words `named`,
/// such as `board` or `board new`.
fn help(named: &[&str]) -> Answer {
    let commands: Vec<Value> = COMMANDS
        .iter()
        .filter(|command| {
            let name: Vec<&str> = command.takes.name.split(' ').collect();
            named.len() <= name.len() && named.iter().zip(&name).all(|(word, part)| word == part)
        })
        .map(|command| {
            json!({
                "name": command.takes.name,
                "usage": command.takes.usage,
                "does": command.does,
                "example": command.example,
            })
        })
        .collect();
    if commands.is_empty() {
        return Answer::Failed(Failure::new(
            Code::UnknownCommand,
            format!("this canvas has no command `{}`", named.join(" ")),
            "run `canvas help` for the commands it has",
        ));
    }
    Answer::Done(json!({
        "program": "canvas",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": PROTOCOL_VERSION,
        "session": "a board command acts for the agent session that --session or CANVAS_SESSION names",
        "commands": commands,
    }))
}

#[cfg(test)]
mod tests {
    use symbios_canvas_protocol::describe;

    use super::*;
    use crate::client::tests::{TestDir, stand_in};
    use crate::known::tests::{canvas_by_command, described, lesser};

    fn args(line: &[&str]) -> Vec<String> {
        line.iter().map(|word| (*word).to_owned()).collect()
    }

    fn failure(output: &Output) -> &Failure {
        match output.answer() {
            Answer::Failed(failure) => failure,
            Answer::Done(result) => panic!("done: {result}"),
        }
    }

    #[test]
    fn help_and_no_command_both_list_every_command() {
        for line in [args(&[]), args(&["help"]), args(&["--help"]), args(&["-h"])] {
            let output = run(&line, &Env::default());
            let Answer::Done(result) = output.answer() else {
                panic!("{line:?} did not answer with the help");
            };
            assert_eq!(result["program"], "canvas");
            assert_eq!(result["protocol"], PROTOCOL_VERSION);
            let names: Vec<&str> = result["commands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|command| command["name"].as_str().unwrap())
                .collect();
            assert_eq!(
                names,
                [
                    "help",
                    "start",
                    "status",
                    "stop",
                    "restart",
                    "show",
                    "board new",
                    "board apply",
                    "board patch",
                    "board list",
                    "board get",
                    "board remove",
                    "board show",
                    "item put",
                    "item remove",
                    "layout set",
                    "state get",
                    "state set",
                    "content put",
                    "content has",
                    "snapshot",
                    "kinds"
                ]
            );
        }
    }

    #[test]
    fn a_group_without_one_of_its_commands_names_the_ones_it_has() {
        for (line, says) in [
            (
                &["board"][..],
                "`board` needs one of: new, apply, patch, list, get, remove, show",
            ),
            (&["board", "frob"][..], "no command `board frob`"),
        ] {
            let output = run(&args(line), &Env::default());
            let failure = failure(&output);
            assert_eq!(failure.code, Code::UnknownCommand, "{line:?}");
            assert!(failure.message.contains(says), "{}", failure.message);
            assert!(
                failure.hint.contains("new, apply, patch, list"),
                "{}",
                failure.hint
            );
        }
    }

    #[test]
    fn a_board_command_sends_its_request_for_the_session_and_prints_the_answer_as_it_came() {
        let dir = TestDir::new("board-new");
        let socket = dir.join("c.sock");
        let line = r#"{"ok": true, "result": {"board": "plan", "revision": 1, "created": true}}"#;
        let canvas = stand_in(&socket, line);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s9".into()),
            ],
            None,
        );

        let output = run(
            &args(&[
                "board",
                "new",
                "plan",
                "--title",
                "The plan",
                "--session",
                "s1",
            ]),
            &env,
        );

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {"command": "board_new", "board": "plan", "title": "The plan"}}),
            "--session wins over CANVAS_SESSION"
        );
        assert_eq!(output.line().unwrap(), line);
    }

    #[test]
    fn board_apply_sends_only_what_the_store_lacks_and_then_the_board_in_one_call() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = TestDir::new("board-apply");
        let socket = dir.join("c.sock");
        let figure = dir.join("figure.png");
        let bytes = b"\x89PNG\r\n\x1a\nthe figure";
        std::fs::write(&figure, bytes).unwrap();
        let document = dir.join("review.json");
        std::fs::write(
            &document,
            format!(
                r#"{{"title": "Review", "items": [{{"id": "fig", "content": {{"kind": "image", "file": "{}"}}}}, {{"id": "note", "content": {{"kind": "text", "text": "hi"}}}}]}}"#,
                figure.display()
            ),
        )
        .unwrap();
        let hash = ContentHash::of(bytes).to_string();
        let asked = Arc::new(AtomicUsize::new(0));
        let answers_hash = hash.clone();
        // The store lacks the figure the first time it is asked, and holds it from then on.
        let canvas = canvas_by_command(&socket, 5, move |call| {
            let result = match call["request"]["command"].as_str().unwrap() {
                "content_has" if asked.fetch_add(1, Ordering::SeqCst) == 0 => {
                    json!({"lacking": [answers_hash]})
                }
                "content_has" => json!({"lacking": []}),
                "content_put" => json!({"hash": answers_hash, "size": 18}),
                "board_apply" => {
                    json!({"board": "review", "revision": 1, "created": true, "changed": true})
                }
                other => panic!("the command line sent `{other}`"),
            };
            json!({"ok": true, "result": result}).to_string()
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let line = args(&[
            "board",
            "apply",
            "review",
            "--file",
            document.to_str().unwrap(),
        ]);

        let first = run(&line, &env);
        let again = run(&line, &env);

        let calls = canvas.join().unwrap();
        let commands: Vec<&str> = calls
            .iter()
            .map(|call| call["request"]["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            [
                "content_has",
                "content_put",
                "board_apply",
                "content_has",
                "board_apply"
            ],
            "the figure travels once"
        );
        assert!(first.is_ok() && again.is_ok());
        assert_eq!(calls[0]["request"]["hashes"], json!([hash]));
        assert_eq!(calls[0].get("session"), None, "the store is no session's");
        let put: Bytes = serde_json::from_value(calls[1]["request"]["bytes"].clone()).unwrap();
        assert_eq!(put.as_slice(), bytes);
        assert_eq!(
            calls[2],
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {
                "command": "board_apply",
                "board": "review",
                "title": "Review",
                "items": [
                    {"id": "fig", "content": {"kind": "image", "hash": hash}},
                    {"id": "note", "content": {"kind": "text", "text": "hi"}}
                ]
            }})
        );
        assert_eq!(calls[4], calls[2], "the same call again");
    }

    #[test]
    fn a_document_with_problems_sends_nothing_and_says_each_with_its_place() {
        let dir = TestDir::new("board-apply-problems");
        let document = dir.join("review.json");
        std::fs::write(
            &document,
            r#"{"items": [{"id": "fig", "content": {"kind": "image", "file": "/no/such/figure.png"}}]}"#,
        )
        .unwrap();
        // No canvas listens: a document with problems is refused before any call.
        let env = Env::new(
            [
                ("CANVAS_SOCKET", dir.join("nobody.sock").into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );

        let output = run(
            &args(&[
                "board",
                "apply",
                "review",
                "--file",
                document.to_str().unwrap(),
            ]),
            &env,
        );

        let failure = failure(&output);
        assert_eq!(failure.code, Code::BadDocument);
        assert_eq!(
            (failure.problems[0].at.as_str(), failure.problems[0].code),
            ("items[0]", Code::Io)
        );
        assert!(
            failure.message.contains("/no/such/figure.png"),
            "{}",
            failure.message
        );
    }

    #[test]
    fn a_document_without_a_session_sends_nothing_and_is_refused_as_the_canvas_refuses_it() {
        let dir = TestDir::new("board-apply-session");
        let figure = dir.join("figure.png");
        std::fs::write(&figure, b"\x89PNG\r\n\x1a\nnot really").unwrap();
        let document = dir.join("review.json");
        std::fs::write(
            &document,
            format!(
                r#"{{"items": [{{"id": "fig", "content": {{"kind": "image", "file": "{}"}}}}]}}"#,
                figure.display()
            ),
        )
        .unwrap();
        // No canvas listens, and no session is named: the file is never sent, nor the board.
        let env = Env::new(
            [("CANVAS_SOCKET", dir.join("nobody.sock").into_os_string())],
            None,
        );

        let output = run(
            &args(&[
                "board",
                "apply",
                "review",
                "--file",
                document.to_str().unwrap(),
            ]),
            &env,
        );

        let failure = failure(&output);
        assert_eq!(
            (failure.code, failure.message.as_str()),
            (
                Code::SessionRequired,
                "`board_apply` needs a session, and the request names none"
            )
        );
    }

    #[test]
    fn board_patch_sends_only_what_the_store_lacks_and_then_the_patch_in_one_call() {
        let dir = TestDir::new("board-patch");
        let socket = dir.join("c.sock");
        let figure = dir.join("next.png");
        let bytes = b"\x89PNG\r\n\x1a\nthe next figure";
        std::fs::write(&figure, bytes).unwrap();
        let hash = ContentHash::of(bytes).to_string();
        let with_file = dir.join("patch.json");
        std::fs::write(
            &with_file,
            format!(
                r#"[{{"put": {{"id": "next", "content": {{"kind": "image", "file": "{}"}}}}}}, {{"set": {{"item": "after", "caption": "0.26.3"}}}}]"#,
                figure.display()
            ),
        )
        .unwrap();
        // The request's own shape, without its command and board, reads too.
        let caption = dir.join("caption.json");
        std::fs::write(
            &caption,
            r#"{"changes": [{"set": {"item": "after", "caption": "0.26.4"}}]}"#,
        )
        .unwrap();
        let answers_hash = hash.clone();
        let canvas = canvas_by_command(&socket, 4, move |call| {
            let result = match call["request"]["command"].as_str().unwrap() {
                "content_has" => json!({"lacking": [answers_hash]}),
                "content_put" => json!({"hash": answers_hash, "size": 23}),
                "board_patch" => json!({"board": "review", "revision": 2, "changed": true}),
                other => panic!("the command line sent `{other}`"),
            };
            json!({"ok": true, "result": result}).to_string()
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let patch = |file: &std::path::Path| {
            run(
                &args(&["board", "patch", "review", "--file", file.to_str().unwrap()]),
                &env,
            )
        };

        let first = patch(&with_file);
        let second = patch(&caption);

        let calls = canvas.join().unwrap();
        let commands: Vec<&str> = calls
            .iter()
            .map(|call| call["request"]["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            ["content_has", "content_put", "board_patch", "board_patch"],
            "a patch that names no file is one call"
        );
        assert!(first.is_ok() && second.is_ok());
        assert_eq!(
            calls[2],
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {
                "command": "board_patch",
                "board": "review",
                "changes": [
                    {"put": {"id": "next", "content": {"kind": "image", "hash": hash}}},
                    {"set": {"item": "after", "caption": "0.26.3"}}
                ]
            }})
        );
        assert_eq!(
            calls[3]["request"]["changes"],
            json!([{"set": {"item": "after", "caption": "0.26.4"}}])
        );
    }

    #[test]
    fn a_patch_with_problems_or_without_a_session_sends_nothing() {
        let dir = TestDir::new("board-patch-refused");
        let with_problems = dir.join("problems.json");
        std::fs::write(
            &with_problems,
            r#"[{"put": {"id": "fig", "content": {"kind": "image", "file": "/no/such/figure.png"}}}, {"set": {"item": "fig"}}]"#,
        )
        .unwrap();
        let fine = dir.join("fine.json");
        std::fs::write(&fine, r#"[{"remove": "fig"}]"#).unwrap();
        // No canvas listens: each is refused before any call.
        let socket = dir.join("nobody.sock").into_os_string();
        let session = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let none = Env::new([("CANVAS_SOCKET", socket)], None);
        let patch = |file: &std::path::Path, env: &Env| {
            run(
                &args(&["board", "patch", "review", "--file", file.to_str().unwrap()]),
                env,
            )
        };

        let problems = patch(&with_problems, &session);
        let sessionless = patch(&fine, &none);
        let by_hash = run(
            &args(&["board", "patch", "review", "--hash", "x"]),
            &session,
        );

        let problems = failure(&problems);
        assert_eq!(problems.code, Code::BadDocument);
        let found: Vec<(&str, Code)> = problems
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect();
        assert_eq!(
            found,
            [("changes[0]", Code::Io), ("changes[1]", Code::BadDocument)]
        );
        assert!(
            problems.message.starts_with("the patch has 2 problems"),
            "{}",
            problems.message
        );
        assert_eq!(
            (
                failure(&sessionless).code,
                failure(&sessionless).message.as_str()
            ),
            (
                Code::SessionRequired,
                "`board_patch` needs a session, and the request names none"
            )
        );
        assert_eq!(failure(&by_hash).code, Code::BadArguments);
    }

    #[test]
    fn the_session_comes_from_canvas_session_when_no_option_names_one() {
        let dir = TestDir::new("board-list");
        let socket = dir.join("c.sock");
        let canvas = stand_in(&socket, r#"{"ok": true, "result": {"boards": []}}"#);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s2".into()),
            ],
            None,
        );

        let output = run(&args(&["board", "list"]), &env);

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(sent["session"], "s2");
        assert_eq!(sent["request"], json!({"command": "board_list"}));
        assert!(output.is_ok());
    }

    #[test]
    fn every_sessions_boards_are_listed_whatever_canvas_session_holds() {
        let dir = TestDir::new("board-list-all");
        let socket = dir.join("c.sock");
        let canvas = stand_in(&socket, r#"{"ok": true, "result": {"boards": []}}"#);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "a/b".into()),
            ],
            None,
        );

        let output = run(&args(&["board", "list", "--all"]), &env);

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(sent.get("session"), None);
        assert_eq!(
            sent["request"],
            json!({"command": "board_list", "all": true})
        );
        assert!(output.is_ok());
    }

    #[test]
    fn help_after_a_command_or_a_name_after_help_prints_only_those_commands() {
        let names = |line: &[&str]| -> Vec<String> {
            let output = run(&args(line), &Env::default());
            let Answer::Done(result) = output.answer() else {
                panic!("{line:?}: {:?}", output.answer());
            };
            result["commands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|command| command["name"].as_str().unwrap().to_owned())
                .collect()
        };

        assert_eq!(names(&["board", "new", "-h"]), ["board new"]);
        assert_eq!(
            names(&["board", "get", "plan", "--revision", "3", "--help"]),
            ["board get"]
        );
        assert_eq!(names(&["help", "board", "list"]), ["board list"]);
        assert_eq!(names(&["help", "board"]).len(), 7);
        assert_eq!(names(&["help", "--help"]).len(), COMMANDS.len());
        // Input in the person's place is for tests, which send it with this crate's client: no command sends it.
        let help = run(&args(&["help"]), &Env::default());
        let help = help.line().unwrap();
        assert!(
            !help.contains("stand_in") && !help.contains("stand-in"),
            "{help}"
        );

        let output = run(&args(&["help", "draw"]), &Env::default());
        let failure = failure(&output);
        assert_eq!(failure.code, Code::UnknownCommand);
        assert!(failure.message.contains("`draw`"), "{}", failure.message);
    }

    #[test]
    fn a_word_that_is_not_utf8_is_refused_with_one_json_object() {
        use std::os::unix::ffi::OsStringExt as _;

        let line = ["board", "new", "plan", "--title"]
            .map(OsString::from)
            .into_iter()
            .chain([OsString::from_vec(b"a\xff".to_vec())]);

        let output = run_os(line, &Env::default());

        let failure = failure(&output);
        assert_eq!(failure.code, Code::BadArguments);
        assert!(
            failure
                .message
                .starts_with("word 5 of the command line is not UTF-8"),
            "{}",
            failure.message
        );
        let printed: Value = serde_json::from_str(&output.line().unwrap()).unwrap();
        assert_eq!(printed["ok"], false);
    }

    #[test]
    fn a_board_command_line_that_makes_no_request_is_refused_before_any_call() {
        // No canvas: a call would fail with `not_running`.
        let dir = TestDir::new("board-refused");
        let env = Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None);
        for (line, code, says) in [
            (
                &["board", "new", "plan"][..],
                Code::BadArguments,
                "needs --title",
            ),
            (
                &["board", "get", "plan", "--revision", "x"][..],
                Code::BadArguments,
                "not `x`",
            ),
            (
                &["board", "get", "plan", "--revision", "+3"][..],
                Code::BadArguments,
                "not `+3`",
            ),
            (
                &["board", "list", "--all", "--session", "a/b"][..],
                Code::BadId,
                "the session `a/b`",
            ),
            (
                &["board", "show", "fig.png"][..],
                Code::BadId,
                "the board `fig.png`",
            ),
            (
                &["board", "show", "plan", "--session", "a/b"][..],
                Code::BadId,
                "the session `a/b`",
            ),
            (
                &["board", "remove"][..],
                Code::BadArguments,
                "needs <board>",
            ),
        ] {
            let output = run(&args(line), &env);
            let failure = failure(&output);
            assert_eq!(failure.code, code, "{line:?}");
            assert!(
                failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
        }
    }

    #[test]
    fn item_put_sends_the_content_it_read_and_prints_the_answer_as_it_came() {
        let dir = TestDir::new("item-put");
        let socket = dir.join("c.sock");
        let line = r#"{"ok": true, "result": {"board": "plan", "item": "intro", "revision": 2, "replaced": false}}"#;
        let canvas = stand_in(&socket, line);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        )
        .with_input(&b"# Two ways"[..]);

        let output = run(
            &args(&[
                "item",
                "put",
                "plan",
                "intro",
                "--kind",
                "markdown",
                "--stdin",
                "--title",
                "Two ways to go",
            ]),
            &env,
        );

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {"command": "item_put", "board": "plan",
                "item": {"id": "intro", "title": "Two ways to go", "content": {"kind": "markdown", "markdown": "# Two ways"}}}})
        );
        assert_eq!(output.line().unwrap(), line);
    }

    #[test]
    fn an_item_command_line_that_makes_no_request_is_refused_before_any_call() {
        // No canvas: a call would fail with `not_running`.
        let dir = TestDir::new("item-refused");
        let env = Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None);
        let long = "w".repeat(symbios_canvas_protocol::MAX_LABEL_BYTES + 1);
        for (line, code, says) in [
            (
                &[
                    "item",
                    "put",
                    "plan",
                    "intro",
                    "--kind",
                    "text",
                    "--stdin",
                    "--caption",
                    long.as_str(),
                ][..],
                Code::TooLarge,
                "the caption holds",
            ),
            (
                &["board", "new", "plan", "--title", long.as_str()][..],
                Code::TooLarge,
                "the title holds",
            ),
            (
                &["item", "put", "plan", "intro", "--stdin"][..],
                Code::BadArguments,
                "needs --kind",
            ),
            (
                &["item", "put", "plan", "intro", "--kind", "text"][..],
                Code::BadArguments,
                "needs its content",
            ),
            (
                &[
                    "item", "put", "plan", "intro", "--kind", "text", "--stdin", "--file", "x",
                ][..],
                Code::BadArguments,
                "was given more",
            ),
            (
                &[
                    "item",
                    "put",
                    "plan",
                    "intro",
                    "--kind",
                    "text",
                    "--stdin",
                    "--hash",
                    "4a7d1ed414474e40c3b2a19f0e5d6c7b",
                ][..],
                Code::BadArguments,
                "one of --file, --stdin and --hash",
            ),
            (
                &[
                    "item", "put", "plan", "intro", "--kind", "text", "--hash", "5e1f",
                ][..],
                Code::BadArguments,
                "`5e1f` is not a hash",
            ),
            (
                &[
                    "item",
                    "put",
                    "plan",
                    "intro",
                    "--kind",
                    "text",
                    "--alt",
                    "a",
                    "--hash",
                    "4a7d1ed414474e40c3b2a19f0e5d6c7b",
                ][..],
                Code::BadArguments,
                "`--alt` is for an image",
            ),
            (
                &["content", "put", "--stdin"][..],
                Code::BadArguments,
                "`content put` needs --kind",
            ),
            (
                &["content", "put", "--kind", "text"][..],
                Code::BadArguments,
                "needs its content: --file <path>, or --stdin",
            ),
            (
                &["content", "put", "--kind", "image", "--stdin"][..],
                Code::BadContent,
                "neither a PNG nor a JPEG",
            ),
            (
                &["content", "has"][..],
                Code::BadArguments,
                "needs <hash>...",
            ),
            (
                &["content", "has", "4a7d1ed414474e40c3b2a19f0e5d6c7b", "../x"][..],
                Code::BadArguments,
                "`../x` is not a hash",
            ),
            (
                &["item", "put", "plan", "intro", "--kind", "chart", "--stdin"][..],
                Code::BadArguments,
                "no kind `chart`",
            ),
            (
                &["item", "put", "plan", "intro", "--kind", "image", "--stdin"][..],
                Code::BadContent,
                "neither a PNG nor a JPEG",
            ),
            (
                &[
                    "item", "put", "plan", "fig.png", "--kind", "text", "--stdin",
                ][..],
                Code::BadId,
                "the item `fig.png`",
            ),
            (
                &["item", "remove", "plan"][..],
                Code::BadArguments,
                "needs <item>",
            ),
        ] {
            let output = run(&args(line), &env);
            let failure = failure(&output);
            assert_eq!(failure.code, code, "{line:?}: {}", failure.message);
            assert!(
                failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
        }
    }

    /// A command line's words as a shell splits it: at spaces, outside double quotes.
    fn shell_words(line: &str) -> Vec<String> {
        let (mut words, mut word, mut quoted, mut begun) =
            (Vec::new(), String::new(), false, false);
        for character in line.chars() {
            match character {
                '"' => (quoted, begun) = (!quoted, true),
                ' ' if !quoted => {
                    if begun {
                        words.push(std::mem::take(&mut word));
                        begun = false;
                    }
                }
                _ => {
                    word.push(character);
                    begun = true;
                }
            }
        }
        assert!(!quoted, "a quote left open in `{line}`");
        if begun {
            words.push(word);
        }
        words
    }

    #[test]
    fn every_commands_example_reads_as_that_command_through_its_own_words() {
        assert_eq!(
            shell_words(r#"canvas board new plan --title "The plan""#),
            ["canvas", "board", "new", "plan", "--title", "The plan"]
        );
        for command in &COMMANDS {
            let words = shell_words(command.example);
            assert_eq!(words[0], "canvas", "{}", command.example);
            if command.runs == Runs::Help {
                // `canvas help` reads its words before any command does, and runs nothing but itself.
                assert!(
                    run(&words[1..], &Env::default()).is_ok(),
                    "{}",
                    command.example
                );
                continue;
            }
            let (found, rest) = find(&words[1..])
                .unwrap_or_else(|failure| panic!("{}: {failure:?}", command.example));
            assert_eq!(found.takes.name, command.takes.name, "{}", command.example);
            let read = Words::read(&found.takes, rest)
                .unwrap_or_else(|failure| panic!("{}: {failure:?}", command.example));
            assert!(!read.asks_help(), "{}", command.example);
        }

        let output = run(&args(&["help", "item", "put"]), &Env::default());
        let Answer::Done(result) = output.answer() else {
            panic!("{:?}", output.answer());
        };
        assert_eq!(
            result["commands"][0]["example"],
            "canvas item put plan intro --kind markdown --file intro.md --title \"Where we are\""
        );
    }

    #[test]
    fn kinds_prints_every_kind_from_the_protocol_crate_with_how_the_command_line_reads_it_without_a_canvas()
     {
        let output = run(&args(&["kinds"]), &Env::default());

        let Answer::Done(result) = output.answer() else {
            panic!("{:?}", output.answer());
        };
        assert_eq!(result["described_by"], "command line");
        assert!(
            result["note"]
                .as_str()
                .is_some_and(|note| note.contains("XDG_RUNTIME_DIR"))
        );
        assert_eq!(result.get("only_command_line_knows"), None);
        assert_eq!(result["build"], describe::BUILD);
        assert_eq!(result["command_line_build"], describe::BUILD);
        assert_eq!(result["protocol"], PROTOCOL_VERSION);
        assert_eq!(result["requests"], json!(describe::answered()));
        assert_eq!(result["layout"], json!(describe::layout_fields()));
        assert_eq!(result["apply"], json!(describe::apply_fields()));
        assert_eq!(result["changes"], json!(describe::change_fields()));
        assert_eq!(result["values"], json!(describe::value_types()));
        assert_eq!(result["limits"], json!(describe::limits()));
        let item: Vec<&str> = result["item"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field["name"].as_str().unwrap())
            .collect();
        assert_eq!(item, ["id", "title", "caption", "content"]);
        let kinds = result["kinds"].as_array().unwrap();
        let names: Vec<&str> = kinds
            .iter()
            .map(|kind| kind["kind"].as_str().unwrap())
            .collect();
        assert_eq!(names, Content::KINDS);
        for (kind, info) in kinds.iter().zip(describe::kinds()) {
            assert_eq!(kind["shows"], info.shows.as_str());
            assert_eq!(kind["since"], info.since.as_str());
            assert_eq!(kind["fields"], json!(info.fields));
            assert_eq!(kind["limits"], json!(info.limits));
            let from = kind["from"].as_str().unwrap_or_default();
            if symbios_canvas_protocol::Control::KINDS.contains(&info.kind.as_str()) {
                // Only a document or a patch puts a control: no file holds one, and `canvas item put` puts none.
                assert!(
                    from.contains("canvas board apply") && !from.contains("--hash"),
                    "{kind}"
                );
                assert_eq!(kind.get("options"), None, "{kind}");
            } else {
                assert!(from.contains("--hash"), "{kind}");
                assert_eq!(kind["options"][0], "--title");
            }
        }
        assert_eq!(
            kinds[2]["options"],
            json!(["--title", "--caption", "--alt"])
        );
    }

    /// The answer `canvas kinds` gives in `env`.
    fn kinds(env: &Env) -> Value {
        match run(&args(&["kinds"]), env).answer() {
            Answer::Done(result) => result.clone(),
            Answer::Failed(failure) => panic!("{failure:?}"),
        }
    }

    #[test]
    fn kinds_prints_the_running_canvass_description_and_what_only_the_command_line_knows() {
        let dir = TestDir::new("kinds-canvas");
        let socket = dir.join("c.sock");
        let lesser_line = described(&lesser());
        let canvas = canvas_by_command(&socket, 1, move |_| lesser_line.clone());

        let result = kinds(&Env::new([("CANVAS_SOCKET", &socket)], None));

        let calls = canvas.join().unwrap();
        assert_eq!(calls[0]["request"], json!({"command": "describe"}));
        assert_eq!(result["described_by"], "canvas");
        assert_eq!(result["build"], "0.0.9");
        assert_eq!(result["command_line_build"], describe::BUILD);
        assert_eq!(result.get("note"), None);
        let names: Vec<&str> = result["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind["kind"].as_str().unwrap())
            .collect();
        let mut lesser_kinds = vec!["text", "markdown", "image"];
        lesser_kinds.extend(symbios_canvas_protocol::Control::KINDS);
        assert_eq!(names, lesser_kinds);
        // The command line's own reading of a kind is joined to the canvas's description of it.
        assert_eq!(
            result["kinds"][2]["options"],
            json!(["--title", "--caption", "--alt"])
        );
        let image_fields: Vec<&str> = result["kinds"][2]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field["name"].as_str().unwrap())
            .collect();
        assert_eq!(image_fields, ["image", "hash"], "as the canvas has them");
        assert_eq!(
            result["only_command_line_knows"],
            json!([
                "the request `board_show`",
                "the field `alt` of the kind `image`",
                "the kind `table`",
                "the layout's key `weight`"
            ])
        );
    }

    #[test]
    fn kinds_says_why_the_command_line_describes_itself() {
        let dir = TestDir::new("kinds-none");
        let none = kinds(&Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None));
        assert_eq!(none["described_by"], "command line");
        assert!(
            none["note"].as_str().unwrap().contains("canvas start"),
            "{none}"
        );

        let socket = dir.join("old.sock");
        let canvas = stand_in(
            &socket,
            r#"{"ok": false, "error": {"code": "bad_request", "message": "the canvas could not read the request: unknown variant `describe`", "hint": "h"}}"#,
        );
        let older = kinds(&Env::new([("CANVAS_SOCKET", &socket)], None));
        canvas.join().unwrap();
        assert_eq!(older["described_by"], "command line");
        let note = older["note"].as_str().unwrap();
        assert!(
            note.contains("before it")
                && note.contains("canvas restart")
                && note.contains("person's call"),
            "{note}"
        );
        assert_eq!(
            older["kinds"].as_array().unwrap().len(),
            Content::KINDS.len()
        );
    }

    #[test]
    fn a_kind_the_running_canvas_lacks_is_refused_with_the_fix_and_every_other_command_still_works()
    {
        let dir = TestDir::new("lesser");
        let socket = dir.join("c.sock");
        let lesser_line = described(&lesser());
        let fault = r#"{"ok": false, "error": {"code": "internal", "message": "a fault of its own", "hint": "h"}}"#;
        // A canvas that knows less than this command line: it refuses a table as a call it cannot read, as such a
        // canvas does, and answers every other call.
        let canvas = canvas_by_command(&socket, 8, move |call| {
            let request = &call["request"];
            match request["command"].as_str().unwrap_or_default() {
                "describe" => lesser_line.clone(),
                "item_put" if request["item"]["content"]["kind"] == "table" => {
                    r#"{"ok": false, "error": {"code": "bad_request", "message": "the canvas could not read the request: unknown variant `table`, expected one of `text`, `markdown`, `image`", "hint": "h"}}"#
                        .to_owned()
                }
                "item_put" => r#"{"ok": true, "result": {"board": "plan", "item": "intro", "revision": 2, "replaced": false}}"#.to_owned(),
                "board_list" => r#"{"ok": true, "result": {"boards": []}}"#.to_owned(),
                "board_new" => fault.to_owned(),
                "status" => r#"{"ok": true, "result": {"app": "0.0.9", "protocol": 1, "pid": 7}}"#.to_owned(),
                other => panic!("the stand-in was not asked `{other}`"),
            }
        });
        let env = |input: &'static [u8]| {
            Env::new(
                [
                    ("CANVAS_SOCKET", socket.clone().into_os_string()),
                    ("CANVAS_SESSION", "s1".into()),
                ],
                None,
            )
            .with_input(input)
        };

        let table = run(
            &args(&["item", "put", "plan", "times", "--kind", "table", "--stdin"]),
            &env(b"build,seconds\n0.26.2,41\n"),
        );
        let text = run(
            &args(&["item", "put", "plan", "intro", "--kind", "text", "--stdin"]),
            &env(b"Where we are"),
        );
        let listed = run(&args(&["board", "list"]), &env(b""));
        let refused = run(
            &args(&["board", "new", "plan", "--title", "The plan"]),
            &env(b""),
        );
        let status = run(&args(&["status"]), &env(b""));
        let described = kinds(&env(b""));

        let calls = canvas.join().unwrap();
        let older = failure(&table);
        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older.message.contains("build 0.0.9") && older.message.contains("the kind `table`"),
            "{}",
            older.message
        );
        assert!(older.hint.contains("`canvas restart`"), "{}", older.hint);
        assert!(text.is_ok() && listed.is_ok() && status.is_ok());
        // A refusal of a call that uses nothing the canvas lacks is printed as it came.
        assert_eq!(refused.line().unwrap(), fault);
        assert_eq!(described["described_by"], "canvas");
        let commands: Vec<&str> = calls
            .iter()
            .map(|call| call["request"]["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            [
                "item_put",
                "describe",
                "item_put",
                "board_list",
                "board_new",
                "describe",
                "status",
                "describe"
            ]
        );
    }

    #[test]
    fn an_unknown_command_fails_with_a_code_and_a_hint() {
        let output = run(&args(&["draw", "now"]), &Env::default());
        let failure = failure(&output);
        assert_eq!(failure.code, Code::UnknownCommand);
        assert!(failure.message.contains("`draw`"), "{}", failure.message);
        assert!(failure.hint.contains("canvas help"), "{}", failure.hint);
        assert!(!output.is_ok());
    }

    #[test]
    fn a_command_given_an_argument_it_does_not_take_says_how_to_run_it() {
        let output = run(&args(&["status", "--all"]), &Env::default());
        let failure = failure(&output);
        assert_eq!(failure.code, Code::BadArguments);
        assert!(failure.hint.contains("`canvas status`"), "{}", failure.hint);
    }

    #[test]
    fn status_prints_the_canvas_line_as_it_came() {
        let dir = TestDir::new("status");
        let socket = dir.join("c.sock");
        let line = r#"{"ok": true, "result": {"app": "0.1.0", "protocol": 1, "pid": 7, "colour": "teal"}}"#;
        let canvas = stand_in(&socket, line);
        let env = Env::new([("CANVAS_SOCKET", &socket)], None);

        let output = run(&args(&["status"]), &env);

        canvas.join().unwrap();
        assert!(output.is_ok());
        assert_eq!(output.line().unwrap(), line);
    }

    #[test]
    fn restart_prints_a_canvas_failure_as_it_came() {
        let dir = TestDir::new("restart-refused");
        let socket = dir.join("c.sock");
        let line = r#"{"ok": false, "error": {"code": "queue_full", "message": "m", "hint": "h", "retry": 3}}"#;
        let canvas = stand_in(&socket, line);
        let app = dir.join("app");
        std::fs::write(&app, b"").unwrap();
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone()),
                ("CANVAS_APP", app),
                ("XDG_STATE_HOME", dir.join("state")),
            ],
            None,
        );

        let output = run(&args(&["restart"]), &env);

        assert!(canvas.join().unwrap().contains("\"stop\""));
        assert!(!output.is_ok());
        assert_eq!(output.line().unwrap(), line);
    }

    #[test]
    fn status_refuses_a_canvas_of_another_protocol() {
        let dir = TestDir::new("status-v2");
        let socket = dir.join("c.sock");
        let canvas = stand_in(
            &socket,
            r#"{"ok": true, "result": {"app": "0.9.0", "protocol": 2}}"#,
        );
        let env = Env::new([("CANVAS_SOCKET", &socket)], None);

        let output = run(&args(&["status"]), &env);

        canvas.join().unwrap();
        assert_eq!(failure(&output).code, Code::ProtocolMismatch);
    }

    #[test]
    fn layout_set_sends_the_layout_it_reads_and_default_sends_none() {
        let dir = TestDir::new("layout-set");
        let line = r#"{"ok": true, "result": {"board": "plan", "revision": 4}}"#;
        let env = |socket: &std::path::Path| {
            Env::new(
                [
                    ("CANVAS_SOCKET", socket.as_os_str().to_owned()),
                    ("CANVAS_SESSION", "s1".into()),
                ],
                None,
            )
            .with_input(
                "\u{feff}{\"row\": [{\"item\": \"before\", \"weight\": 2}, {\"item\": \"after\"}]}"
                    .as_bytes(),
            )
        };
        let (read, default) = (dir.join("read.sock"), dir.join("default.sock"));

        let canvas = stand_in(&read, line);
        let output = run(&args(&["layout", "set", "plan", "--stdin"]), &env(&read));
        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        let canvas = stand_in(&default, line);
        let back = run(
            &args(&["layout", "set", "plan", "--default"]),
            &env(&default),
        );
        let sent_back: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();

        assert_eq!(output.line().unwrap(), line);
        assert_eq!(sent["session"], "s1");
        assert_eq!(
            sent["request"],
            json!({"command": "layout_set", "board": "plan", "layout": {"row": [{"item": "before", "weight": 2.0}, {"item": "after"}]}})
        );
        assert!(back.is_ok());
        assert_eq!(
            sent_back["request"],
            json!({"command": "layout_set", "board": "plan", "layout": null})
        );
    }

    #[test]
    fn layout_set_refuses_no_layout_two_of_them_and_one_that_does_not_read_before_any_call() {
        let dir = TestDir::new("layout-refused");
        // No canvas answers there: a call would fail as `not_running`.
        let env = Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None);
        let unknown_key = dir.join("grid.json");
        std::fs::write(&unknown_key, b"{\"grid\": []}").unwrap();
        let empty_row = dir.join("empty.json");
        std::fs::write(
            &empty_row,
            b"{\"column\": [{\"item\": \"a\"}, {\"row\": []}]}",
        )
        .unwrap();
        let missing = dir.join("missing.json");
        let path = |path: &std::path::Path| path.to_str().unwrap().to_owned();

        for (line, code) in [
            (vec!["layout", "set", "plan"], Code::BadArguments),
            (
                vec!["layout", "set", "plan", "--stdin", "--default"],
                Code::BadArguments,
            ),
            (
                vec!["layout", "set", "plan", "--file", &path(&unknown_key)],
                Code::BadLayout,
            ),
            (
                vec!["layout", "set", "plan", "--file", &path(&empty_row)],
                Code::BadLayout,
            ),
            (
                vec!["layout", "set", "plan", "--file", &path(&missing)],
                Code::Io,
            ),
        ] {
            let output = run(&args(&line), &env);
            assert_eq!(failure(&output).code, code, "{line:?}");
        }
    }

    #[test]
    fn every_command_but_start_and_restart_says_when_no_canvas_runs() {
        let dir = TestDir::new("none");
        let env = Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None);
        for command in ["status", "stop"] {
            let output = run(&args(&[command]), &env);
            assert_eq!(failure(&output).code, Code::NotRunning, "{command}");
        }
    }

    #[test]
    fn show_asks_for_the_board_in_the_same_call_as_its_change() {
        let dir = TestDir::new("board-show-flag");
        let socket = dir.join("c.sock");
        let document = dir.join("board.json");
        std::fs::write(&document, r#"{"title": "Review"}"#).unwrap();
        let patch = dir.join("patch.json");
        std::fs::write(&patch, r#"[{"title": "Review again"}]"#).unwrap();
        let canvas = canvas_by_command(&socket, 4, |call| {
            let result = match call["request"]["command"].as_str().unwrap() {
                "board_apply" => {
                    json!({"board": "review", "revision": 1, "created": true, "changed": true})
                }
                "board_patch" => json!({"board": "review", "revision": 2, "changed": true}),
                other => panic!("the command line sent `{other}`"),
            };
            json!({"ok": true, "result": result}).to_string()
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let (document, patch) = (document.to_str().unwrap(), patch.to_str().unwrap());

        for words in [
            &["board", "apply", "review", "--file", document, "--show"][..],
            &["board", "apply", "review", "--file", document],
            &["board", "patch", "review", "--show", "--file", patch],
            &["board", "patch", "review", "--file", patch],
        ] {
            assert!(run(&args(words), &env).is_ok(), "{words:?}");
        }

        let calls = canvas.join().unwrap();
        let shown: Vec<(&str, Option<bool>)> = calls
            .iter()
            .map(|call| {
                (
                    call["request"]["command"].as_str().unwrap(),
                    call["request"]["show"].as_bool(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("board_apply", Some(true)),
                ("board_apply", None),
                ("board_patch", Some(true)),
                ("board_patch", None),
            ]
        );
    }

    /// A canvas's answer to `snapshot`: a picture of 64x32 whose PNG is `png`, of revision 7.
    fn taken(png: &[u8]) -> String {
        serde_json::to_string(&Answer::done(SnapshotTaken {
            png: Bytes(png.to_vec()),
            width: 64,
            height: 32,
            revision: 7,
        }))
        .unwrap()
    }

    #[test]
    fn snapshot_after_a_change_is_a_call_of_its_own_whose_picture_the_answer_adds_and_a_refused_change_takes_none()
     {
        let dir = TestDir::new("board-snapshot-flag");
        let socket = dir.join("c.sock");
        let document = dir.join("board.json");
        std::fs::write(&document, r#"{"title": "Review"}"#).unwrap();
        let patch = dir.join("patch.json");
        std::fs::write(&patch, r#"[{"title": "Review again"}]"#).unwrap();
        let png = b"\x89PNG not really".to_vec();
        let canvas_png = png.clone();
        let canvas = canvas_by_command(&socket, 7, move |call| {
            let board = call["request"]["board"].as_str().unwrap();
            match (call["request"]["command"].as_str().unwrap(), board) {
                ("board_apply", "refused") => serde_json::to_string(&Answer::Failed(Failure::new(
                    Code::BadDocument,
                    "the document has 1 problem",
                    "fix each problem at its place",
                )))
                .unwrap(),
                ("board_apply", _) => json!({"ok": true, "result": {"board": board, "revision": 1, "created": true, "changed": true}}).to_string(),
                ("board_patch", _) => json!({"ok": true, "result": {"board": board, "revision": 2, "changed": true}}).to_string(),
                ("snapshot", "large") => serde_json::to_string(&Answer::Failed(Failure::new(
                    Code::TooLarge,
                    "the snapshot's PNG is 17000000 bytes, past the 16777216 an answer carries",
                    "ask for a smaller size",
                )))
                .unwrap(),
                ("snapshot", _) => taken(&canvas_png),
                (other, _) => panic!("the command line sent `{other}`"),
            }
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let (document, patch) = (document.to_str().unwrap(), patch.to_str().unwrap());
        let picture = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        let (applied, patched, refused, large) = (
            picture("applied.png"),
            picture("patched.png"),
            picture("refused.png"),
            picture("large.png"),
        );

        let apply = run(
            &args(&[
                "board",
                "apply",
                "review",
                "--file",
                document,
                "--snapshot",
                &applied,
            ]),
            &env,
        );
        let patch = run(
            &args(&[
                "board",
                "patch",
                "review",
                "--file",
                patch,
                "--snapshot",
                &patched,
                "--show",
            ]),
            &env,
        );
        let refusal = run(
            &args(&[
                "board",
                "apply",
                "refused",
                "--file",
                document,
                "--snapshot",
                &refused,
            ]),
            &env,
        );
        let too_large = run(
            &args(&[
                "board",
                "apply",
                "large",
                "--file",
                document,
                "--snapshot",
                &large,
            ]),
            &env,
        );

        let result = |output: &Output| match output.answer() {
            Answer::Done(result) => result.clone(),
            Answer::Failed(failure) => panic!("failed: {failure:?}"),
        };
        assert_eq!(result(&apply)["revision"], 1);
        assert_eq!(
            result(&apply)["snapshot"],
            json!({"ok": true, "result": {"path": applied, "width": 64, "height": 32, "revision": 7}})
        );
        assert_eq!(std::fs::read(&applied).unwrap(), png);
        assert_eq!(result(&patch)["revision"], 2);
        assert_eq!(
            result(&patch)["snapshot"]["result"]["path"],
            patched.as_str()
        );
        assert_eq!(std::fs::read(&patched).unwrap(), png);
        // A refused change takes no picture, and its refusal is printed as it came.
        assert_eq!(failure(&refusal).code, Code::BadDocument);
        assert!(matches!(refusal, Output::Passed(_)));
        assert!(!Path::new(&refused).exists());
        // A picture the canvas refuses leaves the change standing: the answer says both.
        assert!(too_large.is_ok());
        assert_eq!(result(&too_large)["changed"], true);
        assert_eq!(result(&too_large)["snapshot"]["ok"], false);
        assert_eq!(result(&too_large)["snapshot"]["error"]["code"], "too_large");
        assert!(!Path::new(&large).exists());

        let calls = canvas.join().unwrap();
        let sent: Vec<(&str, &str)> = calls
            .iter()
            .map(|call| {
                (
                    call["request"]["command"].as_str().unwrap(),
                    call["request"]["board"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            sent,
            [
                ("board_apply", "review"),
                ("snapshot", "review"),
                ("board_patch", "review"),
                ("snapshot", "review"),
                ("board_apply", "refused"),
                ("board_apply", "large"),
                ("snapshot", "large"),
            ]
        );
        assert_eq!(
            calls[2]["request"]["show"], true,
            "--show rides with the patch"
        );
        for call in calls
            .iter()
            .filter(|call| call["request"]["command"] == "snapshot")
        {
            assert_eq!(call["session"], "s1");
            assert_eq!(call["request"].as_object().unwrap().len(), 2, "{call}");
        }
    }

    #[test]
    fn a_picture_that_fails_after_the_change_says_why_as_canvas_snapshot_would_and_without_the_option_the_line_is_the_canvass()
     {
        let dir = TestDir::new("board-snapshot-fails");
        let socket = dir.join("c.sock");
        let document = dir.join("board.json");
        std::fs::write(&document, r#"{"title": "Review"}"#).unwrap();
        let patch = dir.join("patch.json");
        std::fs::write(&patch, r#"[{"title": "Review again"}]"#).unwrap();
        // A refusal with a code and a field this build does not know, as a canvas of a later build may give it.
        let busy = r#"{"ok": false, "error": {"code": "busy", "message": "drawing another picture", "hint": "ask again", "retry_ms": 200}}"#;
        // Answers with a key no canvas of this build gives, which a line made again would lose.
        let applied = r#"{"ok": true, "result": {"board": "plain", "revision": 1, "created": true, "changed": true}, "later": 1}"#;
        let patched = r#"{"ok": true, "result": {"board": "plain", "revision": 2, "changed": true}, "later": 2}"#;
        let vanish = dir.join("vanish.png");
        let in_the_way = vanish.clone();
        let canvas = canvas_by_command(&socket, 6, move |call| {
            let board = call["request"]["board"].as_str().unwrap();
            match (call["request"]["command"].as_str().unwrap(), board) {
                ("board_apply", "plain") => applied.to_owned(),
                ("board_patch", "plain") => patched.to_owned(),
                ("board_apply", _) => {
                    if board == "vanish" {
                        // A directory comes where the picture was to go, after the command line checked the path.
                        std::fs::create_dir(&in_the_way).unwrap();
                    }
                    json!({"ok": true, "result": {"board": board, "revision": 1, "created": true, "changed": true}}).to_string()
                }
                ("snapshot", "busy") => busy.to_owned(),
                ("snapshot", _) => taken(b"\x89PNG not really"),
                (other, _) => panic!("the command line sent `{other}`"),
            }
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let (document, patch) = (document.to_str().unwrap(), patch.to_str().unwrap());
        let refused = dir.join("busy.png");

        let busy_apply = run(
            &args(&[
                "board",
                "apply",
                "busy",
                "--file",
                document,
                "--snapshot",
                refused.to_str().unwrap(),
            ]),
            &env,
        );
        let vanish_apply = run(
            &args(&[
                "board",
                "apply",
                "vanish",
                "--file",
                document,
                "--snapshot",
                vanish.to_str().unwrap(),
            ]),
            &env,
        );
        let plain_apply = run(
            &args(&["board", "apply", "plain", "--file", document]),
            &env,
        );
        let plain_patch = run(&args(&["board", "patch", "plain", "--file", patch]), &env);

        // The canvas's refusal of the picture is what `canvas snapshot` prints for it: as it came, its code kept.
        let Answer::Done(made) = busy_apply.answer() else {
            panic!("the change failed: {busy_apply:?}");
        };
        assert_eq!(made["changed"], true, "{made}");
        assert_eq!(
            made["snapshot"],
            serde_json::from_str::<Value>(busy).unwrap()
        );
        assert!(!refused.exists());
        // A picture that came but could not be written says why, and leaves no part of itself beside the place.
        assert!(vanish_apply.is_ok());
        let Answer::Done(made) = vanish_apply.answer() else {
            panic!("the change failed: {vanish_apply:?}");
        };
        assert_eq!(made["snapshot"]["ok"], false, "{made}");
        assert_eq!(made["snapshot"]["error"]["code"], "io", "{made}");
        assert!(
            made["snapshot"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("could not write the snapshot"),
            "{made}"
        );
        assert!(vanish.is_dir());
        let parts: Vec<_> = std::fs::read_dir(&*dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".part"))
            .collect();
        assert!(parts.is_empty(), "{parts:?}");
        // Without --snapshot, the canvas's answer is printed as it came.
        assert!(matches!(plain_apply, Output::Passed(_)));
        assert_eq!(plain_apply.line().unwrap(), applied);
        assert!(matches!(plain_patch, Output::Passed(_)));
        assert_eq!(plain_patch.line().unwrap(), patched);

        let calls = canvas.join().unwrap();
        let sent: Vec<(&str, &str)> = calls
            .iter()
            .map(|call| {
                (
                    call["request"]["command"].as_str().unwrap(),
                    call["request"]["board"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            sent,
            [
                ("board_apply", "busy"),
                ("snapshot", "busy"),
                ("board_apply", "vanish"),
                ("snapshot", "vanish"),
                ("board_apply", "plain"),
                ("board_patch", "plain"),
            ]
        );
    }

    #[test]
    fn a_snapshot_path_no_file_can_be_written_to_is_refused_before_the_document_is_read_or_anything_sent()
     {
        let dir = TestDir::new("board-snapshot-refused");
        // No canvas listens, and the document is not there: the path is refused first.
        let env = Env::new(
            [
                ("CANVAS_SOCKET", dir.join("nobody.sock").into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let gone = dir.join("gone.json");
        let gone = gone.to_str().unwrap();
        let directory = dir.to_str().unwrap();
        let nowhere = dir.join("gone").join("look.png");
        let notes = dir.join("notes.md");
        std::fs::write(&notes, "# Notes").unwrap();
        for (line, says) in [
            (
                &[
                    "board",
                    "apply",
                    "plan",
                    "--file",
                    gone,
                    "--snapshot",
                    directory,
                ][..],
                "it is a directory",
            ),
            (
                &[
                    "board",
                    "patch",
                    "plan",
                    "--file",
                    gone,
                    "--snapshot",
                    nowhere.to_str().unwrap(),
                ][..],
                "its directory is not there",
            ),
            (
                &[
                    "show",
                    notes.to_str().unwrap(),
                    "--snapshot",
                    &format!("{directory}/"),
                ][..],
                "it names a directory",
            ),
        ] {
            let output = run(&args(line), &env);
            let failure = failure(&output);
            assert_eq!(failure.code, Code::Io, "{line:?}: {failure:?}");
            assert!(
                failure.message.contains("cannot write the snapshot")
                    && failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
        }
    }

    #[test]
    fn show_with_snapshot_adds_the_picture_of_the_board_to_what_it_says_each_file_became() {
        let dir = TestDir::new("show-snapshot");
        let socket = dir.join("c.sock");
        let notes = dir.join("notes.md");
        std::fs::write(&notes, "# Notes").unwrap();
        let look = dir.join("look.png");
        let png = b"\x89PNG not really".to_vec();
        let canvas_png = png.clone();
        let canvas = canvas_by_command(&socket, 3, move |call| {
            match call["request"]["command"].as_str().unwrap() {
                "content_has" => json!({"ok": true, "result": {"lacking": []}}).to_string(),
                "board_apply" => json!({"ok": true, "result": {"board": "show", "revision": 1, "created": true, "changed": true}}).to_string(),
                "snapshot" => taken(&canvas_png),
                other => panic!("the command line sent `{other}`"),
            }
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );

        let output = run(
            &args(&[
                "show",
                notes.to_str().unwrap(),
                "--snapshot",
                look.to_str().unwrap(),
            ]),
            &env,
        );

        let Answer::Done(result) = output.answer() else {
            panic!("not shown: {output:?}");
        };
        assert_eq!(result["files"][0]["item"], "notes", "{result}");
        assert_eq!(result["snapshot"]["ok"], true, "{result}");
        assert_eq!(result["snapshot"]["result"]["path"], look.to_str().unwrap());
        assert_eq!(std::fs::read(&look).unwrap(), png);
        let commands: Vec<String> = canvas
            .join()
            .unwrap()
            .iter()
            .map(|call| call["request"]["command"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(commands, ["content_has", "board_apply", "snapshot"]);
    }

    #[test]
    fn show_puts_both_files_on_the_board_show_in_one_call_and_says_what_each_became() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = TestDir::new("show");
        let socket = dir.join("c.sock");
        let notes = dir.join("notes.md");
        std::fs::write(&notes, "# Where we are").unwrap();
        let plot = dir.join("plot.png");
        let png = b"\x89PNG\r\n\x1a\nthe plot";
        std::fs::write(&plot, png).unwrap();
        let notes_hash = ContentHash::of(b"# Where we are").to_string();
        let plot_hash = ContentHash::of(png).to_string();
        let refusal = r#"{"ok": false, "error": {"code": "bad_document", "message": "the document has a problem, and nothing was changed: items[1]: the image does not decode", "hint": "h", "problems": [{"at": "items[1]", "item": "plot", "code": "bad_content", "message": "the image does not decode", "hint": "h"}]}}"#;
        let (asked, applied) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let lacking = json!([notes_hash, plot_hash]);
        // The store lacks both files the first time, and holds them from then on; the third board is refused, as a
        // canvas refuses an image it cannot decode.
        let canvas = canvas_by_command(&socket, 8, move |call| {
            let result = match call["request"]["command"].as_str().unwrap() {
                "content_has" if asked.fetch_add(1, Ordering::SeqCst) == 0 => {
                    json!({"lacking": lacking})
                }
                "content_has" => json!({"lacking": []}),
                "content_put" => json!({"hash": "", "size": 0}),
                "board_apply" => match applied.fetch_add(1, Ordering::SeqCst) {
                    0 => json!({"board": "show", "revision": 1, "created": true, "changed": true}),
                    1 => {
                        json!({"board": "show", "revision": 1, "created": false, "changed": false})
                    }
                    _ => return refusal.to_owned(),
                },
                other => panic!("the command line sent `{other}`"),
            };
            json!({"ok": true, "result": result}).to_string()
        });
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone().into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let (notes, plot) = (notes.to_str().unwrap(), plot.to_str().unwrap());

        let first = run(&args(&["show", notes, plot]), &env);
        let again = run(&args(&["show", notes, plot]), &env);
        let refused = run(
            &args(&[
                "show",
                notes,
                plot,
                "--board",
                "review",
                "--title",
                "The review",
            ]),
            &env,
        );

        let calls = canvas.join().unwrap();
        let commands: Vec<&str> = calls
            .iter()
            .map(|call| call["request"]["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            [
                "content_has",
                "content_put",
                "content_put",
                "board_apply",
                "content_has",
                "board_apply",
                "content_has",
                "board_apply"
            ],
            "each file travels once"
        );
        assert_eq!(
            calls[3],
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {
                "command": "board_apply",
                "board": "show",
                "items": [
                    {"id": "notes", "title": "notes.md", "content": {"kind": "markdown", "hash": notes_hash}},
                    {"id": "plot", "title": "plot.png", "content": {"kind": "image", "hash": plot_hash}}
                ],
                "show": true
            }})
        );
        assert_eq!(calls[5], calls[3], "the same call again");
        assert_eq!(
            (&calls[7]["request"]["board"], &calls[7]["request"]["title"]),
            (&json!("review"), &json!("The review"))
        );
        let files = json!([
            {"file": notes, "item": "notes", "kind": "markdown"},
            {"file": plot, "item": "plot", "kind": "image"}
        ]);
        assert_eq!(
            first.answer(),
            &Answer::Done(
                json!({"board": "show", "revision": 1, "created": true, "changed": true, "files": files})
            )
        );
        assert_eq!(
            again.answer(),
            &Answer::Done(
                json!({"board": "show", "revision": 1, "created": false, "changed": false, "files": files})
            )
        );
        assert!(!refused.is_ok());
        assert_eq!(refused.line().unwrap(), refusal, "a refusal as it came");
    }

    #[test]
    fn show_without_a_file_a_session_or_a_board_that_is_an_id_or_with_a_file_that_is_not_there_sends_nothing()
     {
        let dir = TestDir::new("show-refused");
        let notes = dir.join("notes.md");
        std::fs::write(&notes, "# Notes").unwrap();
        let gone = dir.join("gone.png");
        let (notes, gone) = (notes.to_str().unwrap(), gone.to_str().unwrap());
        // No canvas listens: each is refused before any call.
        let socket = dir.join("nobody.sock").into_os_string();
        let session = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let none = Env::new([("CANVAS_SOCKET", socket)], None);

        let no_file = run(&args(&["show", "--board", "review"]), &session);
        let bad_board = run(&args(&["show", notes, "--board", "a/b"]), &session);
        let sessionless = run(&args(&["show", notes]), &none);
        let missing = run(&args(&["show", notes, gone]), &session);

        assert_eq!(failure(&no_file).code, Code::BadArguments);
        assert!(
            failure(&no_file).message.contains("needs <file>..."),
            "{}",
            failure(&no_file).message
        );
        assert_eq!(failure(&bad_board).code, Code::BadId);
        assert_eq!(
            (
                failure(&sessionless).code,
                failure(&sessionless).message.as_str()
            ),
            (
                Code::SessionRequired,
                "`board_apply` needs a session, and the request names none"
            )
        );
        let missing = failure(&missing);
        assert_eq!(missing.code, Code::BadDocument);
        let found: Vec<(&str, Option<&str>, Code)> = missing
            .problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect();
        assert_eq!(found, [("items[1]", Some("gone"), Code::Io)]);
        assert!(missing.message.contains(gone), "{}", missing.message);
    }

    #[test]
    fn snapshot_writes_the_picture_to_the_file_and_prints_where_it_is_not_its_bytes() {
        let dir = TestDir::new("snapshot");
        let socket = dir.join("c.sock");
        let png = b"\x89PNG not really".to_vec();
        let line = serde_json::to_string(&Answer::done(SnapshotTaken {
            png: Bytes(png.clone()),
            width: 640,
            height: 480,
            revision: 3,
        }))
        .unwrap();
        let canvas = stand_in(&socket, &line);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let out = dir.join("plan.png");
        // A file there already is replaced whole.
        std::fs::write(&out, "an older picture").unwrap();

        let output = run(
            &args(&[
                "snapshot",
                "plan",
                "--out",
                out.to_str().unwrap(),
                "--item",
                "note",
                "--size",
                "640x480",
            ]),
            &env,
        );

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(
            sent,
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {"command": "snapshot", "board": "plan", "item": "note", "size": {"width": 640, "height": 480}}})
        );
        let Answer::Done(printed) = output.answer() else {
            panic!("not taken: {output:?}");
        };
        assert_eq!(
            printed,
            &json!({"path": out.to_str().unwrap(), "width": 640, "height": 480, "revision": 3})
        );
        assert_eq!(std::fs::read(&out).unwrap(), png);
        let names: Vec<String> = std::fs::read_dir(&*dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|name| !name.ends_with(".part")),
            "{names:?}"
        );
    }

    #[test]
    fn a_snapshot_the_canvas_refuses_is_printed_as_it_came_and_writes_no_file() {
        let dir = TestDir::new("snapshot-refused-by-canvas");
        let socket = dir.join("c.sock");
        let line = serde_json::to_string(&Answer::Failed(Failure::new(
            Code::NoSuchBoard,
            "this session has no board `plan`",
            "`canvas board list` lists the session's boards",
        )))
        .unwrap();
        let canvas = stand_in(&socket, &line);
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let out = dir.join("plan.png");

        let output = run(
            &args(&["snapshot", "plan", "--out", out.to_str().unwrap()]),
            &env,
        );

        let sent: Value = serde_json::from_str(&canvas.join().unwrap()).unwrap();
        assert_eq!(
            sent["request"],
            json!({"command": "snapshot", "board": "plan"})
        );
        assert_eq!(output.line().unwrap(), line);
        assert!(!output.is_ok());
        assert!(!out.exists());
    }

    #[test]
    fn a_snapshot_command_line_that_makes_no_request_or_names_no_file_to_write_is_refused_before_any_call()
     {
        // No canvas: a call would fail with `not_running`.
        let dir = TestDir::new("snapshot-refused");
        let env = Env::new(
            [
                ("CANVAS_SOCKET", dir.join("c.sock").into_os_string()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        );
        let out = dir.join("plan.png");
        let out = out.to_str().unwrap();
        let nowhere = dir.join("gone").join("plan.png");
        let directory = dir.to_str().unwrap();
        for (line, code, says) in [
            (&["snapshot", "plan"][..], Code::BadArguments, "needs --out"),
            (
                &["snapshot", "fig.png", "--out", out][..],
                Code::BadId,
                "the board `fig.png`",
            ),
            (
                &["snapshot", "plan", "--out", out, "--item", "a/b"][..],
                Code::BadId,
                "the item `a/b`",
            ),
            (
                &["snapshot", "plan", "--out", out, "--size", "big"][..],
                Code::BadArguments,
                "`big` is not a size",
            ),
            (
                &["snapshot", "plan", "--out", out, "--size", "15x800"][..],
                Code::BadContent,
                "15x800",
            ),
            (
                &["snapshot", "plan", "--out", out, "--size", "4097x800"][..],
                Code::BadContent,
                "4097x800",
            ),
            (
                &["snapshot", "plan", "--out", directory][..],
                Code::Io,
                "it is a directory",
            ),
            (
                &["snapshot", "plan", "--out", &format!("{out}/")][..],
                Code::Io,
                "it names a directory",
            ),
            (
                &["snapshot", "plan", "--out", nowhere.to_str().unwrap()][..],
                Code::Io,
                "its directory is not there",
            ),
        ] {
            let output = run(&args(line), &env);
            let failure = failure(&output);
            assert_eq!(failure.code, code, "{line:?}: {failure:?}");
            assert!(
                failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
        }
        assert!(!dir.join("plan.png").exists());
    }

    /// The variables of a command line that talks to the canvas on `socket` for the session `s1`.
    fn session_env(socket: &std::path::Path) -> Env {
        Env::new(
            [
                ("CANVAS_SOCKET", socket.as_os_str().to_owned()),
                ("CANVAS_SESSION", "s1".into()),
            ],
            None,
        )
    }

    #[test]
    fn state_get_sends_the_names_asked_for_or_none_and_prints_the_answer_as_it_came() {
        let dir = TestDir::new("state-get");
        let socket = dir.join("c.sock");
        let line =
            r#"{"ok": true, "result": {"board": "song", "state": {"bpm": 90, "key": "Am"}}}"#;
        let canvas = canvas_by_command(&socket, 2, move |_| line.to_owned());

        let named = run(
            &args(&["state", "get", "song", "bpm", "key"]),
            &session_env(&socket),
        );
        let all = run(&args(&["state", "get", "song"]), &session_env(&socket));

        let calls = canvas.join().unwrap();
        assert_eq!(
            calls[0],
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {
                "command": "state_get", "board": "song", "names": ["bpm", "key"]
            }})
        );
        assert_eq!(
            calls[1]["request"],
            json!({"command": "state_get", "board": "song"})
        );
        assert_eq!(named.line().unwrap(), line);
        assert!(all.is_ok());
    }

    #[test]
    fn state_set_reads_each_word_as_the_type_of_its_name_which_it_asks_the_canvas_for_first() {
        let dir = TestDir::new("state-set-words");
        let socket = dir.join("c.sock");
        let canvas = canvas_by_command(&socket, 2, |call| {
            let result = match call["request"]["command"].as_str().unwrap() {
                "state_get" => {
                    json!({"board": "song", "state": {"bpm": 90, "key": "Am", "playing": false, "swing": 0.5}})
                }
                "state_set" => json!({"board": "song", "changed": true}),
                other => panic!("the command line sent `{other}`"),
            };
            json!({"ok": true, "result": result}).to_string()
        });

        let output = run(
            &args(&[
                "state",
                "set",
                "song",
                "bpm=120",
                "key=A=minor, slowly",
                "playing=true",
                "swing=0.25",
            ]),
            &session_env(&socket),
        );

        let calls = canvas.join().unwrap();
        assert!(output.is_ok(), "{:?}", output.answer());
        assert_eq!(
            calls[0]["request"],
            json!({"command": "state_get", "board": "song", "names": ["bpm", "key", "playing", "swing"]})
        );
        assert_eq!(
            calls[1],
            json!({"protocol": PROTOCOL_VERSION, "session": "s1", "request": {
                "command": "state_set",
                "board": "song",
                "values": {"bpm": 120, "key": "A=minor, slowly", "playing": true, "swing": 0.25}
            }})
        );
    }

    #[test]
    fn a_word_that_does_not_read_as_its_names_type_is_refused_before_the_values_are_sent() {
        let dir = TestDir::new("state-set-typed");
        let socket = dir.join("c.sock");
        let lines = [
            &["bpm=fast"][..],
            &["bpm=inf"],
            &["bpm=1e400"],
            &["bpm= 90"],
            &["playing=yes"],
            &["playing=True"],
        ];
        // Each line asks for the types, and sends nothing after.
        let canvas = canvas_by_command(&socket, lines.len(), |call| {
            assert_eq!(call["request"]["command"], "state_get");
            json!({"ok": true, "result": {"board": "song", "state": {"bpm": 90, "playing": false}}})
                .to_string()
        });

        let refused: Vec<Failure> = lines
            .iter()
            .map(|words| {
                let mut line = vec!["state", "set", "song"];
                line.extend_from_slice(words);
                failure(&run(&args(&line), &session_env(&socket))).clone()
            })
            .collect();

        canvas.join().unwrap();
        for (failure, words) in refused.iter().zip(lines) {
            assert_eq!(failure.code, Code::BadArguments, "{words:?}");
        }
        assert_eq!(refused[0].message, "`bpm` is a number, and `fast` is not");
        assert!(
            refused[0].hint.contains("a number such as 120"),
            "{}",
            refused[0].hint
        );
        assert_eq!(
            refused[4].message,
            "`playing` is true or false, and `yes` is not"
        );
        assert!(
            refused[4].hint.starts_with("write true or false"),
            "{}",
            refused[4].hint
        );
    }

    #[test]
    fn state_set_from_a_file_or_stdin_sends_its_values_as_typed_in_one_call() {
        let dir = TestDir::new("state-set-file");
        let socket = dir.join("c.sock");
        let values = dir.join("values.json");
        std::fs::write(&values, r#"{"key": "C", "bpm": 120, "playing": true}"#).unwrap();
        let canvas = canvas_by_command(&socket, 2, |call| {
            assert_eq!(call["request"]["command"], "state_set");
            json!({"ok": true, "result": {"board": "song", "changed": true}}).to_string()
        });

        let from_file = run(
            &args(&["state", "set", "song", "--file", values.to_str().unwrap()]),
            &session_env(&socket),
        );
        let from_stdin = run(
            &args(&["state", "set", "song", "--stdin"]),
            &session_env(&socket).with_input(&b"{\"swing\": 0.5}"[..]),
        );

        let calls = canvas.join().unwrap();
        assert!(from_file.is_ok() && from_stdin.is_ok());
        assert_eq!(
            calls[0]["request"],
            json!({"command": "state_set", "board": "song", "values": {"bpm": 120, "key": "C", "playing": true}})
        );
        assert_eq!(calls[1]["request"]["values"], json!({"swing": 0.5}));
    }

    #[test]
    fn a_state_command_line_that_makes_no_request_is_refused_before_any_call() {
        // No canvas: a call would fail with `not_running`.
        let dir = TestDir::new("state-refused");
        let env = session_env(&dir.join("c.sock"));
        let unread = dir.join("unread.json");
        std::fs::write(
            &unread,
            r#"{"bpm": null, "a b": 1, "key": "C", "key": "D"}"#,
        )
        .unwrap();
        let unread = unread.to_str().unwrap();
        for (line, code, says) in [
            (
                &["state", "set", "song"][..],
                Code::BadArguments,
                "needs the values",
            ),
            (
                &["state", "set", "song", "bpm=1", "--stdin"][..],
                Code::BadArguments,
                "takes one of",
            ),
            (
                &["state", "set", "song", "--file", "x", "--stdin"][..],
                Code::BadArguments,
                "takes one of",
            ),
            (
                &["state", "set", "song", "bpm"][..],
                Code::BadArguments,
                "`bpm` gives no value",
            ),
            (
                &["state", "set", "song", "a b=1"][..],
                Code::BadId,
                "the name `a b`",
            ),
            (
                &["state", "set", "song", "bpm=1", "bpm=2"][..],
                Code::BadArguments,
                "`bpm` is given twice",
            ),
            (
                &["state", "get", "song", "a.b"][..],
                Code::BadId,
                "the name `a.b`",
            ),
            (&["state", "get"][..], Code::BadArguments, "needs <board>"),
            (
                &["state", "set", "song", "--file", unread][..],
                Code::BadDocument,
                "the call has 3 problems",
            ),
        ] {
            let output = run(&args(line), &env);
            let failure = failure(&output);
            assert_eq!(failure.code, code, "{line:?}: {failure:?}");
            assert!(
                failure.message.contains(says),
                "{line:?}: {}",
                failure.message
            );
        }
        let output = run(&args(&["state", "set", "song", "--file", unread]), &env);
        let found: Vec<(&str, Code)> = failure(&output)
            .problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect();
        assert_eq!(
            found,
            [
                ("values.bpm", Code::BadDocument),
                ("values", Code::BadId),
                ("values.key", Code::BadDocument)
            ]
        );
        // Without a session, nothing is read or asked.
        let sessionless = Env::new([("CANVAS_SOCKET", dir.join("c.sock"))], None);
        let output = run(&args(&["state", "set", "song", "bpm=1"]), &sessionless);
        assert_eq!(
            (failure(&output).code, failure(&output).message.as_str()),
            (
                Code::SessionRequired,
                "`state_set` needs a session, and the request names none"
            )
        );
    }

    #[test]
    fn a_canvas_from_before_board_state_is_said_to_lack_its_requests() {
        let dir = TestDir::new("state-older");
        let socket = dir.join("c.sock");
        let mut older = describe::description();
        older.build = "0.0.9".into();
        older
            .requests
            .retain(|command| !command.starts_with("state_"));
        let older = described(&older);
        let canvas = canvas_by_command(&socket, 2, move |call| {
            match call["request"]["command"].as_str().unwrap() {
                "describe" => older.clone(),
                _ => r#"{"ok": false, "error": {"code": "bad_request", "message": "the canvas could not read the request: unknown variant `state_get`", "hint": "h"}}"#.to_owned(),
            }
        });

        let output = run(
            &args(&["state", "set", "song", "bpm=120"]),
            &session_env(&socket),
        );

        canvas.join().unwrap();
        let older = failure(&output);
        assert_eq!(older.code, Code::OlderCanvas);
        assert!(
            older.message.contains("the request `state_get`"),
            "{}",
            older.message
        );
    }

    #[test]
    fn board_apply_sends_the_documents_state_and_asks_for_it_to_start_again_with_reset_state() {
        let dir = TestDir::new("board-apply-state");
        let socket = dir.join("c.sock");
        let document = dir.join("song.json");
        std::fs::write(
            &document,
            r#"{"title": "Song", "state": {"bpm": 90, "key": "Am"}}"#,
        )
        .unwrap();
        let canvas = canvas_by_command(&socket, 2, |_| {
            json!({"ok": true, "result": {"board": "song", "revision": 1, "created": false, "changed": false}})
                .to_string()
        });
        let apply = |more: &[&str]| {
            let mut line = vec![
                "board",
                "apply",
                "song",
                "--file",
                document.to_str().unwrap(),
            ];
            line.extend_from_slice(more);
            run(&args(&line), &session_env(&socket))
        };

        let kept = apply(&[]);
        let reset = apply(&["--reset-state"]);

        let calls = canvas.join().unwrap();
        assert!(kept.is_ok() && reset.is_ok());
        assert_eq!(
            calls[0]["request"],
            json!({"command": "board_apply", "board": "song", "title": "Song", "state": {"bpm": 90, "key": "Am"}})
        );
        assert_eq!(calls[1]["request"]["reset_state"], true);
        assert_eq!(calls[1]["request"]["state"], calls[0]["request"]["state"]);
    }
}
