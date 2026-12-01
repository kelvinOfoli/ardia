const GATE = "Land gate";
const GATE_WORKFLOW = "Land";
const ACTIONS_APP = "github-actions";
const ANCHOR_WORKFLOW = "Conventions";
const ANCHOR_EVENT = "pull_request";
const LINKED_ISSUE_WORKFLOW = "Linked issue";
const TRUSTED = "vouch:trusted";
const GREPTILE_APP = "greptile-apps";
const GREPTILE_CHECK = "Greptile Review";
const HOLD = "hold";
const LAND = "land";
const GREPTILE_WAIVED = "greptile-waived";
const UNVOUCHED = "vouch:unvouched";
const DENOUNCED = "vouch:denounced";
const LABEL_SPECS = [
  { name: LAND, color: "0e8a16", description: "The author says this PR is done: the Land gate may pass and auto-merge may land it" },
  { name: HOLD, color: "d93f0b", description: "Don't merge yet: the Land gate fails while this label is on" },
  { name: GREPTILE_WAIVED, color: "ededed", description: "Land without a Greptile review of the head" },
];
const FAILED_CONCLUSIONS = new Set(["FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"]);
const FAILED_STATES = new Set(["FAILURE", "ERROR"]);
const PENDING_STATES = new Set(["PENDING", "EXPECTED"]);
const CONTEXT_PAGE = 100;
const SUITE_PAGE = 100;
const LABEL_PAGE = 100;
const SWEEP_PAGE = 20;
const LIST_PAGE = 100;
const TITLE_LIMIT = 120;
const SWEEP_DAYS = 3;
const DAY_MS = 24 * 60 * 60 * 1000;
const STATE_ORDER = { success: 0, pending: 1, failure: 2 };

const CONTEXT_FIELDS = `
  pageInfo { hasNextPage endCursor }
  nodes {
    __typename
    ... on CheckRun { databaseId name status conclusion title checkSuite { databaseId app { slug } workflowRun { databaseId event workflow { name } } } }
    ... on StatusContext { context state }
  }`;

const SUITE_FIELDS = `checkSuites(first: ${SUITE_PAGE}) { totalCount nodes { databaseId status conclusion app { slug } workflowRun { databaseId event workflow { name } } } }`;

const PULL_FIELDS = `
  number state isDraft headRefOid updatedAt
  labels(first: ${LABEL_PAGE}) { totalCount nodes { name } }
  commits(last: 1) { nodes { commit { oid ${SUITE_FIELDS} statusCheckRollup { contexts(first: ${CONTEXT_PAGE}, after: $after) { ${CONTEXT_FIELDS} } } } } }`;

const PULL_QUERY = `query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { ${PULL_FIELDS} } }
}`;

const SWEEP_QUERY = `query($owner: String!, $name: String!, $cursor: String, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: ${SWEEP_PAGE}, after: $cursor, orderBy: { field: UPDATED_AT, direction: DESC }) {
      pageInfo { hasNextPage endCursor }
      nodes { ${PULL_FIELDS} }
    }
  }
}`;

const LIST_QUERY = `query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: ${LIST_PAGE}, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes { number headRefOid updatedAt autoMergeRequest { enabledAt } }
    }
  }
}`;

const HEAD_PULLS_QUERY = `query($owner: String!, $name: String!, $sha: GitObjectID!) {
  repository(owner: $owner, name: $name) {
    object(oid: $sha) { ... on Commit { associatedPullRequests(first: 50) { nodes { number state headRefOid } } } }
  }
}`;

function normalizeContext(node) {
  if (!node) return null;
  if (node.__typename === "CheckRun") {
    const suite = node.checkSuite || {};
    const run = suite.workflowRun || null;
    return {
      kind: "check",
      id: node.databaseId || 0,
      suiteId: suite.databaseId || 0,
      app: (suite.app && suite.app.slug) || "",
      workflow: (run && run.workflow && run.workflow.name) || "",
      event: (run && run.event) || "",
      runId: (run && run.databaseId) || 0,
      name: node.name || "",
      status: node.status || "",
      conclusion: node.conclusion || "",
      title: node.title || "",
    };
  }
  if (node.__typename === "StatusContext") return { kind: "status", name: node.context || "", state: node.state || "" };
  return null;
}

