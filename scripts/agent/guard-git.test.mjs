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
  if (!("ARDIA_GUARD_COMMON_DIR" in extraEnv)) delete env.ARDIA_GUARD_COMMON_DIR;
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

const agentDir = dirname(source);
const checksScript = join(agentDir, "..", "gpui-checks.sh");
const launcherSource = join(agentDir, "guard-launch");
const fakeBin = join(root, "bin");
const author = ["-c", "user.name=t", "-c", "user.email=t@t"];
let fixtures = 0;

mkdirSync(fakeBin, { recursive: true });
writeFileSync(join(fakeBin, "cargo"), '#!/bin/sh\necho "cargo $*" >> "${FAKE_CARGO_LOG:-/dev/null}"\n[ -z "$FAKE_CARGO_FAILS" ]\n');
chmodSync(join(fakeBin, "cargo"), 0o755);

function quietEnv(extra = {}) {
  const env = { ...process.env, ...extra };
  for (const name of ["ARDIA_SKIP_PUSH_CHECKS", "ARDIA_GUARD_COMMON_DIR", "GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"]) {
    if (!(name in extra)) delete env[name];
  }
  return env;
}

function rustGit(directory, ...args) {
  return execFileSync("git", ["-C", directory, ...author, ...args], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
    env: quietEnv(),
  }).trim();
}

function gitResult(directory, args, extra = {}) {
  return spawnSync("git", ["-C", directory, ...author, ...args], { encoding: "utf8", env: quietEnv(extra) });
}

function write(directory, path, text) {
  mkdirSync(dirname(join(directory, path)), { recursive: true });
  writeFileSync(join(directory, path), text);
}

function commitFile(directory, path, text) {
  mkdirSync(dirname(join(directory, path)), { recursive: true });
  appendFileSync(join(directory, path), text);
  rustGit(directory, "add", path);
  rustGit(directory, "commit", "-q", "-m", path);
}

function rustFixture() {
  const base = join(root, `rust-${++fixtures}`);
  const tree = join(base, "tree");
  const origin = join(base, "origin.git");
  mkdirSync(join(tree, "scripts", "agent"), { recursive: true });
  copyFileSync(checksScript, join(tree, "scripts", "gpui-checks.sh"));
  copyFileSync(source, join(tree, "scripts", "agent", "guard-git"));
  copyFileSync(launcherSource, join(tree, "scripts", "agent", "guard-launch"));
  chmodSync(join(tree, "scripts", "agent", "guard-launch"), 0o755);
  write(tree, "Cargo.toml", "[workspace]\n");
  for (const crate of ["ardia-ui", "ardia-state"]) {
    write(tree, `crates/${crate}/Cargo.toml`, "[package]\n");
    write(tree, `crates/${crate}/src/lib.rs`, `pub fn ${crate.replace("-", "_")}() {}\n`);
  }
  write(tree, "README.md", "hi\n");
  execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin], { env: quietEnv() });
  rustGit(tree, "init", "-q", "-b", "main");
  rustGit(tree, "add", ".");
  rustGit(tree, "commit", "-q", "-m", "init");
  rustGit(tree, "remote", "add", "origin", origin);
  rustGit(tree, "push", "-q", "-u", "origin", "main");
  rustGit(tree, "switch", "-q", "-c", "topic");
  return { base, tree, origin, other: join(base, "other") };
}

function checks(directory, args, { failing = false, log } = {}) {
  const extra = { PATH: `${fakeBin}:${process.env.PATH}`, GPUI_CHECKS_HERE: "1" };
  if (failing) extra.FAKE_CARGO_FAILS = "1";
  if (log) extra.FAKE_CARGO_LOG = log;
  return spawnSync(join(directory, "scripts", "gpui-checks.sh"), args, { cwd: directory, encoding: "utf8", env: quietEnv(extra) });
}

function passingChecks(directory, args = ["--touched", "fmt", "clippy", "test"]) {
  const result = checks(directory, args);
  assert.equal(result.status, 0, result.stderr);
  return result;
}

const markerOf = (directory) => join(rustGit(directory, "rev-parse", "--path-format=absolute", "--git-dir"), "gpui-checks-ok");
const push = (directory, command = "git push", options = {}) => verdict(command, directory, options);

function blockMessage(directory, command = "git push") {
  return spawnSync("python3", [guardOf(shared)], {
    input: JSON.stringify({ tool_input: { command }, cwd: directory }),
    encoding: "utf8",
    env: quietEnv(),
  }).stderr;
}

