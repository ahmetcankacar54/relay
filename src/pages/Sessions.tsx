import { useMemo } from "react";
import type { Destination } from "@/app/routes";
import { inTauri } from "@/data/tauri-bridge";
import { api } from "@/data/useRelay";
import { createHttpClient } from "@/sessions/client/http";
import { createTauriClient } from "@/sessions/client/tauri";
import { SessionsPage } from "@/sessions/view/SessionsPage";

export function Sessions({ go }: { go: (page: Destination) => void }) {
  const client = useMemo(() => {
    if (
      import.meta.env.DEV &&
      !inTauri() &&
      typeof location !== "undefined" &&
      new URLSearchParams(location.search).get("sessions") === "http"
    ) {
      return createHttpClient({ base: "/api/v2" });
    }
    return createTauriClient(api, go);
  }, [go]);
  return <SessionsPage client={client} />;
}
