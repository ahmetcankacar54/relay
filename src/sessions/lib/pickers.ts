import type {
  AccessMode,
  AccessOffer,
  AccountInfo,
  Agent,
  Model,
  ModelVariant,
  TurnOptions,
} from "../../../shared/sessions";
import type { ModelsCacheEntry } from "../store";
import { searchMatches } from "./search-fold";

export const PROJECT_DEFAULTS_STORAGE_KEY = "relay.sessions.projectDefaults.v1";

const ACCOUNT_PALETTE = ["terra", "olive", "blue", "plum"] as const;
const VALID_AGENTS: ReadonlySet<string> = new Set<Agent>([
  "claude",
  "codex",
  "antigravity",
]);
const NON_FULL_ACCESS_MODES: ReadonlySet<string> = new Set<
  Exclude<AccessMode, "full">
>(["read", "ask", "edit", "auto", "refuse"]);

export type RememberedAccessMode = Exclude<AccessMode, "full">;

export interface ProjectDefaults {
  agent?: Agent;
  model?: string;
  effort?: string;
  access?: RememberedAccessMode;
  /** The account its last session ran as, by agent (where the agent runs as one). */
  accounts?: Partial<Record<Agent, string>>;
  /** A new session of the project starts in a separate working copy (desktop only). */
  worktree?: true;
}

export function accountDotColor(
  accountId: string | undefined,
  index?: number,
): string | undefined {
  if (typeof index === "number" && index >= 0) {
    return ACCOUNT_PALETTE[index % ACCOUNT_PALETTE.length];
  }
  if (!accountId) return undefined;
  let hash = 0;
  for (let i = 0; i < accountId.length; i++) {
    hash = (hash * 31 + accountId.charCodeAt(i)) >>> 0;
  }
  return ACCOUNT_PALETTE[hash % ACCOUNT_PALETTE.length];
}

export function isNonFullAccessMode(
  value: unknown,
): value is RememberedAccessMode {
  return typeof value === "string" && NON_FULL_ACCESS_MODES.has(value);
}

function isAgent(value: unknown): value is Agent {
  return typeof value === "string" && VALID_AGENTS.has(value);
}

/**
 * Picks a safe default access mode from what an agent offers, avoiding "full"
 * whenever any non-full mode exists.
 */
export function defaultAccessMode(
  offers: readonly AccessOffer[],
): AccessMode | undefined {
  if (offers.length === 0) return undefined;
  const preferred: readonly RememberedAccessMode[] = [
    "edit",
    "ask",
    "auto",
    "read",
    "refuse",
  ];
  for (const mode of preferred) {
    if (offers.some((offer) => offer.mode === mode)) return mode;
  }
  return offers.find((offer) => offer.mode !== "full")?.mode ?? offers[0].mode;
}

/** Efforts offered by a model, falling back to its variants' efforts when `efforts` is empty. */
export function modelEfforts(model: Model): string[] {
  if (model.efforts.length > 0) return [...model.efforts];
  if (model.variants.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const variant of model.variants) {
    if (!seen.has(variant.effort)) {
      seen.add(variant.effort);
      out.push(variant.effort);
    }
  }
  return out;
}

/** A Claude model's full name taken apart: `claude-haiku-4-5-20251001` is "haiku" and "4.5". */
function claudeFullName(
  id: string,
): { kind: string; version: string } | undefined {
  const parts = /^claude-([a-z]+)-(\d{1,2})(?:-(\d{1,2}))?(?:-\d{8})?$/.exec(
    id,
  );
  if (!parts) return undefined;
  const [, kind, major, minor] = parts;
  return { kind, version: minor ? `${major}.${minor}` : major };
}

/**
 * Whether `model` is the Claude model `id` under its other name. Claude Code takes a short name
 * ("fable") and a full one ("claude-fable-5-2"), and which of them a list holds depends on the
 * account, so a choice made before the account, or for another one, may be listed by the other. A
 * short name stands for the version its label says, where it says one.
 */
