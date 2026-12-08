import { useContext, useMemo, useRef } from "react";
import type { Destination } from "@/app/routes";
import { RelayContext } from "@/data/relay-context";
import { inTauri } from "@/data/tauri-bridge";
import { api } from "@/data/useRelay";
import { createHttpClient } from "@/sessions/client/http";
import {
  createTauriClient,
  homeDirFromDiagnostics,
} from "@/sessions/client/tauri";
import { SessionsPage } from "@/sessions/view/SessionsPage";

export function Sessions({ go }: { go: (page: Destination) => void }) {
  const relay = useContext(RelayContext);
  const homeDir = homeDirFromDiagnostics(relay?.data?.diagnostics);
  const homeDirRef = useRef(homeDir);
  homeDirRef.current = homeDir;

  const client = useMemo(() => {
    if (
      import.meta.env.DEV &&
      !inTauri() &&
      typeof location !== "undefined" &&
      new URLSearchParams(location.search).get("sessions") === "http"
    ) {
      // The development proxy adds the engine's token, which the engine treats as this computer.
      return createHttpClient({ base: "/api/v2", desktop: true });
    }
    return createTauriClient(api, go, { homeDir: () => homeDirRef.current });
  }, [go]);
  return <SessionsPage client={client} />;
}