function normalizeSuite(node) {
  if (!node) return null;
  const run = node.workflowRun || null;
  return {
    id: node.databaseId || 0,
    status: node.status || "",
    conclusion: node.conclusion || "",
    app: (node.app && node.app.slug) || "",
    workflow: (run && run.workflow && run.workflow.name) || "",
    event: (run && run.event) || "",
    hasRun: Boolean(run),
  };
}

function isGateRun(context) {
  return context.kind === "check" && context.app === ACTIONS_APP && context.name === GATE;
}

function isOwnWorkflow(context) {
  return context.app === ACTIONS_APP && context.workflow === GATE_WORKFLOW;
}

function label(context) {
  return context.workflow ? `${context.workflow} / ${context.name}` : context.name;
}

function latestContexts(contexts) {
  const newestSuite = new Map();
  for (const context of contexts) {
    if (!context || context.kind !== "check" || context.app !== ACTIONS_APP || !context.workflow) continue;
    const key = `${context.workflow}\u0000${context.event}`;
    newestSuite.set(key, Math.max(newestSuite.get(key) || 0, context.suiteId || 0));
  }
  contexts = contexts.filter((context) => !context || context.kind !== "check" || context.app !== ACTIONS_APP || !context.workflow || (context.suiteId || 0) === newestSuite.get(`${context.workflow}\u0000${context.event}`));
  const groups = new Map();
  for (const context of contexts) {
    if (!context || isGateRun(context) || (context.kind === "check" && isOwnWorkflow(context))) continue;
    const key = context.kind === "check" ? `check\u0000${context.app}\u0000${context.workflow}\u0000${context.name}` : `status\u0000${context.name}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(context);
  }
  const latest = [];
  for (const group of groups.values()) {
    if (group[0].kind === "status") {
      latest.push(group[group.length - 1]);
      continue;
    }
    const newest = group.reduce((best, context) => (context.id > best.id ? context : best));
    latest.push(...group.filter((context) => context === newest || (newest.suiteId && context.suiteId === newest.suiteId)));
  }
  return latest;
}

function latestGateRun(contexts) {
  let gate = null;
  for (const context of contexts) {
    if (context && isGateRun(context) && (!gate || context.id > gate.id)) gate = context;
  }
  return gate;
}

function evaluate({ isDraft = false, labels = [], contexts = [], suites = [], complete = true, labelsComplete = true, suitesComplete = true }) {
  const names = new Set(labels);
  const failures = [];
  const waits = [];
  if (names.has(HOLD)) failures.push(`On hold: remove the \`${HOLD}\` label to land`);
  if (!names.has(LAND)) failures.push(`Not in the merge queue: its author adds the \`${LAND}\` label (\`scripts/agent/land <pr>\`) once it's done`);
  if (names.has(DENOUNCED)) failures.push("The author is denounced");
  if (names.has(UNVOUCHED)) failures.push("An unvouched author's PR lands only by a maintainer's hand");
  else if (!names.has(TRUSTED) && !names.has(DENOUNCED)) waits.push("Vouch hasn't labelled the author yet");
  if (isDraft) waits.push("Draft: mark it ready for review");
  if (!complete) waits.push(`More than ${CONTEXT_PAGE} checks and the rest couldn't be read`);
  if (!labelsComplete) waits.push(`More than ${LABEL_PAGE} labels, so a hold could be missed`);
  if (!suitesComplete) waits.push(`More than ${SUITE_PAGE} check suites and the rest couldn't be read`);

  const waived = names.has(GREPTILE_WAIVED);
  const isGreptile = (context) => context.kind === "check" && context.app === GREPTILE_APP && context.name === GREPTILE_CHECK;
  const latest = latestContexts(contexts).filter((context) => !(waived && isGreptile(context)));
  const failed = new Set();
  const running = new Set();
  for (const context of latest) {
    if (context.kind === "check") {
      if (context.status !== "COMPLETED") running.add(label(context));
      else if (FAILED_CONCLUSIONS.has(context.conclusion)) failed.add(label(context));
    } else if (FAILED_STATES.has(context.state)) failed.add(label(context));
    else if (PENDING_STATES.has(context.state)) running.add(label(context));
  }
  const actionSuites = suites.filter((suite) => suite && suite.app === ACTIONS_APP && suite.hasRun && !isOwnWorkflow(suite));
  const newestSuites = new Map();
  for (const suite of actionSuites) {
    const key = `${suite.workflow}\u0000${suite.event}`;
    if (!newestSuites.has(key) || suite.id > newestSuites.get(key).id) newestSuites.set(key, suite);
  }
  const unfinished = [...newestSuites.values()].filter((suite) => suite.status !== "COMPLETED");
  for (const suite of newestSuites.values()) {
    if (suite.status === "COMPLETED" && FAILED_CONCLUSIONS.has(suite.conclusion) && !latest.some((context) => context.kind === "check" && context.suiteId === suite.id)) failed.add(`${suite.workflow || "a workflow"} (no jobs ran)`);
  }
  const runningWorkflows = new Set(latest.filter((context) => context.kind === "check" && context.status !== "COMPLETED").map((context) => context.workflow));
  for (const suite of unfinished) if (!runningWorkflows.has(suite.workflow)) running.add(`${suite.workflow || "a workflow"} (starting)`);
  if (failed.size) failures.push(`Failed: ${[...failed].sort().join(", ")}`);
  if (running.size) waits.push(`Running: ${[...running].sort().join(", ")}`);

  const ranOnHead = (workflow, event) => latest.some((context) => context.kind === "check" && context.app === ACTIONS_APP && context.workflow === workflow && context.event === event);
  const anchor = latest.filter((context) => context.kind === "check" && context.app === ACTIONS_APP && context.workflow === ANCHOR_WORKFLOW && context.event === ANCHOR_EVENT);
  if (!anchor.length) waits.push(`${ANCHOR_WORKFLOW} hasn't started on this head (a fork's workflows wait for a maintainer's approval)`);
  else if (anchor.every((context) => context.status === "COMPLETED") && !anchor.some((context) => context.conclusion === "SUCCESS")) failures.push(`${ANCHOR_WORKFLOW} didn't run on this head`);
  if (!ranOnHead(LINKED_ISSUE_WORKFLOW, "pull_request_target")) waits.push(`${LINKED_ISSUE_WORKFLOW} hasn't checked this head yet`);

  if (!waived) {
    const greptile = latest.filter(isGreptile);
    if (!greptile.length) waits.push(`Greptile hasn't reviewed this head (add \`${GREPTILE_WAIVED}\` to land without it)`);
    else if (greptile.every((context) => context.status === "COMPLETED") && !greptile.every((context) => context.conclusion === "SUCCESS")) {
      const conclusion = greptile.map((context) => context.conclusion || "no result").join(", ").toLowerCase();
      failures.push(`Greptile's review ended ${conclusion}: ask it to review again, or add \`${GREPTILE_WAIVED}\``);
    }
  }

  const state = failures.length ? "failure" : waits.length ? "pending" : "success";
  return { state, reasons: [...failures, ...waits] };
}

