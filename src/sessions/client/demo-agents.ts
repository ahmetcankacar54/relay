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

export function modelsFor(): Model[] {
  return [
    {
      id: "fake-pro",
      name: "Fake Pro",
      note: "Scripted test model with reasoning efforts",
      efforts: ["low", "medium", "high"],
      defaultEffort: "medium",
      isDefault: true,
      variants: [],
    },
    {
      id: "fake-fast",
      name: "Fake Fast",
      note: "Scripted test model without efforts",
      efforts: [],
      isDefault: false,
      variants: [],
    },
    {
      id: "fake-think",
      name: "Fake Think",
      note: "Scripted model whose efforts pick a variant",
      efforts: ["low", "high"],
      defaultEffort: "low",
      isDefault: false,
      variants: [
        { effort: "low", id: "fake-think-low" },
        { effort: "high", id: "fake-think-high" },
      ],
    },
    {
      // As long as a real agent's note (Codex): wider than the picker, so it is cut.
      id: "fake-long",
      name: "Fake Long",
      note: "Our most capable model for complex coding and professional work.",
      efforts: [],
      isDefault: false,
      variants: [],
    },
  ];
}
