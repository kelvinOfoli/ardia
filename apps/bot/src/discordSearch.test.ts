import assert from "node:assert/strict";
import test from "node:test";
import { ChannelType, Collection, PermissionFlagsBits, PermissionsBitField, type GuildBasedChannel, type Message } from "discord.js";
import { createDiscordSearchTools } from "./discordSearch.js";

const history = PermissionFlagsBits.ViewChannel | PermissionFlagsBits.ReadMessageHistory;

test("Discord search sends and returns only audience-safe channels, then rechecks before sharing", async () => {
  const publicId = "123456789012345678";
  const privateId = "123456789012345679";
  const everyone = {};
  const member = { id: "member" };
  let restrictAfterSearch = false;
  let refreshedChannel: GuildBasedChannel | undefined;
  const source = (id: string, deny = 0n, nsfw = false, voice = false) => ({
    id,
    isTextBased: () => true,
    isVoiceBased: () => voice,
    isThread: () => false,
    type: ChannelType.GuildText,
    nsfw,
    guild: { roles: { everyone } },
    permissionsFor: () => new PermissionsBitField(history),
    permissionOverwrites: { cache: new Collection([["member", { deny: new PermissionsBitField(deny) }]]) },
  }) as unknown as GuildBasedChannel;
  const channels = new Collection([
    [publicId, source(publicId)],
    [privateId, source(privateId, PermissionFlagsBits.ReadMessageHistory)],
    ["123456789012345680", source("123456789012345680", 0n, true)],
    ["123456789012345686", source("123456789012345686", 0n, false, true)],
  ]);
  const message = {
    guild: {
      id: "123456789012345681",
      channels: {
        cache: channels,
        fetch: async (id?: string) => {
          if (refreshedChannel) {
            channels.set(publicId, refreshedChannel);
            refreshedChannel = undefined;
          }
          return id ? channels.get(id) : channels;
        },
        fetchActiveThreads: async () => ({ threads: new Collection() }),
      },
      roles: { fetch: async () => {} },
      members: { fetch: async () => member, fetchMe: async () => member },
    },
    id: "123456789012345682",
    channelId: publicId,
    author: { id: "123456789012345683" },
    channel: channels.get(publicId),
    client: {
      rest: {
        get: async (path: string, { query }: { query: URLSearchParams }) => {
          assert.equal(path, "/guilds/123456789012345681/messages/search");
          assert.deepEqual(query.getAll("channel_id"), [publicId]);
          if (restrictAfterSearch) refreshedChannel = source(publicId, PermissionFlagsBits.ViewChannel);
          return {
            messages: [[
              { id: "123456789012345684", content: "public result", channel_id: publicId },
              { id: "123456789012345685", content: "restricted result", channel_id: privateId },
            ]],
            total_results: 2,
          };
        },
      },
    },
  } as unknown as Message;
  const { tools, canShare, conversationAccess, trackHistory } = createDiscordSearchTools(message);
  assert.deepEqual(await conversationAccess(), { includeHistory: true, publicQuestion: true });
  const search = () => tools.search_discord.execute!({ query: "result" }, { toolCallId: "test", messages: [] });
  const result = await search();
  assert.deepEqual(result, {
    matches: [{
      text: "public result",
      timestamp: undefined,
      url: `https://discord.com/channels/123456789012345681/${publicId}/123456789012345684`,
    }],
    incomplete: false,
  });
  assert.equal(await canShare(), true);
  restrictAfterSearch = true;
  assert.deepEqual(await search(), { matches: [], incomplete: true });
  assert.equal(await canShare(), false);
  assert.deepEqual(await conversationAccess(), { includeHistory: true, publicQuestion: false });
  const sameChannel = createDiscordSearchTools(message);
  sameChannel.trackHistory();
  assert.equal(await sameChannel.canShare(), true);
  channels.set(publicId, source(publicId, PermissionFlagsBits.ReadMessageHistory));
  assert.deepEqual(await conversationAccess(), { includeHistory: false, publicQuestion: false });
  assert.equal(await sameChannel.canShare(), false);
  const dm = createDiscordSearchTools({ guild: null } as Message);
  assert.deepEqual(dm.tools, {});
  assert.deepEqual(await dm.conversationAccess(), { includeHistory: true, publicQuestion: false });

  let isThreadMember = true;
  let canManageThreads = false;
  channels.set(publicId, {
    ...source(publicId),
    type: ChannelType.PrivateThread,
    isThread: () => true,
    parent: source(privateId, PermissionFlagsBits.ViewChannel),
    permissionsFor: () => new PermissionsBitField(history | (canManageThreads ? PermissionFlagsBits.ManageThreads : 0n)),
    members: { fetch: async () => isThreadMember ? member : Promise.reject(new Error("Not a member")) },
  } as unknown as GuildBasedChannel);
  assert.deepEqual(await conversationAccess(), { includeHistory: true, publicQuestion: false });
  trackHistory();
  isThreadMember = false;
  assert.deepEqual(await conversationAccess(), { includeHistory: false, publicQuestion: false });
  assert.equal(await canShare(), false);
  canManageThreads = true;
  assert.deepEqual(await conversationAccess(), { includeHistory: true, publicQuestion: false });
  assert.equal(await sameChannel.canShare(), true);
});
