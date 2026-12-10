// The command that continues a session in a terminal (the command palette copies it): the
// project's folder, then the agent's own CLI resuming the conversation the thread runs in.
//
// - Codex: `codex resume <nativeId>`, with the CLI chosen in Settings when there is one.
// - Claude: `relay run <account id> -- --resume <nativeId>`: Claude Code with the account's own
//   profile, as Relay's sessions run it (crates/relay-cli commands/run.rs passes what follows
//   `--` to Claude Code). The account goes by its id, which a rename never changes and which
//   `relay run` resolves to exactly that account (crates/relay-cli accounts.rs); its name could
//   name another account after a rename, or read as an option when it begins with a dash.
// - Antigravity: no command is known.
//
// The fixed words are written as they are; a word that comes from data (the folder, a chosen
// CLI path, the account id, the session id) is quoted when the shell would read it otherwise.

import type { Project, Thread } from "../../../shared/sessions";

/** The characters zsh and bash read as part of a plain word. */
const PLAIN_WORD = /^[A-Za-z0-9_./:@%+=,-]+$/;

/**
 * `text` as one word for zsh and bash: as it is when every character is plain, else in single
 * quotes with a quote inside written as `'\''`; an empty word is `''`.
 */
export function shellQuote(text: string): string {
  if (PLAIN_WORD.test(text)) return text;
  return `'${text.replaceAll("'", "'\\''")}'`;
}

/**
 * `cd <project folder> && <command>`, the words from data quoted as needed; `undefined` when no
 * command is known: no project, no `nativeId` yet, a Claude thread without an account id, or
 * Antigravity.
 */
export function continueCommand(
  thread: Pick<Thread, "agent" | "nativeId" | "accountId">,
  project: Pick<Project, "path"> | undefined,
  codexPath?: string,
): string | undefined {
  const nativeId = thread.nativeId?.trim();
  if (!project?.path || !nativeId) return undefined;
  let command: string;
  switch (thread.agent) {
    case "codex": {
      const chosen = codexPath?.trim();
      command = `${chosen ? shellQuote(chosen) : "codex"} resume ${shellQuote(nativeId)}`;
      break;
    }
    case "claude": {
      const account = thread.accountId?.trim();
      // An id is a UUID; one that would read as an option is no account to name.
      if (!account || account.startsWith("-")) return undefined;
      command = `relay run ${shellQuote(account)} -- --resume ${shellQuote(nativeId)}`;
      break;
    }
    default:
      return undefined;
  }
  return `cd ${shellQuote(project.path)} && ${command}`;
}
