import type { Thread } from "../../../shared/sessions";
import { useSessions } from "../store";

/** The thread with that id where the page holds it: in the list, or among what a search found
 * (an archived one the list does not show). */
export function useKnownThread(id: string | undefined): Thread | undefined {
  return useSessions((s) =>
    id === undefined
      ? undefined
      : (s.threads.find((thread) => thread.id === id) ?? s.search.extra[id]),
  );
}
