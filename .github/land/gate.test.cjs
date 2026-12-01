const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const gate = require("./gate.cjs");

const WORKFLOWS = path.resolve(__dirname, "..", "workflows");
let nextId = 1000;

function run(workflow, name, { app = "github-actions", status = "COMPLETED", conclusion = "SUCCESS", id = (nextId += 1), title = "", suiteId = id, event = workflow ? "pull_request" : "", runId = 0 } = {}) {
  return { kind: "check", id, suiteId, app, workflow, event, runId, name, status, conclusion, title };
}

const conventions = (options = {}) => run("Conventions", "conventions across the repository", options);
const greptile = (options = {}) => run("", gate.GREPTILE_CHECK, { app: gate.GREPTILE_APP, ...options });
const linked = () => run("Linked issue", "linked-issue", { event: "pull_request_target" });
const evalGate = ({ trusted = true, withLinked = true, optedIn = true, ...options }) => gate.evaluate({ ...options, labels: [...(options.labels || []), ...(trusted ? ["vouch:trusted"] : []), ...(optedIn ? ["land"] : [])], contexts: [...(options.contexts || []), ...(withLinked ? [linked()] : [])] });
const green = () => [conventions(), greptile(), run("Checks", "repository, vouch and stale tests")];

test("a head whose checks passed, that Greptile reviewed and nothing holds is ready", () => {
  assert.deepEqual(evalGate({ contexts: green() }), { state: "success", reasons: [] });
});

