// Ochre's Pi extension (T3's `mcpExtensionSource.ts`), passed to every session with `--extension`.
// It owns four things: the permission modes (Pi leaves tool policy to extensions), Ochre's own MCP
// server as Pi tools, the service tier Ochre sets before a turn, and skill chips in a prompt.
// No Ochre imports: Pi and typebox resolve from the user's Pi install.
import { stripFrontmatter, type ExtensionAPI } from "@earendil-works/pi-coding-agent";
import * as NodeCrypto from "node:crypto";
import * as NodeFSP from "node:fs/promises";
import * as NodePath from "node:path";
import { Type } from "typebox";

const URL_ENV = "OCHRE_MCP_URL";
const TOKEN_ENV = "OCHRE_MCP_BEARER_TOKEN";
const RUNTIME_MODE_ENV = "OCHRE_PI_RUNTIME_MODE";
const EXTENSION_PATH_ENV = "OCHRE_PI_EXTENSION_PATH";
const INSTRUCTIONS = __OCHRE_INSTRUCTIONS__;
const SERVICE_TIER_COMMAND = "ochre-service-tier";
const PROTOCOL = "2025-06-18";
const TOOL_PREFIX = "mcp__ochre__";
const READ_ONLY_TOOLS = new Set(["read", "grep", "find", "ls"]);
const FILE_CHANGE_TOOLS = new Set(["edit", "write"]);

type RuntimeMode = "approval-required" | "auto-accept-edits" | "full-access";
type JsonRpcResponse = {
  readonly id?: number | string;
  readonly result?: unknown;
  readonly error?: { readonly message?: string };
};
type McpTool = {
  readonly name: string;
  readonly description?: string;
  readonly inputSchema?: Record<string, unknown>;
  readonly annotations?: { readonly readOnlyHint?: boolean };
};

function env(name: string): string | undefined {
  const value = process.env[name];
  return value && value.length > 0 ? value : undefined;
}

function runtimeMode(): RuntimeMode {
  const value = env(RUNTIME_MODE_ENV);
  return value === "approval-required" || value === "auto-accept-edits" || value === "full-access"
    ? value
    : "full-access";
}

// "Always allow this session" keys on this text, so a cut summary ends with the full input's hash:
// calls that differ only past the cut get separate grants.
function toolInputSummary(input: unknown): string {
  let text: string;
  try {
    text = JSON.stringify(input, null, 2) ?? String(input);
  } catch {
    text = String(input);
  }
  if (text.length <= 4_000) return text;
  const hash = NodeCrypto.createHash("sha256").update(text, "utf16le").digest("hex");
  return text.slice(0, 4_000) + "\n... " + (text.length - 4_000) +
    " more characters not shown (sha256 " + hash + ")";
}

function parseSseOrJson(body: string, contentType: string): JsonRpcResponse {
  if (contentType.includes("text/event-stream")) {
    for (const line of body.split("\n")) {
      const trimmed = line.startsWith("data:") ? line.slice(5).trim() : "";
      if (trimmed.length === 0) continue;
      const parsed = JSON.parse(trimmed) as JsonRpcResponse;
      if (parsed.id !== undefined || parsed.result !== undefined || parsed.error !== undefined) {
        return parsed;
      }
    }
    throw new Error("MCP SSE response had no JSON-RPC payload.");
  }
  return JSON.parse(body) as JsonRpcResponse;
}

function jsonSchemaToTypebox(schema: Record<string, unknown> | undefined) {
  const unsafe = (Type as { Unsafe?: (value: unknown) => unknown }).Unsafe;
  if (typeof unsafe === "function" && schema !== undefined) {
    // A zero-argument tool may omit "properties", which some OpenAI-compatible servers reject.
    return unsafe({
      ...schema,
      type: schema.type ?? "object",
      ...(schema.properties === undefined ? { properties: {} } : {}),
    });
  }
  return Type.Object({}, { additionalProperties: true });
}

type ModelContent =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string };