function combineVerdicts(entries) {
  if (entries.length === 1) return entries[0][1];
  let state = "success";
  const reasons = [];
  for (const [number, verdict] of entries) {
    if (STATE_ORDER[verdict.state] > STATE_ORDER[state]) state = verdict.state;
    for (const reason of verdict.reasons) reasons.push(`#${number}: ${reason}`);
  }
  return { state, reasons };
}

function gateTitle(verdict) {
  if (verdict.state === "success") return "Ready to land";
  const first = verdict.reasons[0] || "";
  const more = verdict.reasons.length > 1 ? ` (+${verdict.reasons.length - 1} more)` : "";
  const prefix = verdict.state === "failure" ? "Blocked: " : "Waiting: ";
  const room = TITLE_LIMIT - prefix.length - more.length;
  const text = first.length > room ? `${first.slice(0, Math.max(0, room - 1))}…` : first;
  return `${prefix}${text}${more}`;
}

function gateSummary(verdict) {
  if (verdict.state === "success") return "Every check passed, Greptile reviewed this head and nothing holds it. Auto-merge lands it once its conversations are resolved.";
  return verdict.reasons.map((reason) => `- ${reason}`).join("\n");
}

function gatePlan(verdict, previous) {
  const title = gateTitle(verdict);
  const status = verdict.state === "pending" ? "in_progress" : "completed";
  const conclusion = verdict.state === "pending" ? null : verdict.state;
  if (previous) {
    const previousStatus = previous.status === "COMPLETED" ? "completed" : "in_progress";
    const previousConclusion = previous.conclusion ? previous.conclusion.toLowerCase() : null;
    if (previousStatus === status && previousConclusion === conclusion && previous.title === title) return { action: "none", title };
    if (previousStatus === "in_progress") return { action: "update", id: previous.id, status, conclusion, title };
  }
  return { action: "create", status, conclusion, title };
}

