import { expect, test } from "@playwright/test";

test("locates low-confidence lines without a source, then replays only the selected context", async ({ page }) => {
  await page.goto("/");
  const quality = page.getByRole("tab", { name: "质量" });
  await quality.click();
  const queue = page.getByRole("region", { name: "建议回听" });
  await expect(queue).toContainText("1 / 2");
  await expect(queue).toContainText("00:12 · 52%");
  await expect(queue.getByRole("button", { name: "定位原句" })).toBeVisible();
  await queue.getByRole("button", { name: "下一处回听" }).click();
  await expect(queue).toContainText("00:24 · 78%");
  await expect(page.locator(".segment-row.active")).toHaveAttribute("data-segment-id", "s4");
  await expect(queue.getByRole("button", { name: "下一处回听" })).toBeDisabled();
  await queue.getByRole("button", { name: "上一处回听" }).click();
  await expect(page.locator(".segment-row.active")).toHaveAttribute("data-segment-id", "s1");

  // Supply 30 seconds of silent PCM to exercise the browser's actual playback clock.
  await page.evaluate(async () => {
    const rate = 8000, count = rate * 30;
    const bytes = new Uint8Array(44 + count).fill(128, 44);
    const view = new DataView(bytes.buffer);
    const tag = (offset: number, text: string) => bytes.set(new TextEncoder().encode(text), offset);
    tag(0, "RIFF"); tag(8, "WAVEfmt "); tag(36, "data");
    view.setUint32(4, 36 + count, true);
    view.setUint32(16, 16, true);
    view.setUint16(20, 1, true);
    view.setUint16(22, 1, true);
    view.setUint32(24, rate, true);
    view.setUint32(28, rate, true);
    view.setUint16(32, 1, true);
    view.setUint16(34, 8, true);
    view.setUint32(40, count, true);
    const moduleUrl = "/src/core.mock.ts";
    const mock = await import(moduleUrl);
    mock.setMockAuthorizedMediaForTest(URL.createObjectURL(new Blob([bytes], { type: "audio/wav" })));
  });
  await page.getByRole("button", { name: "更多命令" }).click();
  await page.getByRole("menuitem", { name: "重新定位原片" }).click();
  const video = page.locator("video");
  await expect.poll(() => video.evaluate((el: HTMLVideoElement) => el.duration)).toBe(30);
  await quality.click();
  await queue.getByRole("button", { name: "回听原句" }).click();
  await expect(queue.getByRole("button", { name: "暂停回听" })).toBeVisible();
  await expect.poll(() => video.evaluate((el: HTMLVideoElement) => el.paused && el.currentTime >= 13.7)).toBeTruthy();
  expect(await video.evaluate((el: HTMLVideoElement) => el.currentTime)).toBeLessThan(14.4);
  await expect(page.getByRole("button", { name: "继续配置导出" })).toBeEnabled();
});
