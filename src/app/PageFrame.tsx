import { createContext, useContext, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { PageHeader } from "./PageHeader";
import { Banners } from "./Banners";
import { ConnectionPanels } from "./ConnectionPanels";

/*
 * A page read down a list has wider gutters where there is room, and ends at one width with its
 * header and banners: past it a name and its figures drift apart.
 */
const LIST_WIDTH = "max-w-[76rem]";
const LIST_GUTTER = "lg:px-8";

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
  list,
  children,
}: {
  /** A page of accounts: roomier, and its header, banners and content end at one width. */
  list?: boolean;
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
        className={list ? cn(LIST_WIDTH, LIST_GUTTER) : undefined}
      />
      <div className={cn("flex flex-1 flex-col", list && LIST_WIDTH)}>
        {/* The banners have the usual gutter of their own; the difference is made up around them. */}
        <div className={cn("empty:hidden", list && "lg:px-3")}>
          <Banners automation={!automationInline} exceptAccount={account} />
          <ConnectionPanels cliFlow={!cliFlowInline} />
        </div>
        <ListPageContext.Provider value={!!list}>{children}</ListPageContext.Provider>
      </div>
    </>
  );
}

const ListPageContext = createContext(false);

/** A page's content under its frame: one column with the app's gutter, a container for its breakpoints. */
export function PageBody({ className, children }: { className?: string; children: ReactNode }) {
  const list = useContext(ListPageContext);
  return <div className={cn("@container grid gap-4 px-5 pb-6", list && LIST_GUTTER, className)}>{children}</div>;
}
