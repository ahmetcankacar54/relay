import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

const ENGINE_ENABLED = Boolean(process.env.RELAY_E2E_ENGINE);

interface CallEnvelope<T> {
  result?: T;
  error?: { code: string; message: string };
}

async function callEngine<T>(
  engineUrl: string,
  token: string,
  method: string,
  params: Record<string, unknown>,
): Promise<T> {
  const response = await fetch(`${engineUrl}/api/v2/call`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-relay-sessions": "1",
      authorization: `Bearer ${token}`,
    },
    body: JSON.stringify({ method, params }),
  });
  const body = (await response.json()) as CallEnvelope<T>;
  if (!response.ok || body.error || body.result === undefined) {
    throw new Error(
      `Engine call ${method} failed (${response.status}): ${JSON.stringify(body)}`,
    );
  }
  return body.result;
}

test.describe("sessions against the real engine", () => {
  test.skip(
    !ENGINE_ENABLED,
    "Set RELAY_E2E_ENGINE=1 to run against relay __sessions-dev",
  );

  test("starts a session, approves a tool request, and stops a waiting turn", async ({
    page,
  }) => {
    const engineUrl = process.env.RELAY_SESSIONS_DEV_URL;
    const token = process.env.RELAY_SESSIONS_DEV_TOKEN;
    expect(
      engineUrl,
      "RELAY_SESSIONS_DEV_URL should be set by the Playwright web server",
    ).toBeTruthy();
    expect(
      token,
      "RELAY_SESSIONS_DEV_TOKEN should be set by the Playwright web server",
    ).toBeTruthy();

    const projectDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "relay-sessions-e2e-project-")),
    );

    try {
      const { project } = await callEngine<{
        project: { id: string; name: string; path: string };
      }>(engineUrl!, token!, "project.add", { path: projectDir });

      await page.goto("/?sessions=http#/oturumlar");

      // Outside Tauri the shell loads preview settings whose risky features ask once.
      const accept = page.locator('[data-slot="risk-accept"]');
      await expect(accept).toBeVisible({ timeout: 15_000 });
      await accept.click();
      await expect(page.getByRole("dialog")).toHaveCount(0);

      await expect(
        page.locator(
          `[data-slot="project-group"][data-project-id="${project.id}"]`,
        ),
      ).toBeVisible({ timeout: 15_000 });

      // Start a session, send `say hello from the engine`, and see the answer.
      const newComposer = page.locator("#sessions-new-composer");
      await expect(newComposer).toBeVisible();
      await newComposer.fill("say hello from the engine");
      const sendButton = page.locator('[data-slot="composer-send"]');
      await expect(sendButton).toBeEnabled();
      await sendButton.click();

      const composer = page.locator("#sessions-composer");
      await expect(composer).toBeVisible({ timeout: 15_000 });
      await expect(
        page.locator('[data-slot="assistant-message"]').last(),
      ).toContainText("hello from the engine", { timeout: 15_000 });
      await expect(page.locator('[data-slot="composer-stop"]')).toHaveCount(0, {
        timeout: 15_000,
      });

      // Send `ask Bash`, allow it once the approval guard arms, and see the turn complete.
      await composer.fill("ask Bash");
      await expect(sendButton).toBeEnabled();
      await sendButton.click();

      const approvalBar = page.locator('[data-slot="approval-bar-card"]');
      await expect(approvalBar).toBeVisible({ timeout: 15_000 });
      await expect(approvalBar).toContainText("Bash");
      const allowOnce = approvalBar.locator(
        '[data-slot="approval-option"][data-choice="allow-once"][data-armed="true"]',
      );
      await expect(allowOnce).toBeVisible({ timeout: 5_000 });
      await allowOnce.click();

      await expect(approvalBar).toHaveCount(0, { timeout: 15_000 });
      await expect(
        page.locator(
          '[data-slot="approval-card"] [data-slot="approval-result"][data-decision="allow-once"]',
        ),
      ).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('[data-slot="composer-stop"]')).toHaveCount(0, {
        timeout: 15_000,
      });

      // Send `wait` and stop it.
      await composer.fill("wait");
      await expect(sendButton).toBeEnabled();
      await sendButton.click();

      const stopButton = page.locator('[data-slot="composer-stop"]');
      await expect(stopButton).toBeVisible({ timeout: 15_000 });
      await stopButton.click();

      await expect(stopButton).toHaveCount(0, { timeout: 15_000 });
      await expect(page.locator('[data-slot="notice-row"]')).toBeVisible({
        timeout: 15_000,
      });
    } finally {
      fs.rmSync(projectDir, { recursive: true, force: true });
    }
  });
});
