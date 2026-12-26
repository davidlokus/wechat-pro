import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Bell,
  Check,
  CircleGauge,
  Cloud,
  FileCheck2,
  ListPlus,
  ListTodo,
  MessageCircle,
  Pencil,
  Plus,
  RefreshCw,
  Reply,
  Settings2,
  ShieldCheck,
  Sparkles,
  Trash2,
} from "lucide-react";
import type { NativeMessage } from "@agent-wechat/shared";
import { appsClient } from "../apps/client.ts";
import { todoStore } from "../apps/todo/todo-store.ts";
import { canQuoteTextCapability } from "../composer-reply.ts";
import { type Connection, simulatorClock } from "../connection.ts";
import { formatLocale, t } from "../i18n.ts";
import { HorizontalScroller } from "../primitives/horizontal-scroller.tsx";
import { IconButton } from "../primitives/icon-button.tsx";
import { Spinner } from "../primitives/spinner.tsx";
import { router } from "../router.ts";
import type { SessionState } from "../session.ts";
import { chatOptions, collectSources, inboxApi, matchesSource, type Inbox, type Insight, type Panel, type Scope, type Settings, type Status } from "./inbox.ts";
import { MemoryForm, PanelEditor, ScopeForm } from "./inbox-settings.tsx";
import { WorkplaceTodoView } from "./workplace-todo-view.tsx";
import "./inbox.css";

const filters = ["pending", "replied", "done", "ignored", "all"] as const;
type Filter = (typeof filters)[number];
function filterName(key: Filter) {
  const names: Record<Filter, string> = {
    pending: t("inbox.pending"),
    replied: t("inbox.replied"),
    done: t("inbox.done"),
    ignored: t("inbox.ignored"),
    all: t("inbox.all"),
  };
  return names[key];
}
type Props = {
  here: Scope;
  connection: Connection;
  state: SessionState;
  name: (id: string) => string;
  onReply: (message: NativeMessage, text: string) => void;
};

function runError(code: string, cloud: boolean) {
  switch (code) {
    case "budget_exhausted":
      return t("inbox.budgetError");
    case "model_unavailable":
      return t(cloud ? "inbox.gatewayError" : "inbox.modelError");
    case "model_mismatch":
      return t("inbox.wrongModel");
    case "rate_limited":
      return t("inbox.rateLimited");
    case "invalid_output":
      return t("inbox.outputError");
    case "analysis_timeout":
      return t("inbox.timeout");
    default:
      return t("inbox.failed");
  }
}