function isOtherClaudeName(model: Model, id: string): boolean {
  const listed = claudeFullName(model.id);
  if (listed) return listed.kind === id;
  const asked = claudeFullName(id);
  if (asked?.kind !== model.id) return false;
  const version = /\d+(?:\.\d+)?$/.exec(model.name)?.[0];
  return version === undefined || version === asked.version;
}

/**
 * The model of a list that `id` stands for, and `listed`, its entry there. A Claude model found by
 * its other name goes by the name it was chosen by, which is the one that is sent: a list never
 * moves a session to another version.
 */
export function findModelById(
  models: readonly Model[],
  id: string | undefined,
): { model: Model; listed: Model; matchedVariant?: ModelVariant } | undefined {
  if (!id) return undefined;
  for (const model of models) {
    if (model.id === id) {
      return {
        model,
        listed: model,
        matchedVariant: model.variants.find((variant) => variant.id === id),
      };
    }
  }
  for (const model of models) {
    const variant = model.variants.find((candidate) => candidate.id === id);
    if (variant) {
      return { model, listed: model, matchedVariant: variant };
    }
  }
  // A short name runs the newest version that this Claude Code can, not one it is too old for.
  const listed = models.find(
    (candidate) => !candidate.needsVersion && isOtherClaudeName(candidate, id),
  );
  if (!listed) return undefined;
  const version = claudeFullName(id)?.version;
  const name =
    version && !/\d/.test(listed.name)
      ? `${listed.name} ${version}`
      : listed.name;
  return { model: { ...listed, id, name }, listed };
}

/**
 * The efforts a choice of model offers: the model's own; for "Default", those of the model the
 * agent marks as its default. Where it marks none, every effort its models take beside their name,
 * which the agent then takes without a model too (Claude Code's `--effort`). One that is part of
 * a model's id (Antigravity) needs the model first.
 */
export function offeredEfforts(
  models: readonly Model[],
  modelId: string | undefined,
): string[] {
  const model = modelId
    ? findModelById(models, modelId)?.model
    : models.find((m) => m.isDefault);
  if (model) return modelEfforts(model);
  if (modelId) return [];
  return [
    ...new Set(models.flatMap((m) => (m.variants.length > 0 ? [] : m.efforts))),
  ];
}

/**
 * The account a new session starts as: the one `remembered` for its project while its sign-in
 * holds; with none remembered, the only one there is to use. Undefined when the owner chooses: an
 * account that cannot run is never replaced by another one unasked.
 */
export function startingAccount(
  accounts: readonly AccountInfo[],
  signedOut: (accountId: string) => boolean,
  remembered: string | undefined,
): AccountInfo | undefined {
  const usable = accounts.filter((account) => !signedOut(account.id));
  if (remembered !== undefined)
    return usable.find((account) => account.id === remembered);
  return usable.length === 1 ? usable[0] : undefined;
}

export interface ResolvedModelState {
  listReady: boolean;
  matched?: Model;
  matchedVariant?: ModelVariant;
  defaultModel?: Model;
  /** The model whose efforts apply: the chosen model, or the agent's default when none is chosen. */
  activeModel?: Model;
  availableEfforts: string[];
  /** Effective effort for UI display and sending. */
  effectiveEffort?: string;
  /** True only once the agent's list has loaded and the saved model id is not in it. */
  isMissingModel: boolean;
  showEffortChip: boolean;
  /** True when the list has loaded and a saved effort is not offered by the active model. */
  shouldDropEffort: boolean;
}

