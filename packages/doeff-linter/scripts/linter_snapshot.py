#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""A store of doeff-linter built from one doeff commit — built once per sha on a machine (#2001).

Each repo's (agora-controllers, merge-queue, and others) commit hook calls this one place instead of copying the build logic. It is written with only the standard library
(PEP 723 dependencies are empty) and runs with `uv run --script` even where the repo has no Python environment. Original implementation = agora-controllers'
`scripts/doeff_linter_snapshot.hy` (#1582).

What was broken (#1582): when the hook used doeff-linter from the repo's uv environment, that environment was a path
dependency on the sibling `../doeff` (the shared checkout); each time the shared checkout advanced, every seat that commits rebuilt the same sdist and queued on the same lock, and when cargo
read files in the middle of a fast-forward, old and new got mixed. The build input was a "moving checkout".

What it does:
  * Input = a cross-section extracted from doeff's git objects with `git archive <sha>` (packages/doeff-linter and its path dependency
    packages/doeff-indexer). It does not read working-tree files, so nothing gets mixed even in the middle of a fast-forward.
  * Store = `<store>/<40-digit sha>/doeff-linter` (the default store = `<passwd home>/.cache/doeff-linter-snapshots`, independent of session
    XDG_CACHE_HOME/HOME; override with env DOEFF_LINTER_SNAPSHOT_DIR). If it exists, it is returned without building.
  * Reuse by input key (over the 70 commits of pins 6ee873af3 to 697796697 on 2026-10-03 the linter's input never changed once, yet
    the daily machine rebuilt the same linter with release and lto at every pin [about 8 minutes each], and the test that fires the commit hook first was cut off at the 300-second limit):
    ask for the sha's build-input key (decided in one place = the `key <commit>` entry of doeff's scripts/doeff_linter_locked.py — the object ids of the crate and path-dependency
    src, data, Cargo.toml, Cargo.lock, and build.rs), and if the store has a linter of another sha that recorded the same key, copy it instead of building and
    return it. The key is written to the file `input_key` in the dir of the cross-section that was built or copied (the name read by doeff_linter_locked.py and dotfiles' doeff_linter_follow.py).
    For a dir built before keys were written, ask for the key from the sha in the dir's name and write it in. The `--version` of a copied linter names the commit that first built that input
    (same input means same linter). For a checkout with no key entry (old doeff), the key is not asked and it builds per sha.
  * Lock = flock on `<store>/<sha>.lock` — per sha, not per path. A second process building the same sha waits for the first and uses what was built.
  * Build method = `cargo build --release --locked`. The cargo target is a shared dir under the machine's cache root (`<cache root>/cargo-target/doeff-linter`;
    cache root = $XDG_CACHE_HOME, or ~/.cache if unset — `cache_root`), and does not move even if the store (env
    DOEFF_LINTER_SNAPSHOT_DIR) is changed — even on a machine that keeps ~/.cache matched to the reader of the store, the large target goes to the cache
    declaration's location. It is not deleted after the build — dependency crates are reused across shas, and for a new sha
    only the doeff-linter and doeff-indexer crates and the link are built (before, a temporary dir was used and every build started cold; the first seat
    to commit after a new pin paid 9 minutes under high load). So that two processes building different shas at the same time do not
    overwrite the same release/ binary, building and copying are serialized one at a time with a flock on `<target>.lock`.
    The intermediate-artifact location (env CARGO_BUILD_BUILD_DIR) is also pinned to the shared target. A machine can point it at
    `<memory dir>/{workspace-path-hash}`, and the cross-section is extracted into a new temporary dir on every call, so the hash changed on every
    call and every dependency crate was built cold — on 2026-11-11 a commit hook under load 30 was cut off at its 580-second limit 4 times in a row
    while the shared target went unused.
    build.rs has no .git in the cross-section, so the 40-digit sha is passed in env DOEFF_LINTER_BUILD_COMMIT. After confirming that the built binary's `--version` names exactly that sha
    (with no +dirty), it is placed by rename from a temporary name.
  * Names starting with GIT_ are removed from the env passed to git — when called inside another repo's git hook, GIT_DIR and the like that git passes win over `-C`,
    and git reads that repo's objects (#1517).

