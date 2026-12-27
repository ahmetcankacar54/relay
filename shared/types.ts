import type { TerminalMode, TerminalOutcome, TerminalStatus } from "./terminal-identity";
import type { UsageStatisticsView } from "./usage-statistics-view";
export type { UsageStatisticsView } from "./usage-statistics-view";
import type { TokenAgent, TokenUsageView } from "./token-usage-view";
export type { TokenUsageView } from "./token-usage-view";
import type { LostFoundCollection } from "./lost-found";
export type { LostFoundCollection, LostFoundWeek, LostItem } from "./lost-found";
import type { Tempo } from "./tempo";
import type {
  ExtensionOffer,
  ExtensionOutcome,
  ExtensionSetting,
  ExtensionStatus,
} from "./browser-extension";
export type {
  ExtensionCurrent,
  ExtensionInstance,
  ExtensionMode,
  ExtensionOffer,
  ExtensionOutcome,
  ExtensionSetting,
  ExtensionStatus,
  ExtensionTarget,
} from "./browser-extension";
import type { Destination, PageId, PageIntent } from "../src/app/routes";
import type { Agent as SessionAgent } from "./sessions";
import type { LanguagePref, Locale } from "./i18n/locales";
import type { FeatureRiskId, RiskAcknowledgements } from "./feature-risk";
import type { MeterProvider, MeterReading } from "./meters";
import type { OverflowConfigureInput, OverflowStatus, OverflowTestResult, OverflowUpstreamInput } from "./overflow";
import type {
  BackupExportResult,
  BackupFileChoice,
  BackupImportMode,
  BackupImportResult,
  BackupSummary,
} from "./backup";
import {
  DEFAULT_PROXY_CONFIG,
  type ProxyClassShare,
  type ProxyClientId,
  type ProxyConfig,
  type ProxyLoopAlarm,
  type ProxyPickReason,
  type ProxyRequestLog,
  type ProxySessionView,
} from "./proxy-types";
export type {
  ProxyClassShare,
  ProxyClientId,
  ProxyLoopAlarm,
  ProxyPick,
  ProxyPickReason,
  ProxyRequestLog,
  ProxySessionView,
} from "./proxy-types";
export type AccountKind = "personal" | "work";
export type AccountPlan = "unknown" | "pro" | "max5" | "max20" | "team";
export type AccountProvider = "claude" | "codex" | "antigravity" | "gemini";
export interface AccountPlanning {
  plan: AccountPlan;
  capacityWeight: number;
}
export interface Account {
  id: string;
  name: string;
  kind: AccountKind;
  group: string;
  color: string;
  createdAt: string;
  provider?: AccountProvider;
  cooldownUntil?: string;
  planning?: AccountPlanning;
  /**
   * The used percent at which automatic switching leaves this account and stops choosing it
   * (shared/continuation-target-ranking.ts `switchAtPercent`); missing means the global line.
   */
  switchAtPercent?: number;

  desktop?: {
    accountUuid: string;
    orgId: string;
    savedAt: string;
    email?: string;
    /**
     * Set when the saved Claude app sign-in ended: Claude signed the account out right after a
     * switch put it in place, or the user signed out of it inside Claude. Until the account is
     * signed in again no unattended switch goes to it.
     */
    rejectedAt?: string;
  };
  auth?: {
    loggedIn: boolean;
    email?: string;
    accountUuid?: string;
    orgId?: string;
    orgName?: string;
    subscription?: string;
    /** The plan read from the sign-in (Claude Code's rate-limit tier); it fills `planning.plan`. */
    plan?: Exclude<AccountPlan, "unknown">;
    checkedAt: string;
    error?: string;
  };
}
export interface Session {
  key: string;
  id: string;
  accountId: string;
  projectDir: string;
  projectName: string;
  title: string;
  updatedAt: string;
  messages: number;
  bytes: number;
  pinned: boolean;
  forkedFrom?: string;
}
export interface Run {
  id: string;
  accountId: string;
  title: string;
  cwd: string;
  kind: "session" | "desktop";
  sessionKey?: string;
  status: "running" | "exited";
  exitCode?: number;
}
export interface Diagnostics {
  executable?: string;
  /** Chosen in Settings, found in the usual places, or the one the Claude app downloaded for Code. */
  source?: "chosen" | "path" | "claude-app";
  version?: string;
  desktopSupported: boolean;
  /**
   * Limits can be read through the Claude app's own sign-in: always on macOS, on Linux once a
   * keyring read of Claude's cookie key has succeeded.
   */
  desktopUsage?: boolean;
  platform: string;
  dataDir: string;
  error?: string;
}
export interface AuthFlow {
  id: string;
  accountId: string;
  status:
    "starting" | "waiting" | "verifying" | "connected" | "failed" | "cancelled";
  browserReady: boolean;
  codeRequested: boolean;
  /** The sign-in page was opened in Relay's own window for the account. */
  inWindow?: boolean;
  /** Relay can show the page in its own window, beside the system browser it opens by default. */
  windowAvailable?: boolean;
  startedAt: string;
  error?: string;
  /**
   * Relay renews this sign-in by itself in a hidden window, from the account's claude.ai session;
   * the screens do not show it, and a sign-in the user starts replaces it.
   */
  background?: boolean;
}
/**
 * The Code sidebar sections the account switched to lacks, as counts and account names: the
 * sessions and the recipe stay in main.
 */
export interface SidebarGapSummary {
  id: string;
  /** The account switched to, by name. */
  to: string;
  /** The accounts the sections come from, by name. */
  from: string[];
  /** Sections the account has none of that name for. */
  missingSections: number;
  /** Sessions to file in the sections. */
  sessions: number;
}
export interface Snapshot {
  settings: RelaySettings;
  autoSwitch?: AutoSwitchState;
  continuation?: DesktopContinuationSnapshot;
  fleet?: FleetContinuationState;
  planning?: KeeperSnapshot;
  /** The drafts rescued at switches: summaries only, never their text. */
  drafts?: DraftSummary[];
  /** What Desktop's current account lacks of the sidebar organization of the accounts it came from. */
  sidebar?: SidebarGapSummary;
  /** The Claude extension is left on another account than Desktop's, and can be brought along. */
  extension?: ExtensionOffer;
  /** Accounts opened in a separate Claude window, next to the main Claude. */
  windows?: SeparateWindows;
  /** Relay's own updates: a newer release found, downloaded and ready to install. */
  update?: UpdateState;
  /** Whether each global shortcut is registered; absent before Relay has tried. */
  shortcuts?: Record<ShortcutAction, ShortcutState>;
  /** Google's Antigravity app on this computer and which Relay account it is signed in with. */
  antigravity?: AntigravityAppState;
  /** The usage meters turned on in Settings → Other tools (shared/meters.ts), read-only, without tokens. */
  meters?: MeterReading[];
  usage: Record<string, AccountUsage>;
  authFlows: AuthFlow[];
  /** Sign-ins being made for the terminal, one per account at most. */
  terminalFlows?: AuthFlow[];
  accounts: Account[];
  sessions: Session[];
  runs: Run[];
  diagnostics: Diagnostics;
  importEnabled: boolean;
  warnings: string[];
}
/**
 * The Antigravity app, as Relay sees it. It talks to Google itself, never through the gateway, so it
 * stays on the account it signed in with until the user signs in with another one and it restarts.
 */
export interface AntigravityAppState {
  installed: boolean;
  /** Relay can bring it forward (macOS). */
  canOpen: boolean;
  /** The Relay Antigravity account it is signed in with, when one matches its last sign-in. */
  accountId?: string;
  /** Signed in with a Google account that is not one of Relay's. */
  otherSignIn?: boolean;
  /** Relay can move it (and `agy`) to another saved account: macOS, where its sign-in is a Keychain item. */
  canSwitch?: boolean;
  /** The Antigravity accounts whose app sign-in Relay keeps. */
  saved?: string[];
  /** A switch under way, or a sign-in Relay waits for in the app. */
  busy?: "switching" | "signing-in";
  /** The account a sign-in is awaited for. */
  signInFor?: string;
  result?: AntigravityAppResult;
}
/** How the last Antigravity switch or sign-in ended. */
export interface AntigravityAppResult {
  /**
   * `switched`: on `accountId` now. `saved`: its sign-in is kept. `saved-other`: the user signed in
   * with another Relay account, kept for that one (`accountId`). `other`: signed in with a Google
   * account Relay does not have. `cancelled`: the earlier sign-in is back.
   */
  kind: "switched" | "saved" | "saved-other" | "other" | "cancelled" | "failed";
  accountId: string;
  reason?: "not-saved" | "still-running" | "keychain" | "verify-failed" | "busy" | "timeout" | "save" | "launch" | "cancelled" | "unexpected";
  /** `agy` sessions still running on the earlier account. */
  agyRunning?: number;
  at: number;
}
/**
 * Separate Claude windows: an account opened in its own Claude, on a data folder of its own,
 * while the main Claude stays on its account. Off until turned on in Settings; macOS only.
 */
