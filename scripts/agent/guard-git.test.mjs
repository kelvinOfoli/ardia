import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, chmodSync, copyFileSync, existsSync, mkdtempSync, mkdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const source = join(dirname(fileURLToPath(import.meta.url)), "guard-git");
const root = realpathSync(mkdtempSync(join(tmpdir(), "guard-git-")));
const shared = join(root, "shared");
const worktree = join(root, "worktree");
const clone = join(root, "clone");
const linked = join(root, "linked-guard");

function git(directory, ...args) {
  execFileSync("git", ["-C", directory, ...args], { stdio: "ignore" });
}

mkdirSync(join(shared, "scripts", "agent"), { recursive: true });
mkdirSync(join(shared, "apps"));
copyFileSync(source, join(shared, "scripts", "agent", "guard-git"));
git(shared, "init", "-q", "-b", "work");
git(shared, "add", "scripts");
git(shared, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init");
git(shared, "worktree", "add", "-q", "-b", "feature", worktree);
git(root, "clone", "-q", shared, clone);
symlinkSync(join(shared, "scripts", "agent", "guard-git"), linked);

test.after(() => rmSync(root, { recursive: true, force: true }));

const guardOf = (checkout) => join(checkout, "scripts", "agent", "guard-git");

function verdict(command, cwd = shared, { guard = guardOf(shared), project = shared, extraEnv = {} } = {}) {
  const env = { ...process.env, ...extraEnv };
  if (!("ARDIA_SKIP_PUSH_CHECKS" in extraEnv)) delete env.ARDIA_SKIP_PUSH_CHECKS;
  if (project === null) delete env.CLAUDE_PROJECT_DIR;
  else env.CLAUDE_PROJECT_DIR = project;
  const result = spawnSync("python3", [guard], { input: JSON.stringify({ tool_input: { command }, cwd }), encoding: "utf8", env });
  return result.status === 2 ? "blocked" : result.status === 0 ? "allowed" : `status ${result.status}: ${result.stderr}`;
}

test("destructive commands stay blocked in the shared checkout and its subfolders", () => {
  for (const command of [
    "git checkout -- README.md",
    "git switch main",
    "git restore README.md",
    "git stash",
    "git reset --hard HEAD",
    "git clean -fd",
    "echo hi && git switch main",
  ]) {
    assert.equal(verdict(command), "blocked", command);
    assert.equal(verdict(command, join(shared, "apps")), "blocked", command);
  }
});

test("safe forms pass in the shared checkout", () => {
  for (const command of ["git checkout -b topic", "git restore --staged README.md", "git status", "git show HEAD:README.md"]) {
    assert.equal(verdict(command), "allowed", command);
  }
});

test("a linked worktree and a separate clone may switch, reset, stash and clean", () => {
  for (const command of ["git switch main", "git checkout -- a.txt", "git reset --hard HEAD", "git stash", "git clean -fd", "git restore a.txt"]) {
    assert.equal(verdict(command, worktree), "allowed", `worktree: ${command}`);
    assert.equal(verdict(command, clone), "allowed", `clone: ${command}`);
  }
});

test("the directory a command moves to decides, by cd or git -C", () => {
  assert.equal(verdict(`cd ${worktree} && git switch main`), "allowed");
  assert.equal(verdict(`cd "${clone}" && git reset --hard HEAD`), "allowed");
  assert.equal(verdict(`git -C ${worktree} switch main`), "allowed");
  assert.equal(verdict(`git -C ${shared} switch main`, worktree), "blocked");
  assert.equal(verdict(`cd ${shared} && git stash`, clone), "blocked");
  assert.equal(verdict(`cd ${worktree} && cd ../shared && git clean -fd`, clone), "blocked");
  assert.equal(verdict(`cd ${worktree} && git switch main; cd ${shared} && git stash`), "blocked");
});

test("relative paths resolve from where the command already is", () => {
  assert.equal(verdict("cd ../shared/apps && git stash", worktree), "blocked");
  assert.equal(verdict("cd ../worktree && git switch main", shared), "allowed");
  assert.equal(verdict("git -C ../clone reset --hard HEAD", shared), "allowed");
  assert.equal(verdict("cd apps && cd .. && git stash", shared), "blocked");
  assert.equal(verdict("cd .. && cd shared && git clean -fd", clone), "blocked");
});

test("a subshell's cd ends with the subshell", () => {
  assert.equal(verdict(`(cd ${worktree} && git switch main)`), "allowed");
  assert.equal(verdict(`(cd ${worktree}); git switch main`), "blocked");
  assert.equal(verdict(`echo $(cd ${worktree}) && git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && (cd ${shared}) && git stash`), "allowed");
  assert.equal(verdict(`(cd ${worktree} && echo ")" && git switch main)`), "allowed");
  assert.equal(verdict(`cd ${worktree} && (cd ${shared} && git stash)`), "blocked");
});

test("pushd, popd and cd - follow the directory stack", () => {
  assert.equal(verdict(`pushd ${worktree} && git switch main`), "allowed");
  assert.equal(verdict(`pushd ${worktree} && popd && git switch main`), "blocked");
  assert.equal(verdict(`cd ${worktree} && pushd ${shared} && popd && git stash`), "allowed");
  assert.equal(verdict(`pushd ${worktree} && pushd ${clone} && pushd && git stash`), "allowed");
  assert.equal(verdict(`pushd ${worktree} >/dev/null; popd >/dev/null; git clean -fd`), "blocked");
  assert.equal(verdict(`cd ${worktree} && cd - && git stash`), "blocked");
  assert.equal(verdict(`cd ${shared} && cd - && git stash`, clone), "allowed");
});

test("quoted text that only shows a git command is not a git command", () => {
  for (const command of [
    'echo "git checkout -- x"',
    "echo 'git switch main'",
    'printf "%s\\n" "run git stash, then git reset --hard"',
    'gh pr comment 1 --body "please git clean -fd first"',
    "git log --grep='git reset --hard'",
    'git commit -m "undo with git checkout -- file"',
  ]) {
    assert.equal(verdict(command), "allowed", command);
  }
});

test("command substitutions are commands, quoted or not", () => {
  assert.equal(verdict('echo "$(git stash)"'), "blocked");
  assert.equal(verdict("x=$(git switch main)"), "blocked");
  assert.equal(verdict("echo `git clean -fd`"), "blocked");
  assert.equal(verdict('echo "`git reset --hard`"'), "blocked");
  assert.equal(verdict(`echo "$(cd ${worktree} && git switch main)"`), "allowed");
  assert.equal(verdict(`cd ${worktree} && echo "$(git stash)"`), "allowed");
  assert.equal(verdict(`echo "$(cd ${worktree})" && git stash`), "blocked");
});

test("a cd that may fail keeps the old directory in play", () => {
  assert.equal(verdict(`cd ${worktree}; git switch main`), "blocked");
  assert.equal(verdict(`cd ${worktree}\ngit switch main`), "blocked");
  assert.equal(verdict(`cd ${worktree} || git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && git switch main`), "allowed");
  assert.equal(verdict(`cd ${shared}; git stash`, clone), "blocked");
  assert.equal(verdict(`cd ${root}/missing; git stash`, clone), "allowed");
  assert.equal(verdict(`cd ${worktree} | cat && git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} || exit 1; git switch main`), "allowed");
  assert.equal(verdict(`cd ${worktree} || return; git switch main`), "allowed");
  assert.equal(verdict(`cd ${worktree} || echo failed; git switch main`), "blocked");
  assert.equal(verdict(`cd ${clone} || git stash`, worktree), "allowed");
  assert.equal(verdict(`pushd ${worktree}; git stash`), "blocked");
});

test("an && chain that stops early falls through to the next list in the old directory", () => {
  const missing = join(root, "missing-directory");
  assert.equal(verdict(`cd ${missing} && true; git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && true; git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && echo moved && git stash`), "allowed");
  assert.equal(verdict(`cd ${worktree} && git stash`), "allowed");
  assert.equal(verdict(`cd ${worktree} || exit 1; git stash`), "allowed");
  assert.equal(verdict(`cd ${worktree} && true || exit 1; git stash`), "allowed");
  assert.equal(verdict(`cd ${missing} && cd ${worktree}; git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && false; git stash`), "blocked");
  assert.equal(verdict(`cd ${worktree} && { echo hi; } && git stash`), "allowed");
  assert.equal(verdict(`cd ${worktree} && git show --stat x | head -3 && git stash`), "allowed");
  assert.equal(verdict(`cd ${missing} && git show --stat x | head -3 && git stash`, worktree), "allowed");
  assert.equal(verdict(`cd ${worktree} && git log | head -1; git stash`), "blocked");
});

test("a subshell's exit never moves the outer shell", () => {
  assert.equal(verdict(`(cd ${worktree} || exit 1); git stash`), "blocked");
  assert.equal(verdict(`(cd ${worktree} || exit 1); git stash`, worktree), "allowed");
  assert.equal(verdict(`(cd ${worktree} || exit 1) && git stash`, clone), "allowed");
  assert.equal(verdict(`cd ${worktree} || exit 1; (git stash)`), "allowed");
  assert.equal(verdict("exit 1 | cat; git stash"), "blocked");
  assert.equal(verdict("cat | exit 1; git stash"), "blocked");
  assert.equal(verdict("exit 1 & git stash"), "blocked");
  assert.equal(verdict(`cd ${worktree} || exit 1 & git stash`), "blocked");
  assert.equal(verdict(`cat | cd ${worktree} && git stash`), "blocked");
});

test("a fresh clone made in the same command may switch at once", () => {
  const fresh = join(root, "fresh");
  assert.equal(verdict(`git clone --depth 1 x ${fresh} && cd ${fresh} && git switch -c topic`), "allowed");
});

test("text that only mentions a command is judged by where it would run", () => {
  assert.equal(verdict(`cd ${clone} && python3 - <<'EOF'\nprint("git checkout -- <file>")\nEOF`), "allowed");
  assert.equal(verdict(`python3 - <<'EOF'\nprint("x")\ngit checkout -- file\nEOF`), "blocked");
});

test("the shared checkout is the one the guard lives in, whatever CLAUDE_PROJECT_DIR says", () => {
  assert.equal(verdict("git switch main", shared, { project: null }), "blocked");
  assert.equal(verdict("git switch main", root, { project: null }), "allowed");
  assert.equal(verdict(`cd ${shared} && git stash`, root, { project: null }), "blocked");
  assert.equal(verdict("git switch main", shared, { project: clone }), "blocked");
  assert.equal(verdict("git switch main", clone, { project: clone }), "allowed");
  assert.equal(verdict("git switch main", worktree, { project: root }), "allowed");
  assert.equal(verdict("git switch main", shared, { guard: linked, project: null }), "blocked");
  assert.equal(verdict("git switch main", worktree, { guard: linked, project: null }), "allowed");
});

test("a session started in a worktree still guards the shared checkout and frees its own", () => {
  assert.equal(verdict("git switch main", worktree, { guard: guardOf(worktree), project: worktree }), "allowed");
  assert.equal(verdict("git switch main", shared, { guard: guardOf(worktree), project: worktree }), "blocked");
});

test("outside any repository nothing is blocked", () => {
  assert.equal(verdict("git stash", root), "allowed");
});

const rust = join(root, "rust");
const rustTree = join(rust, "tree");
const rustWorktree = join(rust, "worktree");
const origin = join(rust, "origin.git");
const fakeBin = join(rust, "bin");
const checksScript = join(dirname(source), "..", "gpui-checks.sh");
const author = ["-c", "user.name=t", "-c", "user.email=t@t"];

function rustGit(directory, ...args) {
  return execFileSync("git", ["-C", directory, ...author, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
}

function commitFile(directory, path, text) {
  mkdirSync(dirname(join(directory, path)), { recursive: true });
  appendFileSync(join(directory, path), text);
  rustGit(directory, "add", path);
  rustGit(directory, "commit", "-q", "-m", path);
}

function checks(directory, args, { failing = false } = {}) {
  const env = { ...process.env, PATH: `${fakeBin}:${process.env.PATH}` };
  if (failing) env.FAKE_CARGO_FAILS = "1";
  return spawnSync(join(directory, "scripts", "gpui-checks.sh"), args, { cwd: directory, encoding: "utf8", env });
}

const markerOf = (directory) => join(rustGit(directory, "rev-parse", "--path-format=absolute", "--git-dir"), "gpui-checks-ok");
const push = (directory, command = "git push", options = {}) => verdict(command, directory, options);

mkdirSync(fakeBin, { recursive: true });
writeFileSync(join(fakeBin, "cargo"), '#!/bin/sh\necho "cargo $*" >> "${FAKE_CARGO_LOG:-/dev/null}"\n[ -z "$FAKE_CARGO_FAILS" ]\n');
chmodSync(join(fakeBin, "cargo"), 0o755);
mkdirSync(join(rustTree, "scripts", "agent"), { recursive: true });
copyFileSync(checksScript, join(rustTree, "scripts", "gpui-checks.sh"));
copyFileSync(source, join(rustTree, "scripts", "agent", "guard-git"));
writeFileSync(join(rustTree, "Cargo.toml"), "[workspace]\n");
mkdirSync(join(rustTree, "crates", "ardia-ui", "src"), { recursive: true });
mkdirSync(join(rustTree, "crates", "ardia-state", "src"), { recursive: true });
writeFileSync(join(rustTree, "crates", "ardia-ui", "Cargo.toml"), "[package]\n");
writeFileSync(join(rustTree, "crates", "ardia-ui", "src", "lib.rs"), "pub fn ui() {}\n");
writeFileSync(join(rustTree, "crates", "ardia-state", "Cargo.toml"), "[package]\n");
writeFileSync(join(rustTree, "crates", "ardia-state", "src", "lib.rs"), "pub fn state() {}\n");
writeFileSync(join(rustTree, "README.md"), "hi\n");
execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
rustGit(rustTree, "init", "-q", "-b", "main");
rustGit(rustTree, "add", ".");
rustGit(rustTree, "commit", "-q", "-m", "init");
rustGit(rustTree, "remote", "add", "origin", origin);
rustGit(rustTree, "push", "-q", "-u", "origin", "main");
rustGit(rustTree, "switch", "-q", "-c", "topic");

test("a push that carries no Rust change needs no checks", () => {
  commitFile(rustTree, "docs/notes.md", "notes\n");
  assert.equal(existsSync(markerOf(rustTree)), false);
  for (const command of ["git push", "git push -u origin topic", "git push origin HEAD:refs/heads/topic"]) {
    assert.equal(push(rustTree, command), "allowed", command);
  }
});

test("a Rust push without a recorded checks run is blocked in every push form", () => {
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  for (const command of [
    "git push",
    "git push -u origin topic",
    "git push origin HEAD:main",
    "git push --force-with-lease origin HEAD:refs/heads/topic",
    "git push origin +topic",
    `git -C ${rustTree} push origin topic`,
    `cd ${rustTree} && git push`,
    "git status && git push",
  ]) {
    assert.equal(push(rustTree, command), "blocked", command);
  }
  for (const command of ["git push --dry-run", "git push origin --delete topic", "git push --tags", "git push origin :topic"]) {
    assert.equal(push(rustTree, command), "allowed", command);
  }
});

test("the block names the command to run", () => {
  const result = spawnSync("python3", [guardOf(shared)], {
    input: JSON.stringify({ tool_input: { command: "git push" }, cwd: rustTree }),
    encoding: "utf8",
    env: { ...process.env, ARDIA_SKIP_PUSH_CHECKS: "" },
  });
  assert.equal(result.status, 2);
  assert.match(result.stderr, /merge base with origin\/main/);
  assert.match(result.stderr, /scripts\/gpui-checks\.sh --touched fmt clippy test schema/);
  assert.match(result.stderr, /cargo clippy --locked --no-deps -p ardia-ui --all-targets -- -D warnings/);
  assert.match(result.stderr, /scripts\/gpui-checks\.sh --record/);
});

test("a passing run of fmt, clippy and the touched crates' tests lets the push through", () => {
  const log = join(rust, "cargo.log");
  const result = spawnSync(join(rustTree, "scripts", "gpui-checks.sh"), ["--touched", "fmt", "clippy", "test"], {
    cwd: rustTree,
    encoding: "utf8",
    env: { ...process.env, PATH: `${fakeBin}:${process.env.PATH}`, FAKE_CARGO_LOG: log },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(readFileSync(log, "utf8"), /cargo test --locked --no-fail-fast -p ardia-ui\n/);
  assert.match(readFileSync(markerOf(rustTree), "utf8"), /^tested ardia-ui$/m);
  for (const command of ["git push", "git push -u origin topic", "git push origin HEAD:main", `cd ${rustTree} && git push`]) {
    assert.equal(push(rustTree, command), "allowed", command);
  }
});

test("a commit that changes no Rust keeps the recorded run valid", () => {
  commitFile(rustTree, "docs/notes.md", "more notes\n");
  assert.equal(push(rustTree), "allowed");
});

test("a new Rust commit after the run blocks the push again", () => {
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn again() {}\n");
  assert.equal(push(rustTree), "blocked");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustTree), "allowed");
});

test("a run that skipped the tests of a touched crate does not count", () => {
  commitFile(rustTree, "crates/ardia-state/src/lib.rs", "pub fn other() {}\n");
  assert.equal(checks(rustTree, ["fmt", "clippy"]).status, 0);
  assert.match(readFileSync(markerOf(rustTree), "utf8"), /^tested $/m);
  assert.equal(push(rustTree), "blocked");
  assert.equal(checks(rustTree, ["--crates", "ardia-state", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustTree), "blocked");
  assert.equal(checks(rustTree, ["--crates", "ardia-state,ardia-ui", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustTree), "allowed");
});

test("a workspace manifest change needs every crate's tests", () => {
  commitFile(rustTree, "Cargo.lock", "# lock\n");
  assert.equal(checks(rustTree, ["--crates", "ardia-ui,ardia-state", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustTree), "blocked");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  assert.match(readFileSync(markerOf(rustTree), "utf8"), /^tested all$/m);
  assert.equal(push(rustTree), "allowed");
});

test("a failing run removes the record", () => {
  assert.notEqual(checks(rustTree, ["--touched", "fmt", "clippy", "test"], { failing: true }).status, 0);
  assert.equal(existsSync(markerOf(rustTree)), false);
  assert.equal(push(rustTree), "blocked");
});

test("checks on uncommitted edits count once the same edits are committed", () => {
  appendFileSync(join(rustTree, "crates", "ardia-ui", "src", "lib.rs"), "pub fn pending() {}\n");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  rustGit(rustTree, "commit", "-q", "-am", "pending");
  assert.equal(push(rustTree), "allowed");
  appendFileSync(join(rustTree, "crates", "ardia-ui", "src", "lib.rs"), "pub fn drift() {}\n");
  rustGit(rustTree, "commit", "-q", "-am", "drift");
  assert.equal(push(rustTree), "blocked");
});

test("--record runs fmt and the touched crates' tests after a per-crate clippy", () => {
  const log = join(rust, "record.log");
  const result = spawnSync(join(rustTree, "scripts", "gpui-checks.sh"), ["--record"], {
    cwd: rustTree,
    encoding: "utf8",
    env: { ...process.env, PATH: `${fakeBin}:${process.env.PATH}`, FAKE_CARGO_LOG: log },
  });
  assert.equal(result.status, 0, result.stderr);
  const ran = readFileSync(log, "utf8");
  assert.match(ran, /cargo fmt --check/);
  assert.match(ran, /cargo test --locked --no-fail-fast -p /);
  assert.doesNotMatch(ran, /cargo clippy/);
  assert.equal(push(rustTree), "allowed");
});

test("a worktree keeps its own record", () => {
  rustGit(rustTree, "worktree", "add", "-q", "-b", "side", rustWorktree, "origin/main");
  commitFile(rustWorktree, "crates/ardia-state/src/lib.rs", "pub fn side() {}\n");
  assert.equal(push(rustWorktree, "git push -u origin side"), "blocked");
  assert.equal(push(rustTree, `cd ${rustWorktree} && git push origin HEAD:refs/heads/side`), "blocked");
  assert.equal(checks(rustWorktree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustWorktree, "git push -u origin side"), "allowed");
  assert.equal(push(rustTree, `cd ${rustWorktree} && git push origin HEAD:refs/heads/side`), "allowed");
});

test("only the session environment skips the checks, and the skip is logged", () => {
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn skipped() {}\n");
  assert.equal(push(rustTree, "ARDIA_SKIP_PUSH_CHECKS=1 git push"), "blocked");
  assert.equal(push(rustTree, "git push", { extraEnv: { ARDIA_SKIP_PUSH_CHECKS: "1" } }), "allowed");
  const log = join(rustGit(rustTree, "rev-parse", "--path-format=absolute", "--git-common-dir"), "ardia-skipped-push-checks.log");
  assert.match(readFileSync(log, "utf8"), /\tgit push\n$/);
});

const other = join(rust, "other");

function mainMovesOn(label) {
  if (!existsSync(other)) execFileSync("git", ["clone", "-q", origin, other]);
  rustGit(other, "pull", "-q", "--ff-only");
  commitFile(other, "third_party/gpui/src/lib.rs", `pub fn ${label}() {}\n`);
  commitFile(other, "Cargo.lock", `# ${label}\n`);
  commitFile(other, "crates/ardia-state/src/lib.rs", `pub fn ${label}_state() {}\n`);
  rustGit(other, "push", "-q", "origin", "HEAD:main");
  rustGit(rustTree, "fetch", "-q", "origin");
}

function blockMessage(directory) {
  return spawnSync("python3", [guardOf(shared)], {
    input: JSON.stringify({ tool_input: { command: "git push" }, cwd: directory }),
    encoding: "utf8",
    env: { ...process.env, ARDIA_SKIP_PUSH_CHECKS: "" },
  }).stderr;
}

test("merging origin/main keeps the record: main's Rust changes are CI's, not the pusher's", () => {
  rustGit(rustTree, "switch", "-q", "-c", "merger", "origin/main");
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn merged_branch() {}\n");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  assert.match(readFileSync(markerOf(rustTree), "utf8"), /^tested ardia-ui$/m);
  mainMovesOn("merged_main");
  rustGit(rustTree, "merge", "-q", "--no-edit", "origin/main");
  assert.equal(push(rustTree, "git push -u origin merger"), "allowed");
  assert.equal(push(rustTree, "git push origin HEAD:main"), "allowed");
});

test("a branch pushed before main moved is judged against main, not its own remote tip", () => {
  rustGit(rustTree, "push", "-q", "-u", "origin", "merger");
  mainMovesOn("after_push");
  rustGit(rustTree, "merge", "-q", "--no-edit", "origin/main");
  assert.equal(push(rustTree), "allowed");
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn own_follow_up() {}\n");
  assert.equal(push(rustTree), "blocked");
  const message = blockMessage(rustTree);
  assert.match(message, /\(crates\/ardia-ui\/src\/lib\.rs\)/);
  assert.doesNotMatch(message, /third_party|Cargo\.lock|ardia-state/);
});

test("rebasing on origin/main keeps the record", () => {
  rustGit(rustTree, "switch", "-q", "-c", "rebaser", "origin/main");
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn rebased_branch() {}\n");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  mainMovesOn("rebased_main");
  rustGit(rustTree, "rebase", "-q", "origin/main");
  assert.equal(push(rustTree, "git push -u origin rebaser"), "allowed");
});

test("a merge that changes the pusher's own Rust file needs a new run", () => {
  rustGit(rustTree, "switch", "-q", "-c", "overlap", "origin/main");
  commitFile(rustTree, "crates/ardia-state/src/lib.rs", "pub fn overlap_branch() {}\n");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  mainMovesOn("overlap_main");
  assert.throws(() => rustGit(rustTree, "merge", "-q", "--no-edit", "origin/main"));
  writeFileSync(join(rustTree, "crates", "ardia-state", "src", "lib.rs"), "pub fn resolved() {}\n");
  rustGit(rustTree, "add", "-A");
  rustGit(rustTree, "commit", "-q", "--no-edit");
  assert.equal(rustGit(rustTree, "rev-list", "--count", "--merges", "-1", "HEAD"), "1");
  assert.equal(push(rustTree), "blocked");
  assert.match(blockMessage(rustTree), /\(crates\/ardia-state\/src\/lib\.rs\)/);
});

test("an edit that was checked but is not pushed does not count", () => {
  rustGit(rustTree, "switch", "-q", "-c", "partial", "origin/main");
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn pushed_part() {}\n");
  appendFileSync(join(rustTree, "crates", "ardia-state", "src", "lib.rs"), "pub fn unpushed_part() {}\n");
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  rustGit(rustTree, "checkout", "--", "crates/ardia-state/src/lib.rs");
  assert.equal(push(rustTree), "blocked");
  assert.match(blockMessage(rustTree), /different set of Rust changes/);
});

test("a record from before change sets is ignored", () => {
  assert.equal(checks(rustTree, ["--touched", "fmt", "clippy", "test"]).status, 0);
  assert.equal(push(rustTree), "allowed");
  const record = readFileSync(markerOf(rustTree), "utf8");
  writeFileSync(markerOf(rustTree), record.replace(/^base .*\n/m, ""));
  assert.equal(push(rustTree), "blocked");
});

const ciRecordOf = (directory) => join(rustGit(directory, "rev-parse", "--path-format=absolute", "--git-dir"), "gpui-checks-ci");
const fakeGhBin = join(rust, "gh-bin");
const fakeGhRun = join(rust, "gh-run.json");
mkdirSync(fakeGhBin, { recursive: true });
writeFileSync(join(fakeGhBin, "gh"), '#!/bin/sh\necho "$*" >> "$FAKE_GH_LOG"\ncase "$*" in *actions/runs/4242*) cat "$FAKE_GH_RUN" ;; *) exit 1 ;; esac\n');
chmodSync(join(fakeGhBin, "gh"), 0o755);

function ciRun(sha, { conclusion = "success", path = ".github/workflows/agent-check.yml", steps = "fmt clippy test schema", branch = "main" } = {}) {
  writeFileSync(fakeGhRun, JSON.stringify({
    path,
    event: "workflow_dispatch",
    conclusion,
    head_branch: branch,
    display_title: `agent-check ${sha} slottest-1-2: scripts/gpui-checks.sh --crates all ${steps}`,
  }));
}

const pushWithGh = (directory) =>
  push(directory, "git push", { extraEnv: { PATH: `${fakeGhBin}:${process.env.PATH}`, FAKE_GH_RUN: fakeGhRun, FAKE_GH_LOG: join(rust, "gh.log") } });

test("a passing Agent check run on CI lets the push through only for the Rust change it checked", () => {
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn before_ci() {}\n");
  const earlier = rustGit(rustTree, "rev-parse", "HEAD");
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn on_ci() {}\n");
  const pushed = rustGit(rustTree, "rev-parse", "HEAD");
  assert.equal(pushWithGh(rustTree), "blocked", "no CI record yet");
  writeFileSync(ciRecordOf(rustTree), "run 4242\n");
  ciRun(earlier);
  assert.equal(pushWithGh(rustTree), "blocked", "a run for a different Rust change");
  ciRun(pushed, { conclusion: "failure" });
  assert.equal(pushWithGh(rustTree), "blocked", "a failed run");
  ciRun(pushed, { path: ".github/workflows/gpui.yml" });
  assert.equal(pushWithGh(rustTree), "blocked", "a run of another workflow");
  ciRun(pushed, { branch: "agent-check/slottest" });
  assert.equal(pushWithGh(rustTree), "blocked", "a workflow taken from a branch, not main");
  ciRun(pushed, { steps: "fmt test" });
  assert.equal(pushWithGh(rustTree), "blocked", "a run without clippy");
  ciRun(pushed);
  assert.equal(pushWithGh(rustTree), "allowed");
  assert.match(readFileSync(join(rust, "gh.log"), "utf8"), /actions\/runs\/4242/);
});

test("a CI record that GitHub can't confirm doesn't count", () => {
  commitFile(rustTree, "crates/ardia-ui/src/lib.rs", "pub fn unconfirmed() {}\n");
  writeFileSync(ciRecordOf(rustTree), "run 777\n");
  ciRun(rustGit(rustTree, "rev-parse", "HEAD"));
  assert.equal(pushWithGh(rustTree), "blocked");
});

test("pushes outside a repository with gpui-checks are never judged", () => {
  assert.equal(push(clone, "git push"), "allowed");
});