Lookup only (`--lookup`): a commit hook runs inside a caller's time limit (a conversation's tool call is cut at 600 seconds), and a release /
  lto build of a new sha on a loaded machine does not fit in it (2026-11-11: load 30, cut 4 times in a row even with the shared target). So the hook asks with `--lookup`:
  the store's linter of the sha, or a copy of a linter with the same input key (a copy, not a build), and otherwise the reason and exit 1 without building. It does not wait for
  the sha's lock — if another process holds it (building that sha now), it answers "being built" at once. The build is done ahead of time by one place outside the hook
  (a shared-checkout owner job, after doeff's main or a pin moves), with the plain (building) form.
Fetch (`--fetch`): what a commit hook asks after its lookup of the store found nothing. It is the plain form without the build on this machine: the store, a copy by
  input key, then the off-machine entry below; a machine that names no builder is answered with the reason and exit 1. Before it, doeff's own hook only searched
  the store, and a conversation's Pod, where no job places the linter, passed every commit unmeasured.
Off-machine builder (env DOEFF_WHEEL_BUILDER — the JSON argv tools/doeff_cargo_backend.py reads):
  a machine that must not compile asks the one entry for Rust wheels (doeff-linter's build backend, tools/doeff_cargo_backend.py, through `uv build --wheel`) for a sha
  whose input is new. The entry looks in the machine's wheel store, then in the published store CI fills (a download of seconds), and only when neither has the
  wheel hands it to the builder. Before, this script called the builder itself, so a wheel CI had already published still cost a round trip to the other machine
  (2026-12-26: 210 seconds, in which nothing was compiled; the same wheel through the entry took 9 seconds). The build commit is left to the entry: passing the sha in
  DOEFF_LINTER_BUILD_COMMIT gives a key no published wheel has, because CI builds with the last commit that changed the linter's inputs.
  The entry reads a git working tree, so the sha is checked out in a temporary repository that borrows the checkout's objects (objects/info/alternates) and holds only the
  cross-section's dirs and the entry's own (ENTRY_DIRS), and removed afterwards. Nothing is written into the checkout: it may be mounted read-only (a conversation's Pod),
  where `git worktree add` fails on .git/worktrees. The wheel is maturin's `bindings = "bin"`; its executable is placed like a built one. Its `--version` names the last
  commit that changed the linter's inputs, so it is accepted when that commit is the sha or an ancestor of it, without +dirty. When the entry fails, or the value of the
  env is malformed, the reason is answered and nothing is built on this machine — there is no fallback to cargo.
Usage: uv run --script packages/doeff-linter/scripts/linter_snapshot.py [--lookup | --fetch] <doeff checkout> <commit>
  If it can build (or find with --lookup, or find or fetch with --fetch), prints the binary's path on one line and exits 0; if not, prints the reason on one line to stderr and exits 1 (the caller falls back
  to its own environment's linter, or names the lint "not measurable"), and exits 2 on a bad argument.
Tests = tests/test_linter_snapshot.py (3 concurrent processes build only once, working-tree changes are not read, a linter that does not name its sha is not placed,
a sha with unchanged input is copied without building, a sha with changed input is built, cargo's target follows the cache root rather than the store, cargo's build dir is the shared target even when the environment points it elsewhere,
and a lookup never builds: it finds a placed or same-key linter, answers a missing one at once, and does not wait for a sha being built).
"""


import fcntl
import json
import os
import posixpath
import pwd
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import assert_never

# Root crate of the linter (transitive local path dependencies are read from its Cargo.toml at sha).
ROOT_CRATE = "packages/doeff-linter"
MANIFEST = f"{ROOT_CRATE}/Cargo.toml"
BIN_NAME = "doeff-linter"
STORE_ENV = "DOEFF_LINTER_SNAPSHOT_DIR"
BUILD_COMMIT_ENV = "DOEFF_LINTER_BUILD_COMMIT"
# cargo's intermediate-artifact location — pinned to the shared target (see the header comment).
BUILD_DIR_ENV = "CARGO_BUILD_BUILD_DIR"
# A release / lto build on a cold target takes 3 to 5 minutes (measured on node-h 2026-09-29: 156 to 266 seconds).
BUILD_TIMEOUT_S = 1800
# Spelling of doeff's commit in the linter's `--version` (build.rs's DOEFF_LINTER_COMMIT).
COMMIT_PATTERN = re.compile(r"\(doeff ([0-9a-f]{40})(\+dirty)?\)")
# The entry that answers the build-input key (from the root of doeff's checkout — the one place that decides the key), and the name of the file that writes the key in the cross-section's dir
# (the same spelling as RECORDED_KEY in scripts/doeff_linter_locked.py).
KEY_SCRIPT = "scripts/doeff_linter_locked.py"
RECORDED_KEY = "input_key"
KEY_TIMEOUT_S = 60
SHA_NAME = re.compile(r"[0-9a-f]{40}")
# A key ends with the 40-digit digest of the build inputs; keys written before 2026-11-06 hold the same digest after the former (Japanese) prefix, so
# keys are matched by that digest (the same matching as same_key in scripts/doeff_linter_locked.py).
KEY_DIGEST = re.compile(r"(?:^|\s)([0-9a-f]{40})$")
# The off-machine builder (the same env and argv contract as tools/doeff_cargo_backend.py's DOEFF_WHEEL_BUILDER; see the header comment).
WHEEL_BUILDER_ENV = "DOEFF_WHEEL_BUILDER"
# Dirs the wheel entry needs beside the cross-section: the backend itself (packages/doeff-linter/doeff_cargo_backend.py links to it) and the script of the build-input key.
ENTRY_DIRS = ("tools", "scripts")
# The python the entry is asked with. The linter's wheel does not depend on it, but the key does: one of the pythons CI publishes for (.github/workflows/rust-wheels.yml).
WHEEL_PYTHON = "3.14t"
# The linter's executable inside the wheel maturin builds with `bindings = "bin"`.
WHEEL_MEMBER = re.compile(r"[^/]+\.data/scripts/" + re.escape(BIN_NAME))


@dataclass(frozen=True)
class SnapshotReady:
    """Path of the linter built from the sha's cross-section, and whether this call built it (False = it was already in the store)."""

    path: Path
    built: bool


@dataclass(frozen=True)
class SnapshotUnavailable:
    """Reason the store's linter could not be prepared (one line)."""

    reason: str


def git_environ(environ: dict[str, str]) -> dict[str, str]:
    """Env passed to the git that reads doeff — names starting with GIT_ are removed from the caller's env (see the header comment)."""
    return {name: value for name, value in environ.items() if not name.startswith("GIT_")}


def cache_root(environ: dict[str, str]) -> Path:
    """Return the cargo cache root from XDG_CACHE_HOME or HOME/.cache."""
    cache = environ.get("XDG_CACHE_HOME", "")
    return Path(cache) if cache else Path(environ.get("HOME", "~")).expanduser() / ".cache"


def _user_home(environ: dict[str, str]) -> Path:
    """Return the current user's passwd home directory, falling back to HOME from environ with a stderr note if passwd has no entry."""
    uid = os.getuid()
    try:
        return Path(pwd.getpwuid(uid).pw_dir)
    except KeyError:
        fallback = Path(environ.get("HOME", "~")).expanduser()
        print(f"linter_snapshot: uid {uid} is not in passwd — using HOME ({fallback})", file=sys.stderr)
        return fallback


def snapshot_store(environ: dict[str, str]) -> Path:
    """Return the snapshot store directory from DOEFF_LINTER_SNAPSHOT_DIR or .cache/doeff-linter-snapshots under the user's passwd home."""
    given = environ.get(STORE_ENV, "")
    if given:
        return Path(given)
    return _user_home(environ) / ".cache" / "doeff-linter-snapshots"


def names_commit(printed: str, sha: str) -> bool:
    """Whether the linter's `--version` output names exactly the sha (without the +dirty mark for local changes)."""
    found = COMMIT_PATTERN.search(printed)
    return bool(found and found.group(1) == sha and not found.group(2))


def resolve_commit(checkout: Path, rev: str, env: dict[str, str]) -> str | None:
    """Resolve rev to a 40-digit commit sha in doeff's git (None if absent)."""
    done = subprocess.run(
        ["git", "-C", str(checkout), "rev-parse", "--verify", "-q", rev + "^{commit}"],
        capture_output=True, text=True, check=False, env=env,
    )
    return done.stdout.strip() if done.returncode == 0 else None


def _dependency_tables(manifest: dict[str, object]) -> list[dict[str, object]]:
    """Return top-level and per-target dependency tables from a parsed Cargo.toml."""
    sections = ("dependencies", "build-dependencies", "dev-dependencies")
    top_tables = [table for section in sections if isinstance(table := manifest.get(section), dict)]
    targets = manifest.get("target")
    target_tables = (
        [
            table
            for target_table in targets.values()
            if isinstance(target_table, dict)
            for section in sections
            if isinstance(table := target_table.get(section), dict)
        ]
        if isinstance(targets, dict)
        else []
    )
    return [*top_tables, *target_tables]


def _manifest_path_deps(crate: str, manifest: dict[str, object]) -> list[str]:
    """Return repo-relative paths of local path dependencies declared in one Cargo.toml."""
    raw_paths = [
        posixpath.normpath(posixpath.join(crate, raw))
        for table in _dependency_tables(manifest)
        for spec in table.values()
        if isinstance(spec, dict) and isinstance(raw := spec.get("path"), str)
    ]
    return [dep for dep in raw_paths if dep != "." and not dep.startswith("..")]


def input_dirs(checkout: Path, sha: str, env: dict[str, str]) -> tuple[str, ...]:
    """Resolve the linter crate and its transitive Cargo.toml path dependencies at sha."""
    visited: set[str] = {ROOT_CRATE}
    pending: list[str] = [ROOT_CRATE]
    while pending:
        crate = pending.pop(0)
        shown = _git(["-C", str(checkout), "show", f"{sha}:{crate}/Cargo.toml"], env)
        if shown.returncode != 0:
            continue
        try:
            manifest = tomllib.loads(shown.stdout)
        except tomllib.TOMLDecodeError:
            continue
        for dep in _manifest_path_deps(crate, manifest):
            if dep not in visited:
                visited.add(dep)
                pending.append(dep)
    return (ROOT_CRATE, *sorted(visited - {ROOT_CRATE}))


def extract_inputs(checkout: Path, sha: str, dest: Path, env: dict[str, str]) -> str | None:
    """Extract the sha's cross-section from doeff's git objects into dest."""
    dirs = input_dirs(checkout, sha, env)
    proc = subprocess.Popen(
        ["git", "-C", str(checkout), "archive", "--format=tar", sha, *dirs],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
    )
    assert proc.stdout is not None and proc.stderr is not None
    with tarfile.open(fileobj=proc.stdout, mode="r|") as archive:
        archive.extractall(dest, filter="data")
    err = proc.stderr.read()
    if proc.wait() == 0:
        return None
    return "git archive failed: " + err.decode("utf-8", "replace").strip()


def find_cargo(env: dict[str, str]) -> str | None:
    """cargo on PATH, or ~/.cargo/bin/cargo if absent."""
    on_path = shutil.which("cargo", path=env.get("PATH", os.defpath))
    if on_path:
        return on_path
    home_cargo = Path(env.get("HOME", "~")).expanduser() / ".cargo" / "bin" / "cargo"
    return str(home_cargo) if home_cargo.exists() else None


def shared_cargo_target(environ: dict[str, str]) -> Path:
    """The cargo target reused across shas (under the cache root; see the header comment) — it does not follow the store (DOEFF_LINTER_SNAPSHOT_DIR)."""
    return cache_root(environ) / "cargo-target" / BIN_NAME


def build_into(source: Path, sha: str, cargo_target: Path, target: Path, env: dict[str, str]) -> str | None:
    """Build the cross-section in the shared cargo target and copy the built binary to target (a temporary name). Returns the failure reason (None = built)."""
    cargo = find_cargo(env)
    if not cargo:
        return "cargo not found"
    cargo_target.mkdir(parents=True, exist_ok=True)
    with open(cargo_target.with_name(cargo_target.name + ".lock"), "w") as target_lock:
        fcntl.flock(target_lock, fcntl.LOCK_EX)
        done = subprocess.run(
            [cargo, "build", "--release", "--locked", "--manifest-path", str(source / MANIFEST)],
            capture_output=True, text=True, check=False, timeout=BUILD_TIMEOUT_S,
            env={**env, "CARGO_TARGET_DIR": str(cargo_target), BUILD_DIR_ENV: str(cargo_target), BUILD_COMMIT_ENV: sha},
        )
        if done.returncode != 0:
            sys.stderr.write(done.stderr)
            last = (done.stderr.strip().splitlines() or [""])[-1]
            return "cargo build failed: " + last
        shutil.copy2(cargo_target / "release" / BIN_NAME, target)
    printed = subprocess.run([str(target), "--version"], capture_output=True, text=True, check=False).stdout or ""
    if names_commit(printed, sha):
        return None
    return "the built linter does not name " + sha + ": " + printed.strip()


def wheel_builder(environ: dict[str, str]) -> list[str] | str | None:
    """The off-machine builder's argv from env DOEFF_WHEEL_BUILDER (a JSON list of strings); None when unset; the reason (str) when the value is malformed —
    a malformed value is refused rather than read as unset, so a machine that meant to build elsewhere never builds here."""
    raw = environ.get(WHEEL_BUILDER_ENV, "").strip()
    if not raw:
        return None
    try:
        argv = json.loads(raw)
    except ValueError:
        argv = None
    if isinstance(argv, list) and argv and all(isinstance(word, str) and word for word in argv):
        return argv
    return WHEEL_BUILDER_ENV + " is not a JSON list of non-empty strings; not building on this machine"


def _git(argv: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["git", *argv], capture_output=True, text=True, check=False, env=env)


def borrowed_tree(checkout: Path, sha: str, tree: Path, env: dict[str, str]) -> str | None:
    """Check the sha's cross-section out into tree, a new repository whose HEAD is the sha and whose objects are the checkout's (borrowed through
    objects/info/alternates, not copied) — the checkout is only read. The origin and the shallow boundary are carried over, because a builder names the
    commit to the other machine by its origin. Returns the failure reason (None = checked out)."""
    common = _git(["-C", str(checkout), "rev-parse", "--path-format=absolute", "--git-common-dir"], env)
    if common.returncode != 0:
        return "git rev-parse failed: " + (common.stderr.strip().splitlines() or [""])[-1]
    source = Path(common.stdout.strip())
    origin = _git(["-C", str(checkout), "config", "--get", "remote.origin.url"], env).stdout.strip()
    made = _git(["init", "--quiet", str(tree)], env)
    if made.returncode != 0:
        return "git init failed: " + (made.stderr.strip().splitlines() or [""])[-1]
    (tree / ".git" / "objects" / "info" / "alternates").write_text(str(source / "objects") + "\n", encoding="utf-8")
    if (source / "shallow").is_file():
        shutil.copyfile(source / "shallow", tree / ".git" / "shallow")
    for argv in (
        *([["remote", "add", "origin", origin]] if origin else []),
        ["sparse-checkout", "set", *input_dirs(checkout, sha, env), *ENTRY_DIRS],
        ["update-ref", "--no-deref", "HEAD", sha],
        ["read-tree", "-mu", "HEAD"],
    ):
        done = _git(["-C", str(tree), *argv], env)
        if done.returncode != 0:
            return "git " + argv[0] + " failed: " + (done.stderr.strip().splitlines() or [""])[-1]
    return None


def failure_line(printed: str) -> str:
    """The line of a failed `uv build` that names the cause: the entry's own last line, or the last line when the entry did not speak."""
    lines = [line.strip() for line in printed.splitlines() if line.strip()]
    return next((line for line in reversed(lines) if "doeff_cargo_backend:" in line), lines[-1] if lines else "(no output)")


def away_into(checkout: Path, sha: str, target: Path, env: dict[str, str]) -> str | None:
    """Ask the entry for Rust wheels for the linter's wheel at sha and copy its executable to target (a temporary name) — nothing is compiled on this machine, because
    the caller has read a builder from env DOEFF_WHEEL_BUILDER (see the header comment). Returns the failure reason (None = placed). The entry reads a git working
    tree, so the sha is checked out in a temporary repository (borrowed_tree), removed afterwards."""
    work = Path(tempfile.mkdtemp(prefix="doeff-linter-away-" + sha[:12] + "-"))
    tree = work / "tree"
    try:
        unprepared = borrowed_tree(checkout, sha, tree, env)
        if unprepared:
            return unprepared
        out = work / "out"
        out.mkdir()
        try:
            done = subprocess.run(
                [env.get("UV") or "uv", "build", "--wheel", "--python", WHEEL_PYTHON, "--out-dir", str(out), str(tree / ROOT_CRATE)],
                capture_output=True, text=True, check=False, timeout=BUILD_TIMEOUT_S,
                env={name: value for name, value in env.items() if name != BUILD_COMMIT_ENV},
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            return "the wheel entry did not finish (" + str(error) + "); not building on this machine"
        # The entry's own lines (which store had the wheel, or how the builder built it) go to this script's stderr — stdout stays the one path line.
        sys.stderr.write(done.stderr)
        if done.returncode != 0:
            return f"the wheel entry failed: {failure_line(done.stderr)}; not building on this machine"
        wheels = sorted(out.glob("*.whl"))
        if len(wheels) != 1:
            return f"the wheel entry left {len(wheels)} wheels (want 1); not building on this machine"
        with zipfile.ZipFile(wheels[0]) as wheel:
            members = [name for name in wheel.namelist() if WHEEL_MEMBER.fullmatch(name)]
            if len(members) != 1:
                return "the wheel " + wheels[0].name + " holds no " + BIN_NAME + " executable"
            with wheel.open(members[0]) as source, open(target, "wb") as dest:
                shutil.copyfileobj(source, dest)
        target.chmod(0o755)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    printed = subprocess.run([str(target), "--version"], capture_output=True, text=True, check=False).stdout or ""
    found = COMMIT_PATTERN.search(printed)
    # The wheel's linter names the last commit that changed its inputs (the backend's build commit), which is sha or an ancestor of it — the same linter.
    if found and not found.group(2) and _git(["-C", str(checkout), "merge-base", "--is-ancestor", found.group(1), sha], env).returncode == 0:
        return None
    target.unlink(missing_ok=True)
    return "the linter from the wheel does not name " + sha + " or an ancestor of it: " + printed.strip()


def inputs_key(checkout: Path, sha: str, env: dict[str, str]) -> str | None:
    """Ask the one place that decides the key (the `key` entry of the checkout's scripts/doeff_linter_locked.py) for the sha's build-input key — so that a linter with the same input
    is not rebuilt. If the entry is absent or does not answer, None (no reuse by key; it builds per sha)."""
    script = checkout / KEY_SCRIPT
    if not script.is_file():
        return None
    try:
        done = subprocess.run(
            [sys.executable, str(script), "key", sha],
            cwd=checkout, capture_output=True, text=True, check=False, timeout=KEY_TIMEOUT_S, env=env,
        )
    except subprocess.TimeoutExpired:
        return None
    key = done.stdout.strip()
    return key if done.returncode == 0 and key else None


def placed_key(checkout: Path, placed: Path, env: dict[str, str]) -> str | None:
    """The input key of a cross-section dir in the store — if written, that; if not (a dir built before keys were written), ask using the sha in the dir's name and write it in
    (the same matching as candidate_key in scripts/doeff_linter_locked.py — git is not consulted from then on)."""
    recorded = placed / RECORDED_KEY
    if recorded.is_file():
        return recorded.read_text(encoding="utf-8").strip()
    key = inputs_key(checkout, placed.name, env)
    if key is not None:
        recorded.write_text(key + "\n", encoding="utf-8")
    return key


def _digest(key: str | None) -> str | None:
    """The digest a key ends with (the whole key when it ends with none; None stays None)."""
    found = KEY_DIGEST.search(key) if key is not None else None
    return found.group(1) if found is not None else key


def same_inputs(checkout: Path, store: Path, key: str | None, env: dict[str, str]) -> Path | None:
    """To look in the store for a linter of another sha with the same input key (None if none)."""
    if key is None:
        return None
    for placed in sorted(store.iterdir()):
        if SHA_NAME.fullmatch(placed.name) and (placed / BIN_NAME).is_file() and _digest(placed_key(checkout, placed, env)) == _digest(key):
            return placed / BIN_NAME
    return None


def place(store: Path, sha: str, partial: Path, key: str | None) -> Path:
    """Place the linter at temporary name partial in the sha's cross-section dir and write the input key (key first, binary last by rename — a dir that has the binary
    also has the key)."""
    (store / sha).mkdir(exist_ok=True)
    if key is not None:
        (store / sha / RECORDED_KEY).write_text(key + "\n", encoding="utf-8")
    binary = store / sha / BIN_NAME
    os.replace(partial, binary)
    return binary


class Supply(Enum):
    """How far a call goes when the store does not hold the linter (see the header comment). The value is the command line's option."""

    LOOKUP = "--lookup"  # the store and a copy by input key only
    FETCH = "--fetch"  # also the off-machine entry, never a build on this machine
    BUILD = ""  # also a build on this machine


@dataclass(frozen=True)
class Wanted:
    """The request of one call for the linter of one sha."""

    checkout: Path  # doeff's checkout
    sha: str
    store: Path
    environ: dict[str, str]  # the caller's env
    env: dict[str, str]  # the env for git, without the caller's GIT_ names

    @property
    def binary(self) -> Path:
        """The linter's place in the store."""
        return self.store / self.sha / BIN_NAME

    @property
    def lock(self) -> Path:
        """The file whose flock serializes the calls that place this sha."""
        return self.store / (self.sha + ".lock")

    @property
    def partial(self) -> Path:
        """The temporary name a linter is written to before it is placed by rename."""
        return self.store / (self.sha + ".partial")


def held_or_copied(wanted: Wanted, key: str | None) -> SnapshotReady | None:
    """Answer from the store: the placed linter, or a copy, placed under the sha, of a linter with the same input key. None if neither exists. The caller holds the sha's lock."""
    if wanted.binary.exists():
        return SnapshotReady(wanted.binary, built=False)
    same = same_inputs(wanted.checkout, wanted.store, key, wanted.env)
    if same is None:
        return None
    shutil.copy2(same, wanted.partial)
    return SnapshotReady(place(wanted.store, wanted.sha, wanted.partial, key), built=False)


def from_entry(wanted: Wanted, key: str | None) -> SnapshotReady | SnapshotUnavailable | None:
    """Answer from the off-machine entry: the linter it gave, placed in the store, or the reason it failed or env DOEFF_WHEEL_BUILDER is malformed. None if the machine names no
    builder. The caller holds the sha's lock."""
    builder = wheel_builder(wanted.environ)
    if builder is None:
        return None
    failure = builder if isinstance(builder, str) else away_into(wanted.checkout, wanted.sha, wanted.partial, wanted.env)
    return SnapshotUnavailable(failure) if failure else SnapshotReady(place(wanted.store, wanted.sha, wanted.partial, key), built=True)


def compiled(wanted: Wanted, key: str | None) -> SnapshotReady | SnapshotUnavailable:
    """Build the linter on this machine from the sha's cross-section and place it in the store, or answer the reason it failed. The caller holds the sha's lock."""
    work = Path(tempfile.mkdtemp(prefix="doeff-linter-snapshot-" + wanted.sha[:12] + "-"))
    try:
        failure = extract_inputs(wanted.checkout, wanted.sha, work, wanted.env) or build_into(
            work, wanted.sha, shared_cargo_target(wanted.environ), wanted.partial, wanted.env
        )
        return SnapshotUnavailable(failure) if failure else SnapshotReady(place(wanted.store, wanted.sha, wanted.partial, key), built=True)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def looked_up(wanted: Wanted) -> SnapshotReady | SnapshotUnavailable:
    """Answer from the store only (held_or_copied), or the reason: absent, or another process is building the sha, whose lock is not waited for."""
    # A placed binary is only ever put by rename, so it is read without the lock (a lookup does not queue behind a build of the same sha).
    if wanted.binary.exists():
        return SnapshotReady(wanted.binary, built=False)
    with open(wanted.lock, "w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return SnapshotUnavailable("the linter of " + wanted.sha + " is being built by another process (lookup only — not waited for)")
        return held_or_copied(wanted, inputs_key(wanted.checkout, wanted.sha, wanted.env)) or SnapshotUnavailable(
            "the store " + str(wanted.store) + " has no linter of " + wanted.sha + " (lookup only — not built)"
        )


def fetched(wanted: Wanted) -> SnapshotReady | SnapshotUnavailable:
    """Answer with the linter from the store or the off-machine entry, or with the reason neither gave one. It waits for the sha's lock. It never builds on this machine."""
    with open(wanted.lock, "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        key = inputs_key(wanted.checkout, wanted.sha, wanted.env)
        return held_or_copied(wanted, key) or from_entry(wanted, key) or SnapshotUnavailable(
            WHEEL_BUILDER_ENV + " is not set, and a fetch does not build on this machine"
        )


def built(wanted: Wanted) -> SnapshotReady | SnapshotUnavailable:
    """Answer with the linter from the store, the off-machine entry or a build on this machine, or with the reason the last one tried failed. It waits for the sha's lock. It
    builds here only on a machine that names no builder."""
    with open(wanted.lock, "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        key = inputs_key(wanted.checkout, wanted.sha, wanted.env)
        return held_or_copied(wanted, key) or from_entry(wanted, key) or compiled(wanted, key)


def snapshot_linter(checkout: Path, rev: str, environ: dict[str, str], supply: Supply = Supply.BUILD) -> SnapshotReady | SnapshotUnavailable:
    """Return the store's linter built from the cross-section of doeff's rev, supplying an absent one as far as supply allows (looked_up, fetched, built). The reason if there is
    none, rev is not a commit of the checkout, or the store cannot be created."""
    env = git_environ(environ)
    sha = resolve_commit(checkout, rev, env)
    if not sha:
        return SnapshotUnavailable("commit " + rev + " is not in doeff's " + str(checkout))
    store = snapshot_store(environ)
    try:
        store.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        return SnapshotUnavailable("cannot create store " + str(store) + ": " + str(error))
    wanted = Wanted(checkout, sha, store, environ, env)
    match supply:
        case Supply.LOOKUP:
            return looked_up(wanted)
        case Supply.FETCH:
            return fetched(wanted)
        case Supply.BUILD:
            return built(wanted)
        case _:
            assert_never(supply)


def main(argv: list[str]) -> int:
    """If it can build (with --lookup, find; with --fetch, find or fetch), print the path and return 0; if not, print the reason on one line and return 1; a bad argument returns 2."""
    supply = next((s for s in (Supply.LOOKUP, Supply.FETCH) if argv[:1] == [s.value]), Supply.BUILD)
    args = argv if supply is Supply.BUILD else argv[1:]
    if len(args) != 2:
        print("Usage: uv run --script linter_snapshot.py [--lookup | --fetch] <doeff checkout> <commit>", file=sys.stderr)
        return 2
    got = snapshot_linter(Path(args[0]), args[1], dict(os.environ), supply)
    if isinstance(got, SnapshotReady):
        print(got.path)
        return 0
    print("doeff-linter-snapshot: " + got.reason, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
