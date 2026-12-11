//! The canvas's life: `canvas start`, `canvas stop` and `canvas restart`.
//!
//! `start` runs the app in a process group of its own, so that the shell or harness that ran the command can come
//! and go, and a Ctrl+C meant for it does not reach the canvas. The app's output goes to a log only its owner can
//! read. One `start` or `restart` at a time launches a canvas, under the start lock beside the log. A canvas that
//! has ended has let go of the lock beside its socket, which is how `stop` knows it is gone.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use symbios_canvas_protocol::{
    Answer, Call, Code, Failure, Request, lock_holder, lock_path, socket_path, state_dir,
};

use crate::Env;
use crate::client::{self, Refusal, Reply};

/// The app's program name, which `start` looks for beside its own.
pub const APP_PROGRAM: &str = "symbios-canvas";

/// How long `start` waits for a canvas it launched to answer: the app may first wait for a canvas that is stopping
/// to let go of the socket, up to 10 s, and then makes its window.
const START_WAIT: Duration = Duration::from_secs(30);

/// How long `stop` waits for a canvas that said it would stop to end.
const STOP_WAIT: Duration = Duration::from_secs(15);

/// How long `start` and `restart` wait for another of them that holds the start lock: longer than one takes.
const START_LOCK_WAIT: Duration = Duration::from_secs(60);

/// How often both look.
const POLL: Duration = Duration::from_millis(50);

/// How many of the log's last lines a failed start shows.
const LOG_TAIL_LINES: usize = 20;

/// Desktop variables that ask the window manager to raise and focus the next window a process opens. A canvas
/// never asks for the focus (docs/plan.md, "Quiet when idle"), so it does not get them.
const ACTIVATION_VARS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

/// `canvas start`: the running canvas's status, after starting one when none answers.
///
/// The result is the canvas's `status`, with `started`, whether this command started it, and, when it did, `log`,
/// where its output goes. A canvas of another protocol version is refused with [`Code::ProtocolMismatch`].
pub fn start(env: &Env) -> Result<Value, Refusal> {
    let socket = socket_path(|name| env.var(name))?;
    if let Some(status) = running(&socket)? {
        return Ok(started(status, false, None));
    }
    let program = app_program(env)?;
    let log = log_path(env)?;
    let _starting = take_start_lock(&log, START_LOCK_WAIT)?;
    launch(env, &socket, &program, &log)
}

/// `canvas stop`: asks the canvas to stop, and once it has said it will, waits until it has ended. The answer is
/// the canvas's own; a canvas that was ending already answers `not_running`, and is waited for all the same.
pub fn stop(env: &Env) -> Result<Reply, Failure> {
    let socket = socket_path(|name| env.var(name))?;
    let reply = client::call(&socket, &Call::new(None, Request::Stop))?;
    if reply.answer.is_ok() || ending(&reply.answer) {
        wait_until_gone(&socket)?;
    }
    Ok(reply)
}

/// `canvas restart`: stops the running canvas, whatever its build, and starts the one beside this command line, or
/// starts one when none runs. The result is `start`'s. A restart that could not start a canvas, as when there is no
/// app to start, finds that out first and leaves the running one be.
pub fn restart(env: &Env) -> Result<Value, Refusal> {
    let socket = socket_path(|name| env.var(name))?;
    let program = app_program(env)?;
    let log = log_path(env)?;
    let _starting = take_start_lock(&log, START_LOCK_WAIT)?;
    match client::call(&socket, &Call::new(None, Request::Stop)) {
        Ok(reply) => match reply.into_result() {
            Ok(_) => wait_until_gone(&socket)?,
            Err(refusal) if refusal.failure().code == Code::NotRunning => {
                wait_until_gone(&socket)?;
            }
            Err(refusal) => return Err(refusal),
        },
        Err(failure) if failure.code == Code::NotRunning => {}
        Err(failure) => return Err(failure.into()),
    }
    launch(env, &socket, &program, &log)
}

/// Whether `answer` is a canvas's `not_running`: what a canvas whose loop has ended answers a call that reached it
/// just then. It is as good as gone.
fn ending(answer: &Answer) -> bool {
    matches!(answer, Answer::Failed(failure) if failure.code == Code::NotRunning)
}