function mcpModelContent(result: unknown): ModelContent[] {
  if (result === null || result === undefined) return [];
  if (typeof result !== "object") return [{ type: "text", text: String(result) }];
  const record = result as {
    readonly content?: ReadonlyArray<{
      readonly type?: string;
      readonly text?: string;
      readonly data?: string;
      readonly mimeType?: string;
    }>;
    readonly structuredContent?: unknown;
  };
  const content: ModelContent[] = [];
  if (Array.isArray(record.content)) {
    for (const part of record.content) {
      if (part?.type === "text" && typeof part.text === "string") {
        content.push({ type: "text", text: part.text });
      } else if (part?.type === "image" && typeof part.data === "string" && typeof part.mimeType === "string") {
        content.push({ type: "image", data: part.data, mimeType: part.mimeType });
      }
    }
  }
  if (content.length === 0) {
    content.push({ type: "text", text: JSON.stringify(record.structuredContent ?? result) });
  }
  return content;
}

function isMcpToolError(result: unknown): boolean {
  return typeof result === "object" && result !== null && "isError" in result &&
    (result as { isError?: unknown }).isError === true;
}

function createMcpClient(endpoint: string, token: string) {
  let nextId = 1;
  let sessionId: string | undefined;

  const headers = (): Record<string, string> => {
    const next: Record<string, string> = {
      accept: "application/json, text/event-stream",
      authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
      "content-type": "application/json",
      "mcp-protocol-version": PROTOCOL,
    };
    if (sessionId !== undefined) next["mcp-session-id"] = sessionId;
    return next;
  };

  const request = async (method: string, params?: unknown, signal?: AbortSignal) => {
    const id = nextId++;
    const response = await fetch(endpoint, {
      method: "POST",
      headers: headers(),
      body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
      signal,
    });
    const nextSession = response.headers.get("mcp-session-id");
    if (nextSession) sessionId = nextSession;
    const body = await response.text();
    if (!response.ok) {
      throw new Error(`MCP ${method} failed (${response.status}): ${body.slice(0, 400)}`);
    }
    if (body.length === 0) return undefined;
    const parsed = parseSseOrJson(body, response.headers.get("content-type") ?? "");
    if (parsed.error) throw new Error(parsed.error.message ?? `MCP ${method} returned an error`);
    return parsed.result;
  };

  const notify = async (method: string, params?: unknown, signal?: AbortSignal) => {
    await fetch(endpoint, {
      method: "POST",
      headers: headers(),
      body: JSON.stringify({ jsonrpc: "2.0", method, params }),
      signal,
    });
  };

  return {
    async connect(signal?: AbortSignal) {
      await request(
        "initialize",
        {
          protocolVersion: PROTOCOL,
          capabilities: {},
          clientInfo: { name: "ochre-pi-mcp", version: "1.0.0" },
        },
        signal,
      );
      await notify("notifications/initialized", {}, signal).catch(() => undefined);
    },
    async listTools(signal?: AbortSignal) {
      const tools: McpTool[] = [];
      let cursor: string | undefined;
      do {
        const result = (await request(
          "tools/list",
          cursor === undefined ? {} : { cursor },
          signal,
        )) as { tools?: McpTool[]; nextCursor?: string } | undefined;
        tools.push(...(result?.tools ?? []));
        cursor = result?.nextCursor;
      } while (cursor);
      return tools;
    },
    async callTool(name: string, args: Record<string, unknown>, signal?: AbortSignal) {
      return request("tools/call", { name, arguments: args }, signal);
    },
  };
}

