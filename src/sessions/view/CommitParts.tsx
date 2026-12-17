// The commit dialog's parts (R4h): the warnings, the files with their boxes, and what goes in.
// File names and diff lines are untrusted text and are drawn as text nodes only.

import { useId, useMemo } from "react";
import { TriangleAlert } from "lucide-react";
import type { CommitFile, CommitPreview } from "../../../shared/sessions";
import { type MessageId, type T } from "@/data/i18n";
import { allBox, boxAction, type CommitBox } from "../lib/commit";
import { parseUnifiedDiff } from "../lib/diff";
import { FileBlock, PathLabel, useBlocks } from "./ChangesFiles";
import { DiffCounts, parsedRows } from "./DiffBlock";

const STAGED_WORD: Record<NonNullable<CommitFile["staged"]>, MessageId> = {
  added: "sessions.commit.changeAdded",
  modified: "sessions.commit.changeModified",
  deleted: "sessions.commit.changeDeleted",
  renamed: "sessions.commit.changeRenamed",
};

const UNSTAGED_WORD: Record<NonNullable<CommitFile["unstaged"]>, MessageId> = {
  modified: "sessions.commit.changeModified",
  deleted: "sessions.commit.changeDeleted",
  untracked: "sessions.commit.changeUntracked",
};

/** The dialog's warnings, each only when it applies. */
export function CommitWarnings({
  preview,
  liveCopy,
  t,
}: {
  preview: CommitPreview;
  liveCopy: boolean;
  t: T;
}) {
  const warnings: Array<{ slot: string; text: string }> = [];
  if (preview.branch !== undefined && preview.defaultBranch) {
    warnings.push({
      slot: "commit-default-branch",
      text: t("sessions.commit.defaultBranch", { branch: preview.branch }),
    });
  }
  if (preview.branch === undefined) {
    warnings.push({
      slot: "commit-detached",
      text: t("sessions.commit.detached"),
    });
  }
  if (liveCopy) {
    warnings.push({
      slot: "commit-live-copy",
      text: t("sessions.commit.liveCopy", {
        action: t("sessions.restore.confirm"),
      }),
    });
  }
  if (warnings.length === 0) return null;
  return (
    <ul data-slot="commit-warnings" className="flex flex-col gap-1.5">
      {warnings.map((warning) => (
        <li
          key={warning.slot}
          data-slot={warning.slot}
          className="flex min-w-0 items-start gap-2 rounded-sm border border-warn/40 bg-warn/10 px-2.5 py-1.5 text-xs text-foreground"
        >
          <TriangleAlert
            aria-hidden="true"
            className="mt-px size-3.5 shrink-0 text-warn-foreground"
          />
          <span className="min-w-0 break-words">{warning.text}</span>
        </li>
      ))}
    </ul>
  );
}

/** A box that can be checked, mixed or empty; a mixed one is a native checkbox's indeterminate. */
function Box({
  id,
  box,
  disabled,
  label,
  describedBy,
  slot,
  onToggle,
  boxRef,
}: {
  id?: string;
  box: CommitBox;
  disabled: boolean;
  label?: string;
  describedBy?: string;
  slot: string;
  onToggle: () => void;
  boxRef?: (element: HTMLInputElement | null) => void;
}) {
  return (
    <input
      type="checkbox"
      id={id}
      data-slot={slot}
      data-box={box}
      ref={(element) => {
        if (element) element.indeterminate = box === "mixed";
        boxRef?.(element);
      }}
      checked={box === "checked"}
      disabled={disabled}
      aria-label={label}
      aria-describedby={describedBy}
      onChange={onToggle}
      className="mt-0.5 size-4 shrink-0 accent-primary disabled:cursor-not-allowed"
    />
  );
}

/** What each side of a file holds, in words: "staged: modified · not staged: modified". */
function sidesText(file: CommitFile, t: T): string {
  const parts: string[] = [];
  if (file.staged !== undefined) {
    const change =
      file.staged === "renamed"
        ? t(STAGED_WORD.renamed, { path: file.oldPath ?? "" })
        : t(STAGED_WORD[file.staged]);
    parts.push(t("sessions.commit.staged", { change }));
  }
  if (file.unstaged !== undefined) {
    parts.push(
      t("sessions.commit.unstaged", {
        change: t(UNSTAGED_WORD[file.unstaged]),
      }),
    );
  }
  return parts.join(" · ");
}

