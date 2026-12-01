import { tool, type ToolSet } from "ai";
import {
  ChannelType,
  PermissionFlagsBits,
  Routes,
  type GuildBasedChannel,
  type GuildMember,
  type Message,
  type RESTGetAPIGuildMessagesSearchResult,
} from "discord.js";
import { z } from "zod";
import { lookup } from "./lookup.js";

const HISTORY = PermissionFlagsBits.ViewChannel | PermissionFlagsBits.ReadMessageHistory;

export function canSearchChannel(source: GuildBasedChannel, requester: GuildMember, bot: GuildMember): boolean {
  if (!source.permissionsFor(requester)?.has(HISTORY) || !source.permissionsFor(bot)?.has(HISTORY)) return false;
  const channel = source.isThread() ? source.parent : source;
  if (source.type === ChannelType.PrivateThread || !channel || !("nsfw" in channel) || channel.nsfw) return false;
  return channel.permissionsFor(channel.guild.roles.everyone, false).has(HISTORY, false) &&
    !channel.permissionOverwrites.cache.some((overwrite) => overwrite.deny.any(HISTORY, false));
}

export function createDiscordSearchTools(message: Message): { tools: ToolSet; canShare: () => Promise<boolean>; includeHistory: () => boolean; trackHistory: () => void } {
  const { guild } = message;
  if (!guild) return { tools: {}, canShare: async () => true, includeHistory: () => true, trackHistory: () => {} };
  const shared = new Set<string>();
  const tools: ToolSet = {
    search_discord: tool({
      description: "Search Discord messages in channels anyone in the current server can read. Try distinctive keywords and cite message links.",
      inputSchema: z.object({
        query: z.string().trim().min(1).max(200),
        channel: z.string().regex(/^\d{17,20}$/).optional().describe("Optional Discord channel ID"),
      }),
      execute: ({ query, channel }) => lookup("search_discord", async () => {
        const [channels, requester, bot] = await Promise.all([
          guild.channels.fetch(),
          guild.members.fetch({ user: message.author.id, force: true }),
          guild.members.fetchMe({ force: true }),
          guild.roles.fetch(),
        ]);
        const target = channel ?? (message.channel.isThread() ? message.channelId : undefined);
        const [current, active] = await Promise.all([
          target ? guild.channels.fetch(target, { force: true }).catch(() => null) : channels.get(message.channelId),
          !channel ? guild.channels.fetchActiveThreads().catch(() => undefined) : undefined,
        ]);
        const sources = [current, ...channels.values(), ...active?.threads.values() ?? []].filter(
          (source): source is GuildBasedChannel => Boolean(source?.isTextBased()),
        );
        const allowed = new Set(sources.filter((source) =>
          (!channel || source.id === channel) && canSearchChannel(source, requester, bot),
        ).map((source) => source.id));
        if (!allowed.size) return { matches: [] };

        const ids = [...allowed].slice(0, 100);
        const params = new URLSearchParams({ content: query, limit: "12", max_id: message.id });
        for (const id of ids) params.append("channel_id", id);
        const result = await message.client.rest.get(Routes.guildMessagesSearch(guild.id), {
          query: params,
          signal: AbortSignal.timeout(10_000),
        }) as RESTGetAPIGuildMessagesSearchResult;
        if (!("messages" in result)) return { error: "Discord is still indexing this server. Try again later." };
        const permitted = new Set(ids.filter((id) => {
          const source = guild.channels.cache.get(id);
          return source && canSearchChannel(source, requester, bot);
        }));
        const hits = result.messages.flat().filter((hit) => permitted.has(hit.channel_id) && hit.content && hit.id !== message.id).slice(0, 8);
        for (const hit of hits) shared.add(hit.channel_id);
        return {
          matches: hits.map((hit) => ({
            text: hit.content.slice(0, 900),
            timestamp: hit.timestamp,
            url: `https://discord.com/channels/${guild.id}/${hit.channel_id}/${hit.id}`,
          })),
          incomplete: allowed.size > ids.length || result.doing_deep_historical_index || result.total_results > 8,
        };
      }),
    }),
  };
  return {
    tools,
    includeHistory: () => {
      const { member, channel } = message;
      const bot = guild.members.me;
      return Boolean(member && bot && "guild" in channel && canSearchChannel(channel, member, bot));
    },
    trackHistory: () => shared.add(message.channelId),
    canShare: async () => {
      if (!shared.size) return true;
      try {
        const [, requester, bot] = await Promise.all([
          guild.channels.fetch(),
          guild.members.fetch({ user: message.author.id, force: true }),
          guild.members.fetchMe({ force: true }),
          guild.roles.fetch(),
        ]);
        const channels = await Promise.all([...shared].map((id) => guild.channels.fetch(id, { force: true })));
        return channels.every((channel) => channel && canSearchChannel(channel, requester, bot));
      } catch {
        return false;
      }
    },
  };
}