function mainMovesOn(fixture, label) {
  if (!existsSync(fixture.other)) execFileSync("git", ["clone", "-q", fixture.origin, fixture.other], { env: quietEnv() });
  rustGit(fixture.other, "pull", "-q", "--ff-only");
  commitFile(fixture.other, "third_party/gpui/src/lib.rs", `pub fn ${label}() {}\n`);
  commitFile(fixture.other, "Cargo.lock", `# ${label}\n`);
  commitFile(fixture.other, "crates/ardia-state/src/lib.rs", `pub fn ${label}_state() {}\n`);
  rustGit(fixture.other, "push", "-q", "origin", "HEAD:main");
  rustGit(fixture.tree, "fetch", "-q", "origin");
}

test("a push that carries no Rust change needs no checks", () => {
  const { tree } = rustFixture();
  commitFile(tree, "docs/notes.md", "notes\n");
  assert.equal(existsSync(markerOf(tree)), false);
  for (const command of ["git push", "git push -u origin topic", "git push origin HEAD:refs/heads/topic"]) {
    assert.equal(push(tree, command), "allowed", command);
  }
});

test("a Rust push without a recorded checks run is blocked in every push form", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  for (const command of [
    "git push",
    "git push -u origin topic",
    "git push origin HEAD:main",
    "git push --force-with-lease origin HEAD:refs/heads/topic",
    "git push origin +topic",
    `git -C ${tree} push origin topic`,
    `cd ${tree} && git push`,
    "git status && git push",
  ]) {
    assert.equal(push(tree, command), "blocked", command);
  }
  for (const command of ["git push --dry-run", "git push origin --delete topic", "git push --tags", "git push origin :topic"]) {
    assert.equal(push(tree, command), "allowed", command);
  }
});

test("the block names the command to run", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  const message = blockMessage(tree);
  assert.match(message, /merge base with origin\/main/);
  assert.match(message, /scripts\/gpui-checks\.sh --touched fmt clippy test schema/);
  assert.match(message, /cargo clippy --locked --no-deps -p ardia-ui --all-targets -- -D warnings/);
  assert.match(message, /scripts\/gpui-checks\.sh --record/);
  assert.doesNotMatch(message, /predates the push record/);
});

test("a checkout whose gpui-checks.sh predates the record is told to update first", () => {
  const { tree } = rustFixture();
  writeFileSync(join(tree, "scripts", "gpui-checks.sh"), "#!/bin/sh\nexit 64\n");
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  assert.equal(push(tree), "blocked");
  assert.match(blockMessage(tree), /predates the push record: merge or rebase origin\/main first/);
});

test("a passing run of fmt, clippy and the touched crates' tests lets the push through", () => {
  const { base, tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  const log = join(base, "cargo.log");
  const result = checks(tree, ["--touched", "fmt", "clippy", "test"], { log });
  assert.equal(result.status, 0, result.stderr);
  assert.match(readFileSync(log, "utf8"), /cargo test --locked --no-fail-fast -p ardia-ui\n/);
  assert.match(readFileSync(markerOf(tree), "utf8"), /^tested ardia-ui$/m);
  for (const command of ["git push", "git push -u origin topic", "git push origin HEAD:main", `cd ${tree} && git push`]) {
    assert.equal(push(tree, command), "allowed", command);
  }
});

test("a commit that changes no Rust keeps the recorded run valid", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  passingChecks(tree);
  commitFile(tree, "docs/notes.md", "more notes\n");
  assert.equal(push(tree), "allowed");
});

test("a new Rust commit after the run blocks the push again", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  passingChecks(tree);
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn again() {}\n");
  assert.equal(push(tree), "blocked");
  passingChecks(tree);
  assert.equal(push(tree), "allowed");
});

test("a run that skipped the tests of a touched crate does not count", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  commitFile(tree, "crates/ardia-state/src/lib.rs", "pub fn other() {}\n");
  passingChecks(tree, ["fmt", "clippy"]);
  assert.match(readFileSync(markerOf(tree), "utf8"), /^tested $/m);
  assert.equal(push(tree), "blocked");
  passingChecks(tree, ["--crates", "ardia-state", "fmt", "clippy", "test"]);
  assert.equal(push(tree), "blocked");
  passingChecks(tree, ["--crates", "ardia-state,ardia-ui", "fmt", "clippy", "test"]);
  assert.equal(push(tree), "allowed");
});

