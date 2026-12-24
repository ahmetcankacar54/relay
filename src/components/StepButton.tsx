import type { MouseEvent } from "react";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";

/**
 * The one step on an account's line: a word or two, cut short where the column is narrower than the
 * language, with the whole action in the title. Its name for assistive technology holds the words on
 * it, so it can be pressed by saying them ("Save sign-in").
 */
export function StepButton({
  words,
  name,
  title,
  strong,
  quiet = "soft",
  disabled,
  onClick,
}: {
  words: string;
  /** The whole action and the account it is for. */
  name: string;
  title: string;
  /** Something asks for it now: the filled button. */
  strong?: boolean;
  /** How it looks otherwise: `outline` on a card, as the other buttons there. */
  quiet?: "soft" | "outline";
  disabled?: boolean;
  onClick: (e: MouseEvent<Element>) => void;
}) {
  const { language } = useI18n();
  const holds = name
    .toLocaleLowerCase(language)
    .includes(words.toLocaleLowerCase(language));
  return (
    <Button
      size="xs"
      variant={strong ? "default" : quiet}
      // As a block the button can end its words with an ellipsis; its line is its height inside the edge.
      className={cn(
        "block max-w-full min-w-0 truncate",
        strong ? "leading-6" : "leading-5.5",
      )}
      title={title}
      aria-label={holds ? name : `${words}: ${name}`}
      disabled={disabled}
      onClick={onClick}
    >
      {words}
    </Button>
  );
}
