const fs = require("node:fs");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { MERGED_FILES } = require("./json-merge.cjs");

const DRIVER = path.join(__dirname, "json-merge.cjs");
const AUTHOR = { name: "Ardia PR shepherd", email: "41898282+github-actions[bot]@users.noreply.github.com" };
const BRANCH_PATTERN = /^[A-Za-z0-9._\/-]+$/;
const NETWORK_COMMANDS = new Set(["fetch", "push"]);
const FINAL_SKIPS = ["conflicts outside the JSON registries"];

function authEnv(token, remote) {
  if (!token || !/^https:\/\//.test(remote || "")) return {};
  const basic = Buffer.from(`x-access-token:${token}`).toString("base64");
  return { GIT_CONFIG_COUNT: "1", GIT_CONFIG_KEY_0: `http.${remote}.extraheader`, GIT_CONFIG_VALUE_0: `AUTHORIZATION: basic ${basic}` };
}

function gitRunner(cwd, token, remote) {
  const base = { ...process.env, GIT_TERMINAL_PROMPT: "0", GIT_AUTHOR_NAME: AUTHOR.name, GIT_AUTHOR_EMAIL: AUTHOR.email, GIT_COMMITTER_NAME: AUTHOR.name, GIT_COMMITTER_EMAIL: AUTHOR.email };
  delete base.LAND_APP_TOKEN;
  delete base.LAND_APP_PRIVATE_KEY;
  const networked = { ...base, ...authEnv(token, remote) };
  return (...args) => {
    const env = NETWORK_COMMANDS.has(args[0]) ? networked : base;
    const result = spawnSync("git", args, { cwd, env, encoding: "utf8", maxBuffer: 1 << 26 });
    return { status: result.status, stdout: result.stdout || "", stderr: result.stderr || "" };
  };
}

function conflictedFiles(mergeTreeOutput) {
  return mergeTreeOutput.split("\n").slice(1).map((line) => line.trim()).filter(Boolean);
}

function mergeMessage(defaultBranch, files) {
  return `Merge ${defaultBranch}: the PR shepherd merged the JSON registries both sides added to\n\n${files.map((file) => `- ${file}`).join("\n")}`;
}

function isFinal(result) {
  return result.outcome === "refused" || (result.outcome === "skipped" && FINAL_SKIPS.some((prefix) => (result.detail || "").startsWith(prefix)));
}

async function mergeMain({ remote, token, branch, expectedHead, defaultBranch = "main", workdir, files = MERGED_FILES, driver = DRIVER, confirm = async () => true, dryRun = false }) {
  if (!BRANCH_PATTERN.test(branch) || branch.startsWith("-") || branch.includes("..")) return { outcome: "skipped", detail: "branch name isn't one the shepherd handles" };
  if (!/^[0-9a-f]{40}$/.test(expectedHead)) return { outcome: "skipped", detail: "head isn't a commit id" };
  fs.mkdirSync(workdir, { recursive: true });
  const git = gitRunner(workdir, token, remote);
  const must = (...args) => {
    const result = git(...args);
    if (result.status !== 0) throw new Error(`git ${args[0]} failed: ${result.stderr.trim().slice(0, 300)}`);
    return result.stdout;
  };
  must("init", "-q");
  must("remote", "add", "origin", remote);
  must("fetch", "-q", "--no-tags", "--filter=blob:none", "origin", `+refs/heads/${defaultBranch}:refs/remotes/origin/${defaultBranch}`, `+refs/heads/${branch}:refs/remotes/origin/pr`);
  const mainSha = must("rev-parse", `refs/remotes/origin/${defaultBranch}`).trim();
  const head = must("rev-parse", "refs/remotes/origin/pr").trim();
  if (head !== expectedHead) return { outcome: "skipped", mainSha, detail: "the branch moved since the shepherd read it" };
  const tree = git("merge-tree", "--write-tree", "--name-only", "--no-messages", "refs/remotes/origin/pr", `refs/remotes/origin/${defaultBranch}`);
  if (tree.status === 0) return { outcome: "skipped", mainSha, detail: `merges cleanly with ${defaultBranch} now` };
  if (tree.status !== 1) throw new Error(`git merge-tree failed: ${tree.stderr.trim().slice(0, 300)}`);
  const conflicted = conflictedFiles(tree.stdout);
  const others = conflicted.filter((file) => !files.includes(file));
  if (!conflicted.length || others.length) return { outcome: "skipped", mainSha, detail: `conflicts outside the JSON registries: ${others.join(", ") || "unknown"}` };
  must("checkout", "-q", "--detach", "refs/remotes/origin/pr");
  fs.writeFileSync(path.join(workdir, ".git", "info", "attributes"), files.map((file) => `/${file} merge=ardia-json`).join("\n") + "\n");
  must("config", "merge.ardia-json.name", "JSON three-way merge");
  must("config", "merge.ardia-json.driver", `node ${JSON.stringify(driver)} %O %A %B %P`);
  const merged = git("merge", "--no-ff", "-m", mergeMessage(defaultBranch, conflicted), `refs/remotes/origin/${defaultBranch}`);
  if (merged.status !== 0) {
    git("merge", "--abort");
    const refusals = merged.stderr.match(/json-merge [^\n]+/g);
    if (!refusals) return { outcome: "error", mainSha, files: conflicted, detail: `git merge failed: ${merged.stderr.trim().slice(0, 300)}` };
    return { outcome: "refused", mainSha, files: conflicted, detail: refusals.join("; ").slice(0, 500) };
  }
  for (const file of conflicted) JSON.parse(fs.readFileSync(path.join(workdir, file), "utf8"));
  const commit = must("rev-parse", "HEAD").trim();
  if (dryRun) return { outcome: "would-merge", mainSha, files: conflicted, head: commit };
  if (!(await confirm())) return { outcome: "skipped", mainSha, detail: "the PR changed while it was being merged" };
  const pushed = git("push", "-q", `--force-with-lease=refs/heads/${branch}:${expectedHead}`, "origin", `HEAD:refs/heads/${branch}`);
  if (pushed.status !== 0) return { outcome: "skipped", mainSha, detail: `push refused: ${pushed.stderr.trim().slice(0, 200)}` };
  return { outcome: "merged", mainSha, files: conflicted, head: commit };
}

async function mergeCandidates({ candidates, remote, token, defaultBranch, root, confirm = async () => true, dryRun = false }) {
  const results = [];
  for (const candidate of candidates) {
    const workdir = path.join(root, String(candidate.number));
    try {
      const result = await mergeMain({ remote, token, branch: candidate.branch, expectedHead: candidate.head, defaultBranch, workdir, dryRun, confirm: () => confirm(candidate) });
      results.push({ number: candidate.number, head: candidate.head, ...result });
    } catch (error) {
      results.push({ number: candidate.number, head: candidate.head, outcome: "error", detail: error.message.slice(0, 300) });
    } finally {
      fs.rmSync(workdir, { recursive: true, force: true });
    }
  }
  return results;
}

module.exports = { mergeMain, mergeCandidates, conflictedFiles, authEnv, isFinal };