function commitOf(node) {
  return (node.commits && node.commits.nodes[0] && node.commits.nodes[0].commit) || null;
}

function toPull(node, contexts, complete) {
  const commit = commitOf(node);
  const suites = (commit && commit.checkSuites) || { totalCount: 0, nodes: [] };
  return {
    ...node,
    number: node.number,
    state: node.state,
    isDraft: node.isDraft,
    head: node.headRefOid,
    labels: node.labels.nodes.map((labelNode) => labelNode.name),
    labelsComplete: node.labels.totalCount === undefined || node.labels.totalCount <= node.labels.nodes.length,
    suites: suites.nodes.map(normalizeSuite).filter(Boolean),
    suitesComplete: suites.totalCount === undefined || suites.totalCount <= suites.nodes.length,
    contexts: contexts.filter(Boolean),
    complete,
  };
}

function pullFromSweepNode(node) {
  const commit = commitOf(node);
  if (!commit) return toPull(node, [], true);
  if (commit.oid !== node.headRefOid) return null;
  const connection = commit.statusCheckRollup && commit.statusCheckRollup.contexts;
  if (!connection) return toPull(node, [], true);
  if (connection.pageInfo.hasNextPage) return null;
  return toPull(node, connection.nodes.map(normalizeContext), true);
}

async function readPull(github, repo, number) {
  let after = null;
  let pull = null;
  const contexts = [];
  for (let page = 0; page < 5; page += 1) {
    const data = await github.graphql(PULL_QUERY, { owner: repo.owner, name: repo.repo, number, after });
    const node = data && data.repository && data.repository.pullRequest;
    if (!node) return null;
    if (pull && node.headRefOid !== pull.headRefOid) return toPull(pull, contexts, false);
    pull = pull || node;
    const commit = commitOf(node);
    if (!commit) return toPull(pull, contexts, true);
    if (commit.oid !== pull.headRefOid) return toPull(pull, contexts, false);
    const connection = commit.statusCheckRollup && commit.statusCheckRollup.contexts;
    if (!connection) return toPull(pull, contexts, true);
    contexts.push(...connection.nodes.map(normalizeContext));
    if (!connection.pageInfo.hasNextPage) return toPull(pull, contexts, true);
    after = connection.pageInfo.endCursor;
  }
  return toPull(pull, contexts, false);
}