function timestamp(at: number) {
  return new Date(at).toLocaleString(formatLocale(), { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

function InsightRow({
  item,
  here,
  busy,
  mark,
  todo,
  quote,
}: {
  item: Insight;
  here: Scope;
  busy: boolean;
  mark: (status: Status) => void;
  todo: () => void;
  quote: () => void;
}) {
  const { source } = item;
  return (
    <article className="inbox-row">
      <div className="inbox-byline">
        {item.important && <strong className="inbox-priority">{t("inbox.important")}</strong>}
        {item.todo && (
          <span className="inbox-kind">
            <ListTodo size={14} />
            {t("inbox.todo")}
          </span>
        )}
        <b>{source.chat}</b>
        {(source.isSelf || source.sender !== source.chat) && <span>{source.isSelf ? t("main.you") : source.sender}</span>}
        <time dateTime={new Date(source.at).toISOString()}>{timestamp(source.at)}</time>
      </div>
      <h3>{item.title}</h3>
      {item.detail && item.detail !== item.title && <p>{item.detail}</p>}
      <button
        type="button"
        className="inbox-original"
        onClick={() => router.push({ name: "message", ...here, thread: source.threadId, message: source.messageId })}
      >
        <MessageCircle size={14} aria-hidden="true" />
        <span>{source.text}</span>
        <b>{t("inbox.original")}</b>
      </button>
      {item.suggestion && (
        <p className="inbox-suggestion">
          <span>{t("inbox.suggestion")}</span>
          {item.suggestion}
        </p>
      )}
      <div className="inbox-actions">
        <button type="button" className="inbox-link" disabled={busy || !source.serverId} onClick={quote}>
          <Reply size={15} />
          {t("inbox.reply")}
        </button>
        <button type="button" disabled={busy} onClick={todo}>
          <ListPlus size={16} />
          {t("todos.addAction")}
        </button>
        {item.status !== "done" && (
          <button type="button" disabled={busy} onClick={() => mark("done")}>
            <Check size={15} />
            {t("inbox.complete")}
          </button>
        )}
        <select value={item.status} disabled={busy} aria-label={t("inbox.changeStatus", { name: item.title })} onChange={(e) => mark(e.target.value as Status)}>
          {filters.slice(0, 4).map((key) => (
            <option value={key} key={key}>
              {filterName(key)}
            </option>
          ))}
        </select>
      </div>
    </article>
  );
}

function RunList({ data }: { data: Inbox }) {
  return (
    <section className="inbox-config">
      <h2>{t("inbox.runs")}</h2>
      {data.runs.length === 0 && <p>{t("inbox.noRuns")}</p>}
      {data.runs.map((run) => (
        <div className="inbox-run" key={`${run.at}-${run.panelId}-${run.tokens}`}>
          <div>
            <b>{!run.panelId ? t("inbox.alerts") : (data.settings.panels.find((p) => p.id === run.panelId)?.name ?? t("inbox.oldPanel"))}</b>
            <time>
              {timestamp(run.at)} · {run.model === "zcode/GLM-5.3-Flash" ? `${run.model} · low` : run.model || t("inbox.oldRun")}
            </time>
          </div>
          {run.error ? (
            <span className="inbox-danger">{runError(run.error, run.model === "zcode/GLM-5.3-Flash")}</span>
          ) : (
            <span>{t("inbox.summary", { total: run.messages, found: run.found })}</span>
          )}
          <span>{run.tokens.toLocaleString()} tokens</span>
        </div>
      ))}
    </section>
  );
}

function OutboxView({ data, state, connection, clear, busy }: { data: Inbox; state: SessionState; connection: Connection; clear: () => void; busy: boolean }) {
  const [confirming, setConfirm] = useState(false);
  const pending = state.sends.filter((s) => !s.dismissed);
  return (
    <div className="inbox-config">
      <h2>{t("inbox.outbox")}</h2>
      <p>{t("inbox.confirmOnly")}</p>
      {pending.length === 0 && (
        <div className="inbox-callout">
          <FileCheck2 size={18} />
          {t("inbox.outboxEmpty")}
        </div>
      )}
      {pending.map((s) => (
        <div className="inbox-run" key={s.key}>
          <b>{state.threads.find((chat) => chat.id === s.threadId)?.displayName || s.threadId}</b>
          <span>{s.uncertain ? t("inbox.unknown") : s.failed ? t("inbox.unsent") : (s.intent?.state ?? t("inbox.sending"))}</span>
          <button type="button" className="inbox-link" onClick={() => void connection.session.checkSend(s.key)}>
            {t("main.checkStatus")}
          </button>
        </div>
      ))}
      <h2>{t("inbox.localData")}</h2>
      <p>{t("inbox.stored", { items: data.items.length, runs: data.runs.length })}</p>
      <div className="inbox-actions">
        {confirming ? (
          <>
            <button
              type="button"
              className="inbox-danger"
              disabled={busy}
              onClick={() => {
                clear();
                setConfirm(false);
              }}
            >
              {t("inbox.confirmDelete")}
            </button>
            <button type="button" onClick={() => setConfirm(false)}>
              {t("inbox.cancel")}
            </button>
          </>
        ) : (
          <button type="button" disabled={busy || !(data.runs.length || data.items.length)} className="inbox-danger" onClick={() => setConfirm(true)}>
            <Trash2 size={15} />
            {t("inbox.clear")}
          </button>
        )}
      </div>
    </div>
  );
}

export function InboxWorkspace({ here, connection, state, name, onReply }: Props) {
  const { server, account } = here;
  const api = useMemo(() => inboxApi(appsClient, { server, account }), [server, account]);
  const [data, setData] = useState<Inbox>();
  const [tab, setTab] = useState("alerts");
  const [filter, setFilter] = useState<Filter>("pending");
  const [editor, setEditor] = useState<Panel | null>();
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [submitted, setSubmitted] = useState(0);
  const lock = useRef(false);
  const lifetime = useRef<AbortController | null>(null);
  const options = useMemo(() => chatOptions(state.threads, here.account, name), [state.threads, here.account, name]);
  const props = useRef({ onReply, options, name });
  props.current = { onReply, options, name };
  const panel = data?.settings.panels.find((p) => p.id === tab);
  const configured = !!data?.settings.threadIds.length;
  const scope = JSON.stringify([here.server, here.account]);
  useEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller;
    void api
      .load()
      .then((next) => {
        if (!controller.signal.aborted) setData(next);
      })
      .catch(() => {
        if (!controller.signal.aborted) setError(t("inbox.loadError"));
      });
    return () => controller.abort();
  }, [api]);

  function changeTab(key: string) {
    setTab(key);
    setFilter("pending");
    setNotice("");
    setError("");
  }
  async function perform(label: string, action: () => Promise<Inbox | undefined>, message?: string) {
    if (lock.current) return false;
    lock.current = true;
    setBusy(label);
    setError("");
    setNotice("");
    try {
      const next = await action();
      if (next) setData(next);
      if (message) setNotice(message);
      return true;
    } catch (e) {
      if (!lifetime.current?.signal.aborted) setError(e instanceof Error && e.message ? e.message : t("inbox.failed"));
      return false;
    } finally {
      lock.current = false;
      setBusy("");
    }
  }
  const save = (settings: Settings) => perform("save", () => api.save(settings), t("inbox.saved"));
  const analyze = async (panelId: string, scheduled = false) => {
    if (!data || !configured || !lifetime.current) return;
    const signal = lifetime.current.signal;
    await perform("run", async () => {
      setSubmitted(0);
      const until = connection.simulator ? (await simulatorClock()) * 1000 + 999 : Date.now();
      const pinned = data.settings.panels.find((p) => p.id === panelId)?.threadId;
      const selected = pinned ? props.current.options.filter((chat) => chat.id === pinned) : props.current.options;
      if (pinned && (!selected.length || !data.settings.threadIds.includes(pinned))) throw new Error(t("inbox.missingChat"));
      const messages = await collectSources(connection.session.client, here.account, selected, data.settings, until, props.current.name, signal);
      signal.throwIfAborted();
      if (!messages.length) {
        if (!scheduled) setNotice(t("inbox.noMessages"));
        return;
      }
      if (scheduled) {
        const prev = data.runs.find((r) => !r.panelId && !r.error);
        if (prev && messages.every((m) => m.at <= prev.latestSourceAt)) return;
      }
      setSubmitted(messages.length);
      const next = await api.run(panelId, messages, data.cloud ? data.model : "", scheduled);
      const run = next.runs[0];
      if (run?.error) setError(runError(run.error, next.cloud));
      else if (run) setNotice(t("inbox.summary", { total: run.messages, found: run.found }));
      return next;
    });
  };
  const interval = data?.cloud && data.settings.scheduleModel !== data.model ? 0 : (data?.settings.interval ?? 0);
  const scheduledRun = useRef(analyze);
  scheduledRun.current = analyze;
  useEffect(() => {
    if (!interval || !configured || !state.connected || !data?.available || data.used >= data.settings.limit) return;
    const handle = window.setInterval(() => {
      if (document.visibilityState === "visible") void scheduledRun.current("", true);
    }, interval * 60_000);
    return () => window.clearInterval(handle);
  }, [interval, configured, state.connected, data?.available, data?.used, data?.settings.limit]);

  if (!data)
    return (
      <main className="workspace inbox-shell">
        <section className="inbox-empty">
          {error ? (
            <>
              <p role="alert">{error}</p>
              <button type="button" className="inbox-primary" onClick={() => void perform("load", api.load)}>
                {t("workplace.refresh")}
              </button>
            </>
          ) : (
            <Spinner label={t("inbox.loading")} />
          )}
        </section>
      </main>
    );
  const disabled = !!busy;
  const pending = data.items.filter((item) => !item.panelId && item.status === "pending").length;
  const limitReached = data.used >= data.settings.limit;
  const onList = tab === "alerts" || !!panel;
  const selectedPanel = panel?.id ?? "";
  const results = data.items.filter((item) => item.panelId === selectedPanel && (filter === "all" || item.status === filter));
  const refresh = () => void perform("load", api.load);
  const tabButton = (key: string, label: string, badge?: number) => (
    <button type="button" key={key} className="inbox-tab" aria-pressed={tab === key} onClick={() => changeTab(key)}>
      {label}
      {!!badge && <span>{badge}</span>}
    </button>
  );
  const settingsProps = { settings: data.settings, disabled, save };
  const runButton = (
    <button
      type="button"
      className="inbox-primary"
      disabled={disabled || (configured && (limitReached || !state.connected || !data.available))}
      onClick={() => (configured ? void analyze(selectedPanel) : changeTab("tasks"))}
    >
      {busy === "run" ? <Spinner size="xs" /> : <Sparkles size={15} />}
      {t(busy === "run" ? "inbox.analyzing" : data.cloud ? "inbox.cloudAction" : "inbox.analyze")}
    </button>
  );
  let body: ReactNode;
  if (tab === "todo")
    body = (
      <WorkplaceTodoView
        serverId={here.server}
        accountId={here.account}
        client={appsClient}
        resolveThreadName={name}
        onBack={() => changeTab("alerts")}
        onOpenChat={(thread) => router.push({ name: "chat", ...here, thread })}
      />
    );
  else if (tab === "tasks")
    body = <ScopeForm key={JSON.stringify(data.settings)} {...settingsProps} options={options} cloudModel={data.cloud ? data.model : ""} />;
  else if (tab === "memory") body = <MemoryForm key={data.settings.memory} {...settingsProps} />;
  else if (tab === "runs") body = <RunList data={data} />;
  else if (tab === "data")
    body = <OutboxView data={data} state={state} connection={connection} busy={disabled} clear={() => void perform("clear", api.clear, t("inbox.cleared"))} />;
  else
    body = (
      <>
        {panel && (
          <div className="inbox-panel-rule">
            <span>{panel.rule}</span>
            <IconButton label={t("inbox.editPanel")} disabled={disabled} onClick={() => setEditor(panel)}>
              <Pencil size={15} />
            </IconButton>
          </div>
        )}
        <div className="inbox-tools">
          <fieldset className="inbox-filters" aria-label={t("inbox.filter")}>
            {filters.map((key) => (
              <button type="button" key={key} aria-pressed={filter === key} onClick={() => setFilter(key)}>
                {filterName(key)}
              </button>
            ))}
          </fieldset>
          <button className="inbox-scope" type="button" onClick={() => changeTab("tasks")}>
            <Settings2 size={15} />
            {panel?.threadId
              ? ((data.settings.threadIds.includes(panel.threadId) ? options.find((c) => c.id === panel.threadId)?.name : null) ?? t("inbox.missingChat"))
              : configured
                ? t("inbox.scope", { total: data.settings.threadIds.length, hours: data.settings.hours })
                : t("inbox.scopeTitle")}
          </button>
        </div>
        {results.length === 0 && (
          <section className="inbox-empty">
            <div className="inbox-empty-icon">
              <Bell size={25} strokeWidth={1.6} />
            </div>
            <h2>{t(!configured ? "inbox.start" : filter !== "pending" ? "inbox.emptyFilter" : "inbox.empty")}</h2>
            <p>{!configured ? t("inbox.privacy") : t("inbox.scanHint")}</p>
            {!configured && (
              <button type="button" className="inbox-primary" onClick={() => changeTab("tasks")}>
                <Settings2 size={16} />
                {t("inbox.select")}
              </button>
            )}
          </section>
        )}
        {results.map((item) => (
          <InsightRow
            key={item.id}
            here={here}
            item={item}
            busy={disabled}
            mark={(status) => void perform("mark", () => api.mark(item.id, status))}
            todo={() =>
              void perform("todo", async () => {
                const res = await todoStore.add(
                  appsClient,
                  { serverId: here.server, accountId: here.account, threadId: item.source.threadId },
                  item.title.slice(0, 240),
                  { messageId: item.source.messageId, senderName: item.source.sender || t("main.you") },
                );
                setNotice(t(res.alreadyExists ? "todos.alreadyAdded" : "todos.added"));
                return undefined;
              })
            }
            quote={() =>
              void perform("reply", async () => {
                const source = item.source;
                const message = await connection.session.client.message(here.account, source.messageId);
                if (lifetime.current?.signal.aborted) return;
                if (!matchesSource(message, source, here.account) || !canQuoteTextCapability(state.capabilities)) throw new Error(t("inbox.unavailable"));
                props.current.onReply(message, item.suggestion);
                return undefined;
              })
            }
          />
        ))}
      </>
    );
  return (
    <main className="workspace inbox-shell" aria-label={t("inbox.title")}>
      <header className="inbox-header">
        <div className="inbox-heading">
          <h1>{t("inbox.title")}</h1>
          <span className="inbox-status" data-ready={data.available && state.connected && !limitReached}>
            {t(
              !state.connected
                ? "inbox.disconnected"
                : !data.available
                  ? "inbox.offline"
                  : limitReached
                    ? "inbox.paused"
                    : busy === "run"
                      ? "inbox.analyzing"
                      : interval && configured
                        ? "inbox.running"
                        : "inbox.ready",
            )}
          </span>
          <span className="inbox-usage">
            <CircleGauge size={15} />
            {t("inbox.usage", { used: data.used.toLocaleString(), limit: data.settings.limit.toLocaleString() })}
          </span>
          {data.cloud && (
            <span className="inbox-usage">
              <Cloud size={15} />
              Magpie · {data.model} · low
            </span>
          )}
          <span className="inbox-spacer" />
          <IconButton size="sm" label={t("workplace.refresh")} disabled={disabled} onClick={refresh}>
            <RefreshCw size={16} />
          </IconButton>
          {onList && configured && runButton}
        </div>
        <nav className="inbox-tabs" aria-label={t("inbox.title")}>
          <HorizontalScroller scrollLeftLabel={t("inbox.previous")} scrollRightLabel={t("inbox.next")}>
            {tabButton("alerts", t("inbox.alerts"), pending)}
            {tabButton("todo", t("inbox.todo"))}
            {data.settings.panels.map((p) => tabButton(p.id, p.name))}
            {tabButton("tasks", t("inbox.tasks"))}
            {tabButton("runs", t("inbox.runs"))}
            {tabButton("memory", t("inbox.memory"))}
            {tabButton("data", t("inbox.data"))}
          </HorizontalScroller>
          <IconButton
            size="sm"
            label={t("inbox.newPanel")}
            disabled={disabled || data.settings.panels.length >= 10}
            onClick={() => {
              setError("");
              setEditor(null);
            }}
          >
            <Plus size={18} />
          </IconButton>
        </nav>
      </header>
      <div className="inbox-scroll" key={`${scope}-${tab}`}>
        <div className="inbox-body">
          {!data.available && (
            <p className="inbox-warning" role="status">
              {t(data.cloud ? "inbox.gatewayError" : "inbox.modelError")}
            </p>
          )}
          {busy === "run" && (
            <div className="inbox-callout" role="status" aria-live="polite">
              <Spinner size="xs" />
              {submitted ? t("inbox.inferring", { total: submitted, model: data.model }) : t("inbox.collecting")}
            </div>
          )}
          {limitReached && (
            <p className="inbox-warning" role="status">
              {t("inbox.budgetError")}
            </p>
          )}
          {error && editor === undefined && (
            <p className="inbox-warning" role="alert">
              {error}
            </p>
          )}
          {notice && (
            <div role="status" className="inbox-callout">
              <Check size={15} />
              {notice}
              {tab === "tasks" && configured && (
                <button
                  type="button"
                  className="inbox-link"
                  disabled={disabled || !data.available || !state.connected || limitReached}
                  onClick={() => {
                    changeTab("alerts");
                    void analyze("");
                  }}
                >
                  {t(data.cloud ? "inbox.cloudAction" : "inbox.analyze")}
                </button>
              )}
            </div>
          )}
          {body}
        </div>
      </div>
      <footer className="inbox-footer">
        {data.cloud ? (
          <>
            <Cloud size={15} />
            {t("inbox.cloudPrivacy")}
          </>
        ) : (
          <>
            <ShieldCheck size={15} />
            {t("inbox.local", { model: data.model })}
          </>
        )}
      </footer>
      {editor !== undefined && (
        <PanelEditor
          options={options}
          {...settingsProps}
          error={error}
          panel={editor ?? undefined}
          close={() => {
            setEditor(undefined);
            setError("");
          }}
          select={changeTab}
        />
      )}
    </main>
  );
}