export function resolveModelState(params: {
  modelsEntry: ModelsCacheEntry | undefined;
  selectedModelId?: string;
  selectedEffort?: string;
  effortExplicit?: boolean;
}): ResolvedModelState {
  const { modelsEntry, selectedModelId, selectedEffort, effortExplicit } =
    params;
  const listReady = modelsEntry?.status === "ready";
  const models = modelsEntry?.models ?? [];
  const defaultModel = models.find((m) => m.isDefault);
  const found = findModelById(models, selectedModelId);
  const matched = found?.model;
  const matchedVariant = found?.matchedVariant;
  const isMissingModel = Boolean(selectedModelId && listReady && !matched);

  const activeModel = matched ?? (!selectedModelId ? defaultModel : undefined);
  const availableEfforts = offeredEfforts(models, selectedModelId);

  if (!listReady) {
    return {
      listReady: false,
      matched: undefined,
      matchedVariant: undefined,
      defaultModel: undefined,
      activeModel: undefined,
      availableEfforts: [],
      effectiveEffort: selectedEffort,
      isMissingModel: false,
      showEffortChip: false,
      shouldDropEffort: false,
    };
  }

  const candidateEffort =
    selectedEffort !== undefined
      ? selectedEffort
      : !effortExplicit && matchedVariant
        ? matchedVariant.effort
        : undefined;

  const effortSupported =
    candidateEffort !== undefined && availableEfforts.includes(candidateEffort);
  const shouldDropEffort =
    selectedEffort !== undefined && !availableEfforts.includes(selectedEffort);

  return {
    listReady: true,
    matched,
    matchedVariant,
    defaultModel,
    activeModel,
    availableEfforts,
    effectiveEffort: effortSupported ? candidateEffort : undefined,
    isMissingModel,
    showEffortChip: availableEfforts.length > 0,
    shouldDropEffort,
  };
}

/**
 * Turns the composer's current picker choices into the exact wire `TurnOptions`.
 * When a model has `variants`, the chosen effort selects that variant's id.
 */
export function resolveTurnOptions(params: {
  modelsEntry: ModelsCacheEntry | undefined;
  selectedModelId?: string;
  selectedEffort?: string;
  effortExplicit?: boolean;
  access: AccessMode;
}): TurnOptions {
  const {
    modelsEntry,
    selectedModelId,
    selectedEffort,
    effortExplicit,
    access,
  } = params;
  const resolved = resolveModelState({
    modelsEntry,
    selectedModelId,
    selectedEffort,
    effortExplicit,
  });

  if (!resolved.listReady) {
    return {
      ...(selectedModelId !== undefined ? { model: selectedModelId } : {}),
      ...(selectedEffort !== undefined ? { effort: selectedEffort } : {}),
      access,
    };
  }

  if (resolved.isMissingModel) {
    return {
      ...(selectedModelId !== undefined ? { model: selectedModelId } : {}),
      access,
    };
  }

  const effort = resolved.effectiveEffort;

  if (resolved.matched) {
    const model = resolved.matched;
    if (model.variants.length > 0) {
      if (effort !== undefined) {
        const variant = model.variants.find((v) => v.effort === effort);
        if (variant) {
          return { model: variant.id, access };
        }
      }
      if (model.variants.some((v) => v.id === model.id)) {
        return { model: model.id, access };
      }
      if (model.defaultEffort) {
        const defVariant = model.variants.find(
          (v) => v.effort === model.defaultEffort,
        );
        if (defVariant) {
          return { model: defVariant.id, access };
        }
      }
      return { model: model.id, access };
    }
    return {
      model: model.id,
      ...(effort !== undefined ? { effort } : {}),
      access,
    };
  }

  // No explicit model chosen ("Default").
  if (
    effort !== undefined &&
    resolved.defaultModel &&
    resolved.defaultModel.variants.length > 0
  ) {
    const variant = resolved.defaultModel.variants.find(
      (v) => v.effort === effort,
    );
    if (variant) {
      return { model: variant.id, access };
    }
  }

  return {
    ...(effort !== undefined ? { effort } : {}),
    access,
  };
}

export function filterModels(models: readonly Model[], query: string): Model[] {
  const needle = query.trim();
  if (!needle) return [...models];
  return models.filter(
    (model) =>
      searchMatches(model.name, needle) ||
      searchMatches(model.id, needle) ||
      searchMatches(model.note ?? "", needle),
  );
}

function browserStorage(explicit?: Storage): Storage | undefined {
  if (explicit) return explicit;
  try {
    return typeof window !== "undefined" ? window.localStorage : undefined;
  } catch {
    return undefined;
  }
}