test("a workspace manifest change needs every crate's tests", () => {
  const { tree } = rustFixture();
  commitFile(tree, "Cargo.lock", "# lock\n");
  passingChecks(tree, ["--crates", "ardia-ui,ardia-state", "fmt", "clippy", "test"]);
  assert.equal(push(tree), "blocked");
  passingChecks(tree);
  assert.match(readFileSync(markerOf(tree), "utf8"), /^tested all$/m);
  assert.equal(push(tree), "allowed");
});

test("a manifest change among thousands of crate changes still asks for every crate's tests", () => {
  const { tree } = rustFixture();
  for (let index = 0; index < 3000; index += 1) {
    write(tree, `crates/ardia-ui/src/generated_${index}.rs`, `pub fn generated_${index}() {}\n`);
  }
  write(tree, "Cargo.lock", "# lock\n");
  rustGit(tree, "add", "-A");
  rustGit(tree, "commit", "-q", "-m", "many");
  const result = passingChecks(tree);
  assert.match(result.stdout, /touched crates: all/);
  assert.match(readFileSync(markerOf(tree), "utf8"), /^tested all$/m);
  assert.equal(push(tree), "allowed");
});

test("a failing run removes the record", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  passingChecks(tree);
  assert.notEqual(checks(tree, ["--touched", "fmt", "clippy", "test"], { failing: true }).status, 0);
  assert.equal(existsSync(markerOf(tree)), false);
  assert.equal(push(tree), "blocked");
});

test("checks on uncommitted edits count once the same edits are committed", () => {
  const { tree } = rustFixture();
  appendFileSync(join(tree, "crates", "ardia-ui", "src", "lib.rs"), "pub fn pending() {}\n");
  passingChecks(tree);
  rustGit(tree, "commit", "-q", "-am", "pending");
  assert.equal(push(tree), "allowed");
  appendFileSync(join(tree, "crates", "ardia-ui", "src", "lib.rs"), "pub fn drift() {}\n");
  rustGit(tree, "commit", "-q", "-am", "drift");
  assert.equal(push(tree), "blocked");
});

test("an edit of the same size in the same clock tick as the index write is still seen", () => {
  const { tree } = rustFixture();
  const file = join(tree, "crates", "ardia-ui", "src", "lib.rs");
  writeFileSync(file, "pub fn aaaa() {}\n");
  rustGit(tree, "commit", "-q", "-am", "first");
  writeFileSync(file, "pub fn bbbb() {}\n");
  passingChecks(tree);
  rustGit(tree, "commit", "-q", "-am", "second");
  assert.equal(push(tree), "allowed");
});

test("--record runs fmt and the touched crates' tests after a per-crate clippy", () => {
  const { base, tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  const log = join(base, "record.log");
  const result = checks(tree, ["--record"], { log });
  assert.equal(result.status, 0, result.stderr);
  const ran = readFileSync(log, "utf8");
  assert.match(ran, /cargo fmt --check/);
  assert.match(ran, /cargo test --locked --no-fail-fast -p ardia-ui\n/);
  assert.doesNotMatch(ran, /cargo clippy/);
  assert.equal(push(tree), "allowed", blockMessage(tree));
});

test("a worktree keeps its own record", () => {
  const { base, tree } = rustFixture();
  const side = join(base, "side");
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  passingChecks(tree);
  rustGit(tree, "worktree", "add", "-q", "-b", "side", side, "origin/main");
  commitFile(side, "crates/ardia-state/src/lib.rs", "pub fn side() {}\n");
  assert.equal(push(side, "git push -u origin side"), "blocked");
  assert.equal(push(tree, `cd ${side} && git push origin HEAD:refs/heads/side`), "blocked");
  passingChecks(side);
  assert.equal(push(side, "git push -u origin side"), "allowed");
  assert.equal(push(tree, `cd ${side} && git push origin HEAD:refs/heads/side`), "allowed");
  assert.equal(push(tree), "allowed");
});

test("only the session environment skips the checks, and the skip is logged", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn skipped() {}\n");
  assert.equal(push(tree, "ARDIA_SKIP_PUSH_CHECKS=1 git push"), "blocked");
  assert.equal(push(tree, "git push", { extraEnv: { ARDIA_SKIP_PUSH_CHECKS: "1" } }), "allowed");
  const log = join(rustGit(tree, "rev-parse", "--path-format=absolute", "--git-common-dir"), "ardia-skipped-push-checks.log");
  assert.match(readFileSync(log, "utf8"), /\tgit push\n$/);
});