function FileRow({
  file,
  busy,
  onToggle,
  boxRef,
  t,
}: {
  file: CommitFile;
  busy: boolean;
  onToggle: (file: CommitFile) => void;
  boxRef?: (element: HTMLInputElement | null) => void;
  t: T;
}) {
  const id = useId();
  const action = boxAction(file);
  const note =
    action.why === "secret"
      ? t("sessions.commit.secret")
      : action.why === "filtered"
        ? t("sessions.commit.filtered")
        : undefined;
  return (
    <li
      data-slot="commit-file"
      data-path={file.path}
      data-secret={file.secret ? "true" : undefined}
      data-filtered={file.filtered ? "true" : undefined}
      className="flex min-w-0 items-start gap-2 px-2 py-1.5"
    >
      <Box
        box={action.box}
        slot="commit-box"
        disabled={busy || action.next === undefined}
        describedBy={`${id}-sides${note ? ` ${id}-note` : ""}`}
        onToggle={() => onToggle(file)}
        boxRef={boxRef}
        label={file.path}
      />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5 text-xs">
        <div className="flex min-w-0 items-center gap-2">
          <PathLabel
            path={file.path}
            tooltip={
              file.oldPath
                ? `${file.path} · ${t("sessions.changes.renamedFrom", { path: file.oldPath })}`
                : file.path
            }
          />
          {file.added !== undefined && file.removed !== undefined ? (
            <DiffCounts
              added={file.added}
              removed={file.removed}
              minus="−"
              label={t("sessions.changes.lineCounts", {
                added: file.added,
                removed: file.removed,
              })}
            />
          ) : file.staged !== undefined ? (
            <span className="shrink-0 text-2xs text-muted-foreground">
              {t("sessions.changes.binary")}
            </span>
          ) : null}
        </div>
        <p
          id={`${id}-sides`}
          data-slot="commit-sides"
          className="min-w-0 text-2xs break-words text-muted-foreground"
        >
          {sidesText(file, t)}
        </p>
        {note && (
          <p
            id={`${id}-note`}
            data-slot={
              action.why === "secret" ? "commit-secret" : "commit-filtered"
            }
            className="min-w-0 text-2xs break-words text-warn-foreground"
          >
            {note}
          </p>
        )}
      </div>
    </li>
  );
}

/** The box above the list and one row per file. */
export function CommitFiles({
  files,
  busy,
  onToggle,
  onToggleAll,
  firstBoxRef,
  t,
}: {
  files: readonly CommitFile[];
  busy: boolean;
  onToggle: (file: CommitFile) => void;
  onToggleAll: (click: { paths: string[]; staged: boolean }) => void;
  firstBoxRef: (element: HTMLInputElement | null) => void;
  t: T;
}) {
  const all = allBox(files);
  const allId = useId();
  const click = all.click;
  return (
    <div
      data-slot="commit-files"
      className="min-w-0 rounded-sm border border-border"
    >
      <div className="flex min-w-0 items-center gap-2 border-b border-border bg-muted/60 px-2 py-1.5 text-xs font-medium">
        <Box
          id={allId}
          box={all.box}
          slot="commit-all"
          disabled={busy || click === undefined}
          onToggle={() => click && onToggleAll(click)}
        />
        <label htmlFor={allId} className="min-w-0 flex-1 truncate">
          {t("sessions.commit.allFiles")}
        </label>
      </div>
      <ul
        aria-label={t("sessions.commit.files")}
        data-slot="commit-list"
        className="flex min-w-0 flex-col divide-y divide-border"
      >
        {files.map((file, index) => (
          <FileRow
            // One path can be listed twice: a row is its place in the list.
            key={`${index}:${file.path}`}
            file={file}
            busy={busy}
            onToggle={onToggle}
            boxRef={index === 0 ? firstBoxRef : undefined}
            t={t}
          />
        ))}
      </ul>
    </div>
  );
}

/** What goes in: the staged diff, one folded block per file, as Changes shows diffs. */
export function StagedDiff({ preview, t }: { preview: CommitPreview; t: T }) {
  const parsed = useMemo(
    () =>
      parseUnifiedDiff(preview.diff).filter((file) => file.lines.length > 0),
    [preview.diff],
  );
  const blocks = useBlocks(0);
  const staged = preview.files.some((file) => file.staged !== undefined);
  return (
    <section data-slot="commit-diff" className="flex min-w-0 flex-col gap-2">
      <h3 className="text-xs font-semibold text-muted-foreground">
        {t("sessions.commit.whatGoesIn")}
      </h3>
      {!staged ? (
        <p
          data-slot="commit-none-staged"
          className="text-xs text-muted-foreground"
        >
          {t("sessions.engine.commitNothingStaged")}
        </p>
      ) : (
        parsed.map((file, index) => {
          const path = file.newPath ?? file.oldPath ?? "";
          const key = `${index}:${path}`;
          return (
            <FileBlock
              key={key}
              path={path}
              counts={
                <DiffCounts
                  added={file.added}
                  removed={file.removed}
                  minus="−"
                  label={t("sessions.changes.lineCounts", {
                    added: file.added,
                    removed: file.removed,
                  })}
                />
              }
              rows={parsedRows(file)}
              open={blocks.isOpen(key, index)}
              onOpenChange={(open) => blocks.setOpen(key, open)}
              triggerRef={blocks.triggerRef(key)}
              full={blocks.isFull(key)}
              onShowAll={() => blocks.showAll(key)}
            />
          );
        })
      )}
      {preview.diffCut && (
        <p
          data-slot="commit-diff-cut"
          className="text-xs text-muted-foreground"
        >
          {t("sessions.commit.diffCut")}
        </p>
      )}
    </section>
  );
}

/** The hooks git would run on commit, which Relay does not run. */
export function CommitHooks({ hooks, t }: { hooks: readonly string[]; t: T }) {
  if (hooks.length === 0) return null;
  return (
    <p
      data-slot="commit-hooks"
      className="text-xs break-words text-muted-foreground"
    >
      {t("sessions.commit.hooks", { names: hooks.join(", ") })}
    </p>
  );
}
