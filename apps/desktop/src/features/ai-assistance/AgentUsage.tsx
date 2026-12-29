const count = (value: unknown) =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;

export function AgentUsage({ usage, english }: { usage: unknown; english: boolean }) {
  if (!usage || typeof usage !== "object") return null;
  const data = usage as Record<string, unknown>;
  const batches = count(data.attempted_batches);
  if (!batches) return null;
  const reported = count(data.reported_batches);
  const total = count(data.total_tokens);
  const text = (zh: string, en: string) => english ? en : zh;
  const format = (n: number) => n.toLocaleString(english ? "en-US" : "zh-CN");
  const coverage = (n: number) => text("（" + n + "/" + batches + " 批）", " (" + n + "/" + batches + " batches)");
  const parts = [total === undefined ? text("Token 总量未知", "Token total unknown")
    : (data.complete === true ? "" : text("已知 ", "Known ")) + format(total) + text(" Token", " tokens")];
  if (total !== undefined && data.complete !== true) {
    parts.push(text("用量不完整", "Partial usage") + (reported !== undefined && reported < batches ? coverage(reported) : ""));
  }
  const append = (name: string, value: unknown, covered: unknown) => {
    const amount = count(value);
    const n = count(covered);
    if (amount !== undefined) parts.push(name + " " + format(amount) + (n !== undefined && n < batches ? coverage(n) : ""));
  };
  append(text("输入", "Input"), data.input_tokens, data.input_batches);
  append(text("其中缓存", "Cached input"), data.cached_input_tokens, data.cached_batches);
  append(text("输出", "Output"), data.output_tokens, data.output_batches);
  return <small>{parts.join(" · ")}</small>;
}
