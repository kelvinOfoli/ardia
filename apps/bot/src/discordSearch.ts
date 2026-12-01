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

function historyPermissions(source: GuildBasedChannel) {
  return source.isVoiceBased() ? HISTORY | PermissionFlagsBits.Connect : HISTORY;
}

function canReadHistory(source: GuildBasedChannel, requester: GuildMember, bot: GuildMember): boolean {
  const required = historyPermissions(source);
  return Boolean(source.permissionsFor(requester)?.has(required) && source.permissionsFor(bot)?.has(required));
}

async function canReadConversation(source: GuildBasedChannel, requester: GuildMember, bot: GuildMember): Promise<boolean> {
  if (!canReadHistory(source, requester, bot)) return false;
  const parent = source.isThread() ? source.parent : source;
  const readHistory = PermissionFlagsBits.ReadMessageHistory;
  if (!parent?.permissionsFor(parent.guild.roles.everyone, false).has(readHistory, false) ||
    parent.permissionOverwrites.cache.some((overwrite) => overwrite.deny.has(readHistory, false))) return false;
  if (!source.isThread() || source.type !== ChannelType.PrivateThread) return true;
  const access = await Promise.all([requester, bot].map(async (member) =>
    source.permissionsFor(member)?.has(PermissionFlagsBits.ManageThreads) ||
    Boolean(await source.members.fetch({ member: member.id, force: true }).catch(() => null)),
  ));
  return access.every(Boolean);
}

export function canSearchChannel(source: GuildBasedChannel, requester: GuildMember, bot: GuildMember): boolean {
  if (!canReadHistory(source, requester, bot)) return false;
  const required = historyPermissions(source);
  const channel = source.isThread() ? source.parent : source;
  if (source.type === ChannelType.PrivateThread || !channel || !("nsfw" in channel) || channel.nsfw) return false;
  return channel.permissionsFor(channel.guild.roles.everyone, false).has(required, false) &&
    !channel.permissionOverwrites.cache.some((overwrite) => overwrite.deny.any(required, false));
}

export function createDiscordSearchTools(message: Message) {
  const { guild } = message;
  if (!guild) return {
    tools: {} as ToolSet,
    canShare: async () => true,
    conversationAccess: async () => ({ includeHistory: true, publicQuestion: false }),
    trackHistory: () => {},
  };
  const shared = new Set<string>();
  let usedHistory = false;
  const refreshPermissions = async () => {
    const [channels, requester, bot] = await Promise.all([
      guild.channels.fetch(),
      guild.members.fetch({ user: message.author.id, force: true }),
      guild.members.fetchMe({ force: true }),
      guild.roles.fetch(),
    ]);
    const channel = async (id: string) =>
      channels.get(id) ?? await guild.channels.fetch(id, { force: true }).catch(() => null);
    return { channels, requester, bot, channel };
  };
  const tools: ToolSet = {
    search_discord: tool({
      description: "Search Discord messages in channels anyone in the current server can read. Try distinctive keywords and cite message links.",
      inputSchema: z.object({
        query: z.string().trim().min(1).max(200),
        channel: z.string().regex(/^\d{17,20}$/).optional().describe("Optional Discord channel ID"),
      }),
      execute: ({ query, channel }) => lookup("search_discord", async () => {
        const { channels, requester, bot, channel: fetchChannel } = await refreshPermissions();
        const target = channel ?? (message.channel.isThread() ? message.channelId : undefined);
        const [current, active] = await Promise.all([
          target ? fetchChannel(target) : channels.get(message.channelId),
          !channel ? guild.channels.fetchActiveThreads().catch(() => undefined) : undefined,
        ]);
        const parents = [...channels.values()].flatMap((source) =>
          source && "threads" in source && canSearchChannel(source, requester, bot) ? [source.threads] : [],
        );
        const archives = channel ? [] : await Promise.all(parents.slice(0, 8).map((parent) =>
          parent.fetchArchived({ limit: 5 }).catch(() => undefined),
        ));
        const archived = archives.flatMap((page) => page ? [...page.threads.values()] : []);
        const sources = [current, ...channels.values(), ...active?.threads.values() ?? [], ...archived].filter(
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
        const queried = new Set(ids);
        const candidates = result.messages.flat().filter((hit) =>
          queried.has(hit.channel_id) && hit.content && hit.id !== message.id,
        );
        const incomplete = allowed.size > ids.length || (!channel && parents.length > archives.length) ||
          archives.some((page) => !page || page.hasMore) || result.doing_deep_historical_index || result.total_results > 8;
        if (!candidates.length) return { matches: [], incomplete };
        const fresh = await refreshPermissions();
        const permitted = new Set(await Promise.all([...new Set(candidates.map((hit) => hit.channel_id))].map(async (id) => {
          const source = await fresh.channel(id);
          return source && canSearchChannel(source, fresh.requester, fresh.bot) ? id : null;
        })));
        const hits = candidates.filter((hit) => permitted.has(hit.channel_id)).slice(0, 8);
        for (const hit of hits) shared.add(hit.channel_id);
        return {
          matches: hits.map((hit) => ({
            text: hit.content.slice(0, 900),
            timestamp: hit.timestamp,
            url: `https://discord.com/channels/${guild.id}/${hit.channel_id}/${hit.id}`,
          })),
          incomplete: incomplete || candidates.some((hit) => !permitted.has(hit.channel_id)),
        };
      }),
    }),
  };
  return {
    tools,
    conversationAccess: async () => {
      try {
        const { requester, bot, channel } = await refreshPermissions();
        const source = await channel(message.channelId);
        if (source) return {
          includeHistory: await canReadConversation(source, requester, bot),
          publicQuestion: canSearchChannel(source, requester, bot),
        };
      } catch {
        return { includeHistory: false, publicQuestion: false };
      }
      return { includeHistory: false, publicQuestion: false };
    },
    trackHistory: () => { usedHistory = true; },
    canShare: async () => {
      if (!shared.size && !usedHistory) return true;
      try {
        const { requester, bot, channel } = await refreshPermissions();
        if (usedHistory) {
          const source = await channel(message.channelId);
          if (!source || !await canReadConversation(source, requester, bot)) return false;
        }
        const channels = await Promise.all([...shared].map(channel));
        return channels.every((source) => source && canSearchChannel(source, requester, bot));
      } catch {
        return false;
      }
    },
  };
}
