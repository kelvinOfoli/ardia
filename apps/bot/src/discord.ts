import type { ModelMessage } from "ai";
import {
  ChannelType,
  Client,
  Events,
  GatewayIntentBits,
  Partials,
  PermissionFlagsBits,
  type Message,
} from "discord.js";
import type { SupportAssistant } from "./assistant.js";
import type { BotConfig } from "./config.js";

import { createDiscordSearchTools } from "./discordSearch.js";

const DISCORD_MAX_LENGTH = 1950;
const TYPING_INTERVAL_MS = 8_000;

export function stripBotMention(content: string, botId: string): string {
  const mentionPattern = new RegExp(`<@!?${botId}>`, "g");
  return content.replace(mentionPattern, "").trim();
}

export function splitDiscordMessage(text: string, maxLength = DISCORD_MAX_LENGTH): string[] {
  const normalized = text.trim();
  if (normalized.length <= maxLength) {
    return [normalized];
  }

  const chunks: string[] = [];
  let remaining = normalized;

  while (remaining.length > maxLength) {
    let splitAt = remaining.lastIndexOf("\n\n", maxLength);
    if (splitAt < maxLength * 0.4) {
      splitAt = remaining.lastIndexOf("\n", maxLength);
    }
    if (splitAt < maxLength * 0.4) {
      splitAt = remaining.lastIndexOf(" ", maxLength);
    }
    if (splitAt <= 0) {
      splitAt = maxLength;
    }
    chunks.push(remaining.slice(0, splitAt).trim());
    remaining = remaining.slice(splitAt).trim();
  }

  if (remaining.length > 0) {
    chunks.push(remaining);
  }
  return chunks;
}

function channelTypeLabel(type: ChannelType): string {
  switch (type) {
    case ChannelType.DM:
      return "dm";
    case ChannelType.PublicThread:
    case ChannelType.PrivateThread:
    case ChannelType.AnnouncementThread:
      return "thread";
    case ChannelType.GuildText:
      return "guild_text";
    default:
      return String(type);
  }
}

async function buildConversationHistory(
  message: Message,
  botId: string,
  maxMessages: number,
): Promise<{ history: ModelMessage[]; referencedQuestion?: string }> {
  const history: ModelMessage[] = [];
  if (message.inGuild() && (!message.member || !message.channel.permissionsFor(message.member)?.has(
    PermissionFlagsBits.ViewChannel | PermissionFlagsBits.ReadMessageHistory,
  ))) return { history };
  let referencedQuestion: string | undefined;

  if (message.reference?.messageId) {
    try {
      const chain: Message[] = [];
      let current: Message | undefined = message;
      for (let depth = 0; depth < maxMessages && current?.reference?.messageId; depth++) {
        if (current.reference.channelId !== message.channelId) break;
        const prev = await current.fetchReference();
        chain.push(prev);
        current = prev;
      }
      chain.reverse();
      const immediate = chain[chain.length - 1];
      if (immediate && immediate.author.id !== botId) {
        referencedQuestion = stripBotMention(immediate.content, botId);
      }
      for (const item of chain) {
        const cleaned = stripBotMention(item.content, botId);
        if (!cleaned) continue;
        history.push({
          role: item.author.id === botId ? "assistant" : "user",
          content: item.author.id === botId ? cleaned : `${item.author.displayName}: ${cleaned}`,
        });
      }
      return { history, referencedQuestion };
    } catch {
      return { history };
    }
  }

  if (message.channel.isThread()) {
    try {
      const fetched = await message.channel.messages.fetch({
        before: message.id,
        limit: maxMessages,
      });
      const ordered = [...fetched.values()].reverse();
      for (const item of ordered) {
        const cleaned = stripBotMention(item.content, botId);
        if (!cleaned) continue;
        history.push({
          role: item.author.id === botId ? "assistant" : "user",
          content: item.author.id === botId ? cleaned : `${item.author.displayName}: ${cleaned}`,
        });
      }
    } catch {
      return { history };
    }
  }

  return { history };
}

export function createDiscordBot(config: BotConfig, assistant: SupportAssistant): Client {
  const client = new Client({
    intents: [
      GatewayIntentBits.Guilds,
      GatewayIntentBits.GuildMessages,
      GatewayIntentBits.MessageContent,
      GatewayIntentBits.DirectMessages,
    ],
    partials: [Partials.Channel],
  });

  client.once(Events.ClientReady, (readyClient) => {
    console.log(
      `Ardia Discord bot ready as ${readyClient.user.tag} (mode=${config.inferenceMode}, model=${config.modelId}, repo=${config.deepwikiRepo})`,
    );
  });

  client.on(Events.MessageCreate, async (message) => {
    if (message.author.bot || !client.user) return;

    const isDm = !message.guild;
    const isMentioned = message.mentions.has(client.user, {
      ignoreEveryone: true,
      ignoreRoles: true,
    });

    if (!isDm && !isMentioned) return;

    const cleanedPrompt = stripBotMention(message.content, client.user.id);
    const search = createDiscordSearchTools(message);
    const { history, referencedQuestion } = search.includeHistory() ? await buildConversationHistory(
      message,
      client.user.id,
      config.maxContextMessages,
    ) : { history: [], referencedQuestion: undefined };
    if (history.length || referencedQuestion) search.trackHistory();

    const question = cleanedPrompt || referencedQuestion || "";
    if (!question) {
      await message.reply({
        content: "Tag me with a question about Ardia and I'll help you out!",
        allowedMentions: { repliedUser: true, parse: [] },
      });
      return;
    }

    const sendTyping = () => {
      if ("sendTyping" in message.channel && typeof message.channel.sendTyping === "function") {
        void message.channel.sendTyping().catch(() => undefined);
      }
    };

    sendTyping();
    const typingTimer = setInterval(sendTyping, TYPING_INTERVAL_MS);

    try {
      const answer = await assistant.answer({
        guildId: message.guildId ?? undefined,
        channelId: message.channelId,
        channelType: channelTypeLabel(message.channel.type),
        userId: message.author.id,
        messageId: message.id,
        question,
        history: cleanedPrompt ? history : history.slice(0, -1),
        tools: search.tools,
        hasDiscordHistory: Boolean(history.length || referencedQuestion),
      });

      const text = await search.canShare() ? answer.text : "Discord search permissions changed while I was looking that up. Please try again.";
      const chunks = splitDiscordMessage(text);
      for (let i = 0; i < chunks.length; i++) {
        const chunk = chunks[i];
        if (!chunk) continue;
        if (i === 0) {
          await message.reply({
            content: chunk,
            allowedMentions: { repliedUser: true, parse: [] },
          });
        } else if ("send" in message.channel && typeof message.channel.send === "function") {
          await message.channel.send({
            content: chunk,
            allowedMentions: { parse: [] },
          });
        }
      }
    } catch (error) {
      console.error("Failed to handle Discord mention", error instanceof Error ? error.name : "UnknownError");
      await message
        .reply({
          content: "Sorry, I hit a snag looking that up right now. Try tagging me again in a moment!",
          allowedMentions: { repliedUser: true, parse: [] },
        })
        .catch(() => undefined);
    } finally {
      clearInterval(typingTimer);
    }
  });

  return client;
}
