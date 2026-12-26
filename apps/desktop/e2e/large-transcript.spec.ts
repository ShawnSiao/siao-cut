import {test,expect} from "@playwright/test";

test("windows ten thousand rows and keeps an IME editor mounted while scrolling",async({page})=>{
  await page.goto("/");
  await expect(page.locator(".segment-row").first()).toBeVisible();
  await page.evaluate(async()=>{
    const moduleUrl="/src/core.mock.ts";const mock=await import(moduleUrl);
    const project=(await mock.mockRun(["project","show","preview"])).project;
    project.transcript.segments=Array.from({length:10000},(_,index)=>({id:`large-${index}`,start:index*3,end:index*3+2,text:`字幕 ${index} Long transcript line ${index % 3 === 1 ? "" : "重点"}`,confidence:0.98}));
    project.transcript.words=[];project.translations={};project.edits=[];project.tasks=[];project.patchSets=[];project.workflows=[];
    project.subtitleQuality.issues=[];project.speechInsights.evidence=[];project.speechInsights.pauses=[];project.media.durationSeconds=30000;
    mock.setMockProjectForTest(project);await mock.mockRun(["project","list"]);
  });
  await page.getByRole("button",{name:"第二个本地项目",exact:true}).click();
  await page.getByRole("button",{name:"发布口播 · 草稿",exact:true}).click();
  await expect(page.locator("[data-virtual-total='10000']")).toBeVisible();
  expect(await page.locator(".segment-row").count()).toBeLessThan(35);
  const editor=page.locator("[data-segment-id='large-0'] textarea").first();
  await editor.focus();
  await editor.dispatchEvent("compositionstart");
  await editor.fill("中文输入组合中重点");
  await page.evaluate(()=>{
    const node=document.querySelector<HTMLTextAreaElement>("[data-segment-id='large-0'] textarea")!;
    (window as unknown as {pinnedEditor:HTMLTextAreaElement}).pinnedEditor=node;
    const list=document.querySelector<HTMLElement>(".segment-list")!;list.scrollTop=500000;list.dispatchEvent(new Event("scroll"));
  });
  await expect(page.locator("[data-segment-id='large-0']")).toHaveCount(1);
  expect(await page.evaluate(()=>{const pinned=(window as unknown as {pinnedEditor:HTMLTextAreaElement}).pinnedEditor;return pinned.isConnected&&document.activeElement===pinned;})).toBe(true);
  expect(await page.locator(".segment-row").count()).toBeLessThan(35);
  await editor.dispatchEvent("compositionend");
  await expect(page.locator("[data-segment-id='large-0'] .field-save-status").first()).toHaveText("已保存");
  expect(await page.evaluate(()=>{const pinned=(window as unknown as {pinnedEditor:HTMLTextAreaElement}).pinnedEditor;return pinned.isConnected&&pinned.value==="中文输入组合中重点";})).toBe(true);
  await page.locator(".segment-list").evaluate((node)=>node.dispatchEvent(new CustomEvent("transcript-locate",{detail:"large-9999"})));
  await expect(page.locator("[data-segment-id='large-9999']")).toBeVisible();

  const timeline = page.locator(".subtitle-timeline-panel");
  const buttons = timeline.locator(".subtitle-timeline-segment");
  await expect(buttons).toHaveCount(0);
  await page.locator(".selection-scope").click();
  await timeline.getByRole("button", { name: "展开时间线" }).click();
  await expect(buttons.first()).toHaveClass(/selected/);
  expect(await buttons.count()).toBeLessThan(200);
  await expect(timeline.locator(".subtitle-timeline-navigator path")).toHaveCount(2);
  const scroll = timeline.locator(".subtitle-timeline-scroll");
  await scroll.evaluate(node => { node.scrollLeft = node.scrollWidth; });
  const last = timeline.getByRole("button", { name: /^字幕 10000，/ });
  await expect(last).toBeVisible();
  await last.focus();
  await last.press("Enter");
  await expect(timeline.locator(".subtitle-timeline-segment.selected")).toHaveCount(1);
  await expect(last).toHaveClass(/selected/);
  expect(await buttons.count()).toBeLessThan(200);
  await timeline.getByRole("button", { name: "收起时间线" }).click();
  await expect(buttons).toHaveCount(0);

  await page.locator(".selection-scope").click();
  await page.getByRole("region", { name: "字幕结构工具栏" }).getByRole("button", { name: "偏移" }).click();
  const offset = page.getByRole("dialog", { name: "批量偏移字幕" });
  await offset.getByLabel(/统一偏移/).fill("0.250");
  await offset.getByRole("button", { name: "确认偏移 10000 段" }).click();
  await expect(offset).toBeHidden();
  await expect(page.getByText(/已将 10000 段字幕批量偏移 \+0.250 秒/)).toBeVisible();
  await expect(page.getByLabel("项目命令").getByRole("button", { name: "撤销" })).toBeEnabled();

  await page.locator('input[title="Ctrl+F"]').fill("重点");
  await expect(page.locator("[data-virtual-total='6667']")).toBeVisible();
  const scope = page.locator(".selection-scope");
  if ((await scope.textContent())?.includes("仅保留当前")) await scope.click();
  await scope.click();
  await page.getByRole("region", { name: "字幕结构工具栏" }).getByRole("button", { name: "偏移" }).click();
  await offset.getByLabel(/统一偏移/).fill("0.100");
  await offset.getByRole("button", { name: "确认偏移 6667 段" }).click();
  await expect(offset).toBeHidden();
  expect(await page.evaluate(async () => {
    const moduleUrl = "/src/core.mock.ts";
    const mock = await import(moduleUrl);
    const {project} = await mock.mockRun(["project", "show", "preview"]);
    return project.transcript.segments.every((s:{start:number}, i:number) =>
      Math.abs(s.start - (i * 3 + (i % 3 === 1 ? 0.25 : 0.35))) < 1e-8);
  })).toBe(true);
  await page.getByLabel("项目命令").getByRole("button", { name: "撤销" }).click();
  await expect(page.getByText("已撤销上一步项目修改。")).toBeVisible();
  await expect(page.getByLabel("项目命令").getByRole("button", { name: "重做" })).toBeEnabled();
});
