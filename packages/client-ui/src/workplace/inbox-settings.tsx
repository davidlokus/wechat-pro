import { useId, useState } from "react";
import { Check, MessageCircle, Search, Users } from "lucide-react";
import { t } from "../i18n.ts";
import { Dialog } from "../primitives/dialog.tsx";
import { ModalHeader } from "../primitives/modal-header.tsx";
import type { ChatOption, Panel, Settings } from "./inbox.ts";

type ConfigProps = {
  settings: Settings;
  disabled: boolean;
  save: (settings: Settings) => Promise<boolean>;
};

export function ScopeForm({ settings, options, disabled, save, cloudModel }: ConfigProps & { options: ChatOption[]; cloudModel: string }) {
  const [allowSchedule, setAllowSchedule] = useState(!!cloudModel && settings.scheduleModel === cloudModel && settings.interval > 0);
  const [selection, setSelection] = useState(settings.threadIds);
  const [search, setSearch] = useState("");
  const [hours, setHours] = useState(settings.hours);
  const [interval, setIntervalMinutes] = useState(settings.interval);
  const [limit, setLimit] = useState(String(settings.limit));
  const available = options.filter((item) => item.name.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));
  const selected = selection.filter((id) => options.some((option) => option.id === id));
  return (
    <form
      className="inbox-config"
      onSubmit={(event) => {
        event.preventDefault();
        void save({
          ...settings,
          threadIds: selected,
          hours,
          interval: selected.length ? interval : 0,
          scheduleModel: selected.length && interval && allowSchedule ? cloudModel : "",
          limit: Number(limit),
        });
      }}
    >
      <h2>{t("inbox.scopeTitle")}</h2>
      <p>{t("inbox.privacy")}</p>
      <fieldset disabled={disabled}>
        <div className="inbox-formline">
          <strong>{t("inbox.selected", { total: selected.length })}</strong>
          <button type="button" className="inbox-link" disabled={!selection.length} onClick={() => setSelection([])}>
            {t("inbox.unselect")}
          </button>
        </div>
        <label className="inbox-search">
          <Search size={16} />
          <input type="search" value={search} onChange={(e) => setSearch(e.target.value)} placeholder={t("inbox.findChat")} aria-label={t("inbox.findChat")} />
        </label>
        <div className="inbox-choices">
          {available.map((item) => {
            const checked = selected.includes(item.id);
            const Kind = item.group ? Users : MessageCircle;
            return (
              <label key={item.id} className="inbox-choice">
                <input
                  type="checkbox"
                  checked={checked}
                  disabled={!checked && selected.length >= 10}
                  onChange={() => setSelection((ids) => (checked ? ids.filter((old) => old !== item.id) : [...ids, item.id]))}
                />
                <Kind size={15} aria-hidden="true" />
                <span>{item.name}</span>
              </label>
            );
          })}
          {!available.length && <p>{t("inbox.noChats")}</p>}
        </div>
        <div className="inbox-grid">
          <label>
            {t("inbox.range")}
            <select value={hours} onChange={(e) => setHours(Number(e.target.value))}>
              {[1, 6, 24, 72, 168].map((h) => (
                <option key={h} value={h}>
                  {t("inbox.hours", { total: h })}
                </option>
              ))}
            </select>
          </label>
          <label>
            {t("inbox.schedule")}
            <select value={selected.length ? interval : 0} disabled={!selected.length} onChange={(e) => setIntervalMinutes(Number(e.target.value))}>
              <option value={0}>{t("inbox.manual")}</option>
              {[5, 15, 60].map((n) => (
                <option key={n} value={n}>
                  {t("inbox.minutes", { total: n })}
                </option>
              ))}
            </select>
          </label>
          <label>
            {t("inbox.limit")}
            <input type="number" min={1000} max={1000000} required value={limit} onChange={(e) => setLimit(e.target.value)} />
          </label>
        </div>
        {cloudModel && interval > 0 && selected.length > 0 && (
          <label className="inbox-choice">
            <input type="checkbox" required checked={allowSchedule} onChange={(e) => setAllowSchedule(e.target.checked)} />
            {t("inbox.scheduleConsent")}
          </label>
        )}
        <p>{t("inbox.scheduleHelp")}</p>
        <button className="inbox-primary" type="submit">
          <Check size={15} />
          {t("inbox.saveTask")}
        </button>
      </fieldset>
    </form>
  );
}