/// The status of the canvas on `socket`, as it answered it, or `None` when no canvas answers there, or only one
/// that is ending.
fn running(socket: &Path) -> Result<Option<Value>, Refusal> {
    let reply = match client::call(socket, &Call::new(None, Request::Status)) {
        Ok(reply) => reply,
        Err(failure) if failure.code == Code::NotRunning => return Ok(None),
        Err(failure) => return Err(failure.into()),
    };
    if ending(&reply.answer) {
        return Ok(None);
    }
    let status = reply.into_result()?;
    client::check_protocol(&status)?;
    Ok(Some(status))
}

/// Launches the app, with the start lock held, and waits until a canvas answers. The canvas that answers may be
/// another than the one launched: one that another command started before this one had the lock, or a person by
/// hand.
fn launch(env: &Env, socket: &Path, program: &Path, log: &Path) -> Result<Value, Refusal> {
    if let Some(status) = running(socket)? {
        return Ok(started(status, false, None));
    }
    let mut child = spawn(env, program, log)?;
    let status = wait_until_answering(socket, &mut child, log)?;
    let ours = status.get("pid").and_then(Value::as_u64) == Some(u64::from(child.id()));
    Ok(started(status, ours, ours.then_some(log)))
}

/// Takes the start lock, `start.lock` beside the log, which one `start` or `restart` holds while it launches a
/// canvas: two at once would each launch one, and each move the other's log aside. A command that finds it held
/// waits for the other, up to `wait`, and then finds the canvas the other started.
fn take_start_lock(log: &Path, wait: Duration) -> Result<File, Failure> {
    let path = log.with_file_name("start.lock");
    let failed = |error: io::Error| {
        Failure::new(
            Code::Io,
            format!(
                "could not take the start lock at {}: {error}",
                path.display()
            ),
            "check that the state directory can be written",
        )
    };
    if let Some(dir) = path.parent() {
        private_dir(dir).map_err(failed)?;
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(failed)?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
        if Instant::now() >= deadline {
            return Err(Failure::new(
                Code::NotRunning,
                format!(
                    "another `canvas start` or `canvas restart` has been starting a canvas for {} s",
                    wait.as_secs()
                ),
                "wait until that command has ended, then run `canvas start` again",
            ));
        }
        thread::sleep(POLL);
    }
}

/// Makes `dir`, the canvas's own directory for its state, private to its owner: made so, or taken back to it.
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// `start`'s result: the canvas's status as it answered it, with `started` and, when given, `log`.
fn started(mut status: Value, started: bool, log: Option<&Path>) -> Value {
    if let Value::Object(fields) = &mut status {
        fields.insert("started".into(), Value::Bool(started));
        if let Some(log) = log {
            fields.insert("log".into(), Value::String(log.display().to_string()));
        }
    }
    status
}

/// The app to launch: `CANVAS_APP`, or `symbios-canvas` beside the command line's own program.
fn app_program(env: &Env) -> Result<PathBuf, Failure> {
    let program = match env.var("CANVAS_APP").filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => env
            .exe()
            .and_then(Path::parent)
            .map(|dir| dir.join(APP_PROGRAM))
            .ok_or_else(|| {
                Failure::new(
                    Code::Io,
                    "the command line could not tell where its own program is, to find the app beside it",
                    "set CANVAS_APP to the path of the symbios-canvas app",
                )
            })?,
    };
    if !program.is_file() {
        return Err(Failure::new(
            Code::Io,
            format!("there is no canvas app at {}", program.display()),
            "build it beside this command line (cargo build --release -p symbios-canvas -p symbios-canvas-cli), \
             or set CANVAS_APP to its path",
        ));
    }
    Ok(program)
}

/// Where a launched canvas's output goes: `canvas.log` in the canvas's state directory.
fn log_path(env: &Env) -> Result<PathBuf, Failure> {
    state_dir(|name| env.var(name))
        .map(|dir| dir.join("canvas.log"))
        .ok_or_else(|| {
            Failure::new(
                Code::Io,
                "there is no directory for the canvas's log: neither XDG_STATE_HOME nor HOME is an absolute path",
                "set HOME, or XDG_STATE_HOME",
            )
        })
}

