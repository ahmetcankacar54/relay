import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Check, CopyIcon, LoaderCircle, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Note,
  SettingGroup,
  SettingRow,
  SettingStatus,
} from "@/components/SettingRow";
import { QrCode } from "@/components/QrCode";
import { useI18n, type T } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { isClaudeAccount } from "@/lib/account-health";
import { createTauriClient } from "@/sessions/client/tauri";
import { engineText } from "@/sessions/lib/engine-text";
import { shortenMiddlePath } from "@/sessions/lib/paths";
import { useCopy, type Copy } from "../proxy/hooks";
import { FORMAT_LOCALE, type Locale } from "../../../shared/i18n/locales";
import {
  MAX_PHONE_PORT,
  MIN_PHONE_PORT,
  phoneSettings,
} from "../../../shared/phone-settings";
import type { Project } from "../../../shared/sessions";
import type {
  Account,
  PhoneAccountAnswer,
  PhoneDevice,
  PhoneOldServerNote,
  PhonePairing,
  PhoneProblem,
  PhoneStatus,
} from "../../../shared/types";

/** A project path past this many characters is cut in the middle; its whole text is the tooltip. */
const PATH_MAX_CHARS = 44;

/** Why phone access does not listen while it is on, in the owner's words, with what to do. */
export function phoneProblemText(
  problem: PhoneProblem,
  port: number,
  t: T,
): string {
  switch (problem) {
    case "port-in-use":
      return t("settings.phone.problemPortInUse", { port });
    case "cannot-listen":
      return t("settings.phone.problemCannotListen", { port });
    case "no-sessions":
      return t("settings.phone.problemNoSessions");
  }
}

/**
 * What Tailscale on this Mac allows, as a short status and one sentence that says the one thing
 * to do next. Funnel on for the name outranks every state: the address stays off until it is off.
 */
export function tailscaleText(
  status: Pick<PhoneStatus, "tailscale" | "serve">,
  t: T,
): { ok: boolean; word: string; sentence: string } {
  const name = status.tailscale.name ?? "";
  if (status.serve.funnel === true)
    return {
      ok: false,
      word: t("settings.phone.stateFunnel"),
      sentence: t("settings.phone.funnel", { name }),
    };
  switch (status.tailscale.state) {
    case "missing":
      return {
        ok: false,
        word: t("settings.phone.stateMissing"),
        sentence: t("settings.phone.missing"),
      };
    case "not-running":
      return {
        ok: false,
        word: t("settings.phone.stateNotRunning"),
        sentence: t("settings.phone.notRunning"),
      };
    case "no-name":
      return {
        ok: false,
        word: t("settings.phone.stateNoName"),
        sentence: t("settings.phone.noName"),
      };
    case "no-https":
      return {
        ok: false,
        word: t("settings.phone.stateNoHttps"),
        sentence: t("settings.phone.noHttps", { name }),
      };
    case "ready":
      return {
        ok: true,
        word: t("common.ready"),
        sentence: t("settings.phone.ready", { name }),
      };
  }
}

/**
 * What Relay did about the CLI's old phone server, one sentence for each thing it did: its login
 * item removed, its sessions brought in (kept from phones), those it could not read, and, while
 * it still answers, that its sessions come in at a later start.
 */
export function oldServerText(note: PhoneOldServerNote, t: T): string[] {
  const lines: string[] = [];
  if (note.launchAgentRemoved) lines.push(t("settings.phone.oldServerAgent"));
  if (note.stillRunning) lines.push(t("settings.phone.oldServerStillRunning"));
  if (note.imported > 0)
    lines.push(t("settings.phone.oldServerImported", { count: note.imported }));
  if (note.skipped > 0)
    lines.push(t("settings.phone.oldServerSkipped", { count: note.skipped }));
  return lines;
}