async function writeGate(github, repo, sha, contexts, verdict, core, label) {
  const plan = gatePlan(verdict, latestGateRun(contexts));
  if (plan.action === "none") return plan;
  const output = { title: plan.title, summary: gateSummary(verdict) };
  if (plan.action === "update") {
    const params = { owner: repo.owner, repo: repo.repo, check_run_id: plan.id, status: plan.status, output };
    if (plan.conclusion) params.conclusion = plan.conclusion;
    await github.rest.checks.update(params);
  } else {
    const params = { owner: repo.owner, repo: repo.repo, name: GATE, head_sha: sha, status: plan.status, output };
    if (plan.conclusion) params.conclusion = plan.conclusion;
    await github.rest.checks.create(params);
  }
  if (core) core.info(`${label} ${sha.slice(0, 9)}: ${plan.action} ${plan.title}`);
  return plan;
}

async function openPullsAtHead(github, repo, sha) {
  if (!/^[0-9a-f]{40}$/.test(sha || "")) return [];
  const data = await github.graphql(HEAD_PULLS_QUERY, { owner: repo.owner, name: repo.repo, sha });
  const commit = data && data.repository && data.repository.object;
  const nodes = (commit && commit.associatedPullRequests && commit.associatedPullRequests.nodes) || [];
  return nodes.filter((node) => node && node.state === "OPEN" && node.headRefOid === sha).map((node) => node.number);
}

async function gateHead(github, repo, sha, known, core) {
  const numbers = [...new Set([...(known || []), ...(await openPullsAtHead(github, repo, sha))])].sort((a, b) => a - b);
  const pulls = [];
  for (const number of numbers) {
    const pull = await readPull(github, repo, number);
    if (pull && pull.state === "OPEN" && pull.head === sha) pulls.push(pull);
  }
  if (!pulls.length) return null;
  const verdict = combineVerdicts(pulls.map((pull) => [pull.number, evaluate(pull)]));
  return writeGate(github, repo, sha, pulls[0].contexts, verdict, core, pulls.map((pull) => `#${pull.number}`).join(","));
}

async function gatePull(github, repo, pull, core) {
  if (!pull || pull.state !== "OPEN") return null;
  return gateHead(github, repo, pull.head, [pull.number], core);
}

function listedNumbers(listed, sha) {
  return (listed || []).filter((item) => item && item.head && item.head.sha === sha).map((item) => item.number);
}

async function sweep(github, repo, core, { now = Date.now(), dispatch }) {
  const since = now - SWEEP_DAYS * DAY_MS;
  const dispatched = [];
  const failed = [];
  const seenHeads = new Set();
  const send = async (sha, label, numbers) => {
    try {
      await dispatch(sha, numbers);
      dispatched.push(sha);
      if (core) core.info(`${label} ${sha.slice(0, 9)}: verdict changed, gating it in its own run`);
    } catch (error) {
      failed.push(`${label}: ${error.message}`);
    }
  };
  const unchanged = (pull) => pull && gatePlan(evaluate(pull), latestGateRun(pull.contexts)).action === "none";
  let cursor = null;
  const byHead = new Map();
  for (let page = 0; page < 50; page += 1) {
    const data = await github.graphql(SWEEP_QUERY, { owner: repo.owner, name: repo.repo, cursor, after: null });
    const connection = data.repository.pullRequests;
    let older = false;
    for (const node of connection.nodes) {
      if (Date.parse(node.updatedAt) < since) {
        older = true;
        break;
      }
      if (!byHead.has(node.headRefOid)) byHead.set(node.headRefOid, []);
      byHead.get(node.headRefOid).push(node);
    }
    if (older || !connection.pageInfo.hasNextPage) break;
    cursor = connection.pageInfo.endCursor;
  }
  for (const [sha, nodes] of byHead) {
    seenHeads.add(sha);
    const pulls = nodes.map(pullFromSweepNode);
    if (pulls.length === 1 && unchanged(pulls[0])) continue;
    await send(sha, `#${nodes.map((node) => node.number).join(",")}`, nodes.map((node) => node.number));
  }
  cursor = null;
  for (let page = 0; page < 20; page += 1) {
    const data = await github.graphql(LIST_QUERY, { owner: repo.owner, name: repo.repo, cursor });
    const connection = data.repository.pullRequests;
    for (const node of connection.nodes) {
      if (!node.autoMergeRequest || seenHeads.has(node.headRefOid)) continue;
      seenHeads.add(node.headRefOid);
      try {
        if (unchanged(await readPull(github, repo, node.number))) continue;
      } catch (error) {
        failed.push(`#${node.number}: ${error.message}`);
        continue;
      }
      await send(node.headRefOid, `#${node.number}`, [node.number]);
    }
    if (!connection.pageInfo.hasNextPage) break;
    cursor = connection.pageInfo.endCursor;
  }
  if (failed.length) throw new Error(`The sweep couldn't check ${failed.length} head(s): ${failed.join("; ")}`);
  return dispatched;
}

