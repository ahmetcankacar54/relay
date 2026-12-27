import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { ChevronRight, LoaderCircle, RefreshCw } from "lucide-react";
import { routeHash } from "@/app/routes";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import {
  OptionSelect,
  SettingGroup,
  SettingRow,
  SettingStatus,
} from "@/components/SettingRow";
import { useI18n, type MessageId } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { shortenMiddlePath } from "@/sessions/lib/paths";
import {
  accessModeLabel,
  accessModeNote,
  agentLabel,
} from "@/sessions/view/labels";
import type { Agent } from "../../../shared/sessions";
import {
  sessionSettings,
  type SessionChoices,
} from "../../../shared/session-settings";
import type {
  SessionAccess,
  SessionCliAgent,
  SessionCliInfoAnswer,
  SessionCliPathAnswer,
  SessionCliPathRefusal,
  SessionSettingsPatch,
  SessionWorktreeFolder,
  SessionWorktreeFolderAnswer,
  SessionWorktreeFolderRefusal,
} from "../../../shared/types";
import { FORMAT_LOCALE } from "../../../shared/i18n/locales";

type T = ReturnType<typeof useI18n>["t"];

/** The modes a new session may start with, in the access picker's order; never Full access. */
export const DEFAULT_ACCESS_MODES: readonly SessionAccess[] = [
  "read",
  "ask",
  "edit",
  "auto",
];
/** Whose note of the chosen mode is shown: what a mode does differs per agent. */
const AGENTS: readonly Agent[] = ["claude", "codex", "antigravity"];
/** The session events that can notify, each with its switch's label and when it fires. */
const NOTIFY = [
  [
    "approval",
    "settings.sessions.notifyApproval",
    "settings.sessions.notifyApprovalDescription",
  ],
  [
    "answer",
    "settings.sessions.notifyAnswer",
    "settings.sessions.notifyAnswerDescription",
  ],
  [
    "failure",
    "settings.sessions.notifyFailure",
    "settings.sessions.notifyFailureDescription",
  ],
  [
    "finished",
    "settings.sessions.notifyFinished",
    "settings.sessions.notifyFinishedDescription",
  ],
] as const satisfies readonly (readonly [
  keyof SessionChoices["notify"],
  MessageId,
  MessageId,
])[];

/**
 * What a change of the Sessions group sends: a patch of `sessions` replaces the whole group but
 * the CLI paths, so it always carries every choice, the ones not changed as stored.
 */
export function sessionsPatch(
  current: SessionChoices,
  change: Partial<
    Pick<
      SessionChoices,
      | "defaultAccess"
      | "notify"
      | "notificationTitles"
      | "keepAwake"
      | "delegation"
    >
  >,
): SessionSettingsPatch {
  return {
    defaultAccess: change.defaultAccess ?? current.defaultAccess,
    notify: change.notify ?? current.notify,
    notificationTitles: change.notificationTitles ?? current.notificationTitles,
    keepAwake: change.keepAwake ?? current.keepAwake,
    delegation: change.delegation ?? current.delegation,
  };
}

/** The sessions' choices as stored, and how a change of them is saved. */
function useSessionChoices() {
  const { api, settings, busy, desktop, action } = useRelay();
  const current = sessionSettings(settings);
  return {
    current,
    disabled: !!busy || !!desktop?.busy,
    save: (change: Parameters<typeof sessionsPatch>[1]) =>
      void action("settings", () =>
        api.updateSettings({ sessions: sessionsPatch(current, change) }),
      ),
  };
}

/**
 * Settings → Sessions: the access a new session starts with, whether agents give each other work,
 * the folder working copies are made in, and (macOS) keeping the Mac awake while an agent works.
 * Which session events notify is chosen with every other notification (`SessionNotificationGroup`);
 * one line here says which do.
 */
