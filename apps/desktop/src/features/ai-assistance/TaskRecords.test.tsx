import "@testing-library/jest-dom/vitest";
import { render, screen, fireEvent, cleanup } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { TaskRecords } from "./TaskRecords";
import type { Task } from "../../types";
afterEach(() => { cleanup(); localStorage.clear(); vi.restoreAllMocks(); });
const task = { id: "failed1", kind: "polish", status: "failed", attemptCount: 1, createdAt: "2026-01-01", baseVersionId: "v1" } as Task;
function open() { fireEvent.click(document.querySelector(".task-records > summary")!); }
it("archives failures persistently, restores them and resurfaces new attempts", () => {
  const props = { projectId: "p1", tasks: [task], onRetry: vi.fn(), pending: {} };
  const view = render(<TaskRecords {...props}/>); open();
  fireEvent.click(screen.getByRole("button", { name: "归档" }));
  expect(screen.queryByRole("button", { name: "重新排队" })).not.toBeInTheDocument();
  view.unmount();
  const next = render(<TaskRecords {...props}/>); open();
  expect(screen.getByText("暂无记录")).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("记录筛选"), { target: { value: "archived" } });
  fireEvent.click(screen.getByRole("button", { name: "恢复显示" }));
  fireEvent.change(screen.getByLabelText("记录筛选"), { target: { value: "attention" } });
  fireEvent.click(screen.getByRole("button", { name: "归档全部旧失败" }));
  next.rerender(<TaskRecords {...props} tasks={[{ ...task, attemptCount: 2 }]}/>);
  expect(screen.getByRole("button", { name: "重新排队" })).toBeInTheDocument();
});
it("does not archive running or review results and reports storage failure", () => {
  render(<TaskRecords projectId="p2" tasks={[task, { ...task, id: "active", status: "running" }]} onRetry={vi.fn()} pending={{}}/>); open();
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("full"); });
  fireEvent.click(screen.getByRole("button", { name: "归档全部旧失败" }));
  expect(screen.getByRole("alert")).toHaveTextContent("保存失败");
  expect(screen.getByRole("button", { name: "重新排队" })).toBeInTheDocument();
});

it("shows partial and zero usage separately and prefers a live run over its saved receipt", () => {
  const props = {
    projectId: "p1", tasks: [task, { ...task, id: "older" }], onRetry: vi.fn(), pending: {},
    usageByTask: new Map([
      [task.id, { attempted_batches: 1, reported_batches: 1, complete: true, total_tokens: 800 }],
      ["older", { attempted_batches: 2, reported_batches: 1, complete: false, total_tokens: 90 }],
    ]),
    currentRun: { taskId: task.id, usage: { attempted_batches: 2, reported_batches: 0, complete: false, total_tokens: null, input_tokens: 0, input_batches: 1 } },
  };
  const view = render(<TaskRecords {...props}/>); open();
  screen.getAllByText("详情").forEach(summary => fireEvent.click(summary));
  expect(screen.getByText("已知 90 Token · 用量不完整（1/2 批）")).toBeVisible();
  expect(screen.getByText("Token 总量未知 · 输入 0（1/2 批）")).toBeVisible();
  expect(screen.queryByText(/800 Token/)).not.toBeInTheDocument();
  view.rerender(<TaskRecords {...props} english currentRun={null}/>);
  expect(screen.getByText("800 tokens")).toBeVisible();
  expect(screen.getByText("Known 90 tokens · Partial usage (1/2 batches)")).toBeVisible();
});

it("displays cached tokens as included in input and never claims complete usage after a retry", () => {
  const usage = {
    attempted_batches: 20, reported_batches: 20, complete: true, total_tokens: 2400,
    input_tokens: 2000, output_tokens: 400, cached_input_tokens: 600,
  };
  const props = { projectId: "p1", tasks: [task], onRetry: vi.fn(), pending: {} };
  const view = render(<TaskRecords {...props} currentRun={{ taskId: task.id, usage }}/>); open();
  fireEvent.click(screen.getByText("详情"));
  expect(screen.getByText("2,400 Token · 输入 2,000 · 其中缓存 600 · 输出 400")).toBeVisible();
  view.rerender(<TaskRecords {...props} currentRun={{ taskId: task.id, usage: { ...usage, complete: false } }}/>);
  expect(screen.getByText(/已知 2,400 Token · 用量不完整/)).toBeVisible();
});
