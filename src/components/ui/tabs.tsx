import * as React from "react";
import { Tabs as TabsPrimitive } from "radix-ui";

import { cn } from "@/lib/utils";

function Tabs({
  className,
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Root>) {
  return (
    <TabsPrimitive.Root
      data-slot="tabs"
      className={cn("flex flex-col gap-3", className)}
      {...props}
    />
  );
}

/** `control`: beside each other in one control. `list`: the names of a page's sections, one a line. */
type TabsVariant = "control" | "list";

const LIST: Record<TabsVariant, string> = {
  control:
    "inline-flex w-fit max-w-full flex-wrap items-center gap-0.5 rounded-md bg-foreground/5 p-0.5 text-foreground",
  list: "flex flex-col gap-0.5",
};
const TRIGGER: Record<TabsVariant, string> = {
  control:
    "inline-flex h-7 items-center justify-center rounded-sm px-3 whitespace-nowrap data-[state=active]:bg-control data-[state=active]:shadow-xs data-[state=active]:ring-1 data-[state=active]:ring-border data-[state=active]:hover:bg-control",
  // A long name takes a second line: the list is as narrow in every language.
  list: "flex min-h-7 items-center rounded-md px-2.5 py-1 text-left text-muted-foreground hover:text-foreground data-[state=active]:bg-foreground/8 data-[state=active]:text-foreground",
};

function TabsList({
  className,
  variant = "control",
  ...props
}: React.ComponentProps<typeof TabsPrimitive.List> & {
  variant?: TabsVariant;
}) {
  return (
    <TabsPrimitive.List
      data-slot="tabs-list"
      className={cn(LIST[variant], className)}
      {...props}
    />
  );
}

function TabsTrigger({
  className,
  variant = "control",
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Trigger> & {
  /** The same as its list's. */
  variant?: TabsVariant;
}) {
  return (
    <TabsPrimitive.Trigger
      data-slot="tabs-trigger"
      className={cn(
        "gap-1.5 text-sm transition-[color,background-color,box-shadow] outline-none select-none hover:bg-foreground/5 focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50 data-[state=active]:font-medium [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
        TRIGGER[variant],
        className,
      )}
      {...props}
    />
  );
}

function TabsContent({
  className,
  ...props
}: React.ComponentProps<typeof TabsPrimitive.Content>) {
  return (
    <TabsPrimitive.Content
      data-slot="tabs-content"
      className={cn("grid gap-3 outline-none", className)}
      {...props}
    />
  );
}

export { Tabs, TabsList, TabsTrigger, TabsContent };