export interface SeparateWindows {
  supported: boolean;
  enabled: boolean;
  /** The Relay accounts whose window runs now. */
  open: { accountId: string; openedAt?: number }[];
  /** Claudes on a data folder of their own that Relay did not open. */
  others: number;
}
/**
 * Relay's own update, as the main process sees it. `available`: a newer release exists; it is
 * downloading, then `ready` once downloaded and verified. `manual`: it cannot install itself
 * here (`manualReason`), so the release page is offered instead.
 */
export type UpdateStatus =
  | "idle"
  | "checking"
  | "up-to-date"
  | "available"
  | "downloading"
  | "ready"
  | "installing"
  | "manual"
  | "error";
export type UpdateManualReason = "no-asset" | "location" | "not-writable" | "not-appimage";
export interface UpdateState {
  status: UpdateStatus;
  /** The running version. */
  current: string;
  /** Checks run by themselves at start and every few hours. */
  autoCheck: boolean;
  /** The newer release's version. */
  version?: string;
  /** Its release page. */
  notesUrl?: string;
  /** Download progress, 0–1, while downloading. */
  progress?: number;
  manualReason?: UpdateManualReason;
  /** Why the last check, download or install failed. */
  error?: string;
  /** When the last check finished. */
  checkedAt?: string;
}
export interface CreateAccount {
  name: string;
  kind: AccountKind;
  group?: string;
  provider?: AccountProvider;
}
/** What removing an account did. */
export interface AccountRemoved {
  /** Whether its usage sign-in was signed out; undefined when it had none. */
  signedOut?: boolean;
}
export interface LaunchRequest {
  accountId: string;
  cwd?: string;
  sessionKey?: string;
  importConsent?: boolean;
  desktop?: boolean;
  desktopConsent?: boolean;
}
export interface TerminalEvent {
  runId: string;
  data?: string;
  exitCode?: number;
}
export interface TranscriptMessage {
  role: "user" | "assistant";
  text: string;
}
/** "Switch and continue" for every local Code conversation, kept on until turned off. */
export interface FleetContinuationState {
  enabled: boolean;
  status:
    "off" | "watching" | "waiting" | "switching" | "continuing" | "attention";
  /** Machine-readable reason, localized by the UI. */
  reason?: string;
  sourceId?: string;
  targetId?: string;
  /** Quota-stopped conversations found in the active account. */
  stopped?: number;
  checkedAt?: string;
  last?: {
    at: string;
    sourceId: string;
    targetId: string;
    conversations: number;
    started: number;
    uncertain: number;
    skipped: number;
  };
}
export interface DesktopState {
  available: boolean;
  running: boolean;
  currentAccountUuid?: string;
  organizations: string[];
  /**
   * Which of several Code workspaces the Claude app is in now, when its own files say so.
   * `certain` when they name it outright; otherwise it is only the most recently used.
   */
  orgHint?: { orgId: string; certain: boolean };
  activeProfileId?: string;
  pendingProfileId?: string;
  busy: boolean;
  error?: string;
  recoveryRequired: boolean;
  errorRevision: number;
  lastBackup?: string;
  /** Relay saves the Claude app sign-in for this profile by itself once it is complete. */
  autoCapture?: AutoCaptureState;
  /**
   * How many separate Claude windows (a Claude on its own data folder) run beside the main one.
   * Automatic switching, the fleet and continuation wait while one does.
   */
  windows?: number;
  /** The Proxy Gateway's live state; absent where the gateway is not available. */
  proxyStatus?: ProxyStatus;
}
/** One account as the Proxy Gateway sees it, for the routing monitor. */
export interface ProxyAccountStatus {
  id: string;
  name: string;
  provider?: AccountProvider;
  email?: string;
  /** The account the gateway's last request went to. */
  active: boolean;
  /** The account has a saved sign-in the gateway can use. */
  signedIn: boolean;
  /** The fuller of the 5-hour and weekly windows, 0–100; absent until limits are read. */
  quotaPercent?: number;
  /** Minutes until the soonest limit window resets. */
  resetInMinutes?: number;
  /** The 5-hour window, 0–100 used, and minutes until it resets. */
  fiveHourPercent?: number;
  fiveHourResetMinutes?: number;
  /** The weekly window, 0–100 used, and minutes until it resets. */
  weeklyPercent?: number;
  weeklyResetMinutes?: number;
  /** The gateway may route to it; false when it was taken out of the pool. */
  inPool: boolean;
  /** Requests the gateway sent it since it started. */
  requests: number;
  /** Tokens it answered since the gateway started. */
  tokens?: { input: number; output: number; cacheRead: number; cacheWrite: number };
  /**
   * The gateway is keeping it out: `limit` (a window is spent, or it billed extra usage),
   * `auth` (its sign-in was refused or cannot be read), `transient` (an overload). Minutes
   * until it is tried again.
   */
  waiting?: { reason: "limit" | "auth" | "transient"; minutes: number };
  /** Its percents come from an answer through the gateway within the last ten minutes. */
  live?: boolean;
  /** When its 5-hour window fills at the last half hour's pace, if before it resets (ms). */
  fullAt?: number;
  /** What one percent of its 5-hour window took lately, in API-price dollars (Claude Code use). */
  percentCost?: { dollars: number; windows: number };
  /** Its latest answer was billed as extra usage (`billed`), or a request needed it (`required`). */
  extraUsage?: { kind: "billed" | "required"; minutesAgo: number };
  /**
   * The sign-in the gateway sends with its requests, when it cannot use it: not found (`missing`)
   * or past its expiry (`expired`, renewed by the limit reader). Absent while it works or is unchecked.
   */
  gatewaySignIn?: "missing" | "expired";
}
/** A client tool Relay can point at the gateway, and whether it is now. */
export interface ProxyClientStatus {
  id: ProxyClientId;
  /** The tool's settings folder exists on this Mac. */
  installed: boolean;
  /** Its settings point at this gateway with the current key. */
  bound: boolean;
  /** Its settings point at the gateway but with an old address or key. */
  stale: boolean;
  /** The settings file Relay writes. */
  file: string;
  /** Why Relay will not write it (e.g. another provider is set), when it will not. */
  blocked?: string;
}
/** What the Proxy Gateway page shows: whether the gateway runs, how it is reached, and what it did. */
export interface ProxyStatus {
  running: boolean;
  port: number;
  host: string;
  clientApiKey?: string;
  routingStrategy?: "soonest-reset" | "balanced" | "strict-priority";
  affinityTtlSeconds?: number;
  stats: {
    totalRequests: number;
    activeRequests: number;
    promptCacheHits: number;
    cacheHitRate: number;
  };
  accounts: ProxyAccountStatus[];
  /** Why the gateway is not running although it is turned on (e.g. the port is in use). */
  error?: string;
  /** The latest requests, newest first. */
  recent?: ProxyRequestLog[];
  /** This Mac's Tailscale address, when it is on a tailnet. */
  tailscaleAddress?: string;
  /** The client tools and whether each is pointed at the gateway. */
  clients?: ProxyClientStatus[];
  /** Fresh subagents go to another account than their session's. */
  subagentOverflow?: boolean;
  /** The sessions heard from most recently, with their prompt caches. */
  sessions?: ProxySessionView[];
  /** Prompts that made far more requests or subagents than usual, lately. */
  alarms?: ProxyLoopAlarm[];
  /** Today's gateway traffic by Claude Code's request class. */
  classShare?: ProxyClassShare[];
  /** API-key upstreams that take Claude requests once every account is limited (keys masked). */
  overflow?: OverflowStatus;
  /** The account a new session would get now, by provider, and why. */
  nextPick?: Partial<
    Record<
      AccountProvider,
      {
        accountId: string;
        reason: ProxyPickReason;
        nearlyFull?: string[];
        /** Where a new session of a model with its own limit (Fable) goes, when that differs. */
        byModel?: { model: string; label: string; accountId?: string }[];
      }
    >
  >;
}
/** Local session discovered on disk for 1-click Zero-Friction onboarding. */
export interface DetectedProviderSession {
  provider: AccountProvider;
  detected: boolean;
  email?: string;
  name?: string;
  accountUuid?: string;
  orgId?: string;
  orgName?: string;
  plan?: string;
  source?: string;
  alreadyLinkedAccountId?: string;
  alreadyLinkedAccountName?: string;
}
export type CascadeLayerStatus = "done" | "ready" | "skipped" | "pending";
export interface OneClickConnectInput {
  provider: AccountProvider;
  name: string;
  kind: AccountKind;
  group?: string;
  /** Codex only: an OpenAI API key typed by the user. */
  apiKey?: string;
}
export interface OneClickCascadeResult {
  account: Account;
  layers: {
    desktop: CascadeLayerStatus;
    usage: CascadeLayerStatus;
    terminal: CascadeLayerStatus;
    extensionAndProxy: CascadeLayerStatus;
  };
  needsSignIn?: boolean;
}
export interface AntigravityOAuthStart { accountId: string; state: string }
export type AntigravityOAuthPoll =
  | { status: "wait" }
  | { status: "ok"; result: OneClickCascadeResult }
  | { status: "error"; error: string };
