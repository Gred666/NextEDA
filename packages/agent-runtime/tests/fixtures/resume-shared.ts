/** What the killed child process and the test that reopens its session must agree on. */
export const target = (wire: string, url: string) => ({
  ...(wire === "anthropic"
    ? { provider: "anthropic", model: "claude-opus-5-6" }
    : { provider: "deepseek", model: "deepseek-v4-pro" }),
  baseUrl: url,
  apiKey: "test-key",
});

const tool = (name: string, readOnlyHint: boolean) => ({
  name,
  description: name,
  input_schema: { type: "object", properties: {} },
  annotations: { readOnlyHint },
});

export const tools = [tool("workspace_read_file", true), tool("workspace_create_workcopy", false)];