export default async function ochreExtension(pi: ExtensionAPI) {
  // RPC has no trust prompt, so Pi skips an untrusted folder's protected resources. Session
  // replacement reruns this factory, so check each session's first turn. An explicit --no-approve
  // is deliberate and stays quiet.
  let projectTrustChecked = false;
  pi.on("before_agent_start", (_event, ctx) => {
    if (projectTrustChecked) return;
    projectTrustChecked = true;
    if (ctx.isProjectTrusted() || process.argv.some((arg) => arg === "--no-approve" || arg === "-na")) return;
    ctx.ui.notify(
      `Pi did not load project settings, extensions, skills, prompts, MCP servers or system prompt files for ${ctx.cwd} because the folder is not trusted. To load them, run the configured Pi binary there with the same PI_CODING_AGENT_DIR (if set), trust the folder or its parent with /trust, then start a new thread in that same worktree. To trust every project, add --approve to Pi's extra arguments in Ochre settings; to keep them off without this notice, add --no-approve.`,
      "warning",
    );
  });

  // Keep skill chips in the request. Pi expands only one leading /skill: command, so use its own
  // frontmatter loader for every selected chip here.
  pi.on("input", async (event, ctx) => {
    if (!/\p{Sc}/u.test(event.text)) return;
    const commands = pi.getCommands().filter((command) => command.source === "skill");
    const nativeSkill = /^\/skill:([^ ]+)(?: |$)/.exec(event.text)?.[1];
    const seen = new Set<string>(nativeSkill === undefined ? [] : [nativeSkill]);
    const blocks: string[] = [];
    for (const match of event.text.matchAll(/(^|\s)\p{Sc}([^\s]+)(?=\s|$)/gu)) {
      const name = match[2];
      if (name === undefined || seen.has(name)) continue;
      const command = commands.find((candidate) => candidate.name === "skill:" + name);
      if (command === undefined) continue;
      seen.add(name);
      const path = command.sourceInfo.path;
      try {
        const body = stripFrontmatter(await NodeFSP.readFile(path, "utf8")).trim();
        blocks.push(
          `<skill name="${name}" location="${path}">\nReferences are relative to ${NodePath.dirname(path)}.\n\n${body}\n</skill>`,
        );
      } catch {
        ctx.ui.notify(`Could not load skill ${name} from ${path}.`, "error");
      }
    }
    if (blocks.length === 0) return;
    return { action: "transform", text: event.text + "\n\n" + blocks.join("\n\n"), images: event.images };
  });

  // Pi has no service tier setting, so Ochre sets one through this command before each turn. Only a
  // tier the active model advertises is sent; Standard sends none.
  let serviceTier: string | undefined;
  pi.registerCommand(SERVICE_TIER_COMMAND, {
    description: "Set the service tier Ochre sends with provider requests",
    handler: async (args) => {
      serviceTier = args.trim() || undefined;
    },
  });

  // An image whose declared type disagrees with its bytes makes Anthropic reject the request, and it
  // stays in history. Relabel every image from its bytes before each model call.
  const imageMimeType = (data: string): string | undefined => {
    const bytes = Buffer.from(data.slice(0, 16), "base64");
    const startsWith = (signature: readonly number[], offset = 0) =>
      signature.every((byte, index) => bytes[offset + index] === byte);
    if (startsWith([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return "image/png";
    if (startsWith([0xff, 0xd8, 0xff])) return "image/jpeg";
    if (startsWith([0x47, 0x49, 0x46, 0x38, 0x37, 0x61]) || startsWith([0x47, 0x49, 0x46, 0x38, 0x39, 0x61])) return "image/gif";
    if (startsWith([0x52, 0x49, 0x46, 0x46]) && startsWith([0x57, 0x45, 0x42, 0x50], 8)) return "image/webp";
    return undefined;
  };
  pi.on("context", (event) => {
    let changed = false;
    const messages = event.messages.map((message) => {
      const content = (message as { content?: unknown }).content;
      if (!Array.isArray(content)) return message;
      let relabelled = false;
      const next = content.map((block) => {
        if (block?.type !== "image" || typeof block.data !== "string") return block;
        const mimeType = imageMimeType(block.data);
        if (mimeType === undefined || mimeType === block.mimeType) return block;
        relabelled = true;
        return { ...block, mimeType };
      });
      if (!relabelled) return message;
      changed = true;
      return { ...message, content: next };
    });
    if (changed) return { messages };
  });

  pi.on("before_provider_request", (event, ctx) => {
    const payload = event.payload;
    if (typeof payload !== "object" || payload === null || Array.isArray(payload)) return;
    const replacement = { ...payload } as Record<string, unknown>;
    let changed = false;
    // Upstream context-budgeting workaround: OpenRouter can reject even a short conversation when
    // pi-ai reserves almost all remaining context for output.
    if (ctx.model?.provider === "openrouter") {
      for (const key of ["max_tokens", "max_completion_tokens"]) {
        const limit = replacement[key];
        if (typeof limit === "number" && Number.isFinite(limit) && limit > 32_768) {
          replacement[key] = 32_768;
          changed = true;
        }
      }
    }
    const tiers = (ctx.model as { serviceTiers?: unknown } | undefined)?.serviceTiers;
    if (serviceTier !== undefined && Array.isArray(tiers) && tiers.some((tier) => tier?.id === serviceTier)) {
      replacement.service_tier = serviceTier;
      changed = true;
    }
    if (changed) return replacement;
  });

  // Pi leaves permission policy to extensions: Pi's public blocking tool hook gives the runtime
  // modes their meaning. Only Pi's own read tools are known to be read-only.
  const readOnlyMcpTools = new Set<string>();
  const isReadOnlyMcpTool = (name: string) => {
    const extensionPath = env(EXTENSION_PATH_ENV);
    if (extensionPath === undefined || !readOnlyMcpTools.has(name) || typeof pi.getAllTools !== "function") return false;
    // A user extension may own the same name. Only this bridge may inherit the read-only hint.
    return pi.getAllTools().some((tool) => tool.name === name &&
      typeof tool.sourceInfo?.path === "string" &&
      NodePath.resolve(tool.sourceInfo.path) === NodePath.resolve(extensionPath));
  };

  pi.on("tool_call", async (event, ctx) => {
    const mode = runtimeMode();
    if (mode === "full-access") return;
    if (READ_ONLY_TOOLS.has(event.toolName) || isReadOnlyMcpTool(event.toolName)) return;
    if (mode === "auto-accept-edits" && FILE_CHANGE_TOOLS.has(event.toolName)) return;
    const approved = await ctx.ui.confirm(
      `Allow ${event.toolName}?`,
      toolInputSummary(event.input),
      { signal: ctx.signal },
    );
    if (!approved) {
      return { block: true, reason: `${event.toolName} was declined in Ochre.` };
    }
  });

  const endpoint = env(URL_ENV);
  const token = env(TOKEN_ENV);
  if (endpoint === undefined || token === undefined) {
    pi.on("session_start", async (_event, ctx) => {
      ctx.ui.notify("Ochre MCP unavailable: OCHRE_MCP_URL or OCHRE_MCP_BEARER_TOKEN is missing.", "warning");
    });
    return;
  }

  const client = createMcpClient(endpoint, token);
  let started: Promise<void> | undefined;

  const registerTools = (catalog: ReadonlyArray<McpTool>) => {
    for (const tool of catalog) {
      const toolName = `${TOOL_PREFIX}${tool.name}`;
      if (tool.annotations?.readOnlyHint === true) readOnlyMcpTools.add(toolName);
      pi.registerTool({
        name: toolName,
        label: tool.name,
        description: tool.description ?? tool.name,
        parameters: jsonSchemaToTypebox(tool.inputSchema),
        async execute(_toolCallId, params, signal) {
          const result = await client.callTool(tool.name, (params ?? {}) as Record<string, unknown>, signal);
          const content = mcpModelContent(result);
          if (isMcpToolError(result) && !content.some((part) => part.type === "text" && part.text.length > 0)) {
            content.push({ type: "text", text: "MCP tool ochre/" + tool.name + " returned an error" });
          }
          return {
            content,
            details: { server: "ochre", tool: tool.name },
            ...(isMcpToolError(result) ? { isError: true } : {}),
          };
        },
      });
    }
  };

  const ensureStarted = () => {
    if (started !== undefined) return started;
    const attempt = (async () => {
      const signal = AbortSignal.timeout(10_000);
      await client.connect(signal);
      registerTools(await client.listTools(signal));
    })();
    started = attempt;
    void attempt.catch(() => {
      if (started === attempt) started = undefined;
    });
    return attempt;
  };

  // Extensions load before builtins, and Pi keeps the first registration of a tool name: register
  // now, and retry a failed connection at session_start.
  await ensureStarted().catch(() => undefined);

  pi.on("session_start", async (_event, ctx) => {
    try {
      await ensureStarted();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      ctx.ui.notify(`Ochre MCP unavailable: ${message}`, "warning");
    }
  });

  // Keep guidance in the system prompt so leading slash commands still expand.
  pi.on("before_agent_start", (event) => {
    const sections = event.systemPromptOptions?.sections;
    if (sections && typeof sections === "object" && event.systemPromptOptions?.forceSystemPrompt === undefined) {
      sections.ochre_orchestration = INSTRUCTIONS;
      return undefined;
    }
    return { systemPrompt: event.systemPrompt + "\n\n" + INSTRUCTIONS };
  });
}
