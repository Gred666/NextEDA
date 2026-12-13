export type ProviderName = "anthropic" | "openai" | "gemini" | "openai-compatible";
export type BuiltinProvider = "anthropic" | "openai" | "gemini";
export type ReasoningEffort = "low" | "medium" | "high";

export interface ToolSpec {
  name: string;
  description: string;
  input_schema: Record<string, unknown>;
}

export interface TextBlock {
  type: "text";
  text: string;
  sig?: string;
}

export interface ImageBlock {
  type: "image";
  media_type: string;
  data: string;
}

export interface ToolResultBlock {
  type: "tool_result";
  call_id: string;
  name: string;
  is_error: boolean;
  blocks: Array<TextBlock | ImageBlock>;
}

export interface ThinkingBlock {
  type: "thinking";
  payload: Record<string, unknown>;
}

export interface ToolCallBlock {
  type: "tool_call";
  id: string;
  name: string;
  arguments: Record<string, unknown>;
  sig?: string;
  native?: Record<string, unknown>;
}

export type UserBlock = TextBlock | ImageBlock | ToolResultBlock;
export type AssistantBlock = ThinkingBlock | TextBlock | ToolCallBlock;

export interface UserMessage {
  role: "user";
  blocks: UserBlock[];
}

export interface AssistantMessage {
  role: "assistant";
  origin: ProviderName;
  blocks: AssistantBlock[];
}

export type NeutralMessage = UserMessage | AssistantMessage;

export interface TurnTarget {
  provider: ProviderName;
  model: string;
  effort: ReasoningEffort;
  apiKey?: string;
  baseUrl?: string;
  maxTokens?: number;
}

export interface ModelTurnInput {
  target: TurnTarget;
  system: string;
  tools: ToolSpec[];
  history: NeutralMessage[];
}
