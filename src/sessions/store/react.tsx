import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import type { SessionsClient } from "../client/types";
import {
  createSessionsStore,
  type SessionsState,
  type SessionsStore,
} from "./store";

const SessionsStoreContext = createContext<SessionsStore | null>(null);

export function SessionsProvider({
  client,
  store: providedStore,
  children,
}: {
  client?: SessionsClient;
  store?: SessionsStore;
  children?: ReactNode;
}) {
  const store = useMemo(() => {
    if (providedStore) return providedStore;
    if (!client) {
      throw new Error("SessionsProvider requires either a client or a store.");
    }
    return createSessionsStore(client);
  }, [client, providedStore]);

  useEffect(() => {
    if (providedStore) return;
    void store.start();
    return () => store.dispose();
  }, [store, providedStore]);

  return (
    <SessionsStoreContext.Provider value={store}>
      {children}
    </SessionsStoreContext.Provider>
  );
}

export function useSessionsStore(): SessionsStore {
  const store = useContext(SessionsStoreContext);
  if (!store) {
    throw new Error("useSessionsStore must be used inside SessionsProvider.");
  }
  return store;
}

export function useSessions<T>(selector: (state: SessionsState) => T): T {
  const store = useSessionsStore();
  return useSyncExternalStore(
    store.subscribe,
    () => selector(store.getSnapshot()),
    () => selector(store.getSnapshot()),
  );
}
