#!/usr/bin/env bash
# This workspace's gate: every check, one after another.
#
#   scripts/gate.sh        fmt, clippy, the tests, rustdoc twice and cargo deny
#
# Each step runs under scripts/memguard.sh with its jobs capped, and one at a time: builds
# here run on a desktop someone is working at, and one build at a time is its rule. Every
# step runs every time, as the workspace is small. When a run grows long, symbios-avatar's
# scripts/gate.sh, with its records of passed steps, is the model.
#
# Offline throughout: no step contacts the network. A new dependency needs `cargo fetch`
# first, and `cargo deny fetch` refreshes the advisory database. The report names the date
# of the copy the deny step read.
#
# It says `gate: passed` only when every step has passed and nothing it read changed under
# it: an edit during the run reads as a failure.
#
# GATE_JOBS (8) and GATE_MEM_FLOOR (8 GiB) tune it. On a shared desktop, run it pinned:
#   taskset -c 0-7 nice -n 19 ionice -c 3 scripts/gate.sh
set -u
root=$(git rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2
if [ "$#" -gt 0 ]; then
    sed -n '2,/^[^#]/p' "$0" | sed '$d'
    exit 2
fi
jobs=${GATE_JOBS:-8}
floor=${GATE_MEM_FLOOR:-8}
if ! command -v cargo-deny > /dev/null; then
    echo "gate: cargo-deny is not installed (cargo install --locked cargo-deny)" >&2
    exit 2
fi
gate=target/gate
logs=$gate/logs
mkdir -p "$logs" || exit 2
results=$(mktemp -d) || exit 2
trap 'rm -rf "$results"' EXIT
touch "$results/report"
started=$(date +%s)

# One run at a time, as a second would build into the same target/ and write the same
# logs. A step left behind by a run that was killed holds this too.
exec 9> "$gate/lock"
if ! flock -n 9; then
    echo "gate: another run, or a step one left behind, is still going" >&2
    exit 2
fi

# Stopped: the running step's guard takes its process group down before the gate goes.
guard=
stopped() {
    trap '' INT TERM
    if [ -n "$guard" ]; then
        kill "$guard" 2> /dev/null
        while kill -0 "$guard" 2> /dev/null; do sleep 0.2; done
    fi
    echo "gate: stopped" >&2
    exit 130
}
trap stopped INT TERM

# What every file git would see holds, as names and hashes. In a fixed order: ls-files
# moves a file when it is staged, which changes nothing it holds.
tree_of() {
    git ls-files -zco --exclude-standard | LC_ALL=C sort -zu | while IFS= read -r -d '' file; do
        [ -f "$file" ] && printf '%s\n' "$file"
    done > "$results/list"
    paste "$results/list" <(git hash-object --stdin-paths < "$results/list")
}

# What decides the steps: the tree, the lockfile git does not hold, and the tools.
print_of() {
    {
        tree_of
        sha256sum Cargo.lock
        rustc -vV
        cargo -V
        cargo deny --version
    } | sha256sum | cut -c1-32
}

# Cargo.lock is not tracked, as in the rest of the family. A missing one is made from
# what the local registry already holds.
if [ ! -f Cargo.lock ] && ! cargo generate-lockfile --offline > "$logs/lockfile.log" 2>&1; then
    echo "gate: no Cargo.lock, and none could be made offline: see $logs/lockfile.log" >&2
    exit 2
fi
fingerprint=$(print_of)

# step NAME COMMAND...: under the memory guard, with its jobs and test threads capped, and
# in the background so that a stopped run can reach it. One line of report. The offline
# variable covers what takes no --offline, such as cargo fmt's call to cargo metadata.
step() {
    local name=$1 begun code took
    shift
    begun=$(date +%s)
    sh scripts/memguard.sh "$floor" env CARGO_BUILD_JOBS="$jobs" RUST_TEST_THREADS="$jobs" \
        CARGO_NET_OFFLINE=true "$@" > "$logs/$name.log" 2>&1 &
    guard=$!
    wait "$guard"
    code=$?
    guard=
    took=$(( $(date +%s) - begun ))
    if [ "$code" = 0 ]; then
        echo "$name: passed in $took s" >> "$results/report"
    else
        echo "$name: FAILED with $code in $took s, see $logs/$name.log" >> "$results/report"
        touch "$results/failed"
    fi
}

step fmt cargo fmt --all -- --check
step clippy cargo clippy --offline --workspace --all-targets -- -D warnings
# `--no-fail-fast`, so that one failure does not hide the next.
step tests cargo test --offline --workspace --no-fail-fast
# Rustdoc merges each run into target/doc and grows without limit, so each run starts from
# an empty one (symbios-overlands #1689). The public run sees what the private one cannot:
# a public item's link to a private one.
cargo clean --doc --offline > /dev/null 2>&1
RUSTDOCFLAGS='-D warnings' step docprivate cargo doc --offline --workspace --no-deps --document-private-items
cargo clean --doc --offline > /dev/null 2>&1
RUSTDOCFLAGS='-D warnings' step docpublic cargo doc --offline --workspace --no-deps
cargo clean --doc --offline > /dev/null 2>&1
step deny cargo deny --offline check
for db in "${CARGO_HOME:-$HOME/.cargo}"/advisory-dbs/*/; do
    if [ -d "$db.git" ]; then
        echo "deny: the local advisory database is of $(git -C "$db" log -1 --format=%cs)" >> "$results/report"
    fi
done

# Only what still describes what was read counts.
bad=0
if [ "$(print_of)" != "$fingerprint" ]; then
    echo "gate: the tree, Cargo.lock or the tools changed during this run: its passes do not count" >> "$results/report"
    bad=1
fi
[ -e "$results/failed" ] && bad=1

cat "$results/report"
echo "gate: $(( $(date +%s) - started )) s"
if [ "$bad" = 1 ]; then
    echo "gate: FAILED"
    exit 1
fi
echo "gate: passed"
