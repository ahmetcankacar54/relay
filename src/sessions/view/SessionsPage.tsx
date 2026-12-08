import type { SessionsClient } from "../client/types";
import { SessionsProvider } from "../store";
import { ThreadList } from "./ThreadList";
import { ThreadView } from "./ThreadView";

export function SessionsPage({ client }: { client: SessionsClient }) {
  return (
    <SessionsProvider client={client}>
      <div className="flex h-full min-h-0 w-full flex-1 overflow-hidden bg-background">
        <ThreadList />
        <ThreadView />
      </div>
    </SessionsProvider>
  );
}