/**
 * The automatic save of a Claude app sign-in: waiting for the sign-in and Code, waiting for the
 * user to pick one of several workspaces, saving (Claude restarts), saved, or failed. `alreadySaved`
 * names a saved account that is signed in instead of a new one.
 */
export interface AutoCaptureState {
  accountId: string;
  status: "waiting" | "choose-org" | "saving" | "saved" | "failed";
  orgs?: string[];
  /** The workspace the Claude app used last, offered first when the user has to choose. */
  suggestedOrg?: string;
  alreadySaved?: string;
  /** "timeout", "other-pending", or the save's own error. */
  error?: string;
}
/** A DesktopManager operation; each may restart Claude. */
export type DesktopOperationKind =
  | "switch"
  | "save"
  | "link"
  | "cancel-link"
  | "merge"
  | "restore"
  | "window";
/**
 * An operation about to quit Claude (`start`, once), then its end (`end`).
 * Operations that never quit Claude report nothing.
 */
export type DesktopRestartEvent =
  | { phase: "start"; kind: DesktopOperationKind; profileId?: string }
  | { phase: "end"; kind: DesktopOperationKind; profileId?: string; ok: boolean };
/** How Relay starts Claude; kept in its own file beside the registry, not in it. */
export interface ClaudeLaunchChoice {
  /** Claude starts without HTTP/3, so its requests go over HTTP/2. */
  quicOff: boolean;
}
/**
 * One thing the macOS menu bar title can show: the percent used of the Claude-open account's
 * five-hour or weekly window, the time left in its five-hour window, today's tokens or their API
 * value across all accounts, or that account's name.
 */
export type MenuBarItem = "five-hour" | "week" | "reset" | "tokens" | "cost" | "account";
/** What the menu bar title shows, in order; kept in its own file beside the registry, not in it. */
export interface MenuBarTitleChoice {
  items: MenuBarItem[];
}
/**
 * The menu bar as it is now: its title, and each item's value on its own for the account open in
 * the Claude app ("" when it has none now, such as a week a Team seat does not report).
 */