export function SessionsGroup() {
  const { api, busy, action, data } = useRelay();
  const { t, language } = useI18n();
  const { current, disabled, save } = useSessionChoices();
  const notes = AGENTS.flatMap((agent) => {
    const note = accessModeNote(agent, current.defaultAccess, t);
    return note ? [{ agent, note }] : [];
  });
  const notifying = NOTIFY.filter(([key]) => current.notify[key]).map(
    ([, label]) => t(label),
  );
  return (
    <SettingGroup
      id="settings-sessions"
      title={t("settings.sessions.title")}
      nameless
    >
      <SettingRow
        label={t("settings.sessions.defaultAccess")}
        htmlFor="sessions-default-access"
        description={t("settings.sessions.defaultAccessKept")}
      >
        <OptionSelect<SessionAccess>
          id="sessions-default-access"
          value={current.defaultAccess}
          disabled={disabled}
          onChange={(defaultAccess) => save({ defaultAccess })}
          options={DEFAULT_ACCESS_MODES.map((mode) => ({
            value: mode,
            label: accessModeLabel(mode, t),
          }))}
        />
      </SettingRow>
      {/* What the chosen mode does, in the access picker's words: one line per agent, since each
          agent enforces a mode its own way. */}
      <dl
        data-slot="default-access-notes"
        aria-label={accessModeLabel(current.defaultAccess, t)}
        className="grid grid-cols-[max-content_minmax(0,1fr)] gap-x-4 gap-y-0.5 pb-3 text-xs text-muted-foreground"
      >
        {notes.map(({ agent, note }) => (
          <Fragment key={agent}>
            <dt className="text-foreground">{agentLabel(agent, t)}</dt>
            <dd>{note}</dd>
          </Fragment>
        ))}
      </dl>
      <SettingRow
        label={t("settings.sessions.delegation")}
        htmlFor="sessions-delegation"
        description={t("settings.sessions.delegationDescription")}
      >
        <Switch
          id="sessions-delegation"
          checked={current.delegation}
          disabled={disabled}
          onCheckedChange={(delegation) => save({ delegation })}
        />
      </SettingRow>
      <WorktreeFolderRow api={api} action={action} busy={busy} t={t} />
      {data?.diagnostics.platform === "darwin" && (
        <SettingRow
          label={t("settings.sessions.keepAwake")}
          htmlFor="sessions-keep-awake"
          description={t("settings.sessions.keepAwakeDescription")}
        >
          <Switch
            id="sessions-keep-awake"
            checked={current.keepAwake}
            disabled={disabled}
            onCheckedChange={(keepAwake) => save({ keepAwake })}
          />
        </SettingRow>
      )}
      <SettingRow
        label={
          <span id="sessions-notifications-label">
            {t("notificationSettings.notifications")}
          </span>
        }
        description={
          <span data-slot="sessions-notifying">
            {notifying.length
              ? new Intl.ListFormat(FORMAT_LOCALE[language]).format(notifying)
              : t("common.off")}
          </span>
        }
      >
        <Button asChild variant="ghost" size="icon-sm" className="-me-1.5">
          <a
            href={routeHash("ayarlar/bildirimler")}
            aria-labelledby="sessions-notifications-label"
            title={t("notificationSettings.notifications")}
          >
            <ChevronRight aria-hidden="true" className="size-4" />
          </a>
        </Button>
      </SettingRow>
    </SettingGroup>
  );
}

/**
 * Settings → Notifications → Sessions: which session events notify, and whether a notification
 * shows the thread's title.
 */