test("a head Greptile hasn't reviewed waits, which is what let a PR merge unreviewed", () => {
  const verdict = evalGate({ contexts: [conventions(), run("Checks", "repository, vouch and stale tests")] });
  assert.equal(verdict.state, "pending");
  assert.match(verdict.reasons.join("\n"), /Greptile hasn't reviewed/);
});

test("a Greptile review check from another app doesn't count", () => {
  const verdict = evalGate({ contexts: [conventions(), run("", gate.GREPTILE_CHECK, { app: "someone-else" })] });
  assert.equal(verdict.state, "pending");
});

test("a Greptile review that didn't pass blocks until it reviews or the PR is waived", () => {
  for (const conclusion of ["SKIPPED", "NEUTRAL", ""]) {
    const contexts = [conventions(), greptile({ conclusion })];
    assert.equal(evalGate({ contexts }).state, "failure", conclusion);
    assert.equal(evalGate({ contexts, labels: [gate.GREPTILE_WAIVED] }).state, "success", conclusion);
  }
  const skipped = [conventions(), greptile({ conclusion: "SKIPPED" })];
  assert.equal(evalGate({ contexts: [conventions()], labels: [gate.GREPTILE_WAIVED] }).state, "success");
});

test("a running Greptile review waits", () => {
  assert.equal(evalGate({ contexts: [conventions(), greptile({ status: "IN_PROGRESS", conclusion: "" })] }).state, "pending");
});

test("a hold label fails the gate, so auto-merge waits without a local list", () => {
  const verdict = evalGate({ contexts: green(), labels: [gate.HOLD] });
  assert.equal(verdict.state, "failure");
  assert.match(verdict.reasons[0], /hold/);
});

test("an unvouched author's PR never lands on its own, even after run-ci, whose skipped builds would read as passed", () => {
  assert.equal(evalGate({ contexts: green(), labels: ["vouch:unvouched"] }).state, "failure");
  assert.equal(evalGate({ contexts: green(), labels: ["vouch:unvouched", "run-ci"] }).state, "failure");
  assert.equal(evalGate({ contexts: green(), labels: ["vouch:denounced", "run-ci"] }).state, "failure");
});

test("a workflow whose jobs haven't all appeared yet keeps the gate waiting", () => {
  const suites = [{ id: 1, status: "IN_PROGRESS", app: "github-actions", workflow: "Checks", event: "pull_request", hasRun: true }];
  const verdict = evalGate({ contexts: green(), suites });
  assert.equal(verdict.state, "pending");
  assert.match(verdict.reasons.join("\n"), /Checks \(starting\)/);
  const ignored = [
    { id: 2, status: "QUEUED", app: "greptile-apps", workflow: "", hasRun: false },
    { id: 3, status: "IN_PROGRESS", app: "github-actions", workflow: "Land", hasRun: true },
    { id: 4, status: "QUEUED", app: "github-actions", workflow: "", hasRun: false },
  ];
  assert.equal(evalGate({ contexts: green(), suites: ignored }).state, "success");
  assert.equal(evalGate({ contexts: green(), suitesComplete: false }).state, "pending");
});

test("Conventions counts only from a pull_request run", () => {
  assert.equal(evalGate({ contexts: [conventions({ event: "push" }), greptile()] }).state, "pending");
  assert.equal(evalGate({ contexts: [run("Other", "x"), greptile(), { ...conventions(), workflow: "Conventions lookalike" }] }).state, "pending");
});

test("labels that couldn't all be read never read as green", () => {
  assert.equal(evalGate({ contexts: green(), labelsComplete: false }).state, "pending");
});

test("a draft waits", () => {
  assert.equal(evalGate({ contexts: green(), isDraft: true }).state, "pending");
});

test("a head whose workflows haven't started waits instead of passing on an empty list", () => {
  const verdict = evalGate({ contexts: [greptile()] });
  assert.equal(verdict.state, "pending");
  assert.match(verdict.reasons.join("\n"), /Conventions hasn't started/);
});

test("a failed or cancelled check fails the gate, a skipped one doesn't", () => {
  for (const conclusion of ["FAILURE", "CANCELLED", "TIMED_OUT", "ACTION_REQUIRED", "STARTUP_FAILURE"]) {
    const verdict = evalGate({ contexts: [...green(), run("GPUI", "GPUI crates", { conclusion })] });
    assert.equal(verdict.state, "failure", conclusion);
    assert.match(verdict.reasons.join("\n"), /GPUI \/ GPUI crates/);
  }
  assert.equal(evalGate({ contexts: [...green(), run("GPUI", "GPUI crates", { conclusion: "SKIPPED" })] }).state, "success");
  assert.equal(evalGate({ contexts: [...green(), run("GPUI", "GPUI crates", { conclusion: "NEUTRAL" })] }).state, "success");
});

test("a running check waits, and a failure outranks it", () => {
  const running = run("Mac", "build", { status: "IN_PROGRESS", conclusion: "" });
  assert.equal(evalGate({ contexts: [...green(), running] }).state, "pending");
  const verdict = evalGate({ contexts: [...green(), running, run("Linux", "tour", { conclusion: "FAILURE" })] });
  assert.equal(verdict.state, "failure");
  assert.ok(verdict.reasons.some((reason) => /Running: Mac \/ build/.test(reason)));
});

test("only the latest run of a check counts, so a re-run that passed clears an old failure", () => {
  const failed = run("GPUI", "GPUI crates", { conclusion: "FAILURE", id: 10 });
  const passed = run("GPUI", "GPUI crates", { conclusion: "SUCCESS", id: 11 });
  assert.equal(evalGate({ contexts: [...green(), passed, failed] }).state, "success");
  assert.equal(evalGate({ contexts: [...green(), { ...failed, id: 12, suiteId: 12 }, passed] }).state, "failure");
});

test("jobs sharing a name inside one run all count, so a matrix leg's failure isn't hidden", () => {
  const legs = [run("Browser", "browser tests, share ${{ matrix.shard }} of 6", { id: 60, suiteId: 9, conclusion: "FAILURE" }), run("Browser", "browser tests, share ${{ matrix.shard }} of 6", { id: 61, suiteId: 9 })];
  assert.equal(evalGate({ contexts: [...green(), ...legs] }).state, "failure");
  const rerun = run("Browser", "browser tests, share ${{ matrix.shard }} of 6", { id: 70, suiteId: 10 });
  assert.equal(evalGate({ contexts: [...green(), ...legs, rerun] }).state, "success");
});

test("checks with the same name in different workflows are kept apart", () => {
  const verdict = evalGate({ contexts: [...green(), run("GPUI", "gate", { conclusion: "SUCCESS", id: 50 }), run("iOS", "gate", { conclusion: "FAILURE", id: 40 })] });
  assert.equal(verdict.state, "failure");
});

test("commit statuses count: failed fails, pending waits", () => {
  assert.equal(evalGate({ contexts: [...green(), { kind: "status", name: "bug-fix-only", state: "ERROR" }] }).state, "failure");
  assert.equal(evalGate({ contexts: [...green(), { kind: "status", name: "bug-fix-only", state: "PENDING" }] }).state, "pending");
  assert.equal(evalGate({ contexts: [...green(), { kind: "status", name: "bug-fix-only", state: "SUCCESS" }] }).state, "success");
});

test("the gate's own check and the Land workflow's job never block the gate", () => {
  const own = [run("", gate.GATE, { status: "IN_PROGRESS", conclusion: "" }), run("Land", "evaluate", { status: "IN_PROGRESS", conclusion: "" })];
  assert.equal(evalGate({ contexts: [...green(), ...own] }).state, "success");
  assert.equal(evalGate({ contexts: [...green(), run("", gate.GATE, { app: "impostor", conclusion: "FAILURE" })] }).state, "failure");
});

test("a check list that couldn't be read whole never reads as green", () => {
  assert.equal(evalGate({ contexts: green(), complete: false }).state, "pending");
});

test("titles fit and say what blocks", () => {
  assert.equal(gate.gateTitle({ state: "success", reasons: [] }), "Ready to land");
  const long = gate.gateTitle({ state: "pending", reasons: ["x".repeat(400), "y"] });
  assert.ok(long.length <= 120);
  assert.match(long, /^Waiting: x+… \(\+1 more\)$/);
  assert.equal(gate.gateTitle({ state: "failure", reasons: ["On hold"] }), "Blocked: On hold");
});

test("the gate writes only when its verdict changes, and never reopens a finished run", () => {
  const ok = { state: "success", reasons: [] };
  const waiting = { state: "pending", reasons: ["Running: Mac / build"] };
  assert.deepEqual(gate.gatePlan(ok, null), { action: "create", status: "completed", conclusion: "success", title: "Ready to land" });
  const same = { id: 7, status: "COMPLETED", conclusion: "SUCCESS", title: "Ready to land" };
  assert.equal(gate.gatePlan(ok, same).action, "none");
  assert.equal(gate.gatePlan(waiting, same).action, "create");
  const pending = { id: 8, status: "IN_PROGRESS", conclusion: "", title: "Waiting: Running: Mac / build" };
  assert.equal(gate.gatePlan(waiting, pending).action, "none");
  assert.deepEqual(gate.gatePlan(ok, pending), { action: "update", id: 8, status: "completed", conclusion: "success", title: "Ready to land" });
});

test("the newest gate run is the one compared", () => {
  const contexts = [run("", gate.GATE, { id: 3, title: "old" }), run("", gate.GATE, { id: 9, title: "new" }), run("", gate.GATE, { id: 5, app: "impostor" })];
  assert.equal(gate.latestGateRun(contexts).title, "new");
});

test("GraphQL nodes normalize to contexts", () => {
  const check = gate.normalizeContext({
    __typename: "CheckRun",
    databaseId: 4,
    name: "GPUI crates",
    status: "COMPLETED",
    conclusion: "SUCCESS",
    title: null,
    checkSuite: { app: { slug: "github-actions" }, workflowRun: { workflow: { name: "GPUI" } } },
  });
  assert.deepEqual(check, { kind: "check", id: 4, suiteId: 0, app: "github-actions", workflow: "GPUI", event: "", runId: 0, name: "GPUI crates", status: "COMPLETED", conclusion: "SUCCESS", title: "" });
  assert.deepEqual(gate.normalizeContext({ __typename: "StatusContext", context: "bug-fix-only", state: "SUCCESS" }), { kind: "status", name: "bug-fix-only", state: "SUCCESS" });
  assert.equal(gate.normalizeContext({ __typename: "Other" }), null);
  assert.equal(gate.normalizeContext(null), null);
});

function workflowName(text) {
  return /^name: (.+)$/m.exec(text)[1].trim();
}

test("the gate re-runs when any pull request workflow finishes", () => {
  const land = fs.readFileSync(path.join(WORKFLOWS, "land.yml"), "utf8");
  const listed = [.../workflow_run:\n[\s\S]*?workflows:\n((?:\s+- .+\n)+)/.exec(land)[1].matchAll(/- (.+)/g)].map(([, name]) => name.trim()).sort();
  const expected = fs
    .readdirSync(WORKFLOWS)
    .filter((name) => name.endsWith(".yml") && name !== "land.yml")
    .map((name) => fs.readFileSync(path.join(WORKFLOWS, name), "utf8"))
    .filter((text) => /^ {2}(pull_request|pull_request_target):/m.test(text))
    .map(workflowName)
    .sort();
  assert.deepEqual(listed, expected);
  assert.ok(expected.includes(gate.ANCHOR_WORKFLOW));
});

test("the anchor workflow runs on every pull request, with no path filter", () => {
  const text = fs.readFileSync(path.join(WORKFLOWS, "conventions.yml"), "utf8");
  assert.equal(workflowName(text), gate.ANCHOR_WORKFLOW);
  assert.match(text, /^ {2}pull_request:\s*$/m);
  const block = /^ {2}pull_request:\n((?: {4}.+\n)*)/m.exec(text);
  assert.ok(!block || !/paths/.test(block[1]), "Conventions must run on every pull request");
});

test("the Land workflow never checks out or runs pull request code", () => {
  const land = fs.readFileSync(path.join(WORKFLOWS, "land.yml"), "utf8");
  assert.match(land, /ref: \$\{\{ github\.event\.repository\.default_branch \}\}/);
  assert.match(land, /persist-credentials: false/);
  assert.doesNotMatch(land, /head\.ref|head_branch|github\.head_ref|pull_request\.head\.sha \}\}\n\s+persist/);
  assert.match(land, /^permissions: \{\}$/m);
  const evaluateJob = /^ {2}evaluate:\n([\s\S]*?)\n {2}sweep:/m.exec(land)[1];
  const sweepJob = /^ {2}sweep:\n([\s\S]*)$/m.exec(land)[1];
  assert.doesNotMatch(evaluateJob, /contents: write|actions: write|pull-requests: write|issues: write/);
  assert.match(evaluateJob, /checks: write/);
  assert.match(sweepJob, /if: \$\{\{ github\.event_name == 'schedule' \|\| \(github\.event_name == 'workflow_dispatch' && inputs\.sha == ''\) \}\}/);
  assert.doesNotMatch(sweepJob, /checks: write|contents: write/);
  assert.equal(workflowName(land), gate.GATE_WORKFLOW);
});