export interface MenuBarNow {
  title: string;
  values: Record<MenuBarItem, string>;
}
export interface RelayAPI {
  inspectContinuation(): Promise<DesktopContinuationSnapshot>;
  /** "automatic" selects from identities enrolled when watching starts; UUIDs support existing watches. */
  armContinuation(
    targetAccountId: string,
    executionPolicy: "guarded-native-at-most-once",
  ): Promise<DesktopContinuationSnapshot>;
  disarmContinuation(): Promise<DesktopContinuationSnapshot>;
  setFleetContinuation(enabled: boolean): Promise<FleetContinuationState>;
  reconcileContinuation(): Promise<DesktopContinuationSnapshot>;
  abandonContinuation(): Promise<DesktopContinuationSnapshot>;
  requestDesktopAccessibility(): Promise<boolean>;
  /** Copies a rescued draft to the clipboard in main and removes it; its text never reaches a renderer. */
  copyDraft(id: string): Promise<void>;
  /** Removes a rescued draft. */
  dismissDraft(id: string): Promise<void>;
  /** Copies the sidebar recipe of gap `id` to the clipboard in main. */
  copySidebarRecipe(id: string): Promise<void>;
  /** Stops offering the sidebar gap `id`. */
  dismissSidebarGap(id: string): Promise<void>;
  updateAccountPlanning(
    accountId: string,
    input: AccountPlanning,
  ): Promise<Account>;
  /** Sets or clears (undefined) an account's own switch line, 50–100; returns the saved account. */
  setAccountSwitchAt(accountId: string, percent: number | undefined): Promise<Account>;
  /**
   * Posts a sample "test" event to the given ntfy topic or webhook, without saving it: whether it
   * arrived, the HTTP status, and a redacted reason when it did not.
   */
  testRemoteNotify(input: { url: string; kind: RemoteNotifyKind }): Promise<RemoteNotifyResult>;
  /** The Claude browser extension's setting, what Relay found and saved, and the last result; undefined outside macOS. */
  extensionStatus(): Promise<ExtensionStatus | undefined>;
  /** Runs the extension step for the account Desktop is on, without changing Claude. */
  syncExtension(): Promise<ExtensionOutcome>;
  /** Opens claude.ai in the browser whose extension Relay manages, for signing in there again. */
  openClaudeWeb(): Promise<void>;
  /** Opens Settings → Switching in the main window, where the extension is reconnected. */
  openExtensionSettings(): Promise<void>;
  /**
   * Reads who the extension is signed in to from a copy of its storage (a running browser is
   * left alone) and saves that sign-in when the account is one of Relay's: how an account is
   * linked. Returns the status with `current` filled in; undefined outside macOS.
   */
  checkExtension(): Promise<ExtensionStatus | undefined>;
  /**
   * Like `checkExtension`, for an extension whose data names no account: the user says it is
   * signed in to this account, and its sign-in is saved as this account's.
   */
  linkExtension(accountId: string): Promise<ExtensionStatus | undefined>;
  /** The terminal's Claude Code: the setting, who it is on, what is saved, the last result; undefined outside macOS. */
  terminalStatus(): Promise<TerminalStatus | undefined>;
  /** Reads who the terminal's Claude Code is signed in to and saves that sign-in when it is one of Relay's accounts. */
  checkTerminal(): Promise<TerminalStatus | undefined>;
  /** Puts the saved terminal sign-in of the account Desktop is on in place. */
  syncTerminal(): Promise<TerminalOutcome>;
  /** Starts, or brings back, a sign-in for the terminal with the account. */
  linkTerminal(accountId: string): Promise<AuthFlow>;
  cancelTerminalLink(accountId: string, attemptId: string): Promise<void>;
  /** Saves the language choice; main's menus, tray and widget switch at once. */
  setLanguage(pref: LanguagePref): Promise<void>;
  /** The saved language choice and the language it resolves to on this Mac. */
  getLanguage(): Promise<{ pref: LanguagePref; locale: Locale }>;
  /** Shows draft-events.json, else usage-issues.json, in Finder; else opens the user data folder. Takes no path. */
  showDiagnostics(): Promise<void>;
  /**
   * Saves a zip of Relay's logs, with emails, account names and tokens removed, where the user
   * picks in a save dialog, then shows it; false when the dialog was cancelled. Takes no path.
   */
  exportDiagnostics(): Promise<boolean>;
  /**
   * Seals the accounts, settings and, with `includeSignIns`, the saved sign-ins into a backup file
   * with the passphrase, saved where the user picks; undefined when the dialog was cancelled.
   */
  exportBackup(input: { passphrase: string; includeSignIns: boolean }): Promise<BackupExportResult | undefined>;
  /** Import, first step: an open dialog for a backup file, checked before a passphrase is asked. */
  chooseBackup(): Promise<BackupFileChoice | undefined>;
  /** Import, second step: opens the picked file with its passphrase and tells what it holds. */
  openBackup(passphrase: string): Promise<BackupSummary>;
  /** Import, last step: merges the opened backup in, or replaces what is here with it. */
  importBackup(mode: BackupImportMode): Promise<BackupImportResult>;
  /** Forgets the picked or opened backup. */
  cancelBackup(): Promise<void>;
  /** Removes all of Relay's data and relaunches it in its first-run state. */
  resetData(): Promise<void>;
  /**
   * How Relay starts Claude: `quicOff`, without HTTP/3, which Relay also turns on itself after a
   * stuck start.
   */
  claudeLaunch(): Promise<ClaudeLaunchChoice>;
  /** Changes what the patch names; resolves with the whole choice. */
  setClaudeLaunch(patch: Partial<ClaudeLaunchChoice>): Promise<ClaudeLaunchChoice>;
  /** Looks for a newer Relay now; resolves with the update state. */
  checkUpdate(): Promise<UpdateState>;
  /** Installs the downloaded update: Relay quits and the new version opens. */
  installUpdate(): Promise<void>;
  /** Turns the automatic update check on or off. */
  setUpdateAuto(enabled: boolean): Promise<void>;
  /** Opens the newer release's page in the browser. */
  openUpdateNotes(): Promise<void>;
  /** Lets the global shortcuts go while Settings records one (true), and registers them again (false). */
  pauseShortcuts(paused: boolean): Promise<void>;
  /** Turns separate Claude windows on or off (Settings). */
  setSeparateWindows(enabled: boolean): Promise<void>;
  /** Opens the account in a separate Claude window, or brings its window forward. */
  openWindow(accountId: string): Promise<"opened" | "shown">;
  /** Closes the account's separate window and gives its sign-in back to the vault. */
  closeWindow(accountId: string): Promise<void>;
  /** What the menu bar title shows (macOS); the five-hour percent alone until changed. */
  menuBarTitle(): Promise<MenuBarTitleChoice>;
  /** Replaces the menu bar title's items and redraws it; resolves with the choice as kept. */
  setMenuBarTitle(choice: MenuBarTitleChoice): Promise<MenuBarTitleChoice>;
  /** What the menu bar shows now, and what each item would show; undefined before the first look. */
  menuBarNow(): Promise<MenuBarNow | undefined>;
  /** Main broadcast `relay:changed`: Relay state changed in another window or the tray. */
  onChanged(callback: () => void): () => void;
  /** Shows the main window on a page, with the intent its page acts on (and hides the menu bar panel). */
  openPage(page: PageId, intent?: PageIntent): Promise<void>;
  /** Main window: a page (and intent) requested from the menu bar panel. */
  onNavigate(callback: (page: Destination, intent?: PageIntent) => void): () => void;
  /**
   * Main window: the account a widget's Geç link asked to switch to, taken once (undefined
   * without one, or once it is two minutes old). The window opens its switch review for it.
   */
  takeSwitchRequest(): Promise<string | undefined>;
  /** Main window: a widget's switch request is waiting to be taken. */
  onSwitchRequest(callback: () => void): () => void;
  /** Menu bar panel only: reports its content height. */
  setPanelHeight(height: number): void;
  /** Menu bar panel only: hides it. */
  closePanel(): void;
  /** Menu bar panel only: main reports each time the panel is shown or hidden. */
  onPanelVisibility(callback: (shown: boolean) => void): () => void;
  quit(): Promise<void>;
  updateSettings(input: SettingsPatch): Promise<RelaySettings>;
  /** Records that the user read and accepted these features' risk texts; main refuses them until then. */
  acknowledgeRisk(ids: FeatureRiskId[]): Promise<RelaySettings>;
  /** The Proxy Gateway's live state: whether it runs, its client key, counters and routing. */
  proxyStatus(): Promise<ProxyStatus>;
  /** Starts or stops the gateway and saves the choice. Rejects when it cannot start (port in use). */
  proxyToggle(enabled: boolean): Promise<ProxyStatus>;
  /** Changes where the gateway listens (a running one restarts) or how it routes (applied live). */
  proxyConfigure(input: {
    port?: number;
    host?: string;
    routingStrategy?: "soonest-reset" | "balanced" | "strict-priority";
    affinityTtlSeconds?: number;
    /** Account ids in pool order (strict priority uses them in this order). */
    accountOrder?: string[];
    /** Accounts the gateway must not route to. */
    excludedAccountIds?: string[];
    /** Fresh subagents go to another account than their session's. */
    subagentOverflow?: boolean;
  }): Promise<ProxyStatus>;
  /** Replaces the client key (`relay-sec-…`); the old key stops working at once. Bound clients get the new one. */
  proxyRegenerateKey(): Promise<ProxyStatus>;
  /** Writes the client's own settings so it talks to the gateway; the replaced values are kept. */
  proxyBindClient(id: ProxyClientId): Promise<ProxyStatus>;
  /** Takes the gateway out of the client's settings and restores what was there before. */
  proxyUnbindClient(id: ProxyClientId): Promise<ProxyStatus>;
  /** Turns API-key overflow on or off, sets when it is used, its daily cap and its upstreams' order. */
  proxyOverflowConfigure(input: OverflowConfigureInput): Promise<ProxyStatus>;
  /** Adds an upstream (a key is needed) or changes one; a key given replaces the sealed one. */
  proxyOverflowSaveUpstream(input: OverflowUpstreamInput): Promise<ProxyStatus>;
  /** Forgets an upstream and its sealed key. */
  proxyOverflowRemoveUpstream(id: string): Promise<ProxyStatus>;
  /** Sends a one-token request to a saved upstream with its saved key. */
  proxyOverflowTest(id: string): Promise<OverflowTestResult>;
  /**
   * Puts text on the clipboard from main: the window's own clipboard API is refused in Relay's
   * windows. Write only; nothing is ever read back.
   */
  copyText(text: string): Promise<void>;
  /** Discovers local sessions for Claude, OpenAI/Codex, and Google Antigravity for 1-click onboarding. */
  detectProviders(): Promise<DetectedProviderSession[]>;
  /** Connects and cascades a provider account across Desktop, Usage, CLI, and Proxy Gateway in one click. */
  oneClickConnect(input: OneClickConnectInput): Promise<OneClickCascadeResult>;
  startAntigravityOAuth(input: Pick<OneClickConnectInput, "name" | "kind" | "group">): Promise<AntigravityOAuthStart>;
  pollAntigravityOAuth(input: AntigravityOAuthStart): Promise<AntigravityOAuthPoll>;
  /** Stops a pending Antigravity sign-in and removes the account it was creating. */
  cancelAntigravityOAuth(input: AntigravityOAuthStart): Promise<void>;
  /** Finishes a pending Antigravity sign-in from the localhost address the browser ended on. */
  submitAntigravityCallback(input: AntigravityOAuthStart & { url: string }): Promise<void>;
  updatePlanning(patch: Partial<PlanningSettings>): Promise<PlanningSettings>;
  refreshUsage(
    accountId: string,
    allowKeychainPrompt?: boolean,
  ): Promise<AccountUsage>;
  /**
   * Whether Relay may read the Claude app's sign-in ("Claude Safe Storage" in the Keychain),
   * which reads limits through the app and renews Claude Code sign-ins; `ask` asks macOS now.
   */
  claudeAppAccess(ask?: boolean): Promise<{ supported: boolean; allowed: boolean }>;
  /**
   * Whether Claude Code's status line runs `relay statusline` (`installed`), whether another one
   * is set (`other`), and where the relay CLI is installed (`cli`; missing when it is not, and then
   * `enable: true` changes nothing). `enable` adds Relay's or takes it out, putting back the one it
   * replaced.
   */
  claudeStatusline(enable?: boolean): Promise<{ installed: boolean; other: boolean; cli?: string }>;
  /** Renews the account's Claude Code sign-in now, in the background, from its claude.ai session. */
  renewSignInNow(
    accountId: string,
  ): Promise<{ result: "connected" | "waiting" | "busy" | "unavailable" | "failed"; detail?: string }>;
  desktopSnapshot(): Promise<DesktopState>;
  dismissDesktopError(revision: number): Promise<void>;
  captureDesktop(profileId: string, orgId: string): Promise<void>;
  beginDesktopLogin(profileId: string): Promise<void>;
  cancelDesktopLogin(): Promise<void>;
  switchDesktop(profileId: string): Promise<void>;
  syncDesktopHistory(profileId: string): Promise<void>;
  desktopHistorySummary(profileId: string): Promise<DesktopHistorySummary>;
  openDesktop(): Promise<void>;
  /** Brings the Antigravity app forward, or starts it (macOS). */
  openAntigravity(): Promise<void>;
  /** Moves the Antigravity app and `agy` to an account whose app sign-in Relay keeps (macOS). */
  switchAntigravity(accountId: string): Promise<AntigravityAppResult>;
  /** Opens the Antigravity app on its sign-in screen and keeps the sign-in made there (macOS). */
  saveAntigravitySignIn(accountId: string): Promise<void>;
  cancelAntigravitySignIn(): Promise<void>;
  /** Opens Claude on Code's new-session screen, which creates the account's Code workspace. */
  openCodeTab(): Promise<void>;
  /** Saves this profile's Claude app sign-in by itself once it is complete (see AutoCaptureState). */
  armAutoCapture(profileId: string): Promise<void>;
  disarmAutoCapture(profileId?: string): Promise<void>;
  chooseAutoCaptureOrg(profileId: string, orgId: string): Promise<void>;
  recoverDesktop(): Promise<void>;
  snapshot(): Promise<Snapshot>;
  panelSnapshot(): Promise<Snapshot>;
  usageStatistics(input: {
    range: 7 | 30 | 90;
    accountId?: string;
    agent?: TokenAgent;
  }): Promise<UsageStatisticsView>;
  tokenUsage(input: {
    range: 7 | 30 | 90;
    accountId?: string;
    agent?: TokenAgent;
  }): Promise<TokenUsageView>;
  /** Each kind's finds over every week within reach, for the collection. */
  lostFoundCollection(): Promise<LostFoundCollection>;
  createAccount(input: CreateAccount): Promise<Account>;
  /** Renames an account and sets its type and sharing group. */
  updateAccount(accountId: string, input: CreateAccount): Promise<Account>;
  /** Forgets an account: its profile, its saved sign-ins and its place in the lists. */
  removeAccount(accountId: string): Promise<AccountRemoved>;
  checkAuth(accountId: string): Promise<Account>;
  login(accountId: string): Promise<AuthFlow>;
  /** Opens the sign-in page again: Relay's window for the account, or the system browser. */
  reopenLogin(accountId: string, attemptId: string, where?: "window" | "browser"): Promise<void>;
  cancelLogin(accountId: string, attemptId: string): Promise<void>;
  submitLoginCode(
    accountId: string,
    attemptId: string,
    code: string,
  ): Promise<void>;
  onAuth(callback: (flow: AuthFlow) => void): () => void;
  closeRun(runId: string): Promise<void>;
  launch(input: LaunchRequest): Promise<Run>;
  switchAccount(runId: string, accountId: string): Promise<Run>;
  pickFolder(): Promise<string | null>;
  pickExecutable(): Promise<void>;
  /** Asks where Claude Desktop is installed and keeps the choice. */
  pickClaudeApp(): Promise<void>;
  importHistory(): Promise<void>;
  setPinned(key: string, pinned: boolean): Promise<void>;
  setCooldown(accountId: string, hours: number): Promise<void>;
  transcript(key: string): Promise<TranscriptMessage[]>;
  terminalBuffer(
    runId: string,
  ): Promise<{ data: string; sequence: number; status: Run["status"] }>;
  terminalWrite(runId: string, data: string): void;
  terminalResize(runId: string, cols: number, rows: number): void;
  stop(runId: string): Promise<void>;
  onTerminal(
    callback: (event: TerminalEvent & { sequence?: number }) => void,
  ): () => void;
  /** Calls a sessions engine method on the local app and returns its JSON result. */
  sessionsCall(
    method: string,
    params: Record<string, unknown>,
  ): Promise<unknown>;
  /** Opens a validated http or https link from a session in the default browser. */
  sessionsOpenLink(url: string): Promise<void>;
  /**
   * Codex and Antigravity as Settings → Sessions shows them; each version is read now (at most
   * 5 seconds), never when Relay starts.
   */
  sessionsCliInfo(): Promise<SessionCliInfoAnswer>;
  /** Asks for an agent's CLI with the file dialog and keeps it as `sessionsSetCliPath` does; `null` when nothing was chosen. */
  sessionsPickCli(agent: SessionCliAgent): Promise<SessionCliPathAnswer | null>;
  /**
   * Keeps `path` as the agent's CLI once it is checked (absolute, there, a file, runnable), for its
   * next turn; `null` goes back to the one Relay finds.
   */
  sessionsSetCliPath(
    agent: SessionCliAgent,
    path: string | null,
  ): Promise<SessionCliPathAnswer>;
  /**
   * Main window only (the Sessions page's command palette): opens the folder of the engine's
   * project `projectId` in Finder (the file manager elsewhere) or, on macOS only, Terminal. The
   * app finds the folder itself; a refusal is one plain sentence. With a `threadId` whose thread
   * has a working copy that was not deleted, it opens the copy's folder instead.
   */
  sessionsOpenFolder(
    projectId: string,
    how: SessionFolderApp,
    threadId?: string,
  ): Promise<void>;
  /** Main window only: the folder new working copies are made in, and whether the owner chose it. */
  sessionsWorktreeFolder(): Promise<SessionWorktreeFolder>;
  /**
   * Main window only: asks for the working copies' folder with the folder dialog and keeps it as
   * `sessionsSetWorktreeFolder` does; `null` when nothing was chosen.
   */
  sessionsPickWorktreeFolder(): Promise<SessionWorktreeFolderAnswer | null>;
  /** Main window only: keeps `path` as the working copies' folder once it is checked; `null` goes back to the default. */
  sessionsSetWorktreeFolder(
    path: string | null,
  ): Promise<SessionWorktreeFolderAnswer>;
  /**
   * Phone access as Settings shows it, with Tailscale read now (each command ends after 5 seconds):
   * on or off, listening or why not, the address a phone opens, the tailnet name or what is
   * missing, and whether `tailscale serve` forwards to Relay, with the command that would.
   */
  phoneStatus(): Promise<PhoneStatus>;
  /** Turns phone access on (listening on 127.0.0.1 only) or off (ending every stream). */
  phoneSetEnabled(on: boolean): Promise<PhoneStatus>;
  /** A new one-time pairing code (it replaces any other); refused while phone access does not listen. */
  phonePair(): Promise<PhonePairing>;
  /** The paired devices. */
  phoneDevices(): Promise<PhoneDevice[]>;
  /** Removes a device: it is refused at once and its open streams end. */
  phoneRemoveDevice(id: string): Promise<PhoneDevice[]>;
  /** Whether a device may use Full access (off for every device until the owner turns it on). */
  phoneSetDeviceFullAccess(id: string, on: boolean): Promise<PhoneDevice[]>;
  /**
   * Opens a Claude account to phones, or closes it. A work account opens only with
   * `confirmWork: true`, given after the page asked the owner; without it the answer is
   * `refused: "work-account"` and nothing changes.
   */
  phoneSetAccount(
    accountId: string,
    open: boolean,
    confirmWork?: boolean,
  ): Promise<PhoneAccountAnswer>;
  /** Whether phones see the limits of the accounts the Codex and Antigravity CLIs are signed in with. */
  phoneSetCliLimits(on: boolean): Promise<RelaySettings>;
  /** Subscribes to live batches of operations pushed from the sessions engine. */
  onSessions(listener: (batch: unknown) => void): () => void;
  /** Menu bar panel only: the sessions that need the owner, as the app reads them now. */
  sessionsSummary(): Promise<SessionsSummary>;
  /** Menu bar panel only: shows the main window with the session open, and hides the panel. */
  openSessionThread(threadId: string): Promise<void>;
  /** Menu bar panel only: the sessions summary may have changed; read it again. */
  onSessionsSummaryChanged(callback: () => void): () => void;
}

