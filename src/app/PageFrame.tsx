import type { ReactNode } from "react";
import { cn } from "@/lib/utils";
import { PageHeader } from "./PageHeader";
import { Banners } from "./Banners";
import { ConnectionPanels } from "./ConnectionPanels";

/*
 * Every page has the same width: its title and actions, its banners and its content start and end at
 * the same place, in the middle of a wide window. Wider, a name and its figures would drift apart, and
 * a page with an edge of its own would move everything at each change of page.
 */
const PAGE_WIDTH = "mx-auto w-full max-w-page";
const PAGE_GUTTER = "px-5 lg:px-8";

/** Shared page chrome: header, global banners and in-progress connection panels above the content. */
export function PageFrame({
  title,
  description,
  actions,
  automationInline,
  cliFlowInline,
  back,
  leading,
  badge,
  account,
  children,
}: {
  /** The account this page is about: its sign-in warning stays on the page, not in a banner. */
  account?: string;
  title: string;
  description?: ReactNode;
  actions?: ReactNode;
  /** The page shows the automation status and its offer itself, so the banner would repeat them. */
  automationInline?: boolean;
  /** The page shows the usage sign-in in progress itself, next to its row. */
  cliFlowInline?: boolean;
  back?: ReactNode;
  leading?: ReactNode;
  badge?: ReactNode;
  children: ReactNode;
}) {
  return (
    <>
      <PageHeader
        title={title}
        description={description}
        actions={actions}
        back={back}
        leading={leading}
        badge={badge}
        className={cn(PAGE_WIDTH, PAGE_GUTTER)}
      />
      {/* The banners have the narrow gutter of their own; the difference is made up around them. */}
      <div className={cn("empty:hidden lg:px-3", PAGE_WIDTH)}>
        <Banners automation={!automationInline} exceptAccount={account} />
        <ConnectionPanels cliFlow={!cliFlowInline} />
      </div>
      {children}
    </>
  );
}

/** A page's content under its frame: one column with the app's width and gutter, a container for its breakpoints. */
export function PageBody({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <div data-slot="page-body" className={cn("@container grid gap-4 pb-6", PAGE_WIDTH, PAGE_GUTTER, className)}>
      {children}
    </div>
  );
}
