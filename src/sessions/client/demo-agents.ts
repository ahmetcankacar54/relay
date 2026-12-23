// What the demo engine offers for each agent: access modes, accounts, image limits,
// capabilities and models.

import type {
  AccessOffer,
  AccountInfo,
  Agent,
  Capabilities,
  Model,
} from "../../../shared/sessions";
import { IMAGE_MAX_BYTES } from "../lib/images";
import { clone } from "./demo-engine";

export const ALL_AGENTS: readonly Agent[] = ["claude", "codex", "antigravity"];
export const DEMO_CLAUDE_ACCOUNTS: readonly AccountInfo[] = [
  { id: "demo-account-personal", name: "Personal" },
  { id: "demo-account-work", name: "Work" },
];

export function accessOffersFor(agent: Agent): AccessOffer[] {
  if (agent === "claude") {
    return [
      { mode: "read", by: "plan-mode" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "prompts" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
      { mode: "refuse", by: "prompts" },
    ];
  }
  if (agent === "codex") {
    return [
      { mode: "read", by: "sandbox" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "sandbox" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
    ];
  }
  return [
    { mode: "read", by: "plan-mode" },
    { mode: "ask", by: "prompts" },
    { mode: "edit", by: "prompts" },
    { mode: "auto", by: "classifier" },
    { mode: "full", by: "none" },
  ];
}

export function accountsFor(agent: Agent): AccountInfo[] {
  return agent === "claude" ? clone([...DEMO_CLAUDE_ACCOUNTS]) : [];
}

/**
 * As the engine's providers: Claude Code takes smaller images than Codex; Antigravity none here.
 * `images` is what the demo's `images` script word set for the agent, as when a real agent's
 * capabilities change by themselves (Antigravity's CLI saying whether it takes images).
 */
export function imageMaxBytesFor(agent: Agent, images?: boolean): number {
  if (images === false) return 0;
  if (agent === "claude") return 5 * 1024 * 1024;
  if (agent === "codex") return IMAGE_MAX_BYTES;
  return images ? IMAGE_MAX_BYTES : 0;
}

export function capabilitiesFor(agent: Agent, images?: boolean): Capabilities {
  const imageMaxBytes = imageMaxBytesFor(agent, images);
  return {
    agent,
    access: accessOffersFor(agent),
    images: imageMaxBytes > 0,
    imageMaxBytes,
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: true,
    accounts: agent === "claude",
  };
}

/** The model each agent's sample sessions run on. */
export const DEMO_MODEL: Record<Agent, string> = {
  claude: "opus",
  codex: "gpt-6.3-astra",
  antigravity: "gemini-4-neon-high",
};

const EFFORTS = ["low", "medium", "high", "xhigh", "max"];

/**
 * Lists shaped as the real agents answer them, so the pickers are seen as their users see them.
 * Claude Code marks no default, and names the versions once an account is chosen; Codex marks one
 * and has a note and six efforts for each; Antigravity's effort is part of a model's id.
 */
export function modelsFor(agent: Agent, accountId?: string): Model[] {
  const plain = { isDefault: false, variants: [] };
  if (agent === "claude") {
    const short = (id: string, name: string, version: string) => ({
      id,
      name: accountId ? `${name} ${version}` : name,
      efforts: id === "haiku" ? [] : EFFORTS,
      ...plain,
    });
    return clone([
      short("opus", "Opus", "5.5"),
      short("sonnet", "Sonnet", "5.5"),
      short("haiku", "Haiku", "5.5"),
      accountId
        ? {
            id: "claude-fable-5-2",
            name: "Fable 5.2",
            note: "For your hardest and longest-running tasks",
            efforts: EFFORTS,
            ...plain,
          }
        : short("fable", "Fable", "5.2"),
    ]);
  }
  if (agent === "codex") {
    const model = (id: string, name: string, note: string, max = "ultra") => ({
      id,
      name,
      note,
      efforts: max === "ultra" ? [...EFFORTS, max] : EFFORTS,
      defaultEffort: "medium",
      ...plain,
    });
    return clone([
      {
        ...model("gpt-6.3-astra", "GPT-6.3-Astra", "The most capable model"),
        isDefault: true,
      },
      // As long as a real note gets: wider than the picker, so it is cut.
      model(
        "gpt-6.2-astra",
        "GPT-6.2-Astra",
        "The generation before, for complex coding and professional work",
      ),
      model("gpt-6.2-sol", "GPT-6.2-Sol", "Fast, for everyday work"),
      model("gpt-6.1-terra", "GPT-6.1 Terra", "Good at images"),
      model("gpt-6.1-sol", "GPT-6.1-Sol", "The fast one before it"),
      model("gpt-6-astra", "GPT-6-Astra", "An older generation"),
      model("gpt-6-sol", "GPT-6-Sol", "An older generation"),
      model("gpt-6-luna", "GPT-6-Luna", "Small and quick", "max"),
      model("gpt-5.6-luna", "GPT-5.6-Luna", "Small and quick", "max"),
    ]);
  }
  const levels = (stem: string, name: string, efforts: string[]) => ({
    id: `${stem}-high`,
    name,
    efforts,
    defaultEffort: "high",
    isDefault: false,
    variants: efforts.map((effort) => ({ effort, id: `${stem}-${effort}` })),
  });
  return clone([
    levels("gemini-4-neon", "Gemini 4 Neon", EFFORTS.slice(0, 4)),
    levels("gemini-4-carbon", "Gemini 4 Carbon", EFFORTS.slice(0, 3)),
    { id: "claude-opus-5-5", name: "Claude Opus 5.5", efforts: [], ...plain },
    { id: "gpt-oss-2", name: "GPT-OSS 2", efforts: [], ...plain },
  ]);
}
