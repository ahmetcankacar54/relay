import type { ReactNode } from "react";
import { Check, CircleAlert } from "lucide-react";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { InfoTip } from "@/components/PageSection";
import { cn } from "@/lib/utils";

/** Card heading with a one-line description. */
export function SectionHeading({
  title,
  description,
  icon,
  aside,
  id,
}: {
  title: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  aside?: ReactNode;
  id?: string;
}) {
  return (
    <div className="mb-1 flex items-start justify-between gap-3">
      <div className="min-w-0">
        <h3
          id={id}
          className="flex items-center gap-2 font-display text-sm font-semibold"
        >
          {icon}
          {title}
        </h3>
        {description && (
          <p className="mt-0.5 text-xs text-muted-foreground">
            {description}
          </p>
        )}
      </div>
      {aside}
    </div>
  );
}

/**
 * Rows of settings under their name, a hairline between them and no box around them. A section's
 * first group has the name the list of sections shows beside it: `nameless` leaves that name to
 * screen readers. A `note` says once what is true of every row; `info` explains behind an ⓘ.
 */
export function SettingGroup({
  title,
  id,
  nameless,
  note,
  info,
  children,
}: {
  title: ReactNode;
  id: string;
  nameless?: boolean;
  note?: ReactNode;
  info?: ReactNode;
  children: ReactNode;
}) {
  return (
    // One column that may be narrower than what is in it: a path is cut there, the page never widens.
    <section aria-labelledby={id} data-slot="setting-group" className="grid grid-cols-[minmax(0,1fr)] gap-1">
      <div className={nameless ? "contents" : "flex items-center gap-1.5"}>
        <h2 id={id} className={nameless ? "sr-only" : "text-sm font-semibold"}>
          {title}
        </h2>
        {info && <InfoTip>{info}</InfoTip>}
      </div>
      {note && <Note className={cn("mb-1", nameless && "mt-2")}>{note}</Note>}
      <div>{children}</div>
    </section>
  );
}

/** Label and description on the left, a control on the right. */
export function SettingRow({
  label,
  htmlFor,
  description,
  children,
}: {
  label: ReactNode;
  htmlFor?: string;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    // The controls wrap under the label when both do not fit (a long language, a narrow window), instead
    // of pushing the page wider than the window.
    <div className="flex min-h-10 flex-wrap items-center justify-between gap-x-4 gap-y-2 border-t border-border py-2 first:border-t-0">
      <div className="min-w-0 flex-1 basis-56">
        <label htmlFor={htmlFor} className="text-sm">
          {label}
        </label>
        {description && (
          <p className="mt-0.5 text-xs text-muted-foreground">
            {description}
          </p>
        )}
      </div>
      <div className="ms-auto flex min-w-0 max-w-full shrink-0 justify-end">{children}</div>
    </div>
  );
}

/** A system row's value: a check when it is in place, a mark when it is not. */
export function SettingStatus({
  ok,
  children,
}: {
  ok: boolean;
  children: string;
}) {
  const Icon = ok ? Check : CircleAlert;
  return (
    <span className="flex items-center gap-1.5 text-sm text-muted-foreground">
      <Icon
        aria-hidden="true"
        className={ok ? "size-4 text-ok" : "size-4 text-warn"}
      />
      {children}
    </span>
  );
}

export function Note({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <p className={cn("text-xs text-muted-foreground", className)}>
      {children}
    </p>
  );
}

/**
 * Shadcn select that always shows the current label (also in static markup), as wide as that label;
 * it stands at the end of its row, so its choices end where it ends.
 */
export function OptionSelect<V extends string>({
  id,
  value,
  options,
  onChange,
  disabled,
  size = "sm",
  className,
}: {
  id?: string;
  value: V;
  /** An `indent`ed option belongs to the one above it that is not. */
  options: { value: V; label: string; disabled?: boolean; indent?: boolean }[];
  onChange: (value: V) => void;
  disabled?: boolean;
  /** "default" beside a form's fields, which are as tall. */
  size?: "sm" | "default";
  className?: string;
}) {
  const current = options.find((o) => o.value === value);
  return (
    <Select
      value={value}
      disabled={disabled}
      onValueChange={(v) => onChange(v as V)}
    >
      <SelectTrigger id={id} size={size} className={cn("max-w-full", className)}>
        <SelectValue>{current?.label}</SelectValue>
      </SelectTrigger>
      <SelectContent align="end">
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value} disabled={o.disabled} className={o.indent ? "ps-5" : undefined}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
