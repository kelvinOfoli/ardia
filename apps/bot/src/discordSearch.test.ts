import assert from "node:assert/strict";
import test from "node:test";
import { ChannelType, Collection, PermissionFlagsBits, PermissionsBitField, type GuildBasedChannel, type Message } from "discord.js";
import { createDiscordSearchTools } from "./discordSearch.js";

const history = PermissionFlagsBits.ViewChannel | PermissionFlagsBits.ReadMessageHistory;

test("Discord search sends and returns only audience-safe channels, then rechecks before sharing", async () => {
  const publicId = "123456789012345678";
  const privateId = "123456789012345679";
  const everyone = {};
  const member = {};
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
        fetch: async (id?: string) => id ? channels.get(id) : channels,
        fetchActiveThreads: async () => ({ threads: new Collection() }),
      },
      roles: { fetch: async () => {} },
      members: { fetch: async () => member, fetchMe: async () => member },
    },
    id: "123456789012345682",
    author: { id: "123456789012345683" },
    channel: channels.get(publicId),
    client: {
      rest: {
        get: async (path: string, { query }: { query: URLSearchParams }) => {
          assert.equal(path, "/guilds/123456789012345681/messages/search");
          assert.deepEqual(query.getAll("channel_id"), [publicId]);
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
  const { tools, canShare } = createDiscordSearchTools(message);
  const result = await tools.search_discord.execute!({ query: "result" }, { toolCallId: "test", messages: [] });
  assert.deepEqual(result, {
    matches: [{
      text: "public result",
      timestamp: undefined,
      url: `https://discord.com/channels/123456789012345681/${publicId}/123456789012345684`,
    }],
    incomplete: false,
  });
  assert.equal(await canShare(), true);
  channels.set(publicId, source(publicId, PermissionFlagsBits.ViewChannel));
  assert.equal(await canShare(), false);
  assert.deepEqual(createDiscordSearchTools({ guild: null } as Message).tools, {});
});