test("the gate re-runs when a check starts or restarts, not only when it finishes", () => {
  const land = fs.readFileSync(path.join(WORKFLOWS, "land.yml"), "utf8");
  assert.match(land, /workflow_run:\n {4}types: \[requested, in_progress, completed\]/);
  assert.match(land, /check_run:\n {4}types: \[created, rerequested, completed\]/);
});

test("the labels the gate reads are the ones that re-run it", () => {
  const land = fs.readFileSync(path.join(WORKFLOWS, "land.yml"), "utf8");
  for (const name of [gate.HOLD, gate.GREPTILE_WAIVED, "vouch:trusted", "vouch:unvouched", "vouch:denounced"]) assert.ok(land.includes(`"${name}"`), name);
});


test("events map to the head and the pull requests they name", () => {
  assert.deepEqual(gate.eventTargets("pull_request_target", { pull_request: { number: 5, head: { sha: "s5" } } }), { sha: "s5", numbers: [5] });
  assert.deepEqual(gate.eventTargets("workflow_run", { workflow_run: { head_sha: "abc", pull_requests: [] } }), { sha: "abc", numbers: [] });
  assert.deepEqual(gate.eventTargets("check_run", { check_run: { head_sha: "def", pull_requests: [{ number: 2, head: { sha: "def" } }, { number: 3, head: { sha: "old" } }] } }), { sha: "def", numbers: [2] });
  assert.deepEqual(gate.eventTargets("schedule", {}), { sweep: true });
  assert.deepEqual(gate.eventTargets("workflow_dispatch", {}), { sweep: true });
});

