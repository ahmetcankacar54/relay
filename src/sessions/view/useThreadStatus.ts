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
  const prevReadStateRef = useRef<{
    id?: string;
    unread?: boolean;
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

  // While the page is visible, mark the open thread read when it is opened unread
  // and when its turn completes (transitions from read to unread while open).
  useEffect(() => {
    const nextId = thread?.id;
    const nextUnread = thread?.unread;
    const prev = prevReadStateRef.current;
    if (nextId && nextUnread === true && isDocumentVisible()) {
      const justOpened = prev.id !== nextId;
      const becameUnread = prev.id === nextId && prev.unread === false;
      if (justOpened || becameUnread) {
        void store.updateThread({ id: nextId, unread: false }).catch(() => {});
      }
    }
    prevReadStateRef.current = { id: nextId, unread: nextUnread };
  }, [store, thread?.id, thread?.unread]);

  return liveAnnouncement;
}