/** Time left as minutes and seconds ("4:05"), never below zero. */
export function countdownText(ms: number): string {
  const seconds = Math.max(0, Math.ceil(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** A port the owner may choose: a whole number from 1024 to 65535, else undefined. */
export function phonePort(text: string): number | undefined {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) return undefined;
  const port = Number(trimmed);
  return port >= MIN_PHONE_PORT && port <= MAX_PHONE_PORT ? port : undefined;
}

const when = (ms: number, language: Locale) =>
  new Date(ms).toLocaleString(FORMAT_LOCALE[language], {
    dateStyle: "medium",
    timeStyle: "short",
  });

/** A part of the section under its own heading, set apart as a group of its own. */
function Part({
  id,
  title,
  note,
  children,
}: {
  id: string;
  title: string;
  note?: string;
  children: ReactNode;
}) {
  return (
    <div role="group" aria-labelledby={id} data-slot={id} className="pt-9">
      <h3 id={id} className="text-sm font-semibold">
        {title}
      </h3>
      {note && (
        <p id={`${id}-note`} className="mt-1 text-xs text-muted-foreground">
          {note}
        </p>
      )}
      <div className="mt-2">{children}</div>
    </div>
  );
}

/** A value as text with its Copy button: the text wraps, it is never cut. */
function CopyValue({
  id,
  value,
  copyLabel,
  copy,
  labelledBy,
}: {
  id: string;
  value: string;
  copyLabel: string;
  copy: Copy;
  labelledBy?: string;
}) {
  const { t } = useI18n();
  return (
    <span className="flex min-w-0 items-start gap-1 rounded-md border bg-muted/40 py-0.5 pr-0.5 pl-2.5">
      <code
        data-slot={`phone-${id}`}
        translate="no"
        aria-labelledby={labelledBy}
        className="min-w-0 flex-1 self-center py-1 font-mono text-xs [overflow-wrap:anywhere] select-all"
      >
        {value}
      </code>
      <Button
        variant="ghost"
        size="sm"
        data-slot={`phone-copy-${id}`}
        aria-label={copyLabel}
        onClick={() => copy.copy(id, value)}
      >
        {copy.copied === id ? <Check className="text-ok" /> : <CopyIcon />}
        {copy.copied === id ? t("settings.phone.copied") : t("common.copy")}
      </Button>
    </span>
  );
}

/**
 * Settings → Phone access: the switch, Tailscale and the address a phone opens,
 * pairing a device, the paired devices, and what is open to phones (projects, Claude accounts,
 * the CLIs' limits), then the port; once, what Relay did about the CLI's old phone server.
 * Tailscale is read when the group is shown and when the owner presses "Check again", never on
 * a timer: each read runs two Tailscale commands. Nothing opens to a phone without the owner's
 * own click; a work account asks first. A pairing code lives in this component only, and goes
 * when it ends or the group is left.
 */
export function PhoneGroup() {
  const { api, settings, accounts, busy, desktop, action } = useRelay();
  const { t, language } = useI18n();
  const disabled = !!busy || !!desktop?.busy;
  const choices = phoneSettings(settings);
  const copy = useCopy();
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);

  // Tailscale and the server, as last read.
  const [status, setStatus] = useState<PhoneStatus>();
  const [checking, setChecking] = useState(true);
  const [statusFailed, setStatusFailed] = useState(false);
  const reads = useRef(0);
  const readStatus = useCallback(() => {
    const n = ++reads.current;
    setChecking(true);
    // A bridge without the call (an older window) leaves the row saying it could not check.
    void Promise.resolve()
      .then(() => api.phoneStatus())
      .then(
        (answer) => {
          if (!live.current || n !== reads.current) return;
          setStatus(answer);
          setStatusFailed(false);
        },
        () => {
          if (live.current && n === reads.current) setStatusFailed(true);
        },
      )
      .finally(() => {
        if (live.current && n === reads.current) setChecking(false);
      });
  }, [api]);
  /** An answer that replaces the last reading at once (turning phone access on or off). */
  const takeStatus = (answer: PhoneStatus) => {
    if (!live.current) return;
    reads.current += 1;
    setStatus(answer);
    setStatusFailed(false);
    setChecking(false);
  };

  const [devices, setDevices] = useState<PhoneDevice[]>();
  const [devicesFailed, setDevicesFailed] = useState(false);
  const [removing, setRemoving] = useState<PhoneDevice>();

  // The projects of the sessions engine, through the page's sessions client.
  const sessions = useMemo(() => createTauriClient(api), [api]);
  const [projects, setProjects] = useState<Project[]>();
  const [projectsFailed, setProjectsFailed] = useState(false);
  const [projectBusy, setProjectBusy] = useState<string>();
  const [projectRefused, setProjectRefused] = useState<{
    id: string;
    text: string;
  }>();

  useEffect(() => {
    readStatus();
    void Promise.resolve()
      .then(() => api.phoneDevices())
      .then(
        (list) => live.current && setDevices(list),
        () => live.current && setDevicesFailed(true),
      );
    void Promise.resolve()
      .then(() => sessions.call("state.get", {}))
      .then(
        (state) => live.current && setProjects(state.projects),
        () => live.current && setProjectsFailed(true),
      );
  }, [api, readStatus, sessions]);

  // The pairing code: shown with a countdown, dropped when it ends (it is kept nowhere else).
  const [pairing, setPairing] = useState<PhonePairing>();
  const [expired, setExpired] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!pairing) return;
    const tick = () => {
      const at = Date.now();
      if (at >= pairing.expiresAt) {
        setPairing(undefined);
        setExpired(true);
      } else setNow(at);
    };
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [pairing]);
  const dropPairing = () => {
    setPairing(undefined);
    setExpired(false);
  };

  const setEnabled = (on: boolean) =>
    void action("phone", async () => {
      const answer = await api.phoneSetEnabled(on);
      takeStatus(answer);
      if (!answer.listening && live.current) dropPairing();
    });
  const pair = () =>
    void action("phone-pair", async () => {
      const answer = await api.phonePair();
      if (!live.current) return;
      setNow(Date.now());
      setExpired(false);
      setPairing(answer);
    });
  const setFullAccess = (device: PhoneDevice, on: boolean) =>
    void action("phone-device", async () => {
      const list = await api.phoneSetDeviceFullAccess(device.id, on);
      if (live.current) setDevices(list);
    });
  const remove = async (device: PhoneDevice) => {
    const done = await action("phone-device", async () => {
      const list = await api.phoneRemoveDevice(device.id);
      if (live.current) setDevices(list);
    });
    if (done && live.current) setRemoving(undefined);
  };

  const [askWork, setAskWork] = useState<Account>();
  /**
   * Opens or closes an account. A work account is refused until the owner said yes in the
   * question; only that yes sends `confirmWork`.
   */
  const setAccount = async (
    account: Account,
    open: boolean,
    confirmWork?: true,
  ) => {
    const box: { answer?: PhoneAccountAnswer } = {};
    const done = await action("phone-account", async () => {
      box.answer = confirmWork
        ? await api.phoneSetAccount(account.id, open, true)
        : await api.phoneSetAccount(account.id, open);
    });
    if (!live.current) return;
    if (
      box.answer &&
      !box.answer.saved &&
      box.answer.refused === "work-account"
    )
      setAskWork(account);
    else if (done && confirmWork) setAskWork(undefined);
  };

  const setProject = async (project: Project, on: boolean) => {
    setProjectBusy(project.id);
    setProjectRefused(undefined);
    try {
      const { project: changed } = await sessions.call("project.phone", {
        id: project.id,
        on,
      });
      if (live.current)
        setProjects((list) =>
          list?.map((p) => (p.id === changed.id ? changed : p)),
        );
    } catch (error) {
      if (live.current)
        setProjectRefused({
          id: project.id,
          text: engineText(
            error instanceof Error ? error.message : String(error),
            t,
            language,
          ),
        });
    } finally {
      if (live.current) setProjectBusy(undefined);
    }
  };

  const [port, setPort] = useState(String(choices.port));
  useEffect(() => setPort(String(choices.port)), [choices.port]);
  const portInvalid = phonePort(port) === undefined;
  const savePort = () => {
    const next = phonePort(port);
    if (next === undefined || next === choices.port) return;
    void action("settings", () =>
      api.updateSettings({ phone: { port: next } }),
    ).then((done) => {
      if (!done || !live.current) return;
      // The address with a code and the serve command name the port: both are read again.
      dropPairing();
      readStatus();
    });
  };

  const claude = accounts.filter(isClaudeAccount);
  const listening = choices.enabled && status?.listening === true;
  const problem =
    choices.enabled && status?.problem ? status.problem : undefined;
  const tailscale = status ? tailscaleText(status, t) : undefined;
  // Said once by the app: during the run in which this group first asked for it.
  const oldServer = status?.oldServer ?? undefined;
  const serveShown =
    status?.tailscale.state === "ready" &&
    status.serve.funnel !== true &&
    !!status.tailscale.name;

  return (
    <SettingGroup
      id="settings-phone"
      title={t("settings.phone.title")}
      nameless
    >
      <SettingRow
        label={t("settings.phone.enable")}
        htmlFor="phone-enabled"
        description={t("settings.phone.enableDescription")}
      >
        <Switch
          id="phone-enabled"
          checked={choices.enabled}
          disabled={disabled}
          onCheckedChange={setEnabled}
        />
      </SettingRow>
      {problem && status && (
        <p
          role="alert"
          data-slot="phone-problem"
          className="pb-2 text-xs text-crit"
        >
          {phoneProblemText(problem, status.port, t)}
        </p>
      )}
      {oldServer && (
        <div
          role="status"
          data-slot="phone-old-server"
          className="grid gap-1 pb-3"
        >
          {oldServerText(oldServer, t).map((line) => (
            <Note key={line}>{line}</Note>
          ))}
        </div>
      )}

      <SettingRow
        label={
          <span id="phone-tailscale-label">
            {t("settings.phone.tailscale")}
          </span>
        }
        description={
          <span data-slot="phone-tailscale">
            {checking && !status
              ? null
              : statusFailed
                ? t("settings.phone.checkFailedDescription")
                : tailscale?.sentence}
          </span>
        }
      >
        <span className="flex flex-wrap items-center justify-end gap-x-3 gap-y-1">
          {checking ? (
            <span
              role="status"
              data-slot="phone-checking"
              className="flex items-center text-muted-foreground"
            >
              <LoaderCircle
                aria-hidden="true"
                className="size-4 animate-spin motion-reduce:animate-none"
              />
              <span className="sr-only">{t("settings.phone.checking")}</span>
            </span>
          ) : statusFailed || !tailscale ? (
            <SettingStatus ok={false}>
              {t("settings.phone.checkFailed")}
            </SettingStatus>
          ) : (
            <SettingStatus ok={tailscale.ok}>{tailscale.word}</SettingStatus>
          )}
          <Button
            variant="ghost"
            size="icon-sm"
            data-slot="phone-check-again"
            aria-label={t("settings.phone.checkAgain")}
            aria-describedby="phone-tailscale-label"
            title={t("settings.phone.checkAgain")}
            disabled={checking}
            onClick={readStatus}
          >
            <RefreshCw aria-hidden="true" className="size-3.5" />
          </Button>
        </span>
      </SettingRow>

      {choices.enabled && status && (
        <div
          data-slot="phone-reach"
          className="flex flex-wrap items-start gap-4 border-t py-3"
        >
          <div className="grid min-w-0 flex-1 basis-56 gap-2">
            {status.address ? (
              <>
                <p id="phone-address-label" className="text-sm">
                  {t("settings.phone.address")}
                </p>
                <CopyValue
                  id="address"
                  value={status.address}
                  copyLabel={t("settings.phone.copyAddress")}
                  copy={copy}
                  labelledBy="phone-address-label"
                />
              </>
            ) : (
              <>
                <p id="phone-local-label" className="text-sm">
                  {t("settings.phone.localOnly")}
                </p>
                <CopyValue
                  id="local-address"
                  value={status.localAddress}
                  copyLabel={t("settings.phone.copyLocalAddress")}
                  copy={copy}
                  labelledBy="phone-local-label"
                />
              </>
            )}
            {serveShown &&
              (status.serve.forwarding === true ? (
                <SettingStatus ok>
                  {t("settings.phone.serveForwarding")}
                </SettingStatus>
              ) : (
                <>
                  <Note>
                    {status.serve.forwarding === false
                      ? t("settings.phone.serveNotForwarding")
                      : t("settings.phone.serveUnknown")}
                  </Note>
                  <CopyValue
                    id="serve-command"
                    value={status.serve.command}
                    copyLabel={t("settings.phone.copyCommand")}
                    copy={copy}
                  />
                </>
              ))}
          </div>
          {status.address && (
            <QrCode
              text={status.address}
              label={t("settings.phone.addressQr")}
            />
          )}
        </div>
      )}

      {listening && (
        <>
          <SettingRow
            label={
              <span id="phone-pair-label">{t("settings.phone.pair")}</span>
            }
            description={t("settings.phone.pairDescription")}
          >
            <Button
              variant="outline"
              size="sm"
              data-slot="phone-pair"
              aria-describedby="phone-pair-label"
              disabled={disabled}
              onClick={pair}
            >
              {pairing
                ? t("settings.phone.pairAgain")
                : t("settings.phone.pair")}
            </Button>
          </SettingRow>
          {pairing && (
            <div
              data-slot="phone-pairing"
              className="flex flex-wrap items-start gap-4 pb-3"
            >
              <div className="grid min-w-0 flex-1 basis-56 gap-2">
                <p id="phone-code-label" className="text-sm">
                  {t("settings.phone.code")}
                </p>
                <CopyValue
                  id="code"
                  value={pairing.code}
                  copyLabel={t("settings.phone.copyCode")}
                  copy={copy}
                  labelledBy="phone-code-label"
                />
                <p id="phone-pair-address-label" className="text-sm">
                  {t("settings.phone.pairAddress")}
                </p>
                <CopyValue
                  id="pair-address"
                  value={pairing.address}
                  copyLabel={t("settings.phone.copyPairAddress")}
                  copy={copy}
                  labelledBy="phone-pair-address-label"
                />
                <Note>
                  <span data-slot="phone-countdown">
                    {t("settings.phone.endsIn", {
                      time: countdownText(pairing.expiresAt - now),
                    })}
                  </span>
                </Note>
              </div>
              <QrCode
                text={pairing.address}
                label={t("settings.phone.pairAddressQr")}
              />
            </div>
          )}
          {!pairing && expired && (
            <p
              role="status"
              data-slot="phone-expired"
              className="pb-2 text-xs text-muted-foreground"
            >
              {t("settings.phone.expired")}
            </p>
          )}
        </>
      )}

      <Part
        id="phone-devices"
        title={t("settings.phone.devices")}
        note={
          devices?.length
            ? t("settings.phone.fullAccessDescription")
            : undefined
        }
      >
        {devicesFailed ? (
          <Note className="py-2">{t("settings.phone.devicesFailed")}</Note>
        ) : devices && devices.length === 0 ? (
          <Note className="py-2">{t("settings.phone.noDevices")}</Note>
        ) : (
          devices?.map((device) => {
            const nameId = `phone-device-${device.id}-name`;
            const fullId = `phone-device-${device.id}-full`;
            return (
              <div
                key={device.id}
                data-slot="phone-device"
                className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t py-2 first:border-t-0"
              >
                <div className="min-w-0 flex-1 basis-48">
                  <p id={nameId} className="text-sm break-words">
                    {device.name}
                  </p>
                  <p className="text-xs text-muted-foreground">
                    {[
                      t("settings.phone.pairedAt", {
                        date: when(device.pairedAt, language),
                      }),
                      device.lastSeen === null
                        ? t("settings.phone.lastSeenNever")
                        : t("settings.phone.lastSeen", {
                            date: when(device.lastSeen, language),
                          }),
                    ].join(" · ")}
                  </p>
                </div>
                {/* What Full access lets a phone do is said once, under the heading. */}
                <span className="ms-auto flex shrink-0 flex-wrap items-center justify-end gap-x-4 gap-y-2">
                  <span className="flex items-center gap-2">
                    <label
                      id={`${fullId}-label`}
                      htmlFor={fullId}
                      className="text-xs text-muted-foreground"
                    >
                      {t("settings.phone.fullAccess")}
                    </label>
                    <Switch
                      id={fullId}
                      data-slot="phone-full-access"
                      aria-labelledby={`${fullId}-label ${nameId}`}
                      aria-describedby="phone-devices-note"
                      checked={device.fullAccess}
                      disabled={disabled}
                      onCheckedChange={(on) => setFullAccess(device, on)}
                    />
                  </span>
                  <Button
                    variant="outline"
                    size="sm"
                    data-slot="phone-remove"
                    aria-label={t("settings.phone.removeNamed", {
                      name: device.name,
                    })}
                    disabled={disabled}
                    onClick={() => setRemoving(device)}
                  >
                    {t("settings.phone.remove")}
                  </Button>
                </span>
              </div>
            );
          })
        )}
      </Part>

      <Part
        id="phone-projects"
        title={t("settings.phone.projects")}
        note={t("settings.phone.projectsNote")}
      >
        {projectsFailed ? (
          <Note className="py-2">{t("settings.phone.projectsFailed")}</Note>
        ) : projects && projects.length === 0 ? (
          <Note className="py-2">{t("settings.phone.noProjects")}</Note>
        ) : (
          projects?.map((project) => (
            <div
              key={project.id}
              data-slot="phone-project"
              className="border-t first:border-t-0"
            >
              <OpenRow
                id={`phone-project-${project.id}`}
                name={project.name}
                detail={
                  <span
                    translate="no"
                    title={project.path}
                    className="block w-0 min-w-full truncate font-mono"
                  >
                    {shortenMiddlePath(project.path, PATH_MAX_CHARS)}
                  </span>
                }
                open={project.phone}
                disabled={projectBusy !== undefined}
                onChange={(on) => void setProject(project, on)}
                t={t}
              />
              {projectRefused?.id === project.id && (
                <p
                  role="alert"
                  data-slot="phone-project-refused"
                  className="pb-2 text-xs text-crit"
                >
                  {projectRefused.text}
                </p>
              )}
            </div>
          ))
        )}
      </Part>

      <Part
        id="phone-accounts"
        title={t("settings.phone.accounts")}
        note={t("settings.phone.accountsNote")}
      >
        {claude.length === 0 && (
          <Note className="py-2">{t("settings.phone.noAccounts")}</Note>
        )}
        {claude.map((account) => (
          <div
            key={account.id}
            data-slot="phone-account"
            className="border-t first:border-t-0"
          >
            <OpenRow
              id={`phone-account-${account.id}`}
              name={account.name}
              detail={
                account.kind === "work"
                  ? t("settings.phone.workAccount")
                  : undefined
              }
              open={choices.accounts.includes(account.id)}
              disabled={disabled}
              onChange={(open) => void setAccount(account, open)}
              t={t}
            />
          </div>
        ))}
        <div className="border-t">
          <SettingRow
            label={t("settings.phone.cliLimits")}
            htmlFor="phone-cli-limits"
            description={t("settings.phone.cliLimitsDescription")}
          >
            <Switch
              id="phone-cli-limits"
              checked={choices.cliLimits}
              disabled={disabled}
              onCheckedChange={(on) =>
                void action("phone-cli-limits", () => api.phoneSetCliLimits(on))
              }
            />
          </SettingRow>
        </div>
      </Part>

      <div className="pt-7">
        <SettingRow
          label={t("settings.phone.port")}
          htmlFor="phone-port"
          description={t("settings.phone.portDescription")}
        >
          <Input
            id="phone-port"
            type="text"
            inputMode="numeric"
            autoComplete="off"
            spellCheck={false}
            maxLength={5}
            className="w-24 text-end tabular-nums"
            value={port}
            disabled={disabled}
            aria-invalid={portInvalid || undefined}
            aria-describedby={portInvalid ? "phone-port-invalid" : undefined}
            onChange={(e) => setPort(e.target.value)}
            onBlur={savePort}
            onKeyDown={(e) => {
              if (e.key === "Enter") savePort();
            }}
          />
        </SettingRow>
        {portInvalid && (
          <p
            id="phone-port-invalid"
            role="alert"
            className="pb-2 text-xs text-crit"
          >
            {t("settings.phone.portInvalid", {
              min: MIN_PHONE_PORT,
              max: MAX_PHONE_PORT,
            })}
          </p>
        )}
      </div>

      <Dialog
        open={!!removing}
        onOpenChange={(open) => {
          if (!open && !busy) setRemoving(undefined);
        }}
      >
        <DialogContent data-slot="phone-remove-dialog">
          <DialogHeader>
            <DialogTitle className="break-words [overflow-wrap:anywhere]">
              {t("settings.phone.removeTitle", { name: removing?.name ?? "" })}
            </DialogTitle>
            <DialogDescription>
              {t("settings.phone.removeDescription")}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={!!busy}
              onClick={() => setRemoving(undefined)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              type="button"
              variant="destructive"
              data-slot="phone-remove-confirm"
              disabled={!!busy}
              onClick={() => removing && void remove(removing)}
            >
              {t("settings.phone.remove")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog
        open={!!askWork}
        onOpenChange={(open) => {
          if (!open && !busy) setAskWork(undefined);
        }}
      >
        <DialogContent data-slot="phone-work-dialog">
          <DialogHeader>
            <DialogTitle className="break-words [overflow-wrap:anywhere]">
              {t("settings.phone.workTitle", { name: askWork?.name ?? "" })}
            </DialogTitle>
            <DialogDescription>
              {t("settings.phone.workQuestion")}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={!!busy}
              onClick={() => setAskWork(undefined)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              type="button"
              data-slot="phone-work-confirm"
              disabled={!!busy}
              onClick={() => askWork && void setAccount(askWork, true, true)}
            >
              {t("settings.phone.workConfirm")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </SettingGroup>
  );
}

/**
 * A project or an account with its "Open to phones" switch, named after both. The words are the
 * switch's name alone: the heading's note says what the column of switches is.
 */
function OpenRow({
  id,
  name,
  detail,
  open,
  disabled,
  onChange,
  t,
}: {
  id: string;
  name: string;
  detail?: ReactNode;
  open: boolean;
  disabled: boolean;
  onChange: (open: boolean) => void;
  t: T;
}) {
  return (
    <div className="flex min-h-10 flex-wrap items-center justify-between gap-x-4 gap-y-2 py-2">
      <div className="min-w-0 flex-1 basis-48">
        <p id={`${id}-name`} className="text-sm break-words">
          {name}
        </p>
        {detail && (
          <div className="mt-0.5 text-xs text-muted-foreground">{detail}</div>
        )}
      </div>
      <span className="ms-auto flex shrink-0 items-center gap-2">
        <label id={`${id}-open`} htmlFor={id} className="sr-only">
          {t("settings.phone.openToPhones")}
        </label>
        <Switch
          id={id}
          data-slot="phone-open"
          aria-labelledby={`${id}-open ${id}-name`}
          checked={open}
          disabled={disabled}
          onCheckedChange={onChange}
        />
      </span>
    </div>
  );
}