test("merging origin/main keeps the record: main's Rust changes are CI's, not the pusher's", () => {
  const fixture = rustFixture();
  const { tree } = fixture;
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn merged_branch() {}\n");
  passingChecks(tree);
  assert.match(readFileSync(markerOf(tree), "utf8"), /^tested ardia-ui$/m);
  mainMovesOn(fixture, "merged_main");
  rustGit(tree, "merge", "-q", "--no-edit", "origin/main");
  assert.equal(push(tree, "git push -u origin topic"), "allowed");
  assert.equal(push(tree, "git push origin HEAD:main"), "allowed");
});

test("a branch pushed before main moved is judged against main, not its own remote tip", () => {
  const fixture = rustFixture();
  const { tree } = fixture;
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn pushed_early() {}\n");
  passingChecks(tree);
  rustGit(tree, "push", "-q", "-u", "origin", "topic");
  mainMovesOn(fixture, "after_push");
  rustGit(tree, "merge", "-q", "--no-edit", "origin/main");
  assert.equal(push(tree), "allowed");
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn own_follow_up() {}\n");
  assert.equal(push(tree), "blocked");
  const message = blockMessage(tree);
  assert.match(message, /\(crates\/ardia-ui\/src\/lib\.rs\)/);
  assert.doesNotMatch(message, /third_party|Cargo\.lock|ardia-state/);
});

test("rebasing on origin/main keeps the record", () => {
  const fixture = rustFixture();
  const { tree } = fixture;
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn rebased_branch() {}\n");
  passingChecks(tree);
  mainMovesOn(fixture, "rebased_main");
  rustGit(tree, "rebase", "-q", "origin/main");
  assert.equal(push(tree, "git push -u origin topic"), "allowed");
});

test("a merge that changes the pusher's own Rust file needs a new run", () => {
  const fixture = rustFixture();
  const { tree } = fixture;
  commitFile(tree, "crates/ardia-state/src/lib.rs", "pub fn overlap_branch() {}\n");
  passingChecks(tree);
  mainMovesOn(fixture, "overlap_main");
  assert.throws(() => rustGit(tree, "merge", "-q", "--no-edit", "origin/main"));
  writeFileSync(join(tree, "crates", "ardia-state", "src", "lib.rs"), "pub fn resolved() {}\n");
  rustGit(tree, "add", "-A");
  rustGit(tree, "commit", "-q", "--no-edit");
  assert.equal(rustGit(tree, "rev-list", "--count", "--merges", "-1", "HEAD"), "1");
  assert.equal(push(tree), "blocked");
  assert.match(blockMessage(tree), /\(crates\/ardia-state\/src\/lib\.rs\)/);
});

test("an edit that was checked but is not pushed does not count", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn pushed_part() {}\n");
  appendFileSync(join(tree, "crates", "ardia-state", "src", "lib.rs"), "pub fn unpushed_part() {}\n");
  passingChecks(tree);
  rustGit(tree, "checkout", "--", "crates/ardia-state/src/lib.rs");
  assert.equal(push(tree), "blocked");
  assert.match(blockMessage(tree), /different set of Rust changes/);
});

test("a record from before change sets is ignored", () => {
  const { tree } = rustFixture();
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn more() {}\n");
  passingChecks(tree);
  assert.equal(push(tree), "allowed");
  writeFileSync(markerOf(tree), readFileSync(markerOf(tree), "utf8").replace(/^base .*\n/m, ""));
  assert.equal(push(tree), "blocked");
});

const ciRecordOf = (directory) => join(rustGit(directory, "rev-parse", "--path-format=absolute", "--git-dir"), "gpui-checks-ci");
const fakeGhBin = join(root, "gh-bin");
mkdirSync(fakeGhBin, { recursive: true });
writeFileSync(join(fakeGhBin, "gh"), '#!/bin/sh\necho "$*" >> "$FAKE_GH_LOG"\ncase "$*" in *actions/runs/4242*) cat "$FAKE_GH_RUN" ;; *) exit 1 ;; esac\n');
chmodSync(join(fakeGhBin, "gh"), 0o755);

