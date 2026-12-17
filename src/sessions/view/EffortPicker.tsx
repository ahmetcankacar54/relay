import { useState } from "react";
import { ChevronDown } from "lucide-react";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { useI18n } from "@/data/i18n";
import { effortLabel } from "./labels";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

const DEFAULT_EFFORT_VALUE = "__default__";

export interface EffortPickerContentProps {
  efforts: readonly string[];
  value?: string;
  onSelect: (effort: string | undefined) => void;
}

export function EffortPickerContent({
  efforts,
  value,
  onSelect,
}: EffortPickerContentProps) {
  const { t } = useI18n();
  return (
    <div data-slot="effort-picker-content" className="p-3">
      <ToggleGroup
        type="single"
        variant="outline"
        size="sm"
        aria-label={t("sessions.effort")}
        value={value ?? DEFAULT_EFFORT_VALUE}
        onValueChange={(next) => {
          if (!next) return;
          onSelect(next === DEFAULT_EFFORT_VALUE ? undefined : next);
        }}
        className="w-full flex-wrap justify-start"
      >
        <ToggleGroupItem
          value={DEFAULT_EFFORT_VALUE}
          data-slot="effort-option"
          data-effort="__default__"
        >
          {t("sessions.default")}
        </ToggleGroupItem>
        {efforts.map((effort) => (
          <ToggleGroupItem
            key={effort}
            value={effort}
            data-slot="effort-option"
            data-effort={effort}
          >
            {effortLabel(effort, t)}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
    </div>
  );
}

export interface EffortPickerProps {
  efforts: readonly string[];
  value?: string;
  isNarrow: boolean;
  disabled?: boolean;
  onSelect: (effort: string | undefined) => void;
}

export function EffortPicker({
  efforts,
  value,
  isNarrow,
  disabled = false,
  onSelect,
}: EffortPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);

  if (efforts.length === 0) return null;

  const display =
    value !== undefined ? effortLabel(value, t) : t("sessions.default");

  const trigger = (
    <button
      type="button"
      disabled={disabled}
      data-slot="effort-chip"
      className={pickerChipClass}
    >
      {/* In a chips row too narrow for every chip whole, only the value is drawn; the label
          stays in the chip's name. */}
      <span
        data-slot="effort-chip-label"
        className="text-muted-foreground group-data-[compact]/chips:sr-only"
      >
        {t("sessions.effort")}
      </span>{" "}
      <span className="truncate">{display}</span>
      <ChevronDown
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground"
      />
    </button>
  );

  return (
    <PickerSurface
      open={open}
      onOpenChange={setOpen}
      isNarrow={isNarrow}
      title={t("sessions.effort")}
      appliesNote={t("sessions.appliesNextMessage")}
      slot="effort-picker"
      trigger={trigger}
      popoverClassName="w-auto max-w-[calc(100vw-2rem)]"
    >
      <EffortPickerContent
        efforts={efforts}
        value={value}
        onSelect={(effort) => {
          onSelect(effort);
          setOpen(false);
        }}
      />
    </PickerSurface>
  );
}
