import assert from "node:assert/strict";
import { afterEach, test } from "node:test";

const keychain = new Map();
let unreadable = false;
globalThis.acTestNativeModules = {
  ArdiaKeychain: {
    get: async (account) => (unreadable ? null : (keychain.get(account) ?? null)),
    read: async (account) => (unreadable ? { status: "error", reason: "errSecInteractionNotAllowed" } : keychain.has(account) ? { status: "ok", value: keychain.get(account) } : { status: "missing" }),
    set: async (account, value) => (keychain.set(account, value), true),
    delete: async (account) => keychain.delete(account),
  },
};

const server = { accepted: new Set(), refreshToken: null, issued: 0, refreshCalls: [], graphqlTokens: [], refuse: false, offline: false };

const reply = (status, body) => {
  const text = JSON.stringify(body);
  return { status, ok: status >= 200 && status < 300, headers: new Headers(), text: async () => text, json: async () => JSON.parse(text) };
};

function issue() {
  const n = ++server.issued;
  server.accepted.add(`ghu_access${n}`);
  server.refreshToken = `ghr_refresh${n}`;
  return { access_token: `ghu_access${n}`, token_type: "bearer", expires_in: 28800, refresh_token: `ghr_refresh${n}`, refresh_token_expires_in: 15811200 };
}

globalThis.fetch = async (url, init = {}) => {
  const target = String(url);
  if (target.endsWith("/login/device/code")) return reply(200, { device_code: "device-1", user_code: "ABCD-1234", verification_uri: "https://github.com/login/device", expires_in: 900, interval: 1 });
  if (target.endsWith("/login/oauth/access_token")) {
    const body = new URLSearchParams(String(init.body));
    if (body.get("grant_type") !== "refresh_token") return reply(200, issue());
    server.refreshCalls.push(Object.fromEntries(body));
    if (server.offline) throw new TypeError("network down");
    if (server.refuse || body.get("refresh_token") !== server.refreshToken) return reply(200, { error: "bad_refresh_token" });
    return reply(200, issue());
  }
  if (target.endsWith("/graphql")) {
    const token = String(init.headers.Authorization).replace("Bearer ", "");
    server.graphqlTokens.push(token);
    if (!server.accepted.has(token)) return reply(401, { message: "Bad credentials" });
    return reply(200, { data: { rateLimit: null, search: { nodes: [] }, viewer: { login: "octo", name: null, avatarUrl: "" } } });
  }
  throw new Error(`unexpected request to ${target}`);
};

const { SOURCES, startGithubDeviceFlow, disconnect } = await import("./sources.ts");
const { setAccount } = await import("./store.ts");

const folder = { id: "f", profileId: "default", kind: "pullRequests", sources: ["github"], filters: { authored: true, review: true, team: false }, name: "PRs" };
const fetchFolder = () => SOURCES.github.fetch(folder, { interactive: true });
const kindOf = (promise) => promise.then(() => "fetched", (error) => error.kind);

async function signIn() {
  const flow = await startGithubDeviceFlow("Iv1.clientid");
  await flow.done;
}

function seed(tokens) {
  const access = tokens.access_token ?? "ghu_seeded";
  server.accepted.add(access);
  server.refreshToken = tokens.refresh_token ?? null;
  keychain.set("github", JSON.stringify({ client_id: "Iv1.clientid", ...tokens, access_token: access }));
  setAccount("github", { login: "octo", name: null, avatar: null, connectedAt: 1 });
}

afterEach(async () => {
  unreadable = false;
  await disconnect("github");
  keychain.clear();
  Object.assign(server, { accepted: new Set(), refreshToken: null, issued: 0, refreshCalls: [], graphqlTokens: [], refuse: false, offline: false });
});

test("the device sign-in keeps GitHub's refresh token and the access token's expiry", async () => {
  await signIn();
  const stored = JSON.parse(keychain.get("github"));
  assert.equal(stored.access_token, "ghu_access1");
  assert.equal(stored.refresh_token, "ghr_refresh1", "the refresh token is saved next to the access token");
  assert.ok(stored.expires_at > Date.now() + 7 * 3600_000, "the expiry comes from expires_in");
  assert.equal(stored.client_id, "Iv1.clientid");
});

