import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { z } from "zod";
import type {
  AccessMode,
  AccessOffer,
  Agent,
  AppendField,
  ApprovalChoice,
  ApprovalOption,
  Attachment,
  Capabilities,
  ChangedFile,
  Changes,
  ChangesSummary,
  ChangeStatus,
  Cursor,
  Enforcer,
  Envelope,
  ExternalSession,
  EnvelopeBase,
  Failure,
  FailureClass,
  FileDiff,
  Item,
  ItemBase,
  ItemKind,
  ItemStatus,
  Limits,
  LimitSource,
  LimitWindow,
  Message,
  MessageState,
  Model,
  ModelVariant,
  NoticeLevel,
  Op,
  PairAnswer,
  PairedDevice,
  PairParams,
  PlanEntry,
  PlanStatus,
  Project,
  SearchMessage,
  SessionsMethods,
  Thread,
  RestorePath,
  RestorePreview,
  ThreadRestore,
  ThreadState,
  ThreadWorktree,
  ToolKind,
  TurnOptions,
  TurnUsage,
  WorktreeBase,
  WorktreeInspection,
} from "../shared/sessions";

const agentSchema = z.enum(["claude", "codex", "antigravity"]);

const accessModeSchema = z.enum([
  "read",
  "ask",
  "edit",
  "auto",
  "full",
  "refuse",
]);

const threadStateSchema = z.enum([
  "idle",
  "queued",
  "running",
  "waiting-approval",
  "waiting-input",
  "failed",
  "interrupted",
]);

const failureClassSchema = z.enum([
  "usage-limit",
  "signed-out",
  "provider",
  "transport",
  "permission",
  "validation",
  "unknown",
]);

const failureSchema = z.strictObject({
  class: failureClassSchema,
  text: z.string(),
  resetsAt: z.number().int().optional(),
});

const projectSchema = z.strictObject({
  id: z.string(),
  path: z.string(),
  name: z.string(),
  phone: z.boolean(),
  createdAt: z.number().int(),
  missing: z.boolean().optional(),
});

// A thread's working copy (R4f contract §1): `removed` is sent only when true.
const threadWorktreeSchema = z.strictObject({
  path: z.string(),
  branch: z.string(),
  base: z.string(),
  removed: z.literal(true).optional(),
});

// The last restore of a thread's working copy (R4g contract §2), while it can be undone.
const threadRestoreSchema = z.strictObject({
  turn: z.number().int().positive(),
  at: z.number().int(),
  // Only when the restore stopped part way (T7); sent only when true.
  partial: z.literal(true).optional(),
});

const threadSchema = z.strictObject({
  id: z.string(),
  projectId: z.string(),
  agent: agentSchema,
  accountId: z.string().optional(),
  accountName: z.string().optional(),
  nativeId: z.string().optional(),
  title: z.string(),
  model: z.string().optional(),
  effort: z.string().optional(),
  access: accessModeSchema,
  state: threadStateSchema,
  unread: z.boolean(),
  pinned: z.boolean(),
  archived: z.boolean(),
  error: failureSchema.optional(),
  turn: z.number().int(),
  createdAt: z.number().int(),
  updatedAt: z.number().int(),
  notForPhones: z.boolean().optional(),
  backgroundCommands: z.number().int().positive().optional(),
  continueAt: z.number().int().optional(),
  worktree: threadWorktreeSchema.optional(),
  restore: threadRestoreSchema.optional(),
  parentId: z.string().optional(),
});

const itemStatusSchema = z.enum([
  "in-progress",
  "completed",
  "failed",
  "cancelled",
]);

const toolKindSchema = z.enum([
  "command",
  "edit",
  "read",
  "search",
  "fetch",
  "mcp",
  "subagent",
  "think",
  "other",
]);

const fileDiffSchema = z.strictObject({
  path: z.string(),
  patch: z.string(),
  added: z.number().int().nonnegative(),
  removed: z.number().int().nonnegative(),
});

const planStatusSchema = z.enum(["pending", "in-progress", "completed"]);

const planEntrySchema = z.strictObject({
  text: z.string(),
  status: planStatusSchema,
});

const approvalChoiceSchema = z.enum(["allow-once", "allow-session", "deny"]);

const approvalOptionSchema = z.strictObject({
  id: z.string(),
  choice: approvalChoiceSchema,
});

const noticeLevelSchema = z.enum(["info", "warning", "error"]);

const turnUsageSchema = z.strictObject({
  inputTokens: z.number().int().optional(),
  outputTokens: z.number().int().optional(),
  contextUsed: z.number().int().optional(),
  contextSize: z.number().int().optional(),
});

const itemKindSchema = z.discriminatedUnion("type", [
  z.strictObject({
    type: z.literal("user-message"),
    text: z.string(),
    attachments: z.array(z.string()),
    clientMsgId: z.string().optional(),
  }),
  z.strictObject({
    type: z.literal("assistant-message"),
    text: z.string(),
    truncated: z.boolean(),
  }),
  z.strictObject({
    type: z.literal("reasoning"),
    text: z.string(),
    truncated: z.boolean(),
  }),
  z.strictObject({
    type: z.literal("tool-call"),
    tool: toolKindSchema,
    title: z.string(),
    input: z.string().optional(),
    output: z.string().optional(),
    truncated: z.boolean(),
    exitCode: z.number().int().optional(),
    diffs: z.array(fileDiffSchema),
  }),
  z.strictObject({
    type: z.literal("plan"),
    entries: z.array(planEntrySchema),
  }),
  z.strictObject({
    type: z.literal("approval"),
    tool: z.string(),
    detail: z.string(),
    diffs: z.array(fileDiffSchema),
    options: z.array(approvalOptionSchema),
    decision: approvalChoiceSchema.optional(),
  }),
  z.strictObject({
    type: z.literal("question"),
    prompt: z.string(),
    choices: z.array(z.string()),
    answer: z.string().optional(),
  }),
  z.strictObject({
    type: z.literal("notice"),
    level: noticeLevelSchema,
    code: z.string(),
    text: z.string(),
  }),
  z.strictObject({
    type: z.literal("turn-summary"),
    durationMs: z.number().int(),
    steps: z.number().int().nonnegative(),
    files: z.array(z.string()),
    usage: turnUsageSchema.optional(),
  }),
  z.strictObject({
    type: z.literal("delegation"),
    childId: z.string(),
    agent: agentSchema,
    title: z.string(),
    task: z.string(),
    continued: z.boolean(),
    model: z.string().optional(),
    effort: z.string().optional(),
    answer: z.string().optional(),
    truncated: z.boolean(),
  }),
]);

const itemBaseSchema = z.strictObject({
  id: z.string(),
  threadId: z.string(),
  seq: z.number().int(),
  turn: z.number().int(),
  status: itemStatusSchema,
  createdAt: z.number().int(),
  updatedAt: z.number().int(),
});

