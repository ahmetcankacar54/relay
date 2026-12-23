import { useEffect, useRef, useState } from "react";
import type { Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { isActiveThreadState } from "../lib/threads";
import type { SessionsStore } from "../store";

function isDocumentVisible(): boolean {
  if (typeof document === "undefined") return true;
  return document.visibilityState !== "hidden";
}

export interface UseThreadStatusParams {
  store: SessionsStore;
  thread: Thread | undefined;
  t: T;
}

export function useThreadStatus({ store, thread, t }: UseThreadStatusParams) {
  // Polite live region for the open thread's state transitions.
  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const prevThreadStateRef = useRef<{
    id?: string;
    state?: Thread["state"];
  }>({});

  // Announce open thread state transitions politely (never on initial mount or thread switch).
  useEffect(() => {
    const prev = prevThreadStateRef.current;
    const nextId = thread?.id;
    const nextState = thread?.state;
    if (prev.id !== nextId) {
      setLiveAnnouncement("");
    } else if (nextId && prev.state && prev.state !== nextState) {
      if (nextState === "waiting-approval") {
        setLiveAnnouncement(t("sessions.stateWaitingApproval"));
      } else if (nextState === "waiting-input") {
        setLiveAnnouncement(t("sessions.stateWaitingInput"));
      } else if (nextState === "failed") {
        setLiveAnnouncement(t("sessions.announceFailed"));
      } else if (nextState === "idle" && isActiveThreadState(prev.state)) {
        setLiveAnnouncement(t("sessions.announceFinished"));
      } else if (nextState === "running") {
        setLiveAnnouncement("");
      }
    }
    prevThreadStateRef.current = { id: nextId, state: nextState };
  }, [thread?.id, thread?.state, t]);

  // The store tells the engine what is in view, and clears the unread mark of the thread in view
  // after a second (store/focus.ts); a hidden window has nothing in view.
  useEffect(() => {
    if (typeof document === "undefined") return;
    const update = () => store.setVisible(isDocumentVisible());
    update();
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, [store]);

  // Back from another window (an editor, a terminal): the branch or the files may have changed.
  useEffect(() => {
    if (typeof window === "undefined" || !window.addEventListener) return;
    const looked = () => store.lookedAt();
    window.addEventListener("focus", looked);
    return () => window.removeEventListener("focus", looked);
  }, [store]);

  return liveAnnouncement;
}