function eventTargets(eventName, payload) {
  if (eventName === "pull_request_target") return { sha: payload.pull_request.head.sha, numbers: [payload.pull_request.number] };
  if (eventName === "workflow_run") return { sha: payload.workflow_run.head_sha, numbers: listedNumbers(payload.workflow_run.pull_requests, payload.workflow_run.head_sha) };
  if (eventName === "check_run") return { sha: payload.check_run.head_sha, numbers: listedNumbers(payload.check_run.pull_requests, payload.check_run.head_sha) };
  return { sweep: true };
}

async function ensureLabels(github, repo) {
  for (const spec of LABEL_SPECS) {
    try {
      await github.rest.issues.getLabel({ owner: repo.owner, repo: repo.repo, name: spec.name });
    } catch (error) {
      if (error.status !== 404) throw error;
      await github.rest.issues.createLabel({ owner: repo.owner, repo: repo.repo, ...spec });
    }
  }
}

function parseNumbers(text) {
  if (!text) return [];
  if (!/^\d{1,7}(,\d{1,7}){0,19}$/.test(text)) throw new Error(`"${String(text).slice(0, 60)}" isn't a list of PR numbers`);
  return text.split(",").map(Number);
}

async function run({ github, context, core, sha = "", numbers = "" }) {
  const repo = context.repo;
  if (sha) {
    if (!/^[0-9a-f]{40}$/.test(sha)) throw new Error(`"${sha.slice(0, 60)}" isn't a commit id`);
    await gateHead(github, repo, sha, parseNumbers(numbers), core);
    return;
  }
  const target = eventTargets(context.eventName, context.payload);
  if (target.sweep) {
    const ref = (context.payload.repository && context.payload.repository.default_branch) || "main";
    const dispatch = (head, known = []) => github.rest.actions.createWorkflowDispatch({ owner: repo.owner, repo: repo.repo, workflow_id: "land.yml", ref, inputs: { sha: head, numbers: known.slice(0, 20).join(",") } });
    await ensureLabels(github, repo);
    await sweep(github, repo, core, { dispatch });
    return;
  }
  await gateHead(github, repo, target.sha, target.numbers, core);
}

module.exports = {
  GATE,
  GATE_WORKFLOW,
  ANCHOR_WORKFLOW,
  GREPTILE_APP,
  GREPTILE_CHECK,
  HOLD,
  LAND,
  GREPTILE_WAIVED,
  LABEL_SPECS,
  SWEEP_DAYS,
  CONTEXT_FIELDS,
  CONTEXT_PAGE,
  normalizeContext,
  normalizeSuite,
  latestContexts,
  latestGateRun,
  evaluate,
  combineVerdicts,
  gateTitle,
  gatePlan,
  eventTargets,
  parseNumbers,
  toPull,
  pullFromSweepNode,
  readPull,
  openPullsAtHead,
  gateHead,
  gatePull,
  sweep,
  run,
};
