#!/usr/bin/env node
const crypto = require("node:crypto");

const API = "https://api.github.com";
const JWT_LIFETIME_S = 540;
const CLOCK_SKEW_S = 60;

function base64url(input) {
  return Buffer.from(input).toString("base64").replace(/=+$/, "").replace(/\+/g, "-").replace(/\//g, "_");
}

function appJwt(appId, privateKey, nowSeconds = Math.floor(Date.now() / 1000)) {
  if (!/^\d+$/.test(String(appId))) throw new Error("The App ID must be a number");
  const header = base64url(JSON.stringify({ alg: "RS256", typ: "JWT" }));
  const payload = base64url(JSON.stringify({ iat: nowSeconds - CLOCK_SKEW_S, exp: nowSeconds + JWT_LIFETIME_S, iss: String(appId) }));
  const signature = crypto.createSign("RSA-SHA256").update(`${header}.${payload}`).sign(privateKey);
  return `${header}.${payload}.${base64url(signature)}`;
}

async function request(fetchImpl, method, url, token, body) {
  const response = await fetchImpl(url, {
    method,
    headers: {
      accept: "application/vnd.github+json",
      authorization: `Bearer ${token}`,
      "x-github-api-version": "2022-11-28",
      "user-agent": "ardia-land",
      ...(body ? { "content-type": "application/json" } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`${method} ${url.replace(API, "")} answered ${response.status}: ${text.slice(0, 200)}`);
  return text ? JSON.parse(text) : null;
}

async function installationToken({ appId, privateKey, owner, repo, permissions, fetchImpl = fetch, now }) {
  const jwt = appJwt(appId, privateKey, now);
  const installation = await request(fetchImpl, "GET", `${API}/repos/${owner}/${repo}/installation`, jwt);
  const body = { repositories: [repo] };
  if (permissions) body.permissions = permissions;
  const issued = await request(fetchImpl, "POST", `${API}/app/installations/${installation.id}/access_tokens`, jwt, body);
  return { token: issued.token, expiresAt: issued.expires_at };
}

function parsePermissions(text) {
  if (!text) return undefined;
  const permissions = {};
  for (const pair of text.split(",")) {
    const [name, level] = pair.split("=").map((part) => part.trim());
    if (!/^[a-z_]+$/.test(name || "") || !["read", "write"].includes(level)) throw new Error(`Bad permission "${pair}": use name=read or name=write`);
    permissions[name] = level;
  }
  return permissions;
}

async function main(env = process.env, out = process.stdout) {
  const [owner, repo] = (env.LAND_REPO || "").split("/");
  if (!env.LAND_APP_ID || !env.LAND_APP_PRIVATE_KEY || !owner || !repo) {
    throw new Error("Set LAND_APP_ID, LAND_APP_PRIVATE_KEY and LAND_REPO (owner/name)");
  }
  const { token } = await installationToken({
    appId: env.LAND_APP_ID,
    privateKey: env.LAND_APP_PRIVATE_KEY,
    owner,
    repo,
    permissions: parsePermissions(env.LAND_APP_PERMISSIONS),
  });
  out.write(`${token}\n`);
}

if (require.main === module) {
  main().catch((error) => {
    process.stderr.write(`app-token: ${error.message}\n`);
    process.exitCode = 1;
  });
}

module.exports = { appJwt, installationToken, parsePermissions, main };