const sha = (n) => String(n).repeat(40).slice(0, 40);
const conventionsNode = { __typename: "CheckRun", databaseId: 3, name: "conventions", status: "COMPLETED", conclusion: "SUCCESS", checkSuite: { databaseId: 30, app: { slug: "github-actions" }, workflowRun: { databaseId: 300, event: "pull_request", workflow: { name: "Conventions" } } } };
const greptileNode = { __typename: "CheckRun", databaseId: 2, name: gate.GREPTILE_CHECK, status: "COMPLETED", conclusion: "SUCCESS", checkSuite: { databaseId: 20, app: { slug: gate.GREPTILE_APP }, workflowRun: null } };
const linkedNode = { __typename: "CheckRun", databaseId: 4, name: "linked-issue", status: "COMPLETED", conclusion: "SUCCESS", checkSuite: { databaseId: 31, app: { slug: "github-actions" }, workflowRun: { databaseId: 301, event: "pull_request_target", workflow: { name: "Linked issue" } } } };
const failedNode = { __typename: "CheckRun", databaseId: 40, name: "late", status: "COMPLETED", conclusion: "FAILURE", checkSuite: { databaseId: 41, app: { slug: "github-actions" }, workflowRun: { databaseId: 400, event: "pull_request", workflow: { name: "Mac" } } } };
const gateNode = (status, conclusion, title, id = 9) => ({ __typename: "CheckRun", databaseId: id, name: gate.GATE, status, conclusion, title, checkSuite: { databaseId: 90, app: { slug: "github-actions" }, workflowRun: null } });