const itemSchema = z.discriminatedUnion("type", [
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("user-message"),
    text: z.string(),
    attachments: z.array(z.string()),
    clientMsgId: z.string().optional(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("assistant-message"),
    text: z.string(),
    truncated: z.boolean(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("reasoning"),
    text: z.string(),
    truncated: z.boolean(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("tool-call"),
    tool: toolKindSchema,
    title: z.string(),
    input: z.string().optional(),
    output: z.string().optional(),
    truncated: z.boolean(),
    exitCode: z.number().int().optional(),
    diffs: z.array(fileDiffSchema),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("plan"),
    entries: z.array(planEntrySchema),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("approval"),
    tool: z.string(),
    detail: z.string(),
    diffs: z.array(fileDiffSchema),
    options: z.array(approvalOptionSchema),
    decision: approvalChoiceSchema.optional(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("question"),
    prompt: z.string(),
    choices: z.array(z.string()),
    answer: z.string().optional(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("notice"),
    level: noticeLevelSchema,
    code: z.string(),
    text: z.string(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("turn-summary"),
    durationMs: z.number().int(),
    steps: z.number().int().nonnegative(),
    files: z.array(z.string()),
    usage: turnUsageSchema.optional(),
  }),
  z.strictObject({
    ...itemBaseSchema.shape,
    type: z.literal("delegation"),
    childId: z.string(),
    agent: agentSchema,
    title: z.string(),
    task: z.string(),
    continued: z.boolean(),
    model: z.string().optional(),
    effort: z.string().optional(),
    answer: z.string().optional(),
    truncated: z.boolean(),
  }),
]);

const messageStateSchema = z.enum([
  "queued",
  "started",
  "completed",
  "failed",
  "interrupted",
  "removed",
]);

const turnOptionsSchema = z.strictObject({
  model: z.string().optional(),
  effort: z.string().optional(),
  access: accessModeSchema,
});

const messageSchema = z.strictObject({
  id: z.string(),
  threadId: z.string(),
  text: z.string(),
  attachments: z.array(z.string()),
  options: turnOptionsSchema,
  state: messageStateSchema,
  itemId: z.string().optional(),
  device: z.string().optional(),
  createdAt: z.number().int(),
  startedAt: z.number().int().optional(),
  endedAt: z.number().int().optional(),
});

const attachmentSchema = z.strictObject({
  id: z.string(),
  threadId: z.string(),
  name: z.string(),
  mime: z.string(),
  bytes: z.number().int(),
});

const enforcerSchema = z.enum([
  "plan-mode",
  "sandbox",
  "prompts",
  "classifier",
  "none",
]);

const accessOfferSchema = z.strictObject({
  mode: accessModeSchema,
  by: enforcerSchema,
});

const capabilitiesSchema = z.strictObject({
  agent: agentSchema,
  access: z.array(accessOfferSchema),
  images: z.boolean(),
  imageMaxBytes: z.number().int().nonnegative(),
  questions: z.boolean(),
  interrupt: z.boolean(),
  steer: z.boolean(),
  resume: z.boolean(),
  import: z.boolean(),
  accounts: z.boolean(),
});

const modelVariantSchema = z.strictObject({
  effort: z.string(),
  id: z.string(),
});

const modelSchema = z.strictObject({
  id: z.string(),
  name: z.string(),
  note: z.string().optional(),
  efforts: z.array(z.string()),
  defaultEffort: z.string().optional(),
  isDefault: z.boolean(),
  variants: z.array(modelVariantSchema),
});

const cursorSchema = z.strictObject({
  epoch: z.string(),
  seq: z.number().int().nonnegative(),
});

const appendFieldSchema = z.enum(["text", "output"]);

// Limits and sign-in state (B5a). The fixture has no samples for these until the engine's side
// lands; the schemas follow B5a.md (`Limits`, `LimitWindow`, `limits.get`, `Op::LimitsChanged`).
const limitSourceSchema = z.enum(["account", "cli"]);
const limitWindowSchema = z.strictObject({
  id: z.string(),
  label: z.string(),
  usedPercent: z.number(),
  resetsAt: z.number().int().optional(),
  model: z.string().optional(),
});
const limitsSchema = z.strictObject({
  agent: agentSchema,
  source: limitSourceSchema,
  accountId: z.string().optional(),
  name: z.string().optional(),
  signedIn: z.boolean().optional(),
  windows: z.array(limitWindowSchema),
  asOf: z.number().int().optional(),
  stale: z.boolean(),
  hit: z
    .strictObject({
      at: z.number().int(),
      resetsAt: z.number().int().optional(),
    })
    .optional(),
});
const limitsGetParamsSchema = z.strictObject({
  refresh: z.boolean().optional(),
});
const limitsGetResultSchema = z.strictObject({
  limits: z.array(limitsSchema),
});

const opSchema = z.discriminatedUnion("op", [
  z.strictObject({ op: z.literal("thread-upsert"), thread: threadSchema }),
  z.strictObject({ op: z.literal("thread-remove"), id: z.string() }),
  z.strictObject({ op: z.literal("project-upsert"), project: projectSchema }),
  z.strictObject({ op: z.literal("project-remove"), id: z.string() }),
  z.strictObject({ op: z.literal("item-upsert"), item: itemSchema }),
  z.strictObject({
    op: z.literal("item-append"),
    threadId: z.string(),
    itemId: z.string(),
    field: appendFieldSchema,
    chunk: z.string(),
  }),
  z.strictObject({
    op: z.literal("item-remove"),
    threadId: z.string(),
    itemId: z.string(),
  }),
  z.strictObject({
    op: z.literal("limits-changed"),
    limits: limitsSchema,
    removed: z.literal(true).optional(),
  }),
  z.strictObject({ op: z.literal("agents-changed") }),
  z.strictObject({ op: z.literal("queue-upsert"), message: messageSchema }),
  z.strictObject({
    op: z.literal("queue-remove"),
    threadId: z.string(),
    messageId: z.string(),
  }),
]);

const envelopeBaseSchema = z.strictObject({
  epoch: z.string(),
  seq: z.number().int().nonnegative(),
  prev: z.number().int().nonnegative(),
});

const envelopeSchema = z.discriminatedUnion("op", [
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("thread-upsert"),
    thread: threadSchema,
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("thread-remove"),
    id: z.string(),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("project-upsert"),
    project: projectSchema,
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("project-remove"),
    id: z.string(),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("item-upsert"),
    item: itemSchema,
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("item-append"),
    threadId: z.string(),
    itemId: z.string(),
    field: appendFieldSchema,
    chunk: z.string(),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("item-remove"),
    threadId: z.string(),
    itemId: z.string(),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("limits-changed"),
    limits: limitsSchema,
    removed: z.literal(true).optional(),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("agents-changed"),
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("queue-upsert"),
    message: messageSchema,
  }),
  z.strictObject({
    ...envelopeBaseSchema.shape,
    op: z.literal("queue-remove"),
    threadId: z.string(),
    messageId: z.string(),
  }),
]);

const changeStatusSchema = z.enum([
  "added",
  "modified",
  "deleted",
  "renamed",
  "untracked",
]);

const changedFileSchema = z.strictObject({
  path: z.string(),
  oldPath: z.string().optional(),
  status: changeStatusSchema,
  added: z.number().int().nonnegative().optional(),
  removed: z.number().int().nonnegative().optional(),
});

const changesSchema = z.strictObject({
  repository: z.boolean(),
  hidden: z.boolean(),
  branch: z.string().optional(),
  files: z.array(changedFileSchema),
  diff: z.string(),
  truncated: z.boolean(),
});
const changesSummarySchema = z.strictObject({
  repository: z.boolean(),
  branch: z.string().optional(),
  files: z.number(),
  untracked: z.number(),
  added: z.number(),
  removed: z.number(),
  truncated: z.boolean(),
});

// Images in a message (B2a): `data` is base64 both ways.
const attachmentAddParamsSchema = z.strictObject({
  threadId: z.string(),
  name: z.string(),
  data: z.string(),
});
const attachmentAddResultSchema = z.strictObject({
  attachment: attachmentSchema,
});
const attachmentGetParamsSchema = z.strictObject({ id: z.string() });
const attachmentGetResultSchema = z.strictObject({
  attachment: attachmentSchema,
  data: z.string(),
});
const attachmentRemoveParamsSchema = z.strictObject({ id: z.string() });
const attachmentRemoveResultSchema = z.strictObject({});

// Sessions started elsewhere (B4a).
const externalSessionSchema = z.strictObject({
  agent: agentSchema,
  nativeId: z.string(),
  title: z.string(),
  updatedAt: z.number().int(),
  accountId: z.string().optional(),
  accountName: z.string().optional(),
  live: z.boolean(),
  threadId: z.string().optional(),
});
const externalListParamsSchema = z.strictObject({ projectId: z.string() });
const externalListResultSchema = z.strictObject({
  sessions: z.array(externalSessionSchema),
  failed: z.array(agentSchema),
});
const threadImportParamsSchema = z.strictObject({
  projectId: z.string(),
  agent: agentSchema,
  nativeId: z.string(),
  accountId: z.string().optional(),
});
const threadImportResultSchema = z.strictObject({ thread: threadSchema });

// `POST /api/v2/pair` (C1a-1): a route of its own, not a `/call` method.
const pairParamsSchema = z.strictObject({ code: z.string(), name: z.string() });
const pairedDeviceSchema = z.strictObject({ id: z.string(), name: z.string() });
const pairResultSchema = z.strictObject({ device: pairedDeviceSchema });

const wireSamplesSchema = z.strictObject({
  agents: z.array(agentSchema),
  accessModes: z.array(accessModeSchema),
  threadStates: z.array(threadStateSchema),
  failureClasses: z.array(failureClassSchema),
  itemStatuses: z.array(itemStatusSchema),
  toolKinds: z.array(toolKindSchema),
  planStatuses: z.array(planStatusSchema),
  approvalChoices: z.array(approvalChoiceSchema),
  noticeLevels: z.array(noticeLevelSchema),
  messageStates: z.array(messageStateSchema),
  enforcers: z.array(enforcerSchema),
  appendFields: z.array(appendFieldSchema),
  failureFull: failureSchema,
  failureMinimal: failureSchema,
  project: projectSchema,
  threadFull: threadSchema,
  threadMinimal: threadSchema,
  fileDiff: fileDiffSchema,
  planEntry: planEntrySchema,
  approvalOption: approvalOptionSchema,
  turnUsageFull: turnUsageSchema,
  turnUsageMinimal: turnUsageSchema,
  itemKinds: z.array(itemKindSchema),
  items: z.array(itemSchema),
  turnOptionsFull: turnOptionsSchema,
  turnOptionsMinimal: turnOptionsSchema,
  messageFull: messageSchema,
  messageMinimal: messageSchema,
  attachment: attachmentSchema,
  accessOffer: accessOfferSchema,
  capabilities: capabilitiesSchema,
  modelVariant: modelVariantSchema,
  modelFull: modelSchema,
  modelMinimal: modelSchema,
  cursor: cursorSchema,
  ops: z.array(opSchema),
  envelopes: z.array(envelopeSchema),
  changes: changesSchema,
  changesSummary: changesSummarySchema,
  attachmentAdd: attachmentAddResultSchema,
  attachmentGet: attachmentGetResultSchema,
  externalList: externalListResultSchema,
  threadImport: threadImportResultSchema,
  limitsGet: limitsGetResultSchema,
  // B6a's samples; their schemas are declared with the B6a test below.
  search: z.lazy(() => searchResultSchema),
  threadOpenAround: z.lazy(() => threadOpenResultSchema),
  pair: pairResultSchema,
});

// Compile-time check: every Zod schema's inferred type and its `shared/sessions.ts` type
// must be mutually assignable in both directions.
type MutuallyAssignable<A, B> = [A] extends [B]
  ? [B] extends [A]
    ? true
    : never
  : never;

const typeParityChecks: [
  MutuallyAssignable<z.infer<typeof agentSchema>, Agent>,
  MutuallyAssignable<z.infer<typeof accessModeSchema>, AccessMode>,
  MutuallyAssignable<z.infer<typeof threadStateSchema>, ThreadState>,
  MutuallyAssignable<z.infer<typeof failureClassSchema>, FailureClass>,
  MutuallyAssignable<z.infer<typeof failureSchema>, Failure>,
  MutuallyAssignable<z.infer<typeof projectSchema>, Project>,
  MutuallyAssignable<z.infer<typeof threadSchema>, Thread>,
  MutuallyAssignable<z.infer<typeof itemStatusSchema>, ItemStatus>,
  MutuallyAssignable<z.infer<typeof toolKindSchema>, ToolKind>,
  MutuallyAssignable<z.infer<typeof fileDiffSchema>, FileDiff>,
  MutuallyAssignable<z.infer<typeof planStatusSchema>, PlanStatus>,
  MutuallyAssignable<z.infer<typeof planEntrySchema>, PlanEntry>,
  MutuallyAssignable<z.infer<typeof approvalChoiceSchema>, ApprovalChoice>,
  MutuallyAssignable<z.infer<typeof approvalOptionSchema>, ApprovalOption>,
  MutuallyAssignable<z.infer<typeof noticeLevelSchema>, NoticeLevel>,
  MutuallyAssignable<z.infer<typeof turnUsageSchema>, TurnUsage>,
  MutuallyAssignable<z.infer<typeof itemKindSchema>, ItemKind>,
  MutuallyAssignable<z.infer<typeof itemBaseSchema>, ItemBase>,
  MutuallyAssignable<z.infer<typeof itemSchema>, Item>,
  MutuallyAssignable<z.infer<typeof messageStateSchema>, MessageState>,
  MutuallyAssignable<z.infer<typeof turnOptionsSchema>, TurnOptions>,
  MutuallyAssignable<z.infer<typeof messageSchema>, Message>,
  MutuallyAssignable<z.infer<typeof attachmentSchema>, Attachment>,
  MutuallyAssignable<z.infer<typeof enforcerSchema>, Enforcer>,
  MutuallyAssignable<z.infer<typeof accessOfferSchema>, AccessOffer>,
  MutuallyAssignable<z.infer<typeof capabilitiesSchema>, Capabilities>,
  MutuallyAssignable<z.infer<typeof modelVariantSchema>, ModelVariant>,
  MutuallyAssignable<z.infer<typeof modelSchema>, Model>,
  MutuallyAssignable<z.infer<typeof cursorSchema>, Cursor>,
  MutuallyAssignable<z.infer<typeof appendFieldSchema>, AppendField>,
  MutuallyAssignable<z.infer<typeof opSchema>, Op>,
  MutuallyAssignable<z.infer<typeof envelopeBaseSchema>, EnvelopeBase>,
  MutuallyAssignable<z.infer<typeof envelopeSchema>, Envelope>,
  MutuallyAssignable<z.infer<typeof changeStatusSchema>, ChangeStatus>,
  MutuallyAssignable<z.infer<typeof changedFileSchema>, ChangedFile>,
  MutuallyAssignable<z.infer<typeof changesSchema>, Changes>,
  MutuallyAssignable<z.infer<typeof changesSummarySchema>, ChangesSummary>,
  MutuallyAssignable<z.infer<typeof limitSourceSchema>, LimitSource>,
  MutuallyAssignable<z.infer<typeof limitWindowSchema>, LimitWindow>,
  MutuallyAssignable<z.infer<typeof limitsSchema>, Limits>,
  MutuallyAssignable<
    z.infer<typeof limitsGetParamsSchema>,
    SessionsMethods["limits.get"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof limitsGetResultSchema>,
    SessionsMethods["limits.get"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentAddParamsSchema>,
    SessionsMethods["attachment.add"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentAddResultSchema>,
    SessionsMethods["attachment.add"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentGetParamsSchema>,
    SessionsMethods["attachment.get"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentGetResultSchema>,
    SessionsMethods["attachment.get"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentRemoveParamsSchema>,
    SessionsMethods["attachment.remove"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof attachmentRemoveResultSchema>,
    SessionsMethods["attachment.remove"]["result"]
  >,
  MutuallyAssignable<z.infer<typeof externalSessionSchema>, ExternalSession>,
  MutuallyAssignable<
    z.infer<typeof externalListParamsSchema>,
    SessionsMethods["external.list"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof externalListResultSchema>,
    SessionsMethods["external.list"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadImportParamsSchema>,
    SessionsMethods["thread.import"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadImportResultSchema>,
    SessionsMethods["thread.import"]["result"]
  >,
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
];

test("wire.json samples match every Zod schema and cover all variants", () => {
  assert.ok(typeParityChecks.every(Boolean));

  const fixtureUrl = new URL(
    "../crates/relay-agents/tests/fixtures/wire.json",
    import.meta.url,
  );
  const raw = JSON.parse(readFileSync(fixtureUrl, "utf8")) as unknown;
  const parsed = wireSamplesSchema.parse(raw);

  assert.equal(new Set(parsed.agents).size, 3);
  assert.equal(new Set(parsed.accessModes).size, 6);
  assert.equal(new Set(parsed.threadStates).size, 7);
  assert.equal(new Set(parsed.failureClasses).size, 7);
  assert.equal(new Set(parsed.itemStatuses).size, 4);
  assert.equal(new Set(parsed.toolKinds).size, 9);
  assert.equal(new Set(parsed.planStatuses).size, 3);
  assert.equal(new Set(parsed.approvalChoices).size, 3);
  assert.equal(new Set(parsed.noticeLevels).size, 3);
  assert.equal(new Set(parsed.messageStates).size, 6);
  assert.equal(new Set(parsed.enforcers).size, 5);
  assert.equal(new Set(parsed.appendFields).size, 2);

  assert.equal(new Set(parsed.itemKinds.map((k) => k.type)).size, 10);
  assert.equal(new Set(parsed.items.map((i) => i.type)).size, 10);
  assert.equal(new Set(parsed.ops.map((o) => o.op)).size, 11);
  assert.equal(new Set(parsed.envelopes.map((e) => e.op)).size, 11);
  // A thread kept from phones says so; the minimal thread leaves the flag out (C1a-2).
  assert.equal(parsed.threadFull.notForPhones, true);
  assert.equal("notForPhones" in parsed.threadMinimal, false);
  assert.deepEqual(
    parsed.ops.find((o) => o.op === "queue-remove"),
    {
      op: "queue-remove",
      threadId: parsed.messageFull.threadId,
      messageId: parsed.messageFull.id,
    },
  );
  // An operation without a payload is its tag alone.
  assert.deepEqual(
    parsed.ops.find((o) => o.op === "agents-changed"),
    { op: "agents-changed" },
  );
  assert.throws(() => opSchema.parse({ op: "agents-changed", agent: "codex" }));

  // None fields are omitted from JSON, not serialized as null.
  assert.equal("accountId" in parsed.threadMinimal, false);
  assert.equal("error" in parsed.threadMinimal, false);
  assert.equal("resetsAt" in parsed.failureMinimal, false);
  assert.deepEqual(parsed.turnUsageMinimal, {});

  // changes.get: every status appears; `oldPath` only on a renamed file; no counts on an
  // untracked file (never opened) or a binary one.
  const { changes } = parsed;
  assert.equal(new Set(changes.files.map((f) => f.status)).size, 5);
  for (const file of changes.files) {
    assert.equal("oldPath" in file, file.status === "renamed", file.path);
    if (file.status === "untracked") {
      assert.equal("added" in file, false);
      assert.equal("removed" in file, false);
    }
    assert.equal("added" in file, "removed" in file, file.path);
  }
  assert.ok(
    changes.files.some((f) => f.status !== "untracked" && !("added" in f)),
  );

  // The engine always sends the largest image an agent takes.
  assert.equal(typeof parsed.capabilities.imageMaxBytes, "number");
});

// The fixture carries the `attachment.add` and `attachment.get` answers and `imageMaxBytes`; these
// add the params and the refusals B2a.md gives.
test("attachment methods and the image limit match the shapes B2a gives", () => {
  const attachment = {
    id: "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
    threadId: "th-1",
    name: "screen.png",
    mime: "image/png",
    bytes: 48_213,
  };
  attachmentAddParamsSchema.parse({
    threadId: "th-1",
    name: "screen.png",
    data: "iVBORw0KGgo=",
  });
  attachmentAddResultSchema.parse({ attachment });
  attachmentGetParamsSchema.parse({ id: attachment.id });
  attachmentGetResultSchema.parse({ attachment, data: "iVBORw0KGgo=" });
  attachmentRemoveParamsSchema.parse({ id: attachment.id });
  attachmentRemoveResultSchema.parse({});
  assert.throws(() => attachmentGetResultSchema.parse({ attachment }));
  assert.throws(() =>
    attachmentAddParamsSchema.parse({ threadId: "th-1", data: "" }),
  );

  const capabilities = {
    agent: "claude",
    access: [{ mode: "ask", by: "prompts" }],
    images: true,
    imageMaxBytes: 5 * 1024 * 1024,
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: false,
    accounts: true,
  };
  capabilitiesSchema.parse(capabilities);
  capabilitiesSchema.parse({
    ...capabilities,
    images: false,
    imageMaxBytes: 0,
  });
  assert.throws(() =>
    capabilitiesSchema.parse({ ...capabilities, imageMaxBytes: -1 }),
  );
});

// The fixture has no answers for these until the engine's side of B4 lands; these follow B4a.md.
// Once `wire.json` carries them, they are parsed here as well.
test("external.list and thread.import match the shapes B4a gives", () => {
  const claude = {
    agent: "claude",
    nativeId: "5b0c3a44-1f0e-4d1e-9a1f-1c2d3e4f5a6b",
    title: "Tidy the release notes",
    updatedAt: 1_765_200_000_000,
    accountId: "acc-1",
    accountName: "Personal 2",
    live: false,
    threadId: "th-1",
  };
  const codex = {
    agent: "codex",
    nativeId: "019a2b3c-4d5e",
    title: "Fix the flaky test",
    updatedAt: 1_765_100_000_000,
    live: true,
  };
  externalListParamsSchema.parse({ projectId: "p-1" });
  externalListResultSchema.parse({
    sessions: [claude, codex],
    failed: ["antigravity"],
  });
  externalListResultSchema.parse({ sessions: [], failed: [] });
  assert.throws(() => externalListResultSchema.parse({ sessions: [claude] }));
  assert.throws(() =>
    externalSessionSchema.parse({ ...codex, live: undefined }),
  );
  assert.throws(() => externalSessionSchema.parse({ ...codex, agent: "x" }));

  threadImportParamsSchema.parse({
    projectId: "p-1",
    agent: "claude",
    nativeId: claude.nativeId,
    accountId: "acc-1",
  });
  threadImportParamsSchema.parse({
    projectId: "p-1",
    agent: "codex",
    nativeId: codex.nativeId,
  });
  threadImportResultSchema.parse({
    thread: {
      id: "th-2",
      projectId: "p-1",
      agent: "codex",
      nativeId: codex.nativeId,
      title: codex.title,
      access: "ask",
      state: "idle",
      unread: false,
      pinned: false,
      archived: false,
      turn: 0,
      createdAt: 1_765_200_000_000,
      updatedAt: 1_765_200_000_000,
    },
  });

  const raw = JSON.parse(
    readFileSync(
      new URL(
        "../crates/relay-agents/tests/fixtures/wire.json",
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;
  for (const [key, schema] of [
    ["externalList", externalListResultSchema],
    ["threadImport", threadImportResultSchema],
  ] as const) {
    if (key in raw) schema.parse(raw[key]);
  }
});

// The fixture has no samples for these until the engine's side of B5 lands; these follow B5a.md.
// Once `wire.json` carries them, they are parsed here as well.
test("limits.get and the limits-changed operation match the shapes B5a gives", () => {
  const claude = {
    agent: "claude",
    source: "account",
    accountId: "acc-1",
    name: "Personal 2",
    signedIn: true,
    windows: [
      {
        id: "five-hour",
        label: "5-hour",
        usedPercent: 62.5,
        resetsAt: 1_765_200_000_000,
      },
      { id: "weekly", label: "Weekly", usedPercent: 0 },
      {
        id: "seven_day_fable",
        label: "Fable",
        usedPercent: 88,
        model: "fable",
      },
    ],
    asOf: 1_765_190_000_000,
    stale: false,
  };
  // Before any turn ran: no windows and no time read.
  const codex = { agent: "codex", source: "cli", windows: [], stale: false };
  const antigravity = {
    agent: "antigravity",
    source: "cli",
    name: "Google AI Pro",
    windows: [{ id: "gemini-pro", label: "Gemini Pro", usedPercent: 100 }],
    asOf: 1_765_100_000_000,
    stale: true,
  };
  limitsGetParamsSchema.parse({});
  limitsGetParamsSchema.parse({ refresh: true });
  limitsGetResultSchema.parse({ limits: [claude, codex, antigravity] });
  limitsGetResultSchema.parse({ limits: [] });
  limitsSchema.parse({ ...claude, signedIn: false, windows: [] });
  // The last turn hit a limit: when, and when it renews if the failure named it.
  limitsSchema.parse({
    ...claude,
    hit: { at: 1_765_195_000_000, resetsAt: 1_765_200_000_000 },
  });
  limitsSchema.parse({ ...codex, hit: { at: 1_765_195_000_000 } });
  assert.throws(() => limitsSchema.parse({ ...codex, hit: {} }));
  assert.throws(() =>
    limitsSchema.parse({ ...codex, hit: { at: 1, window: "five-hour" } }),
  );
  assert.throws(() => limitsGetResultSchema.parse({}));
  assert.throws(() => limitsSchema.parse({ ...codex, stale: undefined }));
  assert.throws(() => limitsSchema.parse({ ...codex, source: "relay" }));
  assert.throws(() => limitsSchema.parse({ ...claude, signedIn: null }));
  assert.throws(() =>
    limitWindowSchema.parse({ id: "five-hour", usedPercent: 3 }),
  );

  const op = { op: "limits-changed", limits: antigravity };
  opSchema.parse(op);
  envelopeSchema.parse({ epoch: "e1", seq: 9, prev: 8, ...op });
  assert.throws(() => opSchema.parse({ op: "limits-changed" }));
  // An entry that is gone (G6b): `removed`, with the entry only named.
  const removed = {
    op: "limits-changed",
    limits: {
      agent: "claude",
      source: "account",
      accountId: "acc-1",
      windows: [],
      stale: false,
    },
    removed: true,
  };
  opSchema.parse(removed);
  envelopeSchema.parse({ epoch: "e1", seq: 10, prev: 9, ...removed });
  assert.throws(() => opSchema.parse({ ...removed, removed: false }));

  const raw = JSON.parse(
    readFileSync(
      new URL(
        "../crates/relay-agents/tests/fixtures/wire.json",
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;
  for (const [key, schema] of [
    ["limits", limitsSchema],
    ["limitsGet", limitsGetResultSchema],
  ] as const) {
    if (key in raw) schema.parse(raw[key]);
  }
});

// These follow B6a.md (`search`, `thread.focus`, `thread.open { around }`). `wire.json` carries
// `search` and `threadOpenAround` (`thread.focus` answers `{}`); they are parsed here as well.
const searchMessageSchema = z.strictObject({
  threadId: z.string(),
  itemId: z.string(),
  snippet: z.string(),
  at: z.number().int(),
});
const searchParamsSchema = z.strictObject({
  query: z.string(),
  limit: z.number().int().positive().optional(),
});
const searchResultSchema = z.strictObject({
  threads: z.array(z.string()),
  messages: z.array(searchMessageSchema),
});
const threadFocusParamsSchema = z.strictObject({
  id: z.string().nullable(),
});
const threadFocusResultSchema = z.strictObject({});
const threadOpenParamsSchema = z.strictObject({
  id: z.string(),
  before: z.number().int().optional(),
  after: z.number().int().optional(),
  around: z.string().optional(),
  limit: z.number().int().optional(),
});
const threadOpenResultSchema = z.strictObject({
  thread: threadSchema,
  items: z.array(itemSchema),
  queued: z.array(messageSchema),
  more: z.boolean(),
  moreAfter: z.boolean().optional(),
  cursor: cursorSchema,
});

const b6ParityChecks: [
  MutuallyAssignable<z.infer<typeof searchMessageSchema>, SearchMessage>,
  MutuallyAssignable<
    z.infer<typeof searchParamsSchema>,
    SessionsMethods["search"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof searchResultSchema>,
    SessionsMethods["search"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadFocusParamsSchema>,
    SessionsMethods["thread.focus"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadFocusResultSchema>,
    SessionsMethods["thread.focus"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadOpenParamsSchema>,
    SessionsMethods["thread.open"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadOpenResultSchema>,
    SessionsMethods["thread.open"]["result"]
  >,
] = [true, true, true, true, true, true, true];

test("search, thread.focus and thread.open around match the shapes B6a gives", () => {
  assert.ok(b6ParityChecks.every(Boolean));
  searchParamsSchema.parse({ query: "needle" });
  searchParamsSchema.parse({ query: "needle", limit: 20 });
  searchResultSchema.parse({
    threads: ["th-1"],
    messages: [
      {
        threadId: "th-2",
        itemId: "it-9",
        snippet: "…where is the needle? It was found…",
        at: 1_765_200_000_000,
      },
    ],
  });
  searchResultSchema.parse({ threads: [], messages: [] });
  assert.throws(() => searchResultSchema.parse({ threads: [] }));
  assert.throws(() =>
    searchMessageSchema.parse({
      threadId: "th-2",
      itemId: "it-9",
      snippet: "x",
    }),
  );

  threadFocusParamsSchema.parse({ id: "th-1" });
  threadFocusParamsSchema.parse({ id: null });
  assert.throws(() => threadFocusParamsSchema.parse({}));
  threadFocusResultSchema.parse({});

  threadOpenParamsSchema.parse({ id: "th-1", around: "it-9" });
  threadOpenParamsSchema.parse({ id: "th-1", after: 120 });
  const page = {
    thread: {
      id: "th-1",
      projectId: "p-1",
      agent: "codex",
      title: "Fix the flaky test",
      access: "ask",
      state: "idle",
      unread: false,
      pinned: false,
      archived: true,
      turn: 3,
      createdAt: 1_765_200_000_000,
      updatedAt: 1_765_200_000_000,
    },
    items: [],
    queued: [],
    more: true,
    cursor: { epoch: "e1", seq: 4 },
  };
  threadOpenResultSchema.parse(page);
  threadOpenResultSchema.parse({ ...page, moreAfter: true });

  const raw = JSON.parse(
    readFileSync(
      new URL(
        "../crates/relay-agents/tests/fixtures/wire.json",
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;
  for (const [key, schema] of [
    ["search", searchResultSchema],
    ["threadFocus", threadFocusParamsSchema],
    ["threadOpenAround", threadOpenResultSchema],
  ] as const) {
    if (key in raw) schema.parse(raw[key]);
  }
});

// These follow G6a.md: `thread.resume` confirms full access again for one waiting message, by id.
const threadResumeParamsSchema = z.strictObject({
  id: z.string(),
  full: z.boolean().optional(),
  messageId: z.string().optional(),
});
const threadResumeResultSchema = z.strictObject({});

const g6ParityChecks: [
  MutuallyAssignable<
    z.infer<typeof threadResumeParamsSchema>,
    SessionsMethods["thread.resume"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadResumeResultSchema>,
    SessionsMethods["thread.resume"]["result"]
  >,
] = [true, true];

test("thread.resume names the waiting message a full access confirmation is for", () => {
  assert.ok(g6ParityChecks.every(Boolean));
  threadResumeParamsSchema.parse({ id: "th-1" });
  threadResumeParamsSchema.parse({ id: "th-1", full: true, messageId: "m-9" });
  assert.throws(() => threadResumeParamsSchema.parse({ full: true }));
  assert.throws(() =>
    threadResumeParamsSchema.parse({ id: "th-1", full: true, message: "m-9" }),
  );
  threadResumeResultSchema.parse({});
});

const pairParityChecks: [
  MutuallyAssignable<z.infer<typeof pairParamsSchema>, PairParams>,
  MutuallyAssignable<z.infer<typeof pairedDeviceSchema>, PairedDevice>,
  MutuallyAssignable<z.infer<typeof pairResultSchema>, PairAnswer>,
] = [true, true, true];

test("POST /api/v2/pair takes a code and a name and answers the device alone", () => {
  assert.ok(pairParityChecks.every(Boolean));
  pairParamsSchema.parse({ code: "0123456789abcdef0123", name: "iPhone" });
  assert.throws(() => pairParamsSchema.parse({ code: "0123456789abcdef0123" }));
  assert.throws(() =>
    pairParamsSchema.parse({ code: "c", name: "n", device: "x" }),
  );
  const raw = JSON.parse(
    readFileSync(
      new URL(
        "../crates/relay-agents/tests/fixtures/wire.json",
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;
  const pair = pairResultSchema.parse(raw.pair);
  assert.deepEqual(Object.keys(pair.device), ["id", "name"]);
  // The cookie never travels in the body.
  assert.throws(() =>
    pairResultSchema.parse({ device: { id: "a", name: "b" }, cookie: "x" }),
  );
});

// These follow R4a-1: a thread's commands left running, and continuing once a usage limit renews.
const threadContinueAtParamsSchema = z.strictObject({
  id: z.string(),
  full: z.boolean().optional(),
  messageId: z.string().optional(),
});
const threadIdParamsSchema = z.strictObject({ id: z.string() });
const threadAnswerSchema = z.strictObject({ thread: threadSchema });
const emptyResultSchema = z.strictObject({});

const r4aParityChecks: [
  MutuallyAssignable<
    z.infer<typeof threadContinueAtParamsSchema>,
    SessionsMethods["thread.continueAt"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadAnswerSchema>,
    SessionsMethods["thread.continueAt"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadIdParamsSchema>,
    SessionsMethods["thread.continueCancel"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadAnswerSchema>,
    SessionsMethods["thread.continueCancel"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadIdParamsSchema>,
    SessionsMethods["thread.stopCommands"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof emptyResultSchema>,
    SessionsMethods["thread.stopCommands"]["result"]
  >,
] = [true, true, true, true, true, true];

test("a thread carries its commands left running and when it continues, only when there are any", () => {
  assert.ok(r4aParityChecks.every(Boolean));
  const raw = JSON.parse(
    readFileSync(
      new URL(
        "../crates/relay-agents/tests/fixtures/wire.json",
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;
  const full = threadSchema.parse(raw.threadFull);
  assert.equal(full.backgroundCommands, 2);
  assert.equal(full.continueAt, 1_750_000_020_000);
  // Left out when 0 and when nothing is scheduled, never sent as 0 or null.
  const minimal = threadSchema.parse(raw.threadMinimal);
  assert.equal("backgroundCommands" in minimal, false);
  assert.equal("continueAt" in minimal, false);
  assert.throws(() =>
    threadSchema.parse({ ...minimal, backgroundCommands: 0 }),
  );
  assert.throws(() => threadSchema.parse({ ...minimal, continueAt: null }));

  threadContinueAtParamsSchema.parse({ id: "th-1" });
  threadContinueAtParamsSchema.parse({
    id: "th-1",
    full: true,
    messageId: "m-9",
  });
  assert.throws(() =>
    threadContinueAtParamsSchema.parse({ id: "th-1", at: 1 }),
  );
  threadIdParamsSchema.parse({ id: "th-1" });
  assert.throws(() => threadIdParamsSchema.parse({ id: "th-1", full: true }));
  threadAnswerSchema.parse({ thread: full });
  emptyResultSchema.parse({});
});

// These follow the R4f contract: a session's working copy. The fixture has no samples of them
// until the engine's side lands; once `wire.json` carries a thread with a working copy, it is
// parsed by `threadSchema` above.
const worktreeBaseSchema = z.strictObject({
  commit: z.string(),
  short: z.string(),
  subject: z.string(),
  branch: z.string().optional(),
  folder: z.string(),
});
const worktreeInspectionSchema = z.strictObject({
  path: z.string(),
  branch: z.string(),
  base: z.string(),
  exists: z.boolean(),
  changed: z.number().int().nonnegative(),
  files: z.array(z.string()).max(20),
  // RGB contract §1: what else goes with the copy.
  changedMore: z.literal(true).optional(),
  ignored: z.number().int().nonnegative(),
  ignoredMore: z.literal(true).optional(),
  lostCommits: z.number().int().nonnegative().max(1000),
  keepsBranch: z.boolean(),
  fingerprint: z.string(),
});
const worktreeBaseParamsSchema = z.strictObject({ projectId: z.string() });
const worktreeBaseResultSchema = z.strictObject({ base: worktreeBaseSchema });
const worktreeInspectParamsSchema = z.strictObject({ threadId: z.string() });
const worktreeInspectResultSchema = z.strictObject({
  worktree: worktreeInspectionSchema,
});
const worktreeRemoveParamsSchema = z.strictObject({
  threadId: z.string(),
  fingerprint: z.string(),
});
const threadCreateParamsSchema = z.strictObject({
  projectId: z.string(),
  agent: agentSchema,
  accountId: z.string().optional(),
  accountName: z.string().optional(),
  model: z.string().optional(),
  effort: z.string().optional(),
  access: accessModeSchema,
  title: z.string().optional(),
  worktree: z
    .strictObject({ base: z.string(), name: z.string().optional() })
    .optional(),
});

const r4fParityChecks: [
  MutuallyAssignable<z.infer<typeof threadWorktreeSchema>, ThreadWorktree>,
  MutuallyAssignable<z.infer<typeof worktreeBaseSchema>, WorktreeBase>,
  MutuallyAssignable<
    z.infer<typeof worktreeInspectionSchema>,
    WorktreeInspection
  >,
  MutuallyAssignable<
    z.infer<typeof worktreeBaseParamsSchema>,
    SessionsMethods["worktree.base"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof worktreeBaseResultSchema>,
    SessionsMethods["worktree.base"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof worktreeInspectParamsSchema>,
    SessionsMethods["worktree.inspect"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof worktreeInspectResultSchema>,
    SessionsMethods["worktree.inspect"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof worktreeRemoveParamsSchema>,
    SessionsMethods["worktree.remove"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadAnswerSchema>,
    SessionsMethods["worktree.remove"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadCreateParamsSchema>,
    SessionsMethods["thread.create"]["params"]
  >,
] = [true, true, true, true, true, true, true, true, true, true];

test("a thread's working copy and the three worktree methods match the R4f contract", () => {
  assert.ok(r4fParityChecks.every(Boolean));
  const thread = {
    id: "th-1",
    projectId: "p-1",
    agent: "codex",
    title: "Split the reducer",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: 1_765_200_000_000,
    updatedAt: 1_765_200_000_000,
    worktree: {
      path: "/Users/demo/Relay Worktrees/relay/split-the-reducer",
      branch: "relay/split-the-reducer",
      base: "4f9c2e1a7b3d5e8f0a1c2b3d4e5f6a7b8c9d0e1f",
    },
  };
  threadSchema.parse(thread);
  const removed = threadSchema.parse({
    ...thread,
    worktree: { ...thread.worktree, removed: true },
  });
  // `removed` is sent only when true.
  assert.throws(() =>
    threadSchema.parse({
      ...thread,
      worktree: { ...thread.worktree, removed: false },
    }),
  );
  assert.throws(() =>
    threadSchema.parse({ ...thread, worktree: { path: "/x", branch: "b" } }),
  );

  worktreeBaseParamsSchema.parse({ projectId: "p-1" });
  const base = {
    commit: thread.worktree.base,
    short: "4f9c2e1",
    subject: "Show the limits of every account in one row",
    branch: "main",
    folder: "/Users/demo/Relay Worktrees/relay",
  };
  worktreeBaseResultSchema.parse({ base });
  // A detached HEAD: no branch.
  const { branch: _branch, ...detached } = base;
  worktreeBaseResultSchema.parse({ base: detached });
  assert.throws(() => worktreeBaseSchema.parse({ ...base, folder: undefined }));

  worktreeInspectParamsSchema.parse({ threadId: "th-1" });
  worktreeInspectResultSchema.parse({
    worktree: {
      path: thread.worktree.path,
      branch: thread.worktree.branch,
      base: thread.worktree.base,
      exists: true,
      changed: 3,
      files: ["src/a.ts", "src/b.ts", "notes.md"],
      ignored: 4,
      lostCommits: 0,
      keepsBranch: true,
      fingerprint: "f-1",
    },
  });
  // A cut listing, ignored entries past the count, and commits on no branch.
  worktreeInspectResultSchema.parse({
    worktree: {
      path: thread.worktree.path,
      branch: thread.worktree.branch,
      base: thread.worktree.base,
      exists: true,
      changed: 5000,
      files: ["src/a.ts"],
      changedMore: true,
      ignored: 1000,
      ignoredMore: true,
      lostCommits: 2,
      keepsBranch: true,
      fingerprint: "f-2",
    },
  });
  const clean = {
    path: "/x",
    branch: "relay/x",
    base: "abc",
    exists: true,
    changed: 0,
    files: [],
    ignored: 0,
    lostCommits: 0,
    keepsBranch: false,
    fingerprint: "f",
  };
  worktreeInspectionSchema.parse(clean);
  // The flags are sent only when true, and the counts are always there.
  assert.throws(() =>
    worktreeInspectionSchema.parse({ ...clean, changedMore: false }),
  );
  assert.throws(() =>
    worktreeInspectionSchema.parse({ ...clean, ignoredMore: false }),
  );
  const { ignored: _ignored, ...noIgnored } = clean;
  assert.throws(() => worktreeInspectionSchema.parse(noIgnored));
  const { lostCommits: _lost, ...noLost } = clean;
  assert.throws(() => worktreeInspectionSchema.parse(noLost));
  assert.throws(() =>
    worktreeInspectionSchema.parse({
      path: "/x",
      branch: "relay/x",
      base: "abc",
      exists: false,
      changed: 0,
      files: Array.from({ length: 21 }, (_, i) => `f${i}`),
      ignored: 0,
      lostCommits: 0,
      keepsBranch: false,
      fingerprint: "f",
    }),
  );

  worktreeRemoveParamsSchema.parse({ threadId: "th-1", fingerprint: "f-1" });
  assert.throws(() => worktreeRemoveParamsSchema.parse({ threadId: "th-1" }));
  threadAnswerSchema.parse({ thread: removed });

  threadCreateParamsSchema.parse({
    projectId: "p-1",
    agent: "codex",
    access: "edit",
    worktree: { base: base.commit, name: "split-the-reducer" },
  });
  threadCreateParamsSchema.parse({
    projectId: "p-1",
    agent: "codex",
    access: "edit",
    worktree: { base: base.commit },
  });
  assert.throws(() =>
    threadCreateParamsSchema.parse({
      projectId: "p-1",
      agent: "codex",
      access: "edit",
      worktree: { name: "x" },
    }),
  );
});

// These follow the R4g contract: undoing turns in a working copy. Like R4f's, the fixture has no
// samples of them until the engine's side lands.
const restorePathSchema = z.strictObject({
  path: z.string(),
  change: z.enum(["back", "changed", "gone"]),
  outside: z.literal(true).optional(),
});
const restorePreviewSchema = z.strictObject({
  turn: z.number().int().positive().optional(),
  paths: z.array(restorePathSchema).max(500),
  more: z.number().int().nonnegative(),
  staged: z.boolean(),
  laterTurns: z.number().int().nonnegative(),
  fingerprint: z.string(),
});
const restorePreviewParamsSchema = z.strictObject({
  threadId: z.string(),
  turn: z.number().int().positive().optional(),
});
const restorePreviewResultSchema = z.strictObject({
  preview: restorePreviewSchema,
});
const restoreApplyParamsSchema = z.strictObject({
  threadId: z.string(),
  turn: z.number().int().positive().optional(),
  fingerprint: z.string(),
});

const r4gParityChecks: [
  MutuallyAssignable<z.infer<typeof threadRestoreSchema>, ThreadRestore>,
  MutuallyAssignable<z.infer<typeof restorePathSchema>, RestorePath>,
  MutuallyAssignable<z.infer<typeof restorePreviewSchema>, RestorePreview>,
  MutuallyAssignable<
    z.infer<typeof restorePreviewParamsSchema>,
    SessionsMethods["restore.preview"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof restorePreviewResultSchema>,
    SessionsMethods["restore.preview"]["result"]
  >,
  MutuallyAssignable<
    z.infer<typeof restoreApplyParamsSchema>,
    SessionsMethods["restore.apply"]["params"]
  >,
  MutuallyAssignable<
    z.infer<typeof threadAnswerSchema>,
    SessionsMethods["restore.apply"]["result"]
  >,
] = [true, true, true, true, true, true, true];

test("a thread's last restore and the two restore methods match the R4g contract", () => {
  assert.ok(r4gParityChecks.every(Boolean));
  const thread = {
    id: "th-1",
    projectId: "p-1",
    agent: "codex",
    title: "Split the reducer",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 3,
    createdAt: 1_765_200_000_000,
    updatedAt: 1_765_200_000_000,
    worktree: {
      path: "/Users/demo/Relay Worktrees/relay/split-the-reducer",
      branch: "relay/split-the-reducer",
      base: "4f9c2e1a7b3d5e8f0a1c2b3d4e5f6a7b8c9d0e1f",
    },
  };
  // Absent when there is nothing to undo; `{ turn, at }` while there is.
  threadSchema.parse(thread);
  const restored = threadSchema.parse({
    ...thread,
    restore: { turn: 2, at: 1_765_200_060_000 },
  });
  // A restore that stopped part way (T7) says so; `partial` is sent only when true.
  threadSchema.parse({
    ...thread,
    restore: { turn: 2, at: 1_765_200_060_000, partial: true },
  });
  assert.throws(() =>
    threadSchema.parse({
      ...thread,
      restore: { turn: 2, at: 1, partial: false },
    }),
  );
  assert.throws(() => threadSchema.parse({ ...thread, restore: { turn: 2 } }));
  assert.throws(() =>
    threadSchema.parse({ ...thread, restore: { turn: 2, at: 1, by: "x" } }),
  );

  restorePreviewParamsSchema.parse({ threadId: "th-1", turn: 2 });
  // The undo: no turn.
  restorePreviewParamsSchema.parse({ threadId: "th-1" });
  const preview = {
    turn: 2,
    paths: [
      { path: "src/cart/selectors.ts", change: "gone" },
      { path: "src/cart/totals.ts", change: "back" },
      { path: "README.md", change: "changed", outside: true },
    ],
    more: 0,
    staged: true,
    laterTurns: 1,
    fingerprint: "f-1",
  };
  restorePreviewResultSchema.parse({ preview });
  const { turn: _turn, ...undo } = preview;
  restorePreviewResultSchema.parse({
    preview: { ...undo, laterTurns: 0, staged: false },
  });
  // `outside` is sent only when true; the change is one of three.
  assert.throws(() =>
    restorePathSchema.parse({ path: "a", change: "changed", outside: false }),
  );
  assert.throws(() =>
    restorePathSchema.parse({ path: "a", change: "renamed" }),
  );
  assert.throws(() =>
    restorePreviewSchema.parse({
      ...preview,
      paths: Array.from({ length: 501 }, (_, i) => ({
        path: `f${i}`,
        change: "changed",
      })),
    }),
  );

  restoreApplyParamsSchema.parse({
    threadId: "th-1",
    turn: 2,
    fingerprint: "f-1",
  });
  restoreApplyParamsSchema.parse({ threadId: "th-1", fingerprint: "f-2" });
  assert.throws(() =>
    restoreApplyParamsSchema.parse({ threadId: "th-1", turn: 2 }),
  );
  threadAnswerSchema.parse({ thread: restored });
});