/// The log, made empty and private to its owner, in a directory private to its owner. The log of the canvas
/// before is kept beside it as `canvas.previous.log`, so that a canvas that ended badly can still be read about
/// once a new one has started.
fn open_log(log: &Path) -> io::Result<File> {
    if let Some(dir) = log.parent() {
        private_dir(dir)?;
    }
    match fs::rename(log, log.with_file_name("canvas.previous.log")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(log)?;
    // A file that was there already keeps its permissions through the truncation.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// The environment a launched canvas gets: the command's own, without [`ACTIVATION_VARS`], and with `NO_COLOR`,
/// as its log is read rather than shown in a terminal.
fn child_env(env: &Env) -> Vec<(OsString, OsString)> {
    env.vars()
        .filter(|(name, _)| !ACTIVATION_VARS.iter().any(|var| name.as_os_str() == *var))
        .filter(|(name, _)| name.as_os_str() != "NO_COLOR")
        .map(|(name, value)| (name.clone(), value.clone()))
        .chain([("NO_COLOR".into(), "1".into())])
        .collect()
}

/// Launches the app in a process group of its own, with its output in `log`.
fn spawn(env: &Env, program: &Path, log: &Path) -> Result<Child, Failure> {
    let log_failure = |error: io::Error| {
        Failure::new(
            Code::Io,
            format!(
                "could not make the canvas's log at {}: {error}",
                log.display()
            ),
            "check that the state directory can be written",
        )
    };
    let out = open_log(log).map_err(log_failure)?;
    let err = out.try_clone().map_err(log_failure)?;
    Command::new(program)
        .env_clear()
        .envs(child_env(env))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|error| {
            Failure::new(
                Code::Io,
                format!("could not launch {}: {error}", program.display()),
                "check that the file is the symbios-canvas app and can be run, or set CANVAS_APP to the app",
            )
        })
}

/// Waits until a canvas answers on `socket`, `child` ends, or [`START_WAIT`] passes, whichever comes first.
fn wait_until_answering(socket: &Path, child: &mut Child, log: &Path) -> Result<Value, Refusal> {
    let deadline = Instant::now() + START_WAIT;
    loop {
        let answered = running(socket);
        if let Some(exit) = child.try_wait().map_err(|error| {
            Failure::new(
                Code::Io,
                format!("could not watch the canvas start: {error}"),
                format!("its log is {}", log.display()),
            )
        })? {
            // A canvas that answered was not this one, which has ended: one started by hand meanwhile.
            if let Ok(Some(status)) = answered {
                return Ok(status);
            }
            return Err(Failure::new(
                Code::NotRunning,
                format!(
                    "the canvas ended as it started ({exit}); the end of its log, {}:\n{}",
                    log.display(),
                    tail(log)
                ),
                "fix what the log names, then run `canvas start` again",
            )
            .into());
        }
        if let Some(status) = answered? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(Failure::new(
                Code::NotRunning,
                format!(
                    "the canvas (pid {}) did not answer within {} s",
                    child.id(),
                    START_WAIT.as_secs()
                ),
                format!(
                    "read its log, {}; end it with `kill {}` before starting another",
                    log.display(),
                    child.id()
                ),
            )
            .into());
        }
        thread::sleep(POLL);
    }
}

/// Waits until the canvas on `socket` has let go of the lock beside it: until it has ended.
fn wait_until_gone(socket: &Path) -> Result<(), Failure> {
    let lock = lock_path(socket);
    let deadline = Instant::now() + STOP_WAIT;
    loop {
        if lock_is_free(&lock)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let (canvas, hint) = match lock_holder(&lock) {
                Some(pid) => (
                    format!("the canvas (pid {pid})"),
                    format!("close its window, or end it with `kill {pid}`"),
                ),
                None => (
                    "the canvas".to_owned(),
                    "close its window, or end its process".to_owned(),
                ),
            };
            return Err(Failure::new(
                Code::Internal,
                format!(
                    "{canvas} said it would stop and has not ended within {} s",
                    STOP_WAIT.as_secs()
                ),
                hint,
            ));
        }
        thread::sleep(POLL);
    }
}

