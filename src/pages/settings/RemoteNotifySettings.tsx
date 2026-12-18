import { useEffect, useMemo, useRef, useState } from "react";
import { LoaderCircle, Send } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Note, OptionSelect, SettingRow } from "@/components/SettingRow";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { createTauriClient } from "@/sessions/client/tauri";
import { shortenMiddlePath } from "@/sessions/lib/paths";
import {
  REMOTE_NOTIFY_URL_MAX,
  REMOTE_SESSION_EVENTS,
  remoteNotifySettings,
  remoteNotifyUrl,
  sessionTitleProjects,
} from "../../../shared/remote-notify";
import type { Project } from "../../../shared/sessions";
import type {
  RemoteNotifyEvents,
  RemoteNotifyKind,
  RemoteNotifyResult,
  RemoteNotifySettings,
} from "../../../shared/types";
import type { MessageId } from "../../../shared/i18n/translate";

/** The events a post can be about, in the order of the local notifications above them. */
const EVENTS: [keyof RemoteNotifyEvents, MessageId][] = [
  ["limit", "remoteNotifySettings.eventLimit"],
  ["reset", "remoteNotifySettings.eventReset"],
  ["autoSwitch", "remoteNotifySettings.eventAutoSwitch"],
  ["signIn", "remoteNotifySettings.eventSignIn"],
];

/** The sessions' events, in the order of Settings → Sessions. */
const SESSION_EVENT_LABELS: Record<
  (typeof REMOTE_SESSION_EVENTS)[number],
  MessageId
> = {
  sessionApproval: "remoteNotifySettings.eventSessionApproval",
  sessionAnswer: "remoteNotifySettings.eventSessionAnswer",
  sessionFailure: "remoteNotifySettings.eventSessionFailure",
  sessionFinished: "remoteNotifySettings.eventSessionFinished",
};

/** A project path past this many characters is cut in the middle; its whole text is the tooltip. */
const PATH_MAX_CHARS = 44;

/** One event's checkbox, as every event of the group has. */
function EventBox({
  id,
  checked,
  label,
  onChange,
}: {
  id: string;
  checked: boolean;
  label: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="flex items-center gap-2 text-sm">
      <input
        id={id}
        className="size-4 shrink-0 accent-primary"
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
      />
      {label}
    </label>
  );
}

/**
 * The Notifications group's remote part: where the same events are posted (an ntfy topic or a
 * webhook), which of them, and a sample post to try the URL before or after saving it. The URL
 * saves when it is left, and only when the main process would accept it. The sessions' four
 * events are off until turned on here, and say only the kind of event; the projects whose posts
 * also carry the session's title are listed while one of them is on, read through the page's
 * sessions client. A link from each session's post to the phone page is off until turned on here.
 * A topic or webhook is no paired device: removing a device leaves it posting.
 */
