import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

const ENGINE_ENABLED = Boolean(process.env.RELAY_E2E_ENGINE);

// Both tests share one engine (the web server's): one at a time, in order, so neither sees the
// other's project as its own.
test.describe.configure({ mode: "serial" });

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
    changedRepository(projectDir);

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

      // The header says the branch git has checked out and what changed, the panel closed.
      await expect(page.locator('[data-slot="thread-branch"]')).toHaveText(
        "Branch fix/header",
        { timeout: 15_000 },
      );
      await expect(page.locator('[data-slot="changes-count"]')).toContainText(
        "+2 −1 · 1 new",
      );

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
          '[data-slot="approval-trace"] [data-slot="approval-result"][data-decision="allow-once"]',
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

  test("an agent gives work to another: a sub-session that asks, is answered in, and whose answer comes back", async ({
    page,
  }) => {
    const engineUrl = process.env.RELAY_SESSIONS_DEV_URL!;
    const token = process.env.RELAY_SESSIONS_DEV_TOKEN!;
    const projectDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "relay-sessions-e2e-shop-")),
    );
    const shot = async (name: string) => {
      const folder = process.env.RELAY_E2E_SHOTS;
      if (folder)
        await page.screenshot({ path: path.join(folder, `${name}.png`) });
    };
    try {
      const { project } = await callEngine<{ project: { id: string } }>(
        engineUrl,
        token,
        "project.add",
        { path: projectDir },
      );
      const { thread } = await callEngine<{ thread: { id: string } }>(
        engineUrl,
        token,
        "thread.create",
        {
          projectId: project.id,
          agent: "claude",
          access: "edit",
          title: "Cart",
        },
      );
      await page.goto(`/?sessions=http#/oturumlar/${thread.id}`);
      await page.locator('[data-slot="risk-accept"]').click();
      await expect(page.getByRole("dialog")).toHaveCount(0);

      const work = {
        to: "codex",
        title: "Cart summary",
        task: "say Looking.\nask Bash\nsay All **12** cart tests pass.",
      };
      const composer = page.locator("#sessions-composer");
      await composer.fill(
        `say I give this to Codex.\ncall delegate ${JSON.stringify(work)}\nsay Both parts are done.`,
      );
      await page.locator('[data-slot="composer-send"]').click();

      // The parent waits; its line says for what, and the sub-session stands with those that wait.
      const line = page.locator('[data-slot="delegation"]');
      await expect(line.locator('[data-slot="delegation-title"]')).toHaveText(
        "Cart summary",
        { timeout: 15_000 },
      );
      const state = line.locator('[data-slot="delegation-state"]');
      await expect(state).toHaveText("needs approval", { timeout: 15_000 });
      const row = page.locator('[data-slot="thread-row"]', {
        hasText: "Cart summary",
      });
      await expect(row).toHaveCount(1);
      await shot("engine-waits");

      await line.locator('[data-slot="delegation-open"]').click();
      const header = page.locator('[data-slot="thread-header"]');
      await expect(header.locator("h2")).toHaveText("Cart summary");
      const allow = page.locator(
        '[data-slot="approval-bar-card"] [data-slot="approval-option"][data-choice="allow-once"][data-armed="true"]',
      );
      await expect(allow).toBeVisible({ timeout: 15_000 });
      await shot("engine-sub");
      await allow.click();
      await expect(
        page.locator('[data-slot="assistant-message"]').last(),
      ).toContainText("All 12 cart tests pass.", { timeout: 15_000 });

      // Back in the parent: the work is done, its answer is the agent's, who went on with it.
      await header.locator('[data-slot="thread-parent"]').click();
      await expect(header.locator("h2")).toHaveText("Cart");
      await expect(state).toHaveText("done", { timeout: 15_000 });
      await expect(line.locator('[data-slot="delegation-words"]')).toHaveText(
        "All 12 cart tests pass.",
      );
      const said = page.locator('[data-slot="assistant-message"]');
      await expect(said.last()).toContainText("Both parts are done.", {
        timeout: 15_000,
      });
      await expect(said.nth(1)).toContainText('"status":"finished"');
      // It stands under its parent, and is no news of its own.
      await expect(
        page.locator('[data-slot="sub-sessions"] [data-slot="thread-row"]'),
      ).toHaveText(/Cart summary/);
      await expect(page.locator('[data-slot="step-row"]')).toHaveCount(0);
      await shot("engine-done");
    } finally {
      fs.rmSync(projectDir, { recursive: true, force: true });
    }
  });
});

/** Makes `folder` a git repository on the branch `fix/header`, with a file edited and one new. */
function changedRepository(folder: string): void {
  const none = os.devNull;
  const git = (...args: string[]) =>
    execFileSync("git", ["-C", folder, ...args], {
      env: { ...process.env, GIT_CONFIG_GLOBAL: none, GIT_CONFIG_SYSTEM: none },
    });
  fs.writeFileSync(path.join(folder, "a.txt"), "one\ntwo\n");
  git("init", "-q");
  git("checkout", "-q", "-b", "fix/header");
  git("add", "a.txt");
  git(
    ...["-c", "user.name=t", "-c", "user.email=t@example.com"],
    ...["commit", "-q", "-m", "first"],
  );
  fs.writeFileSync(path.join(folder, "a.txt"), "one\n2\nthree\n");
  fs.writeFileSync(path.join(folder, "new.txt"), "new\n");
}

/**
 * Writes a one-time pairing code into the devices' folder of `relay __sessions-dev --phone`, as
 * `relay remote pair` and Settings do (devices.rs `Pairing`: the code's SHA-256, five minutes).
 */