function graphNode({ number = 1, state = "OPEN", isDraft = false, head = sha(number), labels = [], contexts = [conventionsNode, greptileNode, linkedNode], hasNextPage = false, oid, updatedAt = new Date().toISOString(), suites = [], autoMerge = false } = {}) {
  return {
    number,
    updatedAt,
    state,
    isDraft,
    headRefOid: head,
    autoMergeRequest: autoMerge ? { enabledAt: updatedAt } : null,
    labels: { totalCount: labels.length + 2, nodes: ["vouch:trusted", "land", ...labels].map((name) => ({ name })) },
    commits: { nodes: [{ commit: { oid: oid || head, checkSuites: { totalCount: suites.length, nodes: suites }, statusCheckRollup: { contexts: { pageInfo: { hasNextPage, endCursor: "c" }, nodes: contexts } } } }] },
  };
}

function fakeGithub({ pulls = {}, search = {}, sweepPages = [], listPages = [[]], pages = {} } = {}) {
  const calls = [];
  const sweepQueue = [...sweepPages];
  const listQueue = [...listPages];
  return {
    calls,
    graphql: async (query, variables) => {
      calls.push({ kind: "graphql", query, variables });
      if (query.includes("associatedPullRequests")) {
        return { repository: { object: { associatedPullRequests: { nodes: (search[variables.sha] || []).map((number) => ({ number, state: "OPEN", headRefOid: variables.sha })) } } } };
      }
      if (query.includes("pullRequest(number")) {
        if (variables.after && pages[variables.number]) return { repository: { pullRequest: pages[variables.number] } };
        return { repository: { pullRequest: pulls[variables.number] || null } };
      }
      if (query.includes("autoMergeRequest { enabledAt } }")) {
        const nodes = listQueue.shift() || [];
        return { repository: { pullRequests: { pageInfo: { hasNextPage: false }, nodes } } };
      }
      const page = sweepQueue.shift();
      if (!page) throw new Error("unexpected sweep query");
      return { repository: { pullRequests: { pageInfo: { hasNextPage: page.more || false, endCursor: "p" }, nodes: page.nodes } } };
    },
    rest: {
      checks: {
        create: async (params) => calls.push({ kind: "create", params }),
        update: async (params) => calls.push({ kind: "update", params }),
      },
      issues: {
        getLabel: async () => ({}),
        createLabel: async (params) => calls.push({ kind: "label", params }),
      },
    },
  };
}

const REPO = { owner: "o", repo: "r" };
const writes = (github) => github.calls.filter((call) => call.kind === "create" || call.kind === "update");

test("a pull request event writes the gate on its head", async () => {
  const github = fakeGithub({ pulls: { 5: graphNode({ number: 5 }) } });
  await gate.run({ github, context: { repo: REPO, eventName: "pull_request_target", payload: { pull_request: { number: 5, head: { sha: sha(5) } } } }, core: null });
  const [create] = writes(github);
  assert.equal(create.params.head_sha, sha(5));
  assert.equal(create.params.name, "Land gate");
  assert.equal(create.params.conclusion, "success");
});

