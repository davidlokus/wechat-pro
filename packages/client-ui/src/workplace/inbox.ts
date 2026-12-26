import { isNativeTombstone, type NativeMessage, type NativeThread, type NativeWeChatClient } from "@agent-wechat/shared";
import type { AppsClient } from "../apps/client.ts";
import { canReply } from "../reply.ts";

export type Panel = { id: string; name: string; rule: string; threadId: string };
export type Settings = { threadIds: string[]; hours: number; limit: number; interval: number; scheduleModel: string; panels: Panel[]; memory: string };
export type Source = {
  threadId: string;
  messageId: string;
  serverId: string;
  sender: string;
  chat: string;
  text: string;
  at: number;
  isSelf: boolean;
};
export type Status = "pending" | "replied" | "done" | "ignored";
export type Insight = {
  id: string;
  panelId: string;
  source: Source;
  title: string;
  detail: string;
  suggestion: string;
  important: boolean;
  todo: boolean;
  status: Status;
};
export type Run = { at: number; model: string; latestSourceAt: number; messages: number; found: number; tokens: number; error: string; panelId: string };
export type Inbox = { settings: Settings; items: Insight[]; runs: Run[]; used: number; model: string; cloud: boolean; available: boolean };
export type ChatOption = { id: string; name: string; group: boolean };
export type Scope = { server: string; account: string };

export function inboxApi(client: AppsClient, { server, account }: Scope) {
  const query = new URLSearchParams({ serverId: server, accountId: account });
  const request = (method: "GET" | "POST" | "DELETE", route: string, body?: unknown) => client.request<Inbox>(method, `/v1/apps/inbox/${route}?${query}`, body);
  return {
    load: () => request("GET", "state"),
    save: (settings: Settings) => request("POST", "settings", settings),
    run: (panelId: string, messages: Source[], cloudModel: string, scheduled: boolean) =>
      request("POST", "analyze", { panelId, messages, cloudModel, scheduled }),
    mark: (id: string, status: Status) => request("POST", "status", { id, status }),
    clear: () => request("DELETE", "data"),
  };
}

export function chatOptions(threads: NativeThread[], account: string, name: (id: string) => string): ChatOption[] {
  return threads
    .filter((thread) => thread.accountId === account && (thread.kind === "direct" || thread.kind === "group"))
    .map((thread) => ({ id: thread.id, name: thread.displayName?.trim() || name(thread.id) || thread.id, group: thread.kind === "group" }));
}

/** Read only the chosen chats. Forward plain text, never attachment bytes, XML or quoted history. */
export async function collectSources(
  client: Pick<NativeWeChatClient, "messages">,
  account: string,
  options: ChatOption[],
  settings: Pick<Settings, "threadIds" | "hours">,
  until: number,
  name: (id: string) => string,
  signal?: AbortSignal,
): Promise<Source[]> {
  const since = until - settings.hours * 3_600_000;
  const selected = options.filter((item) => settings.threadIds.includes(item.id));
  const found: Source[] = [];
  for (const chat of selected) {
    const seen = new Set<string>();
    let cursor: string | undefined;
    for (let page = 0; page < 4 && seen.size < 30; page++) {
      const result = await client.messages(account, chat.id, { limit: 50, cursor }, signal);
      let earlier = false;
      for (const row of result.items) {
        if (isNativeTombstone(row)) continue;
        const message = row as NativeMessage;
        if (message.accountId !== account || message.threadId !== chat.id || message.recall || seen.has(message.id)) continue;
        const at = Date.parse(message.createdAt ?? "");
        if (!Number.isFinite(at) || at > until) continue;
        if (at < since) {
          earlier = true;
          continue;
        }
        if (message.type !== 1 || !message.body?.trim() || !["incoming", "outgoing"].includes(message.direction ?? "")) continue;
        seen.add(message.id);
        const isSelf = message.direction === "outgoing";
        found.push({
          threadId: chat.id,
          messageId: message.id,
          serverId: message.serverId ?? "",
          chat: chat.name,
          sender: isSelf ? "" : chat.group && message.senderId ? name(message.senderId) || chat.name : chat.name,
          text: Array.from(message.body.trim()).slice(0, 500).join(""),
          at,
          isSelf,
        });
        if (seen.size === 30) break;
      }
      if (earlier || !result.nextCursor || result.nextCursor === cursor) break;
      cursor = result.nextCursor;
    }
  }
  return found.sort((a, b) => a.at - b.at).slice(-30);
}

/** An AI suggestion can only refer to the exact, still-available message selected by the user. */
export function matchesSource(message: NativeMessage, source: Source, account: string): boolean {
  return (
    message.accountId === account &&
    message.threadId === source.threadId &&
    message.id === source.messageId &&
    message.serverId === source.serverId &&
    canReply(message) &&
    Array.from(message.body?.trim() ?? "")
      .slice(0, 500)
      .join("") === source.text
  );
}
