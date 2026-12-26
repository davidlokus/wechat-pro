import test from "node:test";
import assert from "node:assert/strict";
import { chatOptions, collectSources, matchesSource } from "../src/workplace/inbox.ts";

const now = Date.parse("2026-01-02T18:00:00Z");
const text = (id, fields = {}) => ({
  accountId: "a",
  threadId: "chat",
  senderId: "peer",
  id,
  serverId: "18446744073709551615",
  type: 1,
  direction: "incoming",
  body: "Please review the budget",
  createdAt: new Date(now).toISOString(),
  ...fields,
});
const settings = { hours: 1, threadIds: ["chat"] };
const options = [
  { id: "chat", name: "Team", group: true },
  { id: "other", name: "Team", group: true },
];

test("assistant excludes other profiles, unselected chats, recalled messages and out-of-range media", async () => {
  const chats = chatOptions(
    [
      { accountId: "other", id: "chat", kind: "group" },
      { accountId: "a", id: "chat", kind: "group" },
      { accountId: "a", id: "service", kind: "system" },
    ],
    "a",
    () => "Team",
  );
  assert.deepEqual(chats, options.slice(0, 1));
  const requests = [];
  const client = {
    messages: async (account, thread) => {
      requests.push([account, thread]);
      return {
        items: [
          text("1"),
          text("2", { accountId: "b" }),
          text("3", { threadId: "other" }),
          text("4", { recall: {} }),
          text("5", { type: 3 }),
          text("6", { createdAt: "2026-01-01T18:00:00Z" }),
          text("7", { createdAt: null }),
        ],
      };
    },
  };
  assert.deepEqual(await collectSources(client, "a", options, { ...settings, threadIds: [] }, now, String), []);
  const result = await collectSources(client, "a", options, settings, now, () => "Mei");
  assert.deepEqual(requests, [["a", "chat"]]);
  assert.deepEqual(
    result.map((row) => [row.messageId, row.sender, row.chat, row.serverId]),
    [["1", "Mei", "Team", "18446744073709551615"]],
  );
  assert.ok(matchesSource(text("1"), result[0], "a"));
  for (const change of [{ accountId: "b" }, { threadId: "other" }, { serverId: "1" }, { body: "edited" }, { recall: {} }]) {
    assert.equal(matchesSource(text("1", change), result[0], "a"), false);
  }
});

test("assistant keeps the newest thirty unique texts across pages and preserves Unicode and sender direction", async () => {
  const client = {
    messages: async (_account, _thread, { cursor }) => ({
      items: cursor
        ? [text("repeat"), ...Array.from({ length: 40 }, (_, n) => text(String(n), { createdAt: new Date(now - 1000 * (n + 1)).toISOString() }))]
        : [text("repeat", { direction: "outgoing", body: "𠀀".repeat(600) })],
      nextCursor: "page-2",
    }),
  };
  const result = await collectSources(client, "a", options, settings, now, String);
  assert.equal(result.length, 30);
  assert.equal(result[0].messageId, "28");
  assert.equal(result.at(-1).isSelf, true);
  assert.equal(result.at(-1).text, "𠀀".repeat(500));
});