function readDefaultsMap(
  storage?: Storage,
): Record<string, Record<string, unknown>> {
  const target = browserStorage(storage);
  if (!target) return {};
  try {
    const raw = target.getItem(PROJECT_DEFAULTS_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (
      typeof parsed !== "object" ||
      parsed === null ||
      Array.isArray(parsed)
    ) {
      return {};
    }
    return parsed as Record<string, Record<string, unknown>>;
  } catch {
    return {};
  }
}

function sanitizeProjectDefaults(raw: unknown): ProjectDefaults | undefined {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return undefined;
  }
  const obj = raw as Record<string, unknown>;
  const out: ProjectDefaults = {};
  if (isAgent(obj.agent)) out.agent = obj.agent;
  if (typeof obj.model === "string" && obj.model.length > 0) {
    out.model = obj.model;
  }
  if (typeof obj.effort === "string" && obj.effort.length > 0) {
    out.effort = obj.effort;
  }
  // Never restore "full" access, even if written by an older build or manual edit.
  if (isNonFullAccessMode(obj.access)) {
    out.access = obj.access;
  }
  if (typeof obj.accounts === "object" && obj.accounts !== null) {
    const accounts = Object.entries(obj.accounts).filter(
      ([agent, id]) => isAgent(agent) && typeof id === "string" && id !== "",
    );
    if (accounts.length > 0) out.accounts = Object.fromEntries(accounts);
  }
  if (obj.worktree === true) out.worktree = true;
  return Object.keys(out).length > 0 ? out : undefined;
}

export function loadProjectDefaults(
  projectId: string,
  storage?: Storage,
): ProjectDefaults | undefined {
  if (!projectId) return undefined;
  const map = readDefaultsMap(storage);
  return sanitizeProjectDefaults(map[projectId]);
}

export function saveProjectDefaults(
  projectId: string,
  next: {
    agent?: Agent;
    model?: string;
    effort?: string;
    access?: AccessMode;
    previousAccess?: AccessMode;
  },
  storage?: Storage,
): void {
  if (!projectId) return;
  const target = browserStorage(storage);
  if (!target) return;

  const rememberedAccess: RememberedAccessMode | undefined =
    next.access === "full"
      ? isNonFullAccessMode(next.previousAccess)
        ? next.previousAccess
        : undefined
      : isNonFullAccessMode(next.access)
        ? next.access
        : undefined;

  const record: ProjectDefaults = {};
  if (next.agent) record.agent = next.agent;
  if (next.model) record.model = next.model;
  if (next.effort) record.effort = next.effort;
  if (rememberedAccess) record.access = rememberedAccess;

  try {
    const map = readDefaultsMap(target);
    // The account and the working copy switch are saved on their own and kept here.
    const kept = sanitizeProjectDefaults(map[projectId]);
    if (kept?.accounts) record.accounts = kept.accounts;
    if (kept?.worktree) record.worktree = true;
    map[projectId] = record as Record<string, unknown>;
    target.setItem(PROJECT_DEFAULTS_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // Storage may be unavailable or full; fail quietly.
  }
}

/** Remembers the account a session of the project ran as; its other choices stay as they are. */
export function saveProjectAccount(
  projectId: string,
  agent: Agent,
  accountId: string,
  storage?: Storage,
): void {
  changeProjectDefaults(projectId, storage, (record) => {
    record.accounts = { ...record.accounts, [agent]: accountId };
  });
}

/** Remembers whether a new session of the project starts in a separate working copy; the
 * project's other remembered choices stay as they are. */
export function saveProjectWorktree(
  projectId: string,
  on: boolean,
  storage?: Storage,
): void {
  changeProjectDefaults(projectId, storage, (record) => {
    if (on) record.worktree = true;
    else delete record.worktree;
  });
}

/** Changes what is remembered for one project, and leaves the rest of it as it is. */
function changeProjectDefaults(
  projectId: string,
  storage: Storage | undefined,
  change: (record: ProjectDefaults) => void,
): void {
  if (!projectId) return;
  const target = browserStorage(storage);
  if (!target) return;
  try {
    const map = readDefaultsMap(target);
    const record = { ...(sanitizeProjectDefaults(map[projectId]) ?? {}) };
    change(record);
    map[projectId] = record as Record<string, unknown>;
    target.setItem(PROJECT_DEFAULTS_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // Storage may be unavailable or full; fail quietly.
  }
}
