import { createOpenAI } from "@ai-sdk/openai";
import type { LanguageModel } from "ai";
import { CodexAuthManager } from "./codexAuth.js";
import type { BotConfig } from "./config.js";

export type ModelFactory = (canSendContext?: () => Promise<boolean>) => LanguageModel;

function guardModelFetch(canSendContext?: () => Promise<boolean>, baseFetch: typeof fetch = fetch): typeof fetch {
  return async (input, init) => {
    if (canSendContext && !await canSendContext()) throw new Error("Discord context permissions changed");
    return baseFetch(input, { ...init, redirect: "error" });
  };
}

function normalizeCodexRequestBody(
  body: RequestInit["body"],
  fallbackInstructions: string,
): RequestInit["body"] {
  if (typeof body !== "string") return body;
  try {
    const parsed = JSON.parse(body) as Record<string, unknown>;
    parsed.store = false;
    if (!parsed.instructions || typeof parsed.instructions !== "string") {
      parsed.instructions = fallbackInstructions;
    }
    return JSON.stringify(parsed);
  } catch {
    return body;
  }
}

export function createCodexFetch(
  auth: CodexAuthManager,
  fallbackInstructions: string,
  baseFetch: typeof fetch = fetch,
  canSendContext?: () => Promise<boolean>,
): typeof fetch {
  const send = guardModelFetch(canSendContext, baseFetch);
  return async (input, init) => {
    const normalizedBody = normalizeCodexRequestBody(init?.body, fallbackInstructions);

    const attempt = async (forceRefresh: boolean) => {
      const creds = await auth.getCredentials(forceRefresh);
      const headers = new Headers(init?.headers);
      headers.set("Authorization", `Bearer ${creds.accessToken}`);
      headers.set("OpenAI-Beta", "responses=experimental");
      headers.set("originator", "codex_cli_rs");
      if (creds.accountId) {
        headers.set("chatgpt-account-id", creds.accountId);
      }
      return send(input, {
        ...init,
        headers,
        body: normalizedBody,
      });
    };

    const first = await attempt(false);
    if (first.status !== 401) {
      return first;
    }
    try {
      return await attempt(true);
    } catch {
      return first;
    }
  };
}

export function createBotModel(config: BotConfig, fallbackInstructions: string): ModelFactory {
  if (config.inferenceMode === "vibeproxy") {
    return (canSendContext) => createOpenAI({
      baseURL: config.vibeproxyBaseUrl,
      apiKey: config.vibeproxyApiKey,
      fetch: guardModelFetch(canSendContext),
    }).responses(config.modelId);
  }

  const auth = new CodexAuthManager(config);
  return (canSendContext) => createOpenAI({
    baseURL: config.codexBaseUrl,
    apiKey: "codex-oauth",
    fetch: createCodexFetch(auth, fallbackInstructions, fetch, canSendContext),
  }).responses(config.modelId);
}
