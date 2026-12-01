import { SupportAssistant, SYSTEM_PROMPT } from "./assistant.js";
import { loadConfig } from "./config.js";
import { DeepWikiClient } from "./deepwiki.js";
import { createBotModel } from "./model.js";
import { RepositoryCache } from "./repository.js";
import { shutdownTelemetry, startTelemetry } from "./telemetry.js";

async function main(): Promise<void> {
  const question = process.argv.slice(2).join(" ").trim();
  if (!question) {
    console.error("Usage: pnpm ask <question>");
    process.exit(1);
  }

  const config = loadConfig();
  startTelemetry(config);

  const model = createBotModel(config, SYSTEM_PROMPT);
  const deepwiki = new DeepWikiClient(config);
  const repository = new RepositoryCache();
  void repository.warm();
  const assistant = new SupportAssistant(config, model, deepwiki, repository);

  try {
    const result = await assistant.answer({
      channelId: "cli",
      channelType: "cli",
      userId: "cli-user",
      messageId: `cli-${Date.now()}`,
      question,
    });
    console.log(result.text);
    console.error(
      `\n[meta] mode=${config.inferenceMode} model=${config.modelId} tools=${result.toolNames.join(",") || "none"} tokens=${result.inputTokens}in/${result.outputTokens}out duration=${result.durationMs}ms`,
    );
  } finally {
    await Promise.allSettled([deepwiki.close(), repository.close()]);
    await shutdownTelemetry().catch(() => undefined);
  }
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