export function SessionNotificationGroup() {
  const { t } = useI18n();
  const { current, disabled, save } = useSessionChoices();
  return (
    <SettingGroup
      id="settings-session-notifications"
      title={t("settings.sessions.title")}
    >
      {NOTIFY.map(([key, label, description]) => (
        <SettingRow
          key={key}
          label={t(label)}
          htmlFor={`sessions-notify-${key}`}
          description={t(description)}
        >
          <Switch
            id={`sessions-notify-${key}`}
            checked={current.notify[key]}
            disabled={disabled}
            onCheckedChange={(on) =>
              save({ notify: { ...current.notify, [key]: on } })
            }
          />
        </SettingRow>
      ))}
      {/* A title can be the first words of a prompt, and the system may show a notification on
          the lock screen: off, the agent's name stands in its place. */}
      <SettingRow
        label={t("settings.sessions.notificationTitles")}
        htmlFor="sessions-notification-titles"
        description={t("settings.sessions.notificationTitlesDescription")}
      >
        <Switch
          id="sessions-notification-titles"
          checked={current.notificationTitles}
          disabled={disabled}
          onCheckedChange={(notificationTitles) => save({ notificationTitles })}
        />
      </SettingRow>
    </SettingGroup>
  );
}

/** The sentence for a working copies' folder Relay refused, by its code; never built from the path. */
export function worktreeFolderRefusalText(
  refusal: SessionWorktreeFolderRefusal,
  t: T,
): string {
  switch (refusal) {
    case "not-absolute":
      return t("settings.sessions.worktreeNotAbsolute");
    case "data-folder":
      return t("settings.sessions.worktreeDataFolder");
    case "not-a-folder":
      return t("settings.sessions.worktreeNotAFolder");
  }
}

/**
 * "Folder for working copies", in the CLI rows' pattern: the folder in use is read when the row
 * is shown and again after a change; "Choose…" and "Use the default" go through the two calls
 * that check and keep a folder (the settings patch cannot carry one). A refusal is said under the
 * row by its code.
 */
export function WorktreeFolderRow({
  api,
  action,
  busy,
  t,
}: Pick<ReturnType<typeof useRelay>, "api" | "action" | "busy"> & { t: T }) {
  const [folder, setFolder] = useState<SessionWorktreeFolder>();
  const [refused, setRefused] = useState<SessionWorktreeFolderRefusal>();
  const live = useRef(true);
  const reads = useRef(0);
  const labelId = "sessions-worktree-folder-label";

  /** Only the last read lands. */
  const read = useCallback(() => {
    const n = ++reads.current;
    // A bridge without the call (an older window) leaves the row without a folder.
    void Promise.resolve()
      .then(() => api.sessionsWorktreeFolder())
      .then(
        (answer) => {
          if (live.current && n === reads.current) setFolder(answer);
        },
        () => {},
      );
  }, [api]);

  useEffect(() => {
    live.current = true;
    read();
    return () => {
      live.current = false;
    };
  }, [read]);

  const change = async (
    call: () => Promise<SessionWorktreeFolderAnswer | null>,
  ) => {
    setRefused(undefined);
    const box: { answer?: SessionWorktreeFolderAnswer | null } = {};
    await action("sessions-worktree-folder", async () => {
      box.answer = await call();
    });
    const answer = box.answer;
    // Nothing chosen in the dialog, a call that failed (the app says why) or a page gone.
    if (!live.current || !answer) return;
    if (answer.saved) read();
    else setRefused(answer.refused);
  };

  return (
    <>
      <SettingRow
        label={
          <span id={labelId}>{t("settings.sessions.worktreeFolder")}</span>
        }
        description={
          <>
            <span className="block">
              {t("settings.sessions.worktreeFolderDescription")}
            </span>
            {folder && (
              <code
                data-slot="worktree-folder-path"
                translate="no"
                title={folder.path}
                // `w-0 min-w-full`: as wide as the row gives it, never wider.
                className="block w-0 min-w-full truncate font-mono text-xs"
              >
                {shortenMiddlePath(folder.path, PATH_MAX_CHARS)}
              </code>
            )}
            {folder?.chosen && (
              <Button
                variant="link"
                size="xs"
                data-slot="worktree-folder-default"
                disabled={!!busy}
                className="h-auto px-0 text-foreground underline"
                onClick={() =>
                  void change(() => api.sessionsSetWorktreeFolder(null))
                }
              >
                {t("settings.sessions.worktreeFolderDefault")}
              </Button>
            )}
          </>
        }
      >
        <Button
          variant="outline"
          size="sm"
          data-slot="worktree-folder-choose"
          aria-describedby={labelId}
          disabled={!!busy}
          onClick={() => void change(() => api.sessionsPickWorktreeFolder())}
        >
          {t("settings.sessions.worktreeFolderChoose")}
        </Button>
      </SettingRow>
      {refused && (
        <p
          role="alert"
          data-slot="worktree-folder-refused"
          className="pb-2 text-xs text-crit"
        >
          {worktreeFolderRefusalText(refused, t)}
        </p>
      )}
    </>
  );
}