function newPairingCode(devices: string): string {
  const code = crypto.randomBytes(10).toString("hex");
  fs.mkdirSync(devices, { recursive: true });
  fs.writeFileSync(
    path.join(devices, "pairing.json"),
    JSON.stringify({
      hash: crypto.createHash("sha256").update(code).digest("hex"),
      expires_at: Date.now() + 5 * 60_000,
      attempts: 0,
    }),
  );
  return code;
}

/** Removes every paired device, as `relay remote revoke` does in another process. */
function removeDevices(devices: string): void {
  fs.writeFileSync(path.join(devices, "devices.json"), "[]");
}

test.describe("phone page against the real engine", () => {
  test.skip(
    !ENGINE_ENABLED,
    "Set RELAY_E2E_ENGINE=1 to run against relay __sessions-dev",
  );
  test.use({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  });

  test("phone page: pair, run a turn, lose a project closed to phones, and be asked to pair again once removed", async ({
    page,
  }) => {
    const engineUrl = process.env.RELAY_SESSIONS_DEV_URL;
    const token = process.env.RELAY_SESSIONS_DEV_TOKEN;
    const phoneUrl = process.env.RELAY_SESSIONS_PHONE_URL;
    const devices = process.env.RELAY_SESSIONS_PHONE_DEVICES;
    test.skip(
      !phoneUrl || !devices,
      "relay __sessions-dev was started without --phone",
    );
    const projectDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "relay-phone-e2e-project-")),
    );
    // What the page's policy refuses: any violation it reports, any style or script element.
    await page.addInitScript(() => {
      const found: string[] = [];
      (window as unknown as { __policy: string[] }).__policy = found;
      document.addEventListener("securitypolicyviolation", (event) =>
        found.push(`${event.violatedDirective} ${event.blockedURI}`),
      );
      new MutationObserver((records) => {
        for (const record of records)
          for (const node of record.addedNodes)
            if (
              node instanceof Element &&
              (node.tagName === "STYLE" ||
                (node.tagName === "SCRIPT" && !(node as HTMLScriptElement).src))
            )
              found.push(`added ${node.tagName}`);
      }).observe(document, { childList: true, subtree: true });
    });

    try {
      const { project } = await callEngine<{
        project: { id: string; name: string };
      }>(engineUrl!, token!, "project.add", { path: projectDir });
      await callEngine(engineUrl!, token!, "project.phone", {
        id: project.id,
        on: true,
      });

      // Pair with the code in the address, as the QR code of Settings opens it.
      const code = newPairingCode(devices!);
      const response = await page.goto(`${phoneUrl}/pair#${code}`);
      expect(response?.headers()["content-security-policy"]).toContain(
        "style-src 'self';",
      );
      await expect(page.locator('[data-slot="phone-pair-code"]')).toHaveValue(
        code,
      );
      expect(new URL(page.url()).pathname).toBe("/");
      expect(new URL(page.url()).hash).toBe("");
      await page.locator('[data-slot="phone-pair-name"]').fill("E2E phone");
      await page.locator('[data-slot="phone-pair-submit"]').click();
      await expect(page.locator('[data-slot="sessions-layout"]')).toBeVisible({
        timeout: 15_000,
      });
      const paired = JSON.parse(
        fs.readFileSync(path.join(devices!, "devices.json"), "utf8"),
      ) as { name: string }[];
      expect(paired.map((d) => d.name)).toEqual(["E2E phone"]);

      // The list is a drawer: its scroll lock adds no style element.
      await page.getByRole("button", { name: "Open sessions list" }).click();
      await expect(
        page.locator(
          `[data-slot="project-group"][data-project-id="${project.id}"]`,
        ),
      ).toBeVisible();
      await page.keyboard.press("Escape");

      // A turn with the fake provider.
      const newComposer = page.locator("#sessions-new-composer");
      await newComposer.fill("say hello from the phone");
      await page.locator('[data-slot="composer-send"]').click();
      await expect(
        page.locator('[data-slot="assistant-message"]').last(),
      ).toContainText("hello from the phone", { timeout: 15_000 });

      // Closed to phones on the Mac: the project and its session leave the page at once.
      await callEngine(engineUrl!, token!, "project.phone", {
        id: project.id,
        on: false,
      });
      await expect(page.locator('[data-slot="thread-header"]')).toHaveCount(0, {
        timeout: 15_000,
      });
      await expect(
        page.locator('[data-slot="new-session-empty"]'),
      ).toContainText("No project is open to phones.");
      // Opened again, it comes back.
      await callEngine(engineUrl!, token!, "project.phone", {
        id: project.id,
        on: true,
      });
      await expect(page.locator('[data-slot="new-session-empty"]')).toHaveCount(
        0,
        { timeout: 15_000 },
      );

      // Removed on the Mac (in another process): the next batch for the device ends its stream,
      // and the page asks to pair again.
      removeDevices(devices!);
      await callEngine(engineUrl!, token!, "project.phone", {
        id: project.id,
        on: false,
      });
      await expect(page.locator('[data-slot="phone-gone"]')).toHaveText(
        "This device is not paired any more.",
        { timeout: 15_000 },
      );
      await expect(page.locator('[data-slot="sessions-layout"]')).toHaveCount(
        0,
      );

      expect(
        await page.evaluate(
          () => (window as unknown as { __policy: string[] }).__policy,
        ),
      ).toEqual([]);
    } finally {
      fs.rmSync(projectDir, { recursive: true, force: true });
    }
  });
});