export function MemoryForm({ settings, disabled, save }: ConfigProps) {
  const [memory, setMemory] = useState(settings.memory);
  return (
    <form
      className="inbox-config"
      onSubmit={(event) => {
        event.preventDefault();
        void save({ ...settings, memory: memory.trim() });
      }}
    >
      <h2>{t("inbox.memory")}</h2>
      <p>{t("inbox.memoryHelp")}</p>
      <textarea
        value={memory}
        aria-label={t("inbox.memory")}
        rows={6}
        maxLength={1000}
        disabled={disabled}
        onChange={(e) => setMemory(e.target.value)}
        placeholder={t("inbox.memoryExample")}
      />
      <div className="inbox-formline">
        <span>{memory.length} / 1000</span>
        <button type="submit" disabled={disabled || settings.memory === memory.trim()} className="inbox-primary">
          {t("inbox.saveMemory")}
        </button>
      </div>
    </form>
  );
}

export function PanelEditor({
  settings,
  panel,
  options,
  disabled,
  save,
  close,
  error,
  select,
}: ConfigProps & { panel?: Panel; options: ChatOption[]; close: () => void; error: string; select: (id: string) => void }) {
  const [threadId, setThreadId] = useState(panel?.threadId ?? "");
  const allowed = options.filter((item) => settings.threadIds.includes(item.id));
  const missing = !!threadId && !allowed.some((item) => item.id === threadId);
  const [name, setName] = useState(panel?.name ?? "");
  const [rule, setRule] = useState(panel?.rule ?? "");
  const [deleting, setDeleting] = useState(false);
  const id = useId();
  const duplicate = settings.panels.some((p) => p.id !== panel?.id && p.name === name.trim());
  const submit = async () => {
    const entry = { id: panel?.id ?? crypto.randomUUID(), name: name.trim(), rule: rule.trim(), threadId };
    const panels = deleting
      ? settings.panels.filter((p) => p.id !== entry.id)
      : panel
        ? settings.panels.map((p) => (p.id === entry.id ? entry : p))
        : [...settings.panels, entry];
    if (await save({ ...settings, panels })) {
      select(deleting ? "alerts" : entry.id);
      close();
    }
  };
  return (
    <Dialog size="md" labelledBy={id} onClose={close} closeDisabled={disabled} className="inbox-modal">
      <ModalHeader
        titleId={id}
        title={t(deleting ? "inbox.removePanel" : panel ? "inbox.editPanel" : "inbox.newPanel")}
        onClose={close}
        closeDisabled={disabled}
      />
      <form
        className="inbox-config"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        {deleting ? (
          <p>{t("inbox.deletePanelNote", { name: panel?.name })}</p>
        ) : (
          <>
            <label>
              {t("inbox.panelName")}
              <input required maxLength={24} value={name} onChange={(e) => setName(e.target.value)} placeholder={t("inbox.nameExample")} />
            </label>
            <label>
              {t("inbox.rule")}
              <textarea required rows={4} maxLength={500} value={rule} onChange={(e) => setRule(e.target.value)} placeholder={t("inbox.ruleExample")} />
            </label>
            <label>
              {t("inbox.panelSource")}
              <select value={threadId} onChange={(event) => setThreadId(event.target.value)}>
                <option value="">{t("inbox.allSelected")}</option>
                {missing && (
                  <option value={threadId} disabled>
                    {t("inbox.missingChat")}
                  </option>
                )}
                {allowed.map((item) => (
                  <option value={item.id} key={item.id}>
                    {item.name}
                  </option>
                ))}
              </select>
            </label>
            <p>{t("inbox.panelHelp")}</p>
            {duplicate && <div role="alert">{t("inbox.duplicate")}</div>}
          </>
        )}
        {error && <div role="alert">{error}</div>}
        <div className="inbox-formline">
          {panel && !deleting ? (
            <button type="button" className="inbox-danger" disabled={disabled} onClick={() => setDeleting(true)}>
              {t("inbox.removePanel")}
            </button>
          ) : (
            <button type="button" disabled={disabled} onClick={close}>
              {t("inbox.cancel")}
            </button>
          )}
          <button type="submit" className="inbox-primary" disabled={disabled || (!deleting && (missing || !rule.trim() || !name.trim() || duplicate))}>
            {t(deleting ? "inbox.confirmDelete" : "inbox.savePanel")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