test("two open PRs on one head share the strictest verdict, so a hold on either holds both", async () => {
  const github = fakeGithub({ pulls: { 5: graphNode({ number: 5, head: sha(7) }), 6: graphNode({ number: 6, head: sha(7), labels: ["hold"] }) }, search: { [sha(7)]: [5, 6] } });
  await gate.gateHead(github, REPO, sha(7), [5], null);
  const [create] = writes(github);
  assert.equal(create.params.conclusion, "failure");
  assert.match(create.params.output.summary, /#6: On hold/);
});

test("an event re-reads the PR, so a verdict is never written for a head the PR left", async () => {
  const github = fakeGithub({ pulls: { 5: graphNode({ number: 5, head: sha(8) }) } });
  await gate.gateHead(github, REPO, sha(5), [5], null);
  assert.deepEqual(writes(github), []);
});

test("a pending verdict updates the open gate run instead of adding one", async () => {
  const github = fakeGithub({ pulls: { 1: graphNode({ contexts: [conventionsNode, gateNode("IN_PROGRESS", null, "Waiting: x", 77)] }) } });
  await gate.gateHead(github, REPO, sha(1), [1], null);
  const [update] = writes(github);
  assert.equal(update.kind, "update");
  assert.equal(update.params.check_run_id, 77);
  assert.equal(update.params.status, "in_progress");
  assert.equal(update.params.conclusion, undefined);
});

test("an unchanged verdict writes nothing, which keeps the token's budget", async () => {
  const github = fakeGithub({ pulls: { 1: graphNode({ contexts: [conventionsNode, greptileNode, linkedNode, gateNode("COMPLETED", "SUCCESS", "Ready to land")] }) } });
  await gate.gateHead(github, REPO, sha(1), [1], null);
  assert.deepEqual(writes(github), []);
});

test("a closed pull request is left alone", async () => {
  const github = fakeGithub({ pulls: { 1: graphNode({ state: "MERGED" }) } });
  await gate.gateHead(github, REPO, sha(1), [1], null);
  assert.deepEqual(writes(github), []);
});

test("checks past the first page are read before judging", async () => {
  const github = fakeGithub({ pulls: { 1: graphNode({ hasNextPage: true }) }, pages: { 1: graphNode({ contexts: [failedNode] }) } });
  const pull = await gate.readPull(github, REPO, 1);
  assert.equal(gate.evaluate(pull).state, "failure");
  assert.equal(github.calls.filter((call) => call.kind === "graphql")[1].variables.after, "c");
});

test("a head that moved between pages is never read as complete", async () => {
  const moved = fakeGithub({ pulls: { 1: graphNode({ head: sha(2), oid: sha(3) }) } });
  assert.equal((await gate.readPull(moved, REPO, 1)).complete, false);
  const mid = fakeGithub({ pulls: { 1: graphNode({ hasNextPage: true }) }, pages: { 1: graphNode({ head: sha(4) }) } });
  assert.equal((await gate.readPull(mid, REPO, 1)).complete, false);
});

test("a fork's run, which lists no pull requests, is found by its head", async () => {
  const github = fakeGithub({ search: { [sha(4)]: [4] } });
  assert.deepEqual(await gate.openPullsAtHead(github, REPO, sha(4)), [4]);
  assert.equal(github.calls[0].variables.sha, sha(4));
  assert.deepEqual(await gate.openPullsAtHead(github, REPO, "not-a-sha"), []);
});

test("the sweep writes nothing itself: it hands each changed head to a run serialized with that head's events", async () => {
  const github = fakeGithub({
    sweepPages: [{ nodes: [graphNode({ number: 1, contexts: [conventionsNode, greptileNode, linkedNode, gateNode("COMPLETED", "SUCCESS", "Ready to land")] }), graphNode({ number: 2, labels: ["hold"] }), graphNode({ number: 3, hasNextPage: true })] }],
  });
  const dispatched = [];
  await gate.sweep(github, REPO, null, { dispatch: async (head) => dispatched.push(head) });
  assert.deepEqual(dispatched, [sha(2), sha(3)]);
  assert.deepEqual(writes(github), []);
});

test("a scheduled run dispatches land.yml on the default branch with the head, and a dispatched run gates only that head", async () => {
  const github = fakeGithub({ sweepPages: [{ nodes: [graphNode({ number: 2, labels: ["hold"] })] }], pulls: { 2: graphNode({ number: 2, labels: ["hold"] }) }, search: { [sha(2)]: [2] } });
  const dispatches = [];
  github.rest.actions = { createWorkflowDispatch: async (params) => dispatches.push(params) };
  await gate.run({ github, context: { repo: REPO, eventName: "schedule", payload: { repository: { default_branch: "main" } } }, core: null });
  assert.deepEqual(dispatches, [{ owner: "o", repo: "r", workflow_id: "land.yml", ref: "main", inputs: { sha: sha(2), numbers: "2" } }]);
  await gate.run({ github, context: { repo: REPO, eventName: "workflow_dispatch", payload: {} }, core: null, sha: sha(2) });
  assert.equal(writes(github)[0].params.head_sha, sha(2));
  await assert.rejects(gate.run({ github, context: { repo: REPO, eventName: "workflow_dispatch", payload: {} }, core: null, sha: "main; echo" }), /isn't a commit id/);
});

test("greptile-waived also clears a failed or running Greptile check, never another check", () => {
  for (const options of [{ conclusion: "FAILURE" }, { status: "IN_PROGRESS", conclusion: "" }]) {
    assert.equal(evalGate({ contexts: [conventions(), greptile(options)], labels: [gate.GREPTILE_WAIVED] }).state, "success", JSON.stringify(options));
  }
  assert.equal(evalGate({ contexts: [conventions(), greptile(), run("Mac", "build", { conclusion: "FAILURE" })], labels: [gate.GREPTILE_WAIVED] }).state, "failure");
});

test("the sweep reads a sweep row's rollup only when it belongs to the head", () => {
  assert.equal(gate.pullFromSweepNode(graphNode({ head: sha(1), oid: sha(2) })), null);
  assert.equal(gate.pullFromSweepNode(graphNode({ hasNextPage: true })), null);
  assert.equal(gate.pullFromSweepNode(graphNode()).complete, true);
});

test("one head the sweep can't hand off doesn't stop the rest, and the run still fails", async () => {
  const github = fakeGithub({ sweepPages: [{ nodes: [graphNode({ number: 1, labels: ["hold"] }), graphNode({ number: 2, labels: ["hold"] })] }] });
  const dispatched = [];
  const dispatch = async (head) => {
    if (head === sha(1)) throw new Error("boom");
    dispatched.push(head);
  };
  await assert.rejects(gate.sweep(github, REPO, null, { dispatch }), /#1: boom/);
  assert.deepEqual(dispatched, [sha(2)]);
});

test("the sweep stops at PRs quiet for days but still gates any with auto-merge on", async () => {
  const now = Date.parse("2026-11-30T12:00:00Z");
  const old = new Date(now - (gate.SWEEP_DAYS + 1) * 24 * 60 * 60 * 1000).toISOString();
  const github = fakeGithub({
    sweepPages: [{ more: true, nodes: [graphNode({ number: 1, labels: ["hold"], updatedAt: new Date(now).toISOString() }), graphNode({ number: 2, labels: ["hold"], updatedAt: old })] }],
    listPages: [[{ number: 1, headRefOid: sha(1), autoMergeRequest: { enabledAt: old } }, { number: 2, headRefOid: sha(2), autoMergeRequest: null }, { number: 6, headRefOid: sha(6), autoMergeRequest: { enabledAt: old } }, { number: 7, headRefOid: sha(7), autoMergeRequest: { enabledAt: old } }]],
    pulls: { 6: graphNode({ number: 6, labels: ["hold"], updatedAt: old }), 7: graphNode({ number: 7, updatedAt: old, contexts: [conventionsNode, greptileNode, linkedNode, gateNode("COMPLETED", "SUCCESS", "Ready to land")] }) },
  });
  const dispatched = [];
  await gate.sweep(github, REPO, null, { now, dispatch: async (head) => dispatched.push(head) });
  assert.deepEqual(dispatched, [sha(1), sha(6)]);
});

test("a head waits until Vouch has labelled its author and Linked issue has checked it", () => {
  assert.match(evalGate({ contexts: green(), trusted: false }).reasons.join("\n"), /Vouch hasn't labelled/);
  assert.equal(evalGate({ contexts: green(), trusted: false }).state, "pending");
  assert.match(evalGate({ contexts: green(), withLinked: false }).reasons.join("\n"), /Linked issue hasn't checked/);
});

test("a skipped Conventions run never stands in for one that passed", () => {
  const verdict = evalGate({ contexts: [conventions({ conclusion: "SKIPPED" }), greptile()] });
  assert.equal(verdict.state, "failure");
  assert.match(verdict.reasons.join("\n"), /Conventions didn't run/);
});

test("a workflow that failed before any job ran fails the gate", () => {
  const suites = [{ id: 77, status: "COMPLETED", conclusion: "STARTUP_FAILURE", app: "github-actions", workflow: "Mac", event: "pull_request", hasRun: true }];
  const verdict = evalGate({ contexts: green(), suites });
  assert.equal(verdict.state, "failure");
  assert.match(verdict.reasons.join("\n"), /Mac \(no jobs ran\)/);
});

test("only the newest run of each workflow counts, so a job renamed in a re-run drops its old failure", () => {
  const old = run("Mac", "build (old name)", { id: 300, suiteId: 30, conclusion: "FAILURE" });
  const renamed = run("Mac", "build", { id: 400, suiteId: 40 });
  assert.equal(evalGate({ contexts: [...green(), old, renamed] }).state, "success");
  assert.equal(evalGate({ contexts: [...green(), old] }).state, "failure");
});

test("PRs sharing a head on different sweep pages are judged together", async () => {
  const github = fakeGithub({ sweepPages: [{ more: true, nodes: [graphNode({ number: 1, head: sha(9), contexts: [conventionsNode, greptileNode, linkedNode, gateNode("COMPLETED", "SUCCESS", "Ready to land")] })] }, { nodes: [graphNode({ number: 2, head: sha(9), labels: ["hold"] })] }] });
  const dispatched = [];
  await gate.sweep(github, REPO, null, { dispatch: async (head) => dispatched.push(head) });
  assert.deepEqual(dispatched, [sha(9)]);
});

test("Linked issue runs on every new head, since the gate waits for it there", () => {
  const text = fs.readFileSync(path.join(WORKFLOWS, "linked-issue.yml"), "utf8");
  assert.match(text, /pull_request_target:\n {4}types: \[[^\]]*\bsynchronize\b[^\]]*\]/);
  assert.equal(workflowName(text), "Linked issue");
});

test("a dispatched run gates the PRs the sweep named, so a fork PR the commit lookup misses is still found", async () => {
  const github = fakeGithub({ pulls: { 8: graphNode({ number: 8, head: sha(8), labels: ["hold"] }) } });
  await gate.run({ github, context: { repo: REPO, eventName: "workflow_dispatch", payload: {} }, core: null, sha: sha(8), numbers: "8" });
  assert.equal(writes(github)[0].params.head_sha, sha(8));
  assert.deepEqual(gate.parseNumbers("3,41"), [3, 41]);
  assert.deepEqual(gate.parseNumbers(""), []);
  for (const bad of ["3;4", "-1", "1,,2", "x"]) assert.throws(() => gate.parseNumbers(bad), undefined, bad);
});

test("a Land gate check is recognised whichever suite GitHub put it in", () => {
  const inSuite = run("Conventions", gate.GATE, { id: 900, status: "IN_PROGRESS", conclusion: "", title: "Waiting: x" });
  assert.equal(gate.latestGateRun([inSuite]).id, 900);
  assert.equal(evalGate({ contexts: [...green(), inSuite] }).state, "success");
});

test("a PR lands only after its author opts in with the land label, and hold still overrides", () => {
  const verdict = gate.evaluate({ contexts: [...green(), linked()], labels: ["vouch:trusted"] });
  assert.equal(verdict.state, "failure");
  assert.match(verdict.reasons.join("\n"), /adds the `land` label/);
  assert.equal(gate.evaluate({ contexts: [...green(), linked()], labels: ["vouch:trusted", gate.LAND] }).state, "success");
  assert.equal(gate.evaluate({ contexts: [...green(), linked()], labels: ["vouch:trusted", gate.LAND, gate.HOLD] }).state, "failure");
  assert.ok(gate.LABEL_SPECS.some((spec) => spec.name === gate.LAND));
});

test("adding or removing the land label re-runs the gate", () => {
  const land = fs.readFileSync(path.join(WORKFLOWS, "land.yml"), "utf8");
  assert.ok(land.includes(`"${gate.LAND}"`));
});

test("Linked issue never cancels its own runs, running or pending, which would show a red cancelled check on a busy PR", () => {
  const text = fs.readFileSync(path.join(WORKFLOWS, "linked-issue.yml"), "utf8");
  assert.doesNotMatch(text, /^\s*concurrency:/m, "a concurrency group keeps one pending run and cancels the rest");
});
