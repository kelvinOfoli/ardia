import { createServer } from "node:http";
import { SupportAssistant, SYSTEM_PROMPT } from "./assistant.js";
import { loadConfig } from "./config.js";
import { DeepWikiClient } from "./deepwiki.js";
import { createDiscordBot } from "./discord.js";
import { createBotModel } from "./model.js";
import { RepositoryCache } from "./repository.js";
import { shutdownTelemetry, startTelemetry } from "./telemetry.js";

async function main(): Promise<void> {
  const config = loadConfig();

  if (!config.discordBotToken) {
    throw new Error("DISCORD_BOT_TOKEN is required to start the Discord bot");
  }

  startTelemetry(config);

  const model = createBotModel(config, SYSTEM_PROMPT);
  const deepwiki = new DeepWikiClient(config);
  const repository = new RepositoryCache();
  const assistant = new SupportAssistant(config, model, deepwiki, repository);
  const client = createDiscordBot(config, assistant);

  const healthPort = Number.parseInt(process.env.PORT || "", 10);
  const healthServer = Number.isFinite(healthPort) && healthPort > 0
    ? createServer((req, res) => {
        if (req.url === "/health" || req.url === "/") {
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ ok: true, ready: client.isReady(), model: config.modelId }));
          return;
        }
        res.writeHead(404);
        res.end();
      })
    : undefined;

  if (healthServer) {
    healthServer.listen(healthPort, "0.0.0.0");
  }

  let shuttingDown = false;
  const shutdown = async (signal: string) => {
    if (shuttingDown) return;
    shuttingDown = true;
    console.log(`Shutting down (${signal})...`);
    healthServer?.close();
    client.destroy();
    await Promise.allSettled([deepwiki.close(), repository.close()]);
    await shutdownTelemetry().catch(() => undefined);
    process.exit(0);
  };

  process.on("SIGINT", () => void shutdown("SIGINT"));
  process.on("SIGTERM", () => void shutdown("SIGTERM"));

  await client.login(config.discordBotToken);
  if (!shuttingDown) void repository.warm();
}

main().catch(async (error) => {
  console.error(error);
  await shutdownTelemetry().catch(() => undefined);
  process.exit(1);
});