/** The CLIs Settings → Advanced → System lists after Claude Code's, in that order. */
const CLI_AGENTS: readonly SessionCliAgent[] = ["codex", "antigravity"];
const CLI_NAMES: Record<SessionCliAgent, string> = {
  codex: "Codex CLI",
  antigravity: "Antigravity CLI",
};
/** A path past this many characters is cut in the middle; its whole text is the tooltip. */
const PATH_MAX_CHARS = 44;

/** The sentence for a path Relay refused, by its code; never built from the path. */
export function cliRefusalText(refusal: SessionCliPathRefusal, t: T): string {
  switch (refusal) {
    case "not-found":
      return t("settings.sessions.cliNotFound");
    case "not-a-file":
      return t("settings.sessions.cliNotAFile");
    case "not-runnable":
      return t("settings.sessions.cliNotRunnable");
  }
}

/**
 * Settings → Advanced → System: the Codex and Antigravity CLIs, in the Claude Code CLI row's
 * pattern. Their versions are read when the tab is shown and again by "Check again"; "Choose
 * file" and "Use the one Relay finds" go through the two calls that check and keep a path (the
 * settings patch cannot carry one). A refusal is said under the row by its code; a change is
 * used from the next message on, which the row says once.
 */
export function SessionCliRows({
  api,
  action,
  busy,
  t,
}: Pick<ReturnType<typeof useRelay>, "api" | "action" | "busy"> & { t: T }) {
  const [info, setInfo] = useState<SessionCliInfoAnswer>();
  const [failed, setFailed] = useState(false);
  // Read as soon as the tab is shown: until the first answer both rows are checking.
  const [checking, setChecking] =
    useState<readonly SessionCliAgent[]>(CLI_AGENTS);
  const [refused, setRefused] = useState<
    Partial<Record<SessionCliAgent, SessionCliPathRefusal>>
  >({});
  const [changed, setChanged] = useState<SessionCliAgent>();
  const live = useRef(true);
  const reads = useRef(0);

  /** One read answers both CLIs; `agents` are the rows that show it running. Only the last lands. */
  const read = useCallback(
    (agents: readonly SessionCliAgent[]) => {
      const n = ++reads.current;
      setChecking(agents);
      // A bridge without the call (an older window) leaves the rows saying they could not check.
      void Promise.resolve()
        .then(() => api.sessionsCliInfo())
        .then(
          (answer) => {
            if (!live.current || n !== reads.current) return;
            setInfo(answer);
            setFailed(false);
          },
          () => {
            if (live.current && n === reads.current) setFailed(true);
          },
        )
        .finally(() => {
          if (live.current && n === reads.current) setChecking([]);
        });
    },
    [api],
  );

  useEffect(() => {
    live.current = true;
    read(CLI_AGENTS);
    return () => {
      live.current = false;
    };
  }, [read]);

  const change = async (
    agent: SessionCliAgent,
    call: () => Promise<SessionCliPathAnswer | null>,
  ) => {
    setRefused((prev) => ({ ...prev, [agent]: undefined }));
    setChanged(undefined);
    const box: { answer?: SessionCliPathAnswer | null } = {};
    await action("sessions-cli", async () => {
      box.answer = await call();
    });
    const answer = box.answer;
    // Nothing chosen in the dialog, a call that failed (the app says why) or a page gone.
    if (!live.current || !answer) return;
    if (answer.saved) {
      setChanged(agent);
      read([agent]);
    } else {
      setRefused((prev) => ({ ...prev, [agent]: answer.refused }));
    }
  };

  return (
    <>
      {CLI_AGENTS.map((agent) => {
        const entry = info?.[agent];
        const labelId = `sessions-cli-${agent}-label`;
        const refusal = refused[agent];
        const status = checking.includes(agent) ? (
          <span
            role="status"
            data-slot="cli-checking"
            className="flex items-center text-muted-foreground"
          >
            <LoaderCircle
              aria-hidden="true"
              className="size-4 animate-spin motion-reduce:animate-none"
            />
            <span className="sr-only">
              {t("settings.sessions.cliChecking")}
            </span>
          </span>
        ) : entry ? (
          <SettingStatus ok={entry.found}>
            {entry.found
              ? (entry.version ?? t("settings.found"))
              : t("common.notFound")}
          </SettingStatus>
        ) : (
          <SettingStatus ok={false}>
            {failed
              ? t("settings.sessions.cliCheckFailed")
              : t("common.notFound")}
          </SettingStatus>
        );
        return (
          // A fragment, not a box: the rows keep the group's hairline between them.
          <Fragment key={agent}>
            <SettingRow
              label={<span id={labelId}>{CLI_NAMES[agent]}</span>}
              description={
                (entry?.path || entry?.chosen || changed === agent) && (
                  <>
                    {entry?.path && (
                      <code
                        data-slot="cli-path"
                        translate="no"
                        title={entry.path}
                        // `w-0 min-w-full`: as wide as the row gives it, never wider, so a
                        // long path cannot make the page wider than the window.
                        className="block w-0 min-w-full truncate font-mono text-xs"
                      >
                        {shortenMiddlePath(entry.path, PATH_MAX_CHARS)}
                      </code>
                    )}
                    {entry?.chosen && (
                      <Button
                        variant="link"
                        size="xs"
                        data-slot="cli-use-found"
                        disabled={!!busy}
                        className="h-auto px-0 text-foreground underline"
                        onClick={() =>
                          void change(agent, () =>
                            api.sessionsSetCliPath(agent, null),
                          )
                        }
                      >
                        {t("settings.sessions.cliUseFound")}
                      </Button>
                    )}
                    {changed === agent && (
                      <span
                        role="status"
                        data-slot="cli-changed"
                        className="block"
                      >
                        {t("settings.sessions.cliNextMessage")}
                      </span>
                    )}
                  </>
                )
              }
            >
              <span className="flex flex-wrap items-center justify-end gap-x-3 gap-y-1">
                {status}
                <span className="flex items-center gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    data-slot="cli-check-again"
                    aria-label={t("settings.sessions.cliCheckAgain")}
                    aria-describedby={labelId}
                    title={t("settings.sessions.cliCheckAgain")}
                    disabled={checking.length > 0}
                    onClick={() => read([agent])}
                  >
                    <RefreshCw aria-hidden="true" className="size-3.5" />
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    data-slot="cli-choose"
                    aria-describedby={labelId}
                    disabled={!!busy}
                    onClick={() =>
                      void change(agent, () => api.sessionsPickCli(agent))
                    }
                  >
                    {t("settings.chooseFile")}
                  </Button>
                </span>
              </span>
            </SettingRow>
            {refusal && (
              <p
                role="alert"
                data-slot="cli-refused"
                className="pb-2 text-xs text-crit"
              >
                {cliRefusalText(refusal, t)}
              </p>
            )}
          </Fragment>
        );
      })}
    </>
  );
}