test("a 401 on an expired access token refreshes it once and the folder keeps updating", async () => {
  await signIn();
  server.accepted.delete("ghu_access1");
  assert.equal(await kindOf(fetchFolder()), "fetched", "the folder updates instead of asking to sign in again");
  assert.equal(server.refreshCalls.length, 1);
  assert.deepEqual(server.refreshCalls[0], { client_id: "Iv1.clientid", grant_type: "refresh_token", refresh_token: "ghr_refresh1" });
  const stored = JSON.parse(keychain.get("github"));
  assert.equal(stored.access_token, "ghu_access2", "the renewed access token is saved");
  assert.equal(stored.refresh_token, "ghr_refresh2", "GitHub's single-use refresh token is replaced by the new one");
  assert.equal(await kindOf(fetchFolder()), "fetched");
  assert.equal(server.refreshCalls.length, 1, "the renewed token is used without another refresh");
});

test("a token inside its last minute is renewed before GitHub refuses it", async () => {
  seed({ access_token: "ghu_old", refresh_token: "ghr_refresh0", expires_at: Date.now() + 20_000 });
  assert.equal(await kindOf(fetchFolder()), "fetched");
  assert.equal(server.refreshCalls.length, 1);
  assert.deepEqual([...new Set(server.graphqlTokens)], ["ghu_access1"], "the expired token is never sent");
});

test("folders that renew at the same moment share one refresh", async () => {
  seed({ access_token: "ghu_old", refresh_token: "ghr_refresh0", expires_at: Date.now() - 1000 });
  const kinds = await Promise.all([kindOf(fetchFolder()), kindOf(fetchFolder()), kindOf(SOURCES.github.resolveGone([{ source: "github", id: "github:PR_1", section: "authored" }], { interactive: true }))]);
  assert.deepEqual(kinds, ["fetched", "fetched", "fetched"]);
  assert.equal(server.refreshCalls.length, 1, "a refresh token works once, so a second refresh would sign the person out");
});

test("a refresh GitHub refuses signs the person out, and a refresh that can't connect doesn't", async () => {
  seed({ access_token: "ghu_old", refresh_token: "ghr_refresh0", expires_at: Date.now() - 1000 });
  server.offline = true;
  assert.equal(await kindOf(fetchFolder()), "network", "no connection is not a sign-out");
  assert.equal(JSON.parse(keychain.get("github")).refresh_token, "ghr_refresh0", "the refresh token is kept to try again");
  server.offline = false;
  server.refuse = true;
  assert.equal(await kindOf(fetchFolder()), "signedOut");
  server.refuse = false;
  assert.equal(await kindOf(fetchFolder()), "fetched", "the stored refresh token still works once GitHub accepts it");
});

test("a Keychain that can't be read is a retryable error, not a sign-out", async () => {
  await signIn();
  unreadable = true;
  assert.equal(await kindOf(fetchFolder()), "other");
  assert.equal(await kindOf(SOURCES.github.resolveGone([{ source: "github", id: "github:PR_1", section: "authored" }], { interactive: true })), "other");
  unreadable = false;
  assert.equal(await kindOf(fetchFolder()), "fetched", "the sign-in is still there once the Keychain reads again");
  assert.equal(server.refreshCalls.length, 0);
});

test("a token with no refresh token, a personal access token or one saved by an older build, signs out on a 401 without a refresh", async () => {
  keychain.set("github", "ghp_personalaccesstoken0123456789");
  setAccount("github", { login: "octo", name: null, avatar: null, connectedAt: 1 });
  assert.equal(await kindOf(fetchFolder()), "signedOut");
  assert.equal(server.refreshCalls.length, 0);
  server.accepted.add("ghp_personalaccesstoken0123456789");
  assert.equal(await kindOf(fetchFolder()), "fetched", "the plain token keeps working while GitHub accepts it");
});