function ciRun(fixture, sha, { conclusion = "success", path = ".github/workflows/agent-check.yml", steps = "fmt clippy test schema", branch = "main", crates = "all" } = {}) {
  writeFileSync(join(fixture.base, "gh-run.json"), JSON.stringify({
    path,
    event: "workflow_dispatch",
    conclusion,
    head_branch: branch,
    display_title: `agent-check ${sha} slottest-1-2: scripts/gpui-checks.sh --crates ${crates} ${steps}`,
  }));
}

const pushWithGh = (fixture) =>
  push(fixture.tree, "git push", {
    extraEnv: { PATH: `${fakeGhBin}:${process.env.PATH}`, FAKE_GH_RUN: join(fixture.base, "gh-run.json"), FAKE_GH_LOG: join(fixture.base, "gh.log") },
  });

test("a passing Agent check run on CI lets the push through only for the Rust change it checked", () => {
  const fixture = rustFixture();
  const { tree } = fixture;
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn before_ci() {}\n");
  const earlier = rustGit(tree, "rev-parse", "HEAD");
  commitFile(tree, "crates/ardia-ui/src/lib.rs", "pub fn on_ci() {}\n");
  const pushed = rustGit(tree, "rev-parse", "HEAD");
  assert.equal(pushWithGh(fixture), "blocked", "no CI record yet");
  writeFileSync(ciRecordOf(tree), "run 4242\n");
  ciRun(fixture, earlier);
  assert.equal(pushWithGh(fixture), "blocked", "a run for a different Rust change");
  ciRun(fixture, pushed, { conclusion: "failure" });
  assert.equal(pushWithGh(fixture), "blocked", "a failed run");
  ciRun(fixture, pushed, { path: ".github/workflows/gpui.yml" });
  assert.equal(pushWithGh(fixture), "blocked", "a run of another workflow");
  ciRun(fixture, pushed, { branch: "agent-check/slottest" });
  assert.equal(pushWithGh(fixture), "blocked", "a workflow taken from a branch, not main");
  ciRun(fixture, pushed, { steps: "fmt test" });
  assert.equal(pushWithGh(fixture), "blocked", "a run without clippy");
  ciRun(fixture, pushed);
  assert.equal(pushWithGh(fixture), "allowed");
  assert.match(readFileSync(join(fixture.base, "gh.log"), "utf8"), /actions\/runs\/4242/);
});

test("a CI run whose crate list scripts/agent/run quoted with printf %q, commas escaped, still names those crates", () => {
  const fixture = rustFixture();
  commitFile(fixture.tree, "crates/ardia-ui/src/lib.rs", "pub fn quoted_crates() {}\n");
  writeFileSync(ciRecordOf(fixture.tree), "run 4242\n");
  const pushed = rustGit(fixture.tree, "rev-parse", "HEAD");
  ciRun(fixture, pushed, { crates: "ardia-app\\,ardia-state" });
  assert.equal(pushWithGh(fixture), "blocked", "the escaped list leaves out the crate the push touched");
  ciRun(fixture, pushed, { crates: "ardia-app\\,ardia-ui" });
  assert.equal(pushWithGh(fixture), "allowed");
});

test("a CI record that GitHub can't confirm doesn't count", () => {
  const fixture = rustFixture();
  commitFile(fixture.tree, "crates/ardia-ui/src/lib.rs", "pub fn unconfirmed() {}\n");
  writeFileSync(ciRecordOf(fixture.tree), "run 777\n");
  ciRun(fixture, rustGit(fixture.tree, "rev-parse", "HEAD"));
  assert.equal(pushWithGh(fixture), "blocked");
});


test("pushes outside a repository with gpui-checks are never judged", () => {
  assert.equal(push(clone, "git push"), "allowed");
});

function launch(directory, args, { command = "git status", extra = {} } = {}) {
  return spawnSync(join(directory, "scripts", "agent", "guard-launch"), args, {
    cwd: directory,
    input: JSON.stringify({ tool_input: { command }, cwd: directory }),
    encoding: "utf8",
    env: quietEnv(extra),
  });
}

const commonOf = (directory) => rustGit(directory, "rev-parse", "--path-format=absolute", "--git-common-dir");