/** Desktop continuation's state, as the main window and the panel show it. */
export interface DesktopContinuationSnapshot {
  status:
    | "off"
    | "armed"
    | "waiting"
    | "executing"
    | "continued"
    | "blocked"
    | "reconciliation-required";
  reason: string;
  canArm: boolean;
  enabled: boolean;
  executable: boolean;
  observationReason?: string;
  checkedAt?: string;
  sourceId?: string;
  targetId?: string;
  targetSelection?: "automatic";
  allowedTargetCount?: number;
  sessionId?: string;
  projectKey?: string;
  permissionMode?: string;
  requestId?: string;
}

/** `pending` waits to be re-typed; `needs-copy` could not be and waits for the user. */
export type DraftState = "pending" | "needs-copy";

/** What the panel may know of a captured draft: never its text. */
export interface DraftSummary {
  id: string;
  to: string;
  title: string;
  newSession: boolean;
  attachments: boolean;
  state: DraftState;
  reason?: string;
  capturedAt: string;
}

export interface RelaySettings {
  /** Window theme; "system" follows macOS. */
  appearance: "system" | "light" | "dark";
  /** The local Proxy Gateway; changed through the proxy calls, never through updateSettings. */
  proxy?: ProxyConfig;
  planning: PlanningSettings;
  usageRefreshMinutes: 0 | 5 | 15 | 30;
  usageWarningPercent: 80 | 90 | 95;
  usageWarnings: boolean;
  suggestAccounts: boolean;
  /**
   * Who shares local Code history. A new install starts with "same-group": personal accounts
   * share with each other, a work account only inside its own group. "all" shares between every
   * Desktop-connected account; a registry saved without this field keeps "all".
   */
  desktopHistoryTransfer: "all" | "same-group" | "selected" | "off";
  desktopHistoryAccounts: string[];
  autoSwitchMode: "off" | "after-exit";
  autoSwitchAccounts: string[];
  /** 2: registries from before "all" existed had "same-group" moved to "all" once. */
  historyPolicyVersion?: 2;
  /** Animate the menu bar panda; missing means on. */
  menuBarAnimation?: boolean;
  /** Show the switch window under the menu bar while Claude restarts; missing means on. */
  switchWindow?: boolean;
  /** How often the panda pranks; missing means "off". */
  pranks?: PrankLevel;
  /**
   * Experimental: re-type the drafts rescued at a switch into Claude. Missing means off: the
   * drafts are offered in the panel for Copy, and nothing asks for Accessibility for them.
   */
  draftRetype?: boolean;
  /** What Relay does with the Claude browser extension's sign-in at a switch; missing means "restart". */
  claudeExtension?: ExtensionSetting;
  /** What Relay does with the terminal's Claude Code sign-in at a switch; missing means "follow". */
  terminalCli?: TerminalMode;
  /** Which notifications Relay shows (Settings → Notifications); missing keys mean DEFAULT_NOTIFICATIONS. */
  notifications?: NotificationSettings;
  /** Start Relay hidden at login (Settings → General); missing means off. */
  launchAtLogin?: boolean;
  /** Which releases Relay updates to (Settings → Updates); missing means "stable". */
  updateChannel?: UpdateChannel;
  /**
   * Relay's global keyboard shortcuts, as accelerators (shared/shortcuts.ts); a missing
   * key means its default, an empty one means off.
   */
  shortcuts?: ShortcutSettings;
  /**
   * What a switch carries from the account being left into the Claude Code profile of the one
   * switched to (Settings → Switching; crates/relay-core config_sync); missing means all off.
   */
  configSync?: ConfigSyncSettings;
  /** How automatic switching, the suggestion and the panel rank targets; missing means "best". */
  autoSwitchStrategy?: AutoSwitchStrategy;
  /** Relay's events posted to an ntfy topic or a webhook; missing, or without a URL, is off. */
  remoteNotify?: RemoteNotifySettings;
  /**
   * The other tools whose usage Relay reads (Settings → Other tools; shared/meters.ts), each on
   * only after its risk was accepted; missing means none.
   */
  meters?: MeterProvider[];
  /**
   * The Sessions page's settings (shared/session-settings.ts); missing, or a missing key, means
   * its default.
   */
  sessions?: SessionSettings;
  /**
   * Phone access (shared/phone-settings.ts); missing, or a missing key, means its default, which
   * opens nothing.
   */
  phone?: PhoneSettings;
  /**
   * The risk text version the user accepted, by risky feature (shared/feature-risk.ts). Changed only
   * through acknowledgeRisk; a feature missing here, or at an older version, asks again.
   */
  riskAcknowledged: RiskAcknowledgements;
}
/**
 * The access a new session starts with in a project that has no remembered choice. Never full
 * access: Relay reads a stored word that is not one of these as "ask".
 */