export function RemoteNotifyRows() {
  const { api, settings, busy, desktop, action } = useRelay();
  const { t } = useI18n();
  const disabled = !!busy || !!desktop?.busy;
  const current = remoteNotifySettings(settings);
  const [url, setUrl] = useState(current.url ?? "");
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<RemoteNotifyResult>();
  const invalid = !!url.trim() && !remoteNotifyUrl(url);
  const save = (patch: Partial<typeof current>) => {
    const {
      url: savedUrl,
      sessionTitleProjects: titles,
      phoneLink,
      ...rest
    } = { ...current, ...patch };
    // An empty list, and the link off, are not written: a group without them reads the same.
    const group: RemoteNotifySettings = {
      ...rest,
      ...(titles.length ? { sessionTitleProjects: titles } : {}),
      ...(phoneLink ? { phoneLink } : {}),
    };
    void action("settings", () =>
      api.updateSettings({
        remoteNotify: savedUrl?.trim()
          ? { ...group, url: savedUrl.trim() }
          : group,
      }),
    );
  };
  const saveUrl = () => {
    if (invalid || url.trim() === (current.url ?? "")) return;
    save({ url: url.trim() || undefined });
  };
  const test = async () => {
    setTesting(true);
    setResult(undefined);
    try {
      setResult(
        await api.testRemoteNotify({ url: url.trim(), kind: current.kind }),
      );
    } catch {
      setResult({ ok: false, reason: "failed" });
    } finally {
      setTesting(false);
    }
  };
  const setEvent = (key: keyof RemoteNotifyEvents, on: boolean) =>
    save({ events: { ...current.events, [key]: on } });

  // The engine's projects, read once the list is first shown.
  const showTitles = REMOTE_SESSION_EVENTS.some((key) => current.events[key]);
  const sessions = useMemo(() => createTauriClient(api), [api]);
  const [projects, setProjects] = useState<Project[]>();
  const [projectsFailed, setProjectsFailed] = useState(false);
  const read = useRef(false);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  useEffect(() => {
    if (!showTitles || read.current) return;
    read.current = true;
    void Promise.resolve()
      .then(() => sessions.call("state.get", {}))
      .then(
        (state) => live.current && setProjects(state.projects),
        () => live.current && setProjectsFailed(true),
      );
  }, [showTitles, sessions]);
  const setTitle = (project: Project, on: boolean) =>
    save({
      sessionTitleProjects: sessionTitleProjects(
        current.sessionTitleProjects,
        (projects ?? []).map((p) => p.id),
        project.id,
        on,
      ),
    });

  return (
    <>
      <SettingRow
        label={t("remoteNotifySettings.remoteNotifications")}
        htmlFor="remote-notify-kind"
        description={t("remoteNotifySettings.remoteDescription")}
      >
        <OptionSelect<RemoteNotifyKind>
          id="remote-notify-kind"
          value={current.kind}
          disabled={disabled}
          onChange={(kind) => save({ kind })}
          options={[
            { value: "ntfy", label: t("remoteNotifySettings.ntfy") },
            { value: "webhook", label: t("remoteNotifySettings.webhook") },
          ]}
        />
      </SettingRow>
      <div className="grid gap-2 border-t py-2">
        <label htmlFor="remote-notify-url" className="text-sm">
          {t("remoteNotifySettings.url")}
        </label>
        <div className="flex flex-wrap gap-2">
          <Input
            id="remote-notify-url"
            type="url"
            inputMode="url"
            spellCheck={false}
            autoComplete="off"
            maxLength={REMOTE_NOTIFY_URL_MAX}
            className="min-w-0 flex-1 basis-64"
            placeholder={
              current.kind === "ntfy"
                ? "https://ntfy.sh/…"
                : "https://example.com/hooks/relay"
            }
            value={url}
            disabled={disabled}
            aria-invalid={invalid || undefined}
            aria-describedby="remote-notify-result"
            onChange={(e) => {
              setUrl(e.target.value);
              setResult(undefined);
            }}
            onBlur={saveUrl}
            onKeyDown={(e) => {
              if (e.key === "Enter") saveUrl();
            }}
          />
          <Button
            type="button"
            variant="outline"
            disabled={disabled || testing || !url.trim() || invalid}
            onClick={() => void test()}
          >
            {testing ? <LoaderCircle className="animate-spin" /> : <Send />}
            {t("remoteNotifySettings.sendTest")}
          </Button>
        </div>
        <p
          id="remote-notify-result"
          role="status"
          className="text-xs text-muted-foreground"
        >
          {invalid
            ? t("remoteNotifySettings.urlInvalid")
            : result?.ok
              ? t("remoteNotifySettings.testSent", { status: result.status })
              : result
                ? t("remoteNotifySettings.testFailed", {
                    error: result.error ?? t("remoteNotifySettings.noAnswer"),
                  })
                : t("remoteNotifySettings.neverSecrets")}
        </p>
      </div>
      <fieldset
        className="grid gap-2 border-t py-2"
        disabled={disabled || !current.url}
      >
        <legend className="sr-only">{t("remoteNotifySettings.events")}</legend>
        <div className="flex flex-wrap gap-x-4 gap-y-2">
          {EVENTS.map(([key, label]) => (
            <EventBox
              key={key}
              id={`remote-notify-${key}`}
              checked={current.events[key]}
              label={t(label)}
              onChange={(on) => setEvent(key, on)}
            />
          ))}
        </div>
        <Note>{t("remoteNotifySettings.eventsFollowLocal")}</Note>
      </fieldset>
      {/* The border sits on the wrapper: a fieldset's own border would run through its legend. */}
      <div className="border-t py-2" data-slot="remote-notify-sessions">
        <fieldset className="grid gap-2" disabled={disabled || !current.url}>
          <legend className="text-xs font-semibold text-muted-foreground">
            {t("remoteNotifySettings.sessionEvents")}
          </legend>
          <div className="flex flex-wrap gap-x-4 gap-y-2">
            {REMOTE_SESSION_EVENTS.map((key) => (
              <EventBox
                key={key}
                id={`remote-notify-${key}`}
                checked={current.events[key]}
                label={t(SESSION_EVENT_LABELS[key])}
                onChange={(on) => setEvent(key, on)}
              />
            ))}
          </div>
          <Note>
            <span data-slot="remote-notify-not-a-device">
              {t("remoteNotifySettings.notADevice")}
            </span>
          </Note>
          {/* Off by default: the link names this Mac's tailnet name to whoever receives the post. */}
          <div className="grid gap-1" data-slot="remote-notify-phone-link">
            <EventBox
              id="remote-notify-phone-link"
              checked={current.phoneLink}
              label={t("remoteNotifySettings.phoneLink")}
              onChange={(phoneLink) => save({ phoneLink })}
            />
            <Note>{t("remoteNotifySettings.phoneLinkNote")}</Note>
          </div>
        </fieldset>
      </div>
      {showTitles && (
        <div
          role="group"
          aria-labelledby="remote-notify-titles"
          data-slot="remote-notify-titles"
          className="border-t pt-3 pb-1"
        >
          <h4
            id="remote-notify-titles"
            className="text-xs font-semibold text-muted-foreground"
          >
            {t("remoteNotifySettings.includeTitle")}
          </h4>
          <Note className="mt-0.5">
            {t("remoteNotifySettings.includeTitleNote")}
          </Note>
          <div className="mt-1">
            {projectsFailed ? (
              <Note className="py-2">{t("settings.phone.projectsFailed")}</Note>
            ) : projects && projects.length === 0 ? (
              <Note className="py-2">{t("settings.phone.noProjects")}</Note>
            ) : (
              projects?.map((project) => {
                const id = `remote-notify-title-${project.id}`;
                return (
                  <div
                    key={project.id}
                    data-slot="remote-notify-title-project"
                    className="flex min-h-10 flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t py-2 first:border-t-0"
                  >
                    <div className="min-w-0 flex-1 basis-48">
                      <p id={`${id}-name`} className="text-sm break-words">
                        {project.name}
                      </p>
                      <span
                        translate="no"
                        title={project.path}
                        className="mt-0.5 block w-0 min-w-full truncate font-mono text-xs text-muted-foreground"
                      >
                        {shortenMiddlePath(project.path, PATH_MAX_CHARS)}
                      </span>
                    </div>
                    <Switch
                      id={id}
                      className="ms-auto"
                      aria-labelledby={`remote-notify-titles ${id}-name`}
                      checked={current.sessionTitleProjects.includes(
                        project.id,
                      )}
                      disabled={disabled || !current.url}
                      onCheckedChange={(on) => setTitle(project, on)}
                    />
                  </div>
                );
              })
            )}
          </div>
        </div>
      )}
    </>
  );
}
