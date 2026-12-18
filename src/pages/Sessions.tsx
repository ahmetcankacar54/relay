import { useContext, useEffect, useMemo, useRef, useState } from "react";
import { routeHash, sessionsThread, type Destination } from "@/app/routes";
import { RelayContext } from "@/data/relay-context";
import { inTauri } from "@/data/tauri-bridge";
import { api } from "@/data/useRelay";
import { createHttpClient } from "@/sessions/client/http";
import {
  createTauriClient,
  homeDirFromDiagnostics,
} from "@/sessions/client/tauri";
import { SessionsPage, type ThreadRequest } from "@/sessions/view/SessionsPage";
import { sessionSettings } from "../../shared/session-settings";

/**
 * The thread `#/oturumlar/<thread id>` names (a notification's click), handed to the page once:
 * the address goes back to the page's own, so the same notification clicked again opens it again.
 */
function useThreadAddress(): ThreadRequest | undefined {
  const [request, setRequest] = useState<ThreadRequest | undefined>(() => {
    const id = sessionsThread(window.location.hash);
    return id ? { id, key: 1 } : undefined;
  });
  useEffect(() => {
    let key = 1;
    const settle = () => {
      if (sessionsThread(window.location.hash))
        history.replaceState(history.state, "", routeHash("oturumlar"));
    };
    const read = () => {
      const id = sessionsThread(window.location.hash);
      if (!id) return;
      key += 1;
      setRequest({ id, key });
      settle();
    };
    settle();
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
  }, []);
  return request;
}

export function Sessions({ go }: { go: (page: Destination) => void }) {
  const relay = useContext(RelayContext);
  const homeDir = homeDirFromDiagnostics(relay?.data?.diagnostics);
  const homeDirRef = useRef(homeDir);
  homeDirRef.current = homeDir;
  // The owner's default access for new sessions (Settings → General → Sessions), handed to the
  // page through its client: nothing under src/sessions reads the app's settings itself.
  const defaultAccess = relay
    ? sessionSettings(relay.settings).defaultAccess
    : undefined;
  const defaultAccessRef = useRef(defaultAccess);
  defaultAccessRef.current = defaultAccess;
  // The platform (the palette's Finder and Terminal) and the chosen Codex CLI (the command that
  // continues a session in a terminal), read the same way.
  const platformRef = useRef(relay?.data?.diagnostics?.platform);
  platformRef.current = relay?.data?.diagnostics?.platform;
  const codexPath = relay
    ? sessionSettings(relay.settings).cliPaths.codex
    : undefined;
  const codexPathRef = useRef(codexPath);
  codexPathRef.current = codexPath;
  const threadRequest = useThreadAddress();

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
    return createTauriClient(api, go, {
      homeDir: () => homeDirRef.current,
      defaultAccess: () => defaultAccessRef.current,
      platform: () => platformRef.current,
      codexPath: () => codexPathRef.current,
    });
  }, [go]);
  return <SessionsPage client={client} threadRequest={threadRequest} />;
}