export type SessionAccess = "read" | "ask" | "edit" | "auto";
/** Which session events Relay tells with a notification; a missing key means its default. */
export interface SessionNotifySettings {
  /** An agent asks for approval. */
  approval?: boolean;
  /** An agent asks a question. */
  answer?: boolean;
  /** A turn fails. */
  failure?: boolean;
  /** A turn finishes. */
  finished?: boolean;
}
/** The CLI the owner chose for an agent; missing means the one Relay finds. Claude Code's is `executable`. */
export interface SessionCliPaths {
  codex?: string;
  antigravity?: string;
}
/** The agents whose CLI Settings → Sessions may set (Claude Code's is `pickExecutable`). */
export type SessionCliAgent = "codex" | "antigravity";
/** What opens a project's folder: Finder (the file manager elsewhere), or Terminal on macOS. */
export type SessionFolderApp = "finder" | "terminal";
/** Why a CLI path was refused; the page words it. */
export type SessionCliPathRefusal = "not-found" | "not-a-file" | "not-runnable";
export interface SessionCliInfo {
  /** The path in use: the chosen one (even when it is not there), else the one found. */
  path?: string;
  /** The owner chose it. */
  chosen: boolean;
  /** It is there and can be run. */
  found: boolean;
  /** Its `--version`, first line, at most 80 characters; missing when it said none in 5 seconds. */
  version?: string;
}
export type SessionCliInfoAnswer = Record<SessionCliAgent, SessionCliInfo>;
export type SessionCliPathAnswer =
  { saved: true } | { saved: false; refused: SessionCliPathRefusal };
/** A session the menu bar panel lists: one that waits for the owner or failed. */
export interface SessionsSummaryRow {
  threadId: string;
  agent: SessionAgent;
  /** The project's name; empty when the engine has no such project. */
  project: string;
  /** As the thread has it; the panel words an empty one. */
  title: string;
  state: "waiting-approval" | "waiting-input" | "failed";
  /** The thread's `updatedAt` (Unix ms). */
  since: number;
}
/**
 * The sessions as the menu bar panel shows them (crates/relay-app services/session_summary.rs),
 * archived ones left out; `available: false` while no sessions engine runs.
 */
export type SessionsSummary =
  | { available: false }
  | {
      available: true;
      /** Waiting for an approval or an answer. */
      waiting: number;
      /** Failed. */
      stuck: number;
      /** Finished (idle or stopped midway) and not read. */
      unread: number;
      /** Working or queued. */
      running: number;
      /** The waiting and failed sessions, at most 5, in the Sessions list's order. */
      rows: SessionsSummaryRow[];
      /** How many more waiting and failed sessions there are than `rows` holds. */
      more: number;
    };
export interface SessionSettings {
  /** Missing means "ask". */
  defaultAccess?: SessionAccess;
  notify?: SessionNotifySettings;
  /**
   * A session's notification on this Mac shows its thread's title, which can be the first words
   * of a prompt; off, it names the agent instead. Missing means on.
   */
  notificationTitles?: boolean;
  /** Keep this Mac awake while an agent works (never the display); missing means on. */
  keepAwake?: boolean;
  /** A session's agent can give a piece of its work to another agent, which does it in a
   * sub-session; missing means on. */
  delegation?: boolean;
  /** As the store keeps them; set only through `sessionsSetCliPath` and `sessionsPickCli`. */
  cliPaths?: SessionCliPaths;
  /**
   * The folder the owner chose for working copies; missing means `<home>/Relay Worktrees`. Set
   * only through `sessionsSetWorktreeFolder` and `sessionsPickWorktreeFolder`.
   */
  worktreeFolder?: string;
}
/**
 * What `updateSettings` may change of the Sessions settings: everything but the CLI paths and the
 * working copies' folder, which the patch neither sets nor drops.
 */
