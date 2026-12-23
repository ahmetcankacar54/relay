// `projects stress`: a list as long as a busy Mac's, five projects with sixty sessions, to look at
// what is closed, folded and marked.

import type { Agent, Project, Thread } from "../../../shared/sessions";

const NAMES = ["client-portal-and-shared-components", "api", "old-demo"];
const TITLES = [
  "Tidy the release notes",
  "Fix the flaky login test",
  "Add dark mode to the settings",
  "Explain the billing module",
  "Speed up the search index",
  "Move the icons to one file",
  "Write the migration guide",
  "Check the backup script",
];
const AGENTS: readonly Agent[] = ["claude", "codex", "antigravity"];

/**
 * Three projects beside the sample's two, the last with its folder gone, and enough sessions in all
 * five to make sixty. In `api` one failed and one finished, both not seen yet; one works in
 * `client-portal`.
 */
export function stressProjects(
  own: readonly string[],
  have: number,
  now: number,
  newId: () => string,
): { projects: Project[]; threads: Thread[] } {
  const projects = NAMES.map((name, n) => ({
    id: newId(),
    path: `/Users/demo/projects/${name}`,
    name,
    phone: n === 0,
    createdAt: now - n,
    ...(name === "old-demo" ? { missing: true } : {}),
  }));
  const ids = [...own, ...projects.map((project) => project.id)];
  const [portal, api] = projects.map((project) => project.id);
  const threads: Thread[] = [];
  for (let n = 0; have + n < 60; n += 1) {
    const projectId = ids[n % ids.length];
    const nth = Math.floor(n / ids.length);
    const at = now - (n + 1) * 47 * 60_000;
    threads.push({
      id: newId(),
      projectId,
      agent: AGENTS[n % AGENTS.length],
      title: TITLES[n % TITLES.length],
      access: "edit",
      state:
        projectId === api && nth === 6
          ? "failed"
          : projectId === portal && nth === 0
            ? "running"
            : "idle",
      unread: projectId === api && (nth === 6 || nth === 1),
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: at,
      updatedAt: at,
    });
  }
  return { projects, threads };
}