test("the launcher runs origin/main's guard, not the checkout's own copy", () => {
  const { tree, origin } = rustFixture();
  const guardPath = join(tree, "scripts", "agent", "guard-git");
  rustGit(tree, "switch", "-q", "main");
  writeFileSync(guardPath, '#!/bin/sh\necho "newest guard" >&2\nexit 2\n');
  rustGit(tree, "commit", "-q", "-am", "newer guard");
  rustGit(tree, "push", "-q", "origin", "main");
  rustGit(tree, "switch", "-q", "topic");
  assert.notEqual(readFileSync(guardPath, "utf8"), '#!/bin/sh\necho "newest guard" >&2\nexit 2\n');
  const newest = launch(tree, ["guard-git"]);
  assert.equal(newest.status, 2);
  assert.match(newest.stderr, /newest guard/);
  rustGit(tree, "update-ref", "-d", "refs/remotes/origin/main");
  const fallback = launch(tree, ["guard-git"], { command: "git status" });
  assert.equal(fallback.status, 0, fallback.stderr);
  assert.ok(existsSync(origin));
});

test("the launcher's cached guard still knows which checkout is shared", () => {
  const { base, tree } = rustFixture();
  const side = join(base, "side");
  rustGit(tree, "worktree", "add", "-q", "-b", "side", side, "origin/main");
  assert.equal(launch(tree, ["guard-git"], { command: "git stash" }).status, 2);
  assert.equal(launch(side, ["guard-git"], { command: "git stash" }).status, 0);
  assert.equal(launch(side, ["guard-git"], { command: `cd ${tree} && git stash` }).status, 2);
  const store = join(commonOf(tree), "ardia-guard");
  assert.ok(execFileSync("ls", [store], { encoding: "utf8" }).split("\n").some((name) => name.startsWith("guard-git-")));
});

test("the launcher installs a pre-push hook that every worktree's plain git push runs", () => {
  const { base, tree } = rustFixture();
  const side = join(base, "side");
  rustGit(tree, "worktree", "add", "-q", "-b", "side", side, "origin/main");
  assert.equal(launch(tree, ["--install"]).status, 0);
  const common = commonOf(tree);
  assert.ok(existsSync(join(common, "hooks", "pre-push")));
  assert.ok(existsSync(join(common, "ardia-guard", "guard-launch")));

  commitFile(side, "docs/notes.md", "notes\n");
  assert.equal(gitResult(side, ["push", "-q", "origin", "side"]).status, 0);

  commitFile(side, "crates/ardia-ui/src/lib.rs", "pub fn unchecked() {}\n");
  const blocked = gitResult(side, ["push", "-q", "origin", "side"]);
  assert.notEqual(blocked.status, 0);
  assert.match(blocked.stderr, /Blocked: this push carries Rust changes/);
  assert.notEqual(rustGit(side, "rev-parse", "HEAD"), rustGit(side, "rev-parse", "origin/side"));

  const skipped = gitResult(side, ["push", "-q", "origin", "side"], { ARDIA_SKIP_PUSH_CHECKS: "1" });
  assert.equal(skipped.status, 0, skipped.stderr);
  assert.match(readFileSync(join(common, "ardia-skipped-push-checks.log"), "utf8"), /\tgit push origin\n$/);

  assert.equal(gitResult(side, ["push", "-q", "origin", "HEAD:refs/heads/agent-check/snapshot"]).status, 0);
  assert.equal(push(side, "git push origin HEAD:refs/heads/agent-check/snapshot"), "allowed");

  commitFile(side, "crates/ardia-ui/src/lib.rs", "pub fn checked() {}\n");
  assert.notEqual(gitResult(side, ["push", "-q", "origin", "HEAD:refs/heads/checked"]).status, 0);
  passingChecks(side);
  const allowed = gitResult(side, ["push", "-q", "origin", "HEAD:refs/heads/checked"]);
  assert.equal(allowed.status, 0, allowed.stderr);
  assert.equal(gitResult(side, ["push", "-q", "origin", "--delete", "checked"]).status, 0);
});

test("the launcher leaves a pre-push hook it didn't write, and a core.hooksPath, alone", () => {
  const { tree } = rustFixture();
  const hook = join(commonOf(tree), "hooks", "pre-push");
  mkdirSync(dirname(hook), { recursive: true });
  writeFileSync(hook, "#!/bin/sh\nexit 0\n");
  launch(tree, ["--install"]);
  assert.equal(readFileSync(hook, "utf8"), "#!/bin/sh\nexit 0\n");

  const other = rustFixture();
  rustGit(other.tree, "config", "core.hooksPath", ".githooks");
  launch(other.tree, ["--install"]);
  assert.equal(existsSync(join(commonOf(other.tree), "hooks", "pre-push")), false);
});