export type SessionSettingsPatch = Omit<
  SessionSettings,
  "cliPaths" | "worktreeFolder"
>;
/** The folder new working copies are made in (absolute), and whether the owner chose it. */
export interface SessionWorktreeFolder {
  path: string;
  chosen: boolean;
}
/** Why a working copies' folder was refused; the page words it. */
export type SessionWorktreeFolderRefusal =
  "not-absolute" | "data-folder" | "not-a-folder";
export type SessionWorktreeFolderAnswer =
  | { saved: true }
  | { saved: false; refused: SessionWorktreeFolderRefusal };
/** The `updateSettings` patch. */
export type SettingsPatch = Partial<
  Omit<RelaySettings, "proxy" | "riskAcknowledged" | "sessions" | "phone">
> & { sessions?: SessionSettingsPatch; phone?: PhoneSettingsPatch };
/**
 * Phone access, each missing key meaning its default. What opens something to a phone (`enabled`,
 * `accounts`, `cliLimits`) changes only through its own `phone*` call; a backup carries none of it.
 */
export interface PhoneSettings {
  /** Relay serves paired phones (on loopback; `tailscale serve` brings them in). Missing means off. */
  enabled?: boolean;
  /** The loopback port, 1024 to 65535; missing means 8318. */
  port?: number;
  /** The Claude accounts open to phones, by id; missing means none. */
  accounts?: string[];
  /** Phones see the limits of the accounts the Codex and Antigravity CLIs use; missing means off. */
  cliLimits?: boolean;
}
/** What `updateSettings` may change of phone access: its port only. */
export type PhoneSettingsPatch = Pick<PhoneSettings, "port">;
/** What Tailscale on this Mac allows, read when asked. */
export type PhoneTailscaleState =
  /** No `tailscale` CLI on the path nor in the Tailscale app. */
  | "missing"
  /** Tailscale is not connected (stopped, signed out or not answering). */
  | "not-running"
  /** Tailscale gives this Mac no `*.ts.net` name. */
  | "no-name"
  /** The tailnet gives this Mac's name no HTTPS certificate. */
  | "no-https"
  | "ready";
/** Why phone access does not listen while it is on. */
export type PhoneProblem = "port-in-use" | "cannot-listen" | "no-sessions";
export interface PhoneStatus {
  enabled: boolean;
  listening: boolean;
  /** Set while it is on and not listening. */
  problem: PhoneProblem | null;
  port: number;
  /** This Mac's own address, `http://127.0.0.1:<port>/`. */
  localAddress: string;
  /**
   * The address a phone opens, `https://<tailnet name>/`: only when Tailscale runs, the name has
   * HTTPS certificates and Funnel is off for it.
   */
  address: string | null;
  tailscale: { state: PhoneTailscaleState; name: string | null };
  serve: {
    /** `tailscale serve` forwards HTTPS on the name to Relay; `null` when it could not be read. */
    forwarding: boolean | null;
    /** Funnel is on for the name (it would be on the internet): the name is then not answered. */
    funnel: boolean | null;
    /** The one command that makes `tailscale serve` forward to Relay. */
    command: string;
  };
  /**
   * What Relay did about the CLI's old phone server at its first start after the update: said
   * once, during the run of the app in which Settings first asked. `null` (or missing, from an
   * older app) when there is nothing to say.
   */
  oldServer?: PhoneOldServerNote | null;
}
/** The old phone server's launch agent removed, and its sessions brought in or left out. */
export interface PhoneOldServerNote {
  launchAgentRemoved: boolean;
  imported: number;
  skipped: number;
  /** The old server still answered: nothing was brought in yet, Relay tries again at its next
   * start. Missing from an older app. */
  stillRunning?: boolean;
}
export interface PhonePairing {
  /** The one-time code. */
  code: string;
  /** The address with the code in its fragment (`…/pair#<code>`). */
  address: string;
  /** When the code ends (epoch ms): five minutes after it was made. */
  expiresAt: number;
}
export interface PhoneDevice {
  id: string;
  name: string;
  /** When it was paired (epoch ms). */
  pairedAt: number;
  /** When it was last let in since Relay started (epoch ms); `null` when not since then. */
  lastSeen: number | null;
  /** It may use Full access. */
  fullAccess: boolean;
}
export type PhoneAccountAnswer =
  | { saved: true; settings: RelaySettings }
  | { saved: false; refused: "work-account" };
/** One choice per item a switch keeps the same across the accounts' Claude Code profiles. */
export interface ConfigSyncSettings {
  /** User MCP servers (`mcpServers` in the profile's `.claude.json`), merged by name. */
  mcpServers: boolean;
  /** The `skills/` and `agents/` folders' entries, by name. */
  skills: boolean;
  /** settings.json's permissions, env (without secrets), hooks, statusLine and model. */
  settings: boolean;
  claudeMd: boolean;
}
export const DEFAULT_CONFIG_SYNC: ConfigSyncSettings = {
  mcpServers: false,
  skills: false,
  settings: false,
  claudeMd: false,
};
export type PrankLevel = "sometimes" | "rarely" | "off";
/** "beta" also takes GitHub pre-releases; going back to "stable" never installs an older version. */
export type UpdateChannel = "stable" | "beta";
/** What a global shortcut does. */
export type ShortcutAction = "openPanel" | "switchToSuggested";
export type ShortcutSettings = Partial<Record<ShortcutAction, string>>;
/** A shortcut as registered: off, working, or held by another app (or the other action). */
export type ShortcutState = "off" | "on" | "taken";
/**
 * How the next account is chosen among those that hold half an hour at the tempo. "best" uses
 * first what an upcoming five-hour reset would waste, else the most capacity; "weekly-first" the
 * one whose weekly period resets soonest; "consume-first" the most used, keeping the others fresh.
 */
export type AutoSwitchStrategy = "best" | "weekly-first" | "consume-first";
export type RemoteNotifyKind = "ntfy" | "webhook";
/**
 * Which events are posted: limit warnings, "ready again", automatic switches, ending sign-ins,
 * and the sessions' four events (a session needs an approval, asks a question, its turn failed
 * or finished). A missing session event is off, so a registry from before them posts none.
 */
export interface RemoteNotifyEvents {
  limit: boolean;
  reset: boolean;
  autoSwitch: boolean;
  signIn: boolean;
  sessionApproval?: boolean;
  sessionAnswer?: boolean;
  sessionFailure?: boolean;
  sessionFinished?: boolean;
}
export interface RemoteNotifySettings {
  /** https, or http to this computer (a self-hosted ntfy); missing means off. */
  url?: string;
  kind: RemoteNotifyKind;
  events: RemoteNotifyEvents;
  /**
   * The sessions engine's projects whose sessions' posts carry the session's title; missing or
   * empty, a session's post says only the kind of event.
   */
  sessionTitleProjects?: string[];
  /**
   * A session's post carries a link to the phone page (`https://<tailnet name>/`, never a
   * session's own address) while phone access answers this Mac's tailnet name; missing means off.
   * The link shows that name to the ntfy server or the webhook's receiver.
   */
  phoneLink?: boolean;
}
/** A post's outcome; `error` is redacted and never names the URL. */
export type RemoteNotifyResult =
  | { ok: true; status: number }
  | { ok: false; reason: "off" | "invalid-url" | "failed"; status?: number; error?: string };
/** Whom the "ready again" notice is for: nobody, the account open in the Claude app, or every account. */
export type LimitResetNotice = "off" | "in-use" | "all";
/**
 * One switch per notification type; each missing key means on (see shared/notifications.ts). The
 * gateway's loop alarm has none: it guards against a runaway prompt spending a subscription.
 */