/// Whether no canvas holds the lock at `path`. Taking it to find out lets go of it again at once.
fn lock_is_free(path: &Path) -> Result<bool, Failure> {
    let lock_failure = |error: io::Error| {
        Failure::new(
            Code::Io,
            format!(
                "could not check the canvas's lock at {}: {error}",
                path.display()
            ),
            "check that the socket's directory can be read",
        )
    };
    let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(lock_failure(error)),
    };
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(lock_failure(error)),
    }
}

/// The last [`LOG_TAIL_LINES`] lines of `log`, for a failure.
fn tail(log: &Path) -> String {
    let text = fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(LOG_TAIL_LINES)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{TestDir, stand_in};

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_app_is_canvas_app_or_the_program_beside_this_one() {
        let dir = TestDir::new("app");
        let beside = dir.join(APP_PROGRAM);
        fs::write(&beside, b"").unwrap();
        let named = dir.join("named");
        fs::write(&named, b"").unwrap();

        let env = Env::new(
            [("CANVAS_APP", named.as_os_str())],
            Some(dir.join("canvas")),
        );
        assert_eq!(app_program(&env), Ok(named));

        let env = Env::new(Vec::<(OsString, OsString)>::new(), Some(dir.join("canvas")));
        assert_eq!(app_program(&env), Ok(beside));

        let env = Env::new([("CANVAS_APP", dir.join("missing"))], None);
        let failure = app_program(&env).unwrap_err();
        assert_eq!(failure.code, Code::Io);
        assert!(failure.hint.contains("cargo build"), "{}", failure.hint);
    }

    #[test]
    fn a_launched_canvas_gets_no_activation_token_and_no_colour() {
        let env = Env::new(
            [
                ("XDG_ACTIVATION_TOKEN", "t"),
                ("DESKTOP_STARTUP_ID", "d"),
                ("NO_COLOR", ""),
                ("CANVAS_SOCKET", "/s/c.sock"),
            ],
            None,
        );

        let vars = child_env(&env);

        assert_eq!(
            vars,
            [
                (OsString::from("CANVAS_SOCKET"), OsString::from("/s/c.sock")),
                (OsString::from("NO_COLOR"), OsString::from("1")),
            ]
        );
    }

    #[test]
    fn the_log_is_private_and_the_one_before_is_kept() {
        let dir = TestDir::new("log");
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
        let log = state.join("canvas.log");
        fs::write(&log, "the canvas before").unwrap();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();

        drop(open_log(&log).unwrap());

        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&log), 0o600);
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
        assert_eq!(
            fs::read_to_string(state.join("canvas.previous.log")).unwrap(),
            "the canvas before"
        );
    }

    #[test]
    fn a_failed_start_shows_the_end_of_the_log_only() {
        let dir = TestDir::new("tail");
        let log = dir.join("canvas.log");
        let lines: Vec<String> = (1..=50).map(|n| format!("line {n}")).collect();
        fs::write(&log, lines.join("\n")).unwrap();

        let shown = tail(&log);

        assert!(shown.starts_with("line 31"), "{shown}");
        assert!(shown.ends_with("line 50"), "{shown}");
    }

    #[test]
    fn start_beside_a_running_canvas_reports_it_and_starts_none() {
        let dir = TestDir::new("running");
        let socket = dir.join("c.sock");
        let status = r#"{"ok": true, "result": {"app": "0.1.0", "protocol": 1, "uptime_secs": 9, "sessions": 0, "boards": 0, "pid": 7, "colour": "teal"}}"#;
        let canvas = stand_in(&socket, status);
        // No app to launch: a start that tried would fail.
        let env = Env::new([("CANVAS_SOCKET", &socket)], None);

        let result = start(&env).unwrap();

        canvas.join().unwrap();
        assert_eq!(result["started"], false);
        assert_eq!(result["pid"], 7);
        assert_eq!(result["colour"], "teal", "a field of a later build is kept");
        assert!(result.get("log").is_none());
    }

    #[test]
    fn a_canvas_of_another_protocol_is_refused_with_the_way_out() {
        let dir = TestDir::new("mismatch");
        let socket = dir.join("c.sock");
        let canvas = stand_in(
            &socket,
            r#"{"ok": true, "result": {"app": "0.9.0", "protocol": 2}}"#,
        );
        let env = Env::new([("CANVAS_SOCKET", &socket)], None);

        let refusal = start(&env).unwrap_err();

        canvas.join().unwrap();
        let failure = refusal.failure();
        assert_eq!(failure.code, Code::ProtocolMismatch);
        assert!(failure.hint.contains("canvas restart"), "{}", failure.hint);
    }

    /// What a canvas whose loop has just ended answers a call that reached it then.
    const ENDING: &str = r#"{"ok": false, "error": {"code": "not_running", "message": "the canvas stopped before it answered `status`", "hint": "start it again with `canvas start`"}}"#;

    #[test]
    fn start_beside_a_canvas_that_is_ending_goes_on_to_launch_one() {
        let dir = TestDir::new("ending");
        let socket = dir.join("c.sock");
        let canvas = stand_in(&socket, ENDING);
        // No app: a start that goes on to launch one says so.
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone()),
                ("CANVAS_APP", dir.join("missing")),
            ],
            None,
        );

        let refusal = start(&env).unwrap_err();

        canvas.join().unwrap();
        let failure = refusal.failure();
        assert_eq!(failure.code, Code::Io, "{failure:?}");
        assert!(
            failure.message.contains("no canvas app"),
            "{}",
            failure.message
        );
    }

    #[test]
    fn a_restart_that_could_not_start_a_canvas_leaves_the_running_one_be() {
        let dir = TestDir::new("restart-none");
        let socket = dir.join("c.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let env = Env::new(
            [
                ("CANVAS_SOCKET", socket.clone()),
                ("CANVAS_APP", dir.join("missing")),
            ],
            None,
        );

        let refusal = restart(&env).unwrap_err();

        assert_eq!(refusal.failure().code, Code::Io);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().map(drop).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "the canvas was sent nothing"
        );
    }

    #[test]
    fn the_start_lock_is_waited_for_and_taken_once_let_go_or_else_refused() {
        let dir = TestDir::new("start-lock");
        let log = dir.join("state").join("canvas.log");
        let other = take_start_lock(&log, Duration::ZERO).unwrap();

        let started = Instant::now();
        let refused = take_start_lock(&log, Duration::from_millis(200)).unwrap_err();
        let waited = started.elapsed();
        let letting_go = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(other);
        });
        let taken = take_start_lock(&log, Duration::from_secs(10));
        letting_go.join().unwrap();

        assert!(
            refused.message.contains("another `canvas start`"),
            "{refused:?}"
        );
        assert!(waited >= Duration::from_millis(200), "{waited:?}");
        assert!(taken.is_ok(), "{taken:?}");
        assert_eq!(mode(&log.with_file_name("start.lock")), 0o600);
        assert_eq!(mode(log.parent().unwrap()), 0o700);
    }

    #[test]
    fn a_launch_finds_a_canvas_that_another_command_started_meanwhile() {
        let dir = TestDir::new("meanwhile");
        let socket = dir.join("c.sock");
        let canvas = stand_in(
            &socket,
            r#"{"ok": true, "result": {"app": "0.1.0", "protocol": 1, "pid": 9}}"#,
        );
        // An app that would fail to run: a launch that tried would fail.
        let program = dir.join("app");
        fs::write(&program, b"").unwrap();
        let log = dir.join("canvas.log");

        let result = launch(&Env::default(), &socket, &program, &log).unwrap();

        canvas.join().unwrap();
        assert_eq!(result["started"], false);
        assert_eq!(result["pid"], 9);
        assert!(!log.exists(), "no log was begun");
    }

    #[test]
    fn a_lock_nobody_holds_or_nobody_made_is_free_and_a_held_one_is_not() {
        let dir = TestDir::new("lock");
        let path = dir.join("c.sock.lock");
        assert!(lock_is_free(&path).unwrap(), "no lock file");

        let holder = File::create(&path).unwrap();
        holder.lock().unwrap();
        assert!(!lock_is_free(&path).unwrap(), "held");

        drop(holder);
        assert!(lock_is_free(&path).unwrap(), "let go");
    }
}
