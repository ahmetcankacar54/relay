import { useMemo } from "react";
import type { Destination } from "@/app/routes";
import { api } from "@/data/useRelay";
import { createTauriClient } from "@/sessions/client/tauri";
import { SessionsPage } from "@/sessions/view/SessionsPage";

export function Sessions({ go }: { go: (page: Destination) => void }) {
  const client = useMemo(() => createTauriClient(api, go), [go]);
  return <SessionsPage client={client} />;
}
