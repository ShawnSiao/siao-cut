import { expect, test } from "@playwright/test";

test("limits new batches, reports actual usage and confirms a clean proofread without proposing edits", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "更多命令" }).click();
  await page.getByRole("menuitem", { name: "重新定位原片" }).click();
  const editor = page.getByLabel("00:13 字幕文本");
  const original = await editor.inputValue();
  await page.evaluate(async () => {
    const approvalUrl = "/src/domains/ai-approval-client.ts";
    const reviewUrl = "/src/domains/agent-review-client.ts";
    const sessionUrl = "/src/domains/project-session-client.ts";
    const { aiApprovalClient } = await import(approvalUrl);
    const { agentReviewClient } = await import(reviewUrl);
    const { projectSessionClient } = await import(sessionUrl);
    const execute = aiApprovalClient.execute;
    const review = projectSessionClient.review;
    let taskId = "";
    aiApprovalClient.execute = async (id: string, limit: number) => {
      if (limit !== 1) throw new Error("Batch limit missing");
      const result = await execute(id, limit);
      taskId = result.agentRun.taskId;
      agentReviewClient.getAgentRun = async () => ({
        ...result, agentRun: { ...result.agentRun, status: "completed",
          usage: { attempted_batches: 1, reported_batches: 1, total_tokens: 170, complete: true } },
      });
      return result;
    };
    // Like the native workspace query, the project itself carries no fresh patch sets.
    projectSessionClient.review = async (id: string) => {
      const state = await review(id);
      if (taskId) state.patchSets = [{ id: "clean", taskId, kind: "proofread", status: "no_changes", items: [] }];
      return state;
    };
  });
  await page.getByLabel("Agent 工作流").selectOption("proofread");
  await page.getByRole("button", { name: "开始 AI 辅助" }).click();
  const dialog = page.getByRole("dialog", { name: "确认 AI 辅助" });
  await dialog.getByRole("radio", { name: /本机 Codex/ }).check();
  const budget = dialog.getByRole("spinbutton", { name: "本次发送批次上限" });
  await budget.fill("0");
  await expect(dialog.getByRole("checkbox")).toBeDisabled();
  await expect(dialog.getByText(/当前不会发送/)).toBeVisible();
  await budget.fill("1");
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "确认并执行" }).click();
  await expect(page.getByText("校对完成，没有需要修改的字幕。")).toBeVisible();
  await expect(page.getByText("170 Token").first()).toBeVisible();
  await expect(editor).toHaveValue(original);
});