export interface NotificationSettings {
  /** The 5-hour window: its warning at the threshold and its "ready again" notice. */
  limitFiveHour?: boolean;
  /** The weekly window: its warning at the threshold and its "ready again" notice. */
  limitWeekly?: boolean;
  /** After a window that reached the warning threshold resets; missing means "in-use". */
  limitReset?: LimitResetNotice;
  /** A finished switch, an automatic switch, rescued drafts, and the browser extension left on another account. */
  switches?: boolean;
  /** A Claude Code or Claude app sign-in that ends or has ended, and the browser extension that cannot sign in. */
  signIns?: boolean;
  /** Early start: a failed start and a plan adapted to today's pace. */
  earlyStart?: boolean;
  /** A downloaded Relay update is ready to install. */
  updates?: boolean;
}
export interface PlanningHours {
  enabled: boolean;
  start: string;
  end: string;
}
export interface PlanningAccount {
  id: string;
  /** Manual first warm-up clock (HH:mm), applied on every planned day. */
  firstStart?: string;
}
/** How fast the plan expects usage to be consumed; "auto" learns it. */
export type TempoChoice = "auto" | "light" | "medium" | "heavy";
export interface PlanningSettings {
  /** Start and keep usage windows running automatically. */
  autoStart: boolean;
  timeZone: string;
  /** Monday–Friday, by the interval's start date. */
  weekday: PlanningHours;
  /** Saturday and Sunday, by the interval's start date. */
  weekend: PlanningHours;
  /** Planned accounts in priority order. */
  accounts: PlanningAccount[];
  /** Missing means "auto". */
  tempo?: TempoChoice;
  /** Re-plan the rest of the day at today's pace; missing means on. */
  adaptive?: boolean;
}
export const DEFAULT_PLANNING: PlanningSettings = {
  autoStart: false,
  timeZone: "Europe/Istanbul",
  weekday: { enabled: true, start: "09:00", end: "18:00" },
  weekend: { enabled: false, start: "11:00", end: "17:00" },
  accounts: [],
  tempo: "auto",
};
export type WindowAttemptStatus =
  "started" | "verified" | "sent-unverified" | "failed";
export interface WindowAttempt {
  id: string;
  accountId: string;
  identityKey: string;
  at: string;
  status: WindowAttemptStatus;
  reason?: string;
  resetAt?: string;
}
export type KeeperAccountState =
  "off" | "outside" | "active" | "due" | "waiting" | "blocked";
export interface KeeperAccountStatus {
  accountId: string;
  state: KeeperAccountState;
  reason?: string;
  resetsAt?: string;
  nextStartAt?: string;
}
/** Today's re-plan at today's pace. */
export interface KeeperAdaptation {
  /** Today's pace multiplier for the tempo (1–3). */
  factor: number;
  /** Pro units an hour over the last hour, when observed long enough. */
  observedRate?: number;
  /** Next window starts that differ from the plan, earliest first. */
  schedule: { accountId: string; startAt: string }[];
  /** When the schedule was adopted. */
  since?: string;
}
export interface KeeperSnapshot {
  enabled: boolean;
  running: boolean;
  accounts: KeeperAccountStatus[];
  /** Most recent first, at most 20. */
  attempts: WindowAttempt[];
  /** Planned window starts on today's plan. */
  plannedToday: number;
  next?: { accountId: string; at: string };
  /** The tempo the keeper plans with. */
  tempo?: Tempo;
  /** Present while today's pace is above the plan or a start is moved. */
  adaptation?: KeeperAdaptation;
}
export interface DesktopHistorySummary {
  profileId: string;
  indexed: number;
  archived: number;
  projects: number;
  transcriptsFound: number;
  missingTranscripts: number;
  unknownTranscripts: number;
  /** Extra cards of conversations that appear more than once; removed on the next switch or merge. */
  duplicates: number;
  sourceProfiles: number;
  checkedAt: string;
}
export const DEFAULT_SETTINGS: RelaySettings = {
  appearance: "system",
  proxy: { ...DEFAULT_PROXY_CONFIG },
  planning: DEFAULT_PLANNING,
  usageRefreshMinutes: 5,
  usageWarningPercent: 90,
  usageWarnings: true,
  suggestAccounts: true,
  desktopHistoryTransfer: "same-group",
  desktopHistoryAccounts: [],
  autoSwitchMode: "off",
  autoSwitchAccounts: [],
  historyPolicyVersion: 2,
  launchAtLogin: false,
  updateChannel: "stable",
  autoSwitchStrategy: "best",
  configSync: DEFAULT_CONFIG_SYNC,
  riskAcknowledged: {},
};
export type AutoSwitchReason =
  | "ledger-unavailable"
  | "exit-settling"
  | "unsupported-platform"
  | "disabled"
  | "not-selected"
  | "desktop-unavailable"
  | "desktop-busy"
  | "separate-window"
  | "desktop-recovery"
  | "desktop-sign-in"
  | "browser-sign-in"
  | "continuation-active"
  | "unknown-active"
  | "source-not-ready"
  | "usage-not-fresh"
  | "quota-available"
  | "no-ready-target"
  | "claude-running"
  | "already-switched"
  | "retry-backoff"
  | "switch-failed"
  | "quota-exhausted"
  | "prepared";
export interface AutoSwitchState {
  status: "off" | "watching" | "waiting" | "blocked" | "switching" | "switched";
  reason: AutoSwitchReason;
  sourceId?: string;
  targetId?: string;
  checkedAt?: string;
  switchedAt?: string;
  retryAt?: string;
}
/**
 * Where a limit figure came from: the provider's own usage endpoint (Claude's OAuth usage,
 * Codex's wham, Antigravity's quota API), claude.ai read through the Claude app's sign-in, the
 * rate-limit headers of an answer through the gateway, or Relay's own estimate (a window whose
 * reset passed after the read reads as empty).
 */
export type LimitSource = "official" | "app-session" | "gateway" | "estimate";
export interface UsageWindow {
  usedPercent: number;
  resetsAt?: string;
  /** Where this figure came from; absent on readings made before the field existed. */
  source?: LimitSource;
  /** When this figure was read or reported; absent before the field existed. */
  readAt?: string;
}
export type UsageIssue =
  | "connect-cli"
  | "credentials-missing"
  | "keychain-locked"
  | "renewal-required"
  | "expired"
  | "scope"
  | "identity-mismatch"
  | "rate-limited"
  | "unavailable"
  | "unsupported";
export interface ModelWindow {
  /** API key, e.g. "seven_day_opus". */
  key: string;
  label: string;
  usedPercent: number;
  resetsAt?: string;
  /**
   * The model family the limit applies to ("fable", "opus"), lowercase, when the answer names
   * one: only requests for that model are stopped when it is spent.
   */
  model?: string;
  /** The most of the weekly limit this model may take, in percent (Fable: 50). */
  weeklyShare?: number;
  /**
   * The window's length when the key does not say it: an Antigravity pool's five hours or week
   * (`antigravity_gemini_5h`). Undefined for a window of unknown length.
   */
  period?: "five_hour" | "seven_day";
  /** Where this figure came from, as `UsageWindow.source`. */
  source?: LimitSource;
  /** When this figure was read or reported, as `UsageWindow.readAt`. */
  readAt?: string;
}
export interface AccountUsage {
  accountId: string;
  connectionRenewalRequired?: boolean;
  status: "idle" | "loading" | "ready" | "error";
  fiveHour?: UsageWindow;
  sevenDay?: UsageWindow;
  /** A model-specific window (e.g. weekly Opus) is exhausted. */
  otherLimitReached?: boolean;
  /** Model-specific windows such as weekly Opus. */
  modelWindows?: ModelWindow[];
  checkedAt?: string;
  /** When an answer through the gateway last reported these windows (newer than a read). */
  liveAt?: string;
  stale: boolean;
  /**
   * The sign-in the last read went through: the account's Claude Code sign-in, or, without one,
   * its Claude app sign-in (claude.ai's own usage page).
   */
  source?: "cli" | "desktop";
  /**
   * When the account's Claude Code sign-in ends for good: Anthropic gives each browser sign-in
   * about 30 days, and renewing it does not move that date. Only a new sign-in does.
   */
  cliSignInEndsAt?: string;
  /**
   * The Claude Code sign-in has reached its end date (its renewal is no longer accepted). When
   * the read succeeded, the limits came through the Claude app's sign-in instead. The account
   * still needs a new sign-in either way.
   */
  cliSignInEnded?: boolean;
  issue?: UsageIssue;
  retryAt?: string;
  /** Identity-bound history for display only, never fresh quota evidence. */
  lastKnownResets?: {
    fiveHour?: { resetsAt: string; checkedAt: string };
    sevenDay?: { resetsAt: string; checkedAt: string };
  };
}
