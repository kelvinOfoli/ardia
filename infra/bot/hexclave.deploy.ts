import { SECRETS, SERVICES } from "../shared";

export const deploymentGroupId = "bot";

export const deploy = ({ secret, service }: any) => ({
  services: {
    [SERVICES.bot]: {
      type: "server",
      minInstances: 1,
      memory: "512MB",
      ports: { 8080: { protocol: "tcp" } },
      dockerfilePath: "Dockerfile",
      env: {
        NODE_ENV: "production",
        INFERENCE_MODE: "codex",
        MODEL_ID: "gpt-6-luna",
        OTEL_SERVICE_NAME: "ardia-discord-bot",
        COLLECTOR_HOST: service(SERVICES.collector).hostname(),
        DISCORD_BOT_TOKEN: secret(SECRETS.discordBotToken),
        CODEX_AUTH_JSON: secret(SECRETS.discordBotCodexAuthJson),
        PORT: "8080",
      },
    },
  },
});
