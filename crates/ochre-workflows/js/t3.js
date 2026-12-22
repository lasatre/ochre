// The `T3` API of a workflow file, on the real Effect v4 runtime. A body is replayed from the top
// on every drive: each primitive asks the host's journal (`__op`) for its stored result first.
(() => {
  "use strict";
  const E = Effect;
  const S = Schema;
  const O = Option;
  const D = Duration;
  const X = __Exit;
  const C = __Cause;

  const host = (name, arg) => {
    const r = __op(name, JSON.stringify(arg === undefined ? null : arg));
    return r === "" ? undefined : JSON.parse(r);
  };

  // ---- shared helpers -------------------------------------------------------------------------

  const listed = (keys) => keys.map((key) => `\`${key}\``).join(", ");
  const checkOptions = (what, options, allowed) => {
    if (options === undefined || options === null) return;
    if (typeof options !== "object" || Array.isArray(options)) {
      throw new Error(`${what}'s options must be an object.`);
    }
    const unknown = Object.keys(options).filter((key) => !allowed.includes(key));
    if (unknown.length === 0) return;
    throw new Error(`${what} does not take ${listed(unknown)}. It takes ${listed(allowed)}.`);
  };
  const durationOf = (what, input) => {
    const found = D.fromInput(input);
    if (O.isNone(found)) {
      throw new Error(`${what} cannot read ${JSON.stringify(input)} as a duration. Write one such as "5 minutes".`);
    }
    return found.value;
  };
  const msOf = (what, input) => D.toMillis(durationOf(what, input));
  const cut = (text) => (text.length > 2000 ? `${text.slice(0, 1997)}...` : text);
  const text = (error) => {
    if (typeof error === "string") return cut(error);
    if (typeof error !== "object" || error === null) return String(error);
    const message =
      typeof error.message === "string" && error.message !== ""
        ? error.message
        : typeof error.reason === "string"
          ? error.reason
          : "Unknown error";
    return cut(error.cause === undefined ? message : `${message}: ${text(error.cause)}`);
  };

  const ANY = S.UndefinedOr ? S.UndefinedOr(S.Json) : S.Json;
  const codecs = new WeakMap();
  const codecOf = (schema) => {
    let found = codecs.get(schema);
    if (found === undefined) {
      const codec = S.toCodecJson(schema);
      found = { encode: S.encodeUnknownSync(codec), decode: S.decodeUnknownSync(codec) };
      codecs.set(schema, found);
    }
    return found;
  };
  const encodeFor = (schema, value) => {
    const encoded = codecOf(schema ?? ANY).encode(value);
    return encoded === undefined ? null : encoded;
  };
  const decodeFor = (schema, value) => codecOf(schema ?? ANY).decode(value);

  const state = {
    run: { id: "" },
    workflow: "",
    names: new Set(),
    counters: { title: 0, tags: 0, subject: 0 },
    pools: {},
    stepDepth: 0,
    mode: "body",
  };

  class StopRun {
    constructor(kind, reason) {
      this.kind = kind;
      this.reason = reason;
    }
    get message() {
      return this.reason;
    }
  }

  const claim = (name, internal = false) => {
    if (typeof name !== "string" || name === "") {
      throw new Error("Every step needs a name, as text.");
    }
    if (name === "onEnd" && !internal) {
      throw new Error(
        `"onEnd" is the name of workflow ${state.workflow}'s cleanup step. Name this step something else.`,
      );
    }
    if (name.startsWith("@pool:") && !internal) {
      throw new Error(
        `Names starting with "@pool:" are kept for the steps that queue for a place in a pool. Name "${name}" in workflow ${state.workflow} something else.`,
      );
    }
    if (state.names.has(name)) {
      throw new Error(`Two steps in workflow ${state.workflow} are named "${name}". Names are unique in a run.`);
    }
    state.names.add(name);
  };

  const never = E.never;
  const pauseHere = (name, reason, held) => {
    host("jput", { name, status: "failed", error: reason });
    host("pause", { reason: `${name}: ${reason}`, held });
    return never;
  };

  // ---- step -------------------------------------------------------------------------------------

  const stepOptions = (what, options) => {
    checkOptions(what, options, ["returns", "retry"]);
    checkOptions(`${what}'s retry`, options?.retry, ["times", "schedule"]);
  };

  const stepImpl = (what, name, options, code, attempt) =>
    E.suspend(() => {
      stepOptions(what, options);
      claim(name);
      const returns = options?.returns;
      const row = host("jget", { name });
      if (row && row.status === "done") {
        if (attempt) {
          return E.succeed(
            row.value.outcome === "done"
              ? { outcome: "done", value: decodeFor(returns, row.value.value) }
              : row.value,
          );
        }
        return E.succeed(decodeFor(returns, row.value));
      }
      host("jput", { name, kind: "step", status: "running" });
      const retry = options?.retry ?? { times: 0 };
      const once = E.ensuring(
        E.suspend(() => {
          state.stepDepth++;
          state.stepName = name;
          state.signalsSent = new Map();
          return code;
        }).pipe(
          // A step that throws is a failed try like any other, so `retry` runs it again.
          E.catchCause((cause) =>
            C.hasDies(cause) && !C.hasInterrupts(cause) ? E.fail(C.squash(cause)) : E.failCause(cause),
          ),
        ),
        E.sync(() => {
          state.stepDepth--;
        }),
      );
      const tried =
        retry.times > 0
          ? E.retry(once, retry.schedule === undefined ? { times: retry.times } : { times: retry.times, schedule: retry.schedule })
          : once;
      return E.matchCauseEffect(tried, {
        onSuccess: (value) => {
          let json;
          try {
            json = encodeFor(returns, value);
          } catch (error) {
            return failed(C.fail ? C.fail(error) : error, text(error));
          }
          host("jput", { name, kind: "step", status: "done", value: attempt ? { outcome: "done", value: json } : json });
          return E.succeed(attempt ? { outcome: "done", value } : value);
        },
        onFailure: (cause) => failed(cause, text(C.squash(cause))),
      });

      function failed(cause, reason) {
        if (C.hasInterruptsOnly && C.hasInterruptsOnly(cause)) return E.failCause(cause);
        if (attempt) {
          const value = { outcome: "failed", reason };
          host("jput", { name, kind: "step", status: "done", value });
          return E.succeed(value);
        }
        return pauseHere(name, reason, false);
      }
    });

  const step = Object.assign(
    (name, options, code) => stepImpl(`step("${name}")`, name, options, code, false),
    { try: (name, options, code) => stepImpl(`step.try("${name}")`, name, options, code, true) },
  );

  // ---- title, tags, subject ---------------------------------------------------------------------

  const noteOf = (kind, apply) =>
    E.sync(() => {
      const n = state.counters[kind]++;
      const name = `${kind}/${n}`;
      claim(name, true);
      const row = host("jget", { name });
      const value = apply(row);
      if (!row) host("jput", { name, kind, status: "done", value });
    });

  const title = (value) =>
    noteOf("title", () => {
      if (typeof value !== "string") throw new Error("title takes the text to show.");
      const shown = value.length > 200 ? value.slice(0, 200) : value;
      host("runset", { field: "title", value: shown });
      return shown;
    });
  const tags = (list) =>
    noteOf("tags", () => {
      if (!Array.isArray(list) || list.some((tag) => typeof tag !== "string")) {
        throw new Error("tags takes a list of text.");
      }
      host("runset", { field: "tags", value: list });
      return list;
    });
  const subjectOf = (what, subject) => {
    if (typeof subject === "string") {
      let ok = false;
      try {
        ok = /^https?:$/.test(new URL(subject).protocol);
      } catch (_) {
        ok = /^https?:\/\/\S+$/.test(subject);
      }
      if (!ok) {
        throw new Error(
          `${what} takes an issue or pull request a trigger or listing gave, { threadId }, or a web address; "${subject}" is not a web address.`,
        );
      }
      return { kind: "url", key: subject, url: subject, title: "" };
    }
    if (typeof subject !== "object" || subject === null || Array.isArray(subject)) {
      throw new Error(`${what} takes an issue or pull request a trigger or listing gave, { threadId }, or a web address.`);
    }
    if (typeof subject.threadId === "string") return { kind: "thread", key: subject.threadId, threadId: subject.threadId, title: "" };
    if (typeof subject.repository === "string" && subject.number !== undefined) {
      return {
        kind: "pullRequest",
        key: `${subject.host ?? ""}/${subject.repository}#${subject.number}`,
        url: subject.url ?? "",
        title: subject.title ?? "",
        ref: { host: subject.host, repository: subject.repository, number: subject.number, projectId: subject.projectId },
      };
    }
    if (subject.key !== undefined && subject.scope !== undefined) {
      return {
        kind: "issue",
        key: `${subject.host ?? ""}/${subject.scope}#${subject.key}`,
        url: subject.url ?? "",
        title: subject.title ?? "",
        ref: { host: subject.host, scope: subject.scope, key: subject.key, tracker: subject.tracker, projectId: subject.projectId },
      };
    }
    throw new Error(`${what} takes an issue or pull request a trigger or listing gave, { threadId }, or a web address.`);
  };
  const subject = (value) =>
    noteOf("subject", () => {
      const reference = subjectOf("subject", value);
      host("runset", { field: "subject", value: reference });
      return reference;
    });

  // ---- stop, skip -------------------------------------------------------------------------------

  const ending = (kind) => (reason) =>
    E.suspend(() => {
      if (state.stepDepth > 0) {
        return E.die(new Error(`${kind}("${reason}") ends a run from its body. Inside a step it fails the step.`));
      }
      return E.die(new StopRun(kind, String(reason ?? "")));
    });
  const stop = ending("stop");
  const skip = ending("skip");

  // ---- sleep, wait, ask -------------------------------------------------------------------------

  const sleep = (name, duration) =>
    E.suspend(() => {
      const ms = msOf(`sleep("${name}")`, duration);
      if (!Number.isFinite(ms)) {
        throw new Error(`sleep("${name}") needs a finite duration. Use wait(...) to wait without a timeout.`);
      }
      claim(name);
      const row = host("jget", { name });
      if (row && row.status === "done") return E.void;
      const put = row ?? host("jput", { name, kind: "sleep", status: "open", sleepMs: ms });
      return put.status === "done" ? E.void : never;
    });

  const waitImpl = (kind, name, options) => {
    claim(name);
    const row = host("jget", { name });
    const fromRow = (r) => {
      const v = r.value;
      if (v.expired) return E.succeed(O.none());
      return E.succeed(O.some(decodeFor(options.returns, v.value)));
    };
    if (row && row.status === "done") return fromRow(row);
    if (row) return never;
    const timeoutMs = options.timeout === undefined ? undefined : msOf(`${kind}("${name}")'s timeout`, options.timeout);
    const put = host("jput", {
      name,
      kind,
      status: "open",
      timeoutMs,
      spec: { channel: options.channel ?? null, request: options.request ?? null, watch: options.watch ?? null },
    });
    return put.status === "done" ? fromRow(put) : never;
  };

  const wait = (name, options) =>
    E.suspend(() => {
      checkOptions(`wait("${name}")`, options, ["returns", "timeout", "channel"]);
      if (options?.returns === undefined) throw new Error(`wait("${name}") needs \`returns\`, the Schema of what it is signalled with.`);
      return waitImpl("wait", name, options);
    });

  const ASK_OPTIONS = ["title", "choices", "kind", "data", "links", "timeout"];
  const readChoice = (name, choice) => {
    if (typeof choice === "string") return { value: choice };
    if (typeof choice !== "object" || choice === null) {
      throw new Error(`ask("${name}")'s choices are text or \`{ value, description?, requireReason? }\`.`);
    }
    checkOptions(`ask("${name}")'s choice`, choice, ["value", "description", "requireReason"]);
    const { value, description, requireReason } = choice;
    if (
      typeof value !== "string" ||
      (description !== undefined && typeof description !== "string") ||
      (requireReason !== undefined && typeof requireReason !== "boolean")
    ) {
      throw new Error(`ask("${name}")'s choice takes \`value\` and \`description\` as text and \`requireReason\` as true or false.`);
    }
    return {
      value,
      ...(description === undefined || description.trim() === "" ? {} : { description }),
      ...(requireReason === true ? { requireReason } : {}),
    };
  };
  const readLink = (name, link) => {
    if (typeof link === "object" && link !== null) {
      checkOptions(`ask("${name}")'s link`, link, ["label", "url"]);
      const { label, url } = link;
      if (typeof label === "string" && label.trim() !== "" && typeof url === "string" && /^https?:\/\//.test(url)) {
        return { label, url };
      }
    }
    throw new Error(`ask("${name}")'s links are \`{ label, url }\`, each with an http or https url.`);
  };
  const AnswerSchema = S.Struct({
    choice: S.String,
    reason: S.optional(S.String),
    answeredBy: S.optional(S.String),
    answeredBySession: S.optional(S.String),
    answeredAt: S.optional(S.String),
  });
  const ask = (name, options) =>
    E.suspend(() => {
      checkOptions(`ask("${name}")`, options, ASK_OPTIONS);
      if (typeof options?.title !== "string") throw new Error(`ask("${name}") needs a \`title\`.`);
      if (!Array.isArray(options.choices) || options.choices.length === 0) throw new Error(`ask("${name}") needs \`choices\`.`);
      if (options.kind !== undefined && typeof options.kind !== "string") {
        throw new Error(`ask("${name}")'s kind is the name of one of the workflow's \`asks\`, as text.`);
      }
      if (options.links !== undefined && !Array.isArray(options.links)) {
        throw new Error(`ask("${name}")'s links are a list of \`{ label, url }\`.`);
      }
      const choices = options.choices.map((choice) => readChoice(name, choice));
      const links = (options.links ?? []).map((link) => readLink(name, link));
      const described = choices.filter((choice) => choice.description !== undefined || choice.requireReason);
      const request = {
        title: options.title,
        choices: choices.map((choice) => choice.value),
        ...(described.length === 0 ? {} : { choiceDetails: described }),
        ...(links.length === 0 ? {} : { links }),
        ...(options.kind === undefined ? {} : { kind: options.kind }),
        ...(options.data === undefined ? {} : { data: options.data }),
      };
      return waitImpl("ask", name, { returns: AnswerSchema, timeout: options.timeout, request });
    });

  // ---- invoke, within ---------------------------------------------------------------------------

  const ChildEnd = S.Struct({
    outcome: S.Literals(["completed", "stopped", "skipped", "cancelled"]),
    value: S.Json,
    reason: S.optional(S.String),
  });
  const invoke = (name, handle, payload, options) =>
    E.suspend(() => {
      checkOptions(`invoke("${name}")`, options, ["key"]);
      if (typeof handle !== "object" || handle === null || handle._tag !== "Workflow") {
        throw new Error(`invoke("${name}") takes the definition workflow(...) returned, not its name.`);
      }
      claim(name);
      claim(`${name}/start`, true);
      const row = host("jget", { name });
      const ended = (r) => {
        const v = r.value;
        return E.succeed(
          v.outcome === "completed"
            ? { outcome: "completed", value: decodeFor(handle.returns, v.value) }
            : { outcome: v.outcome, reason: v.reason ?? "" },
        );
      };
      if (row && row.status === "done") return ended(row);
      if (row) return never;
      const put = host("jput", {
        name,
        kind: "invoke",
        status: "open",
        spec: { workflow: handle.name, version: handle.version, payload: encodeFor(handle.payload, payload), key: options?.key ?? null },
      });
      return put.status === "done" ? ended(put) : never;
    });

  const within = (pool, options, body) =>
    E.suspend(() => {
      checkOptions(`within("${pool}")`, options, ["limit"]);
      if (!Number.isInteger(options?.limit) || options.limit < 1) {
        throw new Error(`within("${pool}") needs a \`limit\` of at least 1.`);
      }
      if (pool === state.workflow) {
        throw new Error(`within("${pool}") names the workflow itself; a run could wait for its own place. Use another pool name.`);
      }
      const n = (state.pools[pool] = (state.pools[pool] ?? 0) + 1);
      const name = n === 1 ? `@pool:${pool}` : `@pool:${pool}#${n}`;
      claim(name, true);
      let row = host("jget", { name });
      if (!row || row.status !== "done") {
        row = row ?? host("jput", { name, kind: "queue", status: "open", spec: { pool, limit: options.limit } });
        if (row.status !== "done") return never;
      }
      return E.ensuring(
        E.suspend(() => body),
        E.sync(() => {
          host("release", { name });
        }),
      );
    });

  // ---- agent ------------------------------------------------------------------------------------

  const AGENT_OPTIONS = [
    "brief",
    "returns",
    "model",
    "project",
    "environment",
    "thread",
    "issue",
    "timeout",
    "quiet",
    "title",
    "workspace",
    "runtimeMode",
    "interactionMode",
  ];
  const NEW_THREAD_OPTIONS = ["project", "environment", "model", "title", "workspace", "runtimeMode", "interactionMode"];

  const jsonSchemaOf = (schema) => {
    try {
      const document = S.toJsonSchemaDocument(schema);
      return { ...document.schema, $defs: document.definitions };
    } catch (_) {
      return undefined;
    }
  };

  const agentImpl = (name, options, attempt) =>
    E.suspend(() => {
      checkOptions(`agent("${name}")`, options, AGENT_OPTIONS);
      if (options?.environment !== undefined) {
        throw new Error(`agent("${name}") cannot use \`environment\`: Ochre has no linked environments.`);
      }
      if (typeof options?.brief !== "string" || options.brief.trim() === "") {
        throw new Error(`agent("${name}") needs a \`brief\`, the task for the agent.`);
      }
      if (options.thread !== undefined) {
        const shaping = NEW_THREAD_OPTIONS.filter((key) => options[key] !== undefined);
        if (shaping.length > 0) {
          throw new Error(
            `agent("${name}") continues \`thread\`, which keeps how it started. Drop ${listed(shaping)}.`,
          );
        }
      } else if (options.project === undefined) {
        throw new Error(`agent("${name}") needs a \`project\` (a project id or folder) or a \`thread\` to continue.`);
      }
      claim(name);
      const returns = options.returns;
      const row = host("jget", { name });
      const wrap = (value, thread) =>
        attempt ? { outcome: "done", value, thread } : { value, thread };
      if (row && row.status === "done") {
        const v = row.value;
        if (attempt && v.outcome === "failed") return E.succeed(v);
        return E.succeed(
          wrap(returns === undefined ? v.value : decodeFor(returns, v.value), v.thread),
        );
      }
      if (row && row.status === "returned") {
        const v = row.value;
        try {
          const value = returns === undefined ? String(v.reply ?? "") : decodeFor(returns, v.output);
          const json = returns === undefined ? value : encodeFor(returns, value);
          host("jput", { name, kind: "agent", status: "done", value: { value: json, thread: v.thread } });
          return E.succeed(wrap(value, v.thread));
        } catch (error) {
          host("jput", { name, status: "invalid", error: text(error), output: v.output });
          return never;
        }
      }
      if (row && row.status === "failed") {
        const reason = row.error ?? "the agent failed";
        if (attempt) {
          const value = { outcome: "failed", reason, ...(row.thread ? { thread: row.thread } : {}) };
          host("jput", { name, kind: "agent", status: "done", value });
          return E.succeed(value);
        }
        host("pause", { reason: `${name}: ${reason}`, held: !(row.spec && row.spec.offline) });
        return never;
      }
      if (row) return never;
      host("jput", {
        name,
        kind: "agent",
        status: "open",
        timeoutMs: options.timeout === undefined ? undefined : msOf(`agent("${name}")'s timeout`, options.timeout),
        spec: {
          brief: options.brief,
          returns: returns === undefined ? null : (jsonSchemaOf(returns) ?? { type: "object" }),
          project: options.project ?? null,
          thread: options.thread ?? null,
          model: options.model ?? null,
          environment: options.environment ?? null,
          title: options.title ?? `${state.workflow}: ${name}`,
          workspace: options.workspace ?? null,
          runtimeMode: options.runtimeMode ?? null,
          interactionMode: options.interactionMode ?? null,
          issue: options.issue ?? null,
          quietMs: options.quiet === undefined ? null : msOf(`agent("${name}")'s quiet`, options.quiet),
          tryMode: attempt,
        },
      });
      return never;
    });
  const agent = Object.assign((name, options) => agentImpl(name, options, false), {
    try: (name, options) => agentImpl(name, options, true),
  });

  // ---- store, signals, runs ---------------------------------------------------------------------

  const needStep = (what) => {
    if (state.stepDepth === 0) {
      throw new Error(`${what} can only be used inside a step or onEnd, never directly in the workflow body.`);
    }
  };
  const store = {
    entry: (key, schema) => {
      const read = () => {
        needStep("store");
        const json = host("kvget", { key });
        return json === undefined ? O.none() : O.some(decodeFor(schema, json));
      };
      const write = (value) => host("kvset", { key, value: encodeFor(schema, value) });
      return {
        get: E.sync(read),
        set: (value) =>
          E.sync(() => {
            needStep("store");
            write(value);
          }),
        delete: E.sync(() => {
          needStep("store");
          host("kvdel", { key });
        }),
        update: (fn) =>
          E.sync(() => {
            const current = read();
            const next = fn(current);
            if (next === undefined) host("kvdel", { key });
            else write(next);
            return next === undefined ? O.none() : O.some(next);
          }),
      };
    },
    entries: (prefix, schema) =>
      E.sync(() => {
        needStep("store");
        return host("kvlist", { prefix }).map((row) => ({ key: row.key, value: decodeFor(schema, row.value) }));
      }),
    transaction: (effect) =>
      E.suspend(() => {
        needStep("store");
        host("kvtx", { action: "begin" });
        return E.matchCauseEffect(effect, {
          onSuccess: (value) => {
            host("kvtx", { action: "commit" });
            return E.succeed(value);
          },
          onFailure: (cause) => {
            host("kvtx", { action: "rollback" });
            return E.failCause(cause);
          },
        });
      }),
  };

  const addressOf = (address) => {
    if (typeof address !== "object" || address === null) throw new Error("A signal goes to `{ runId, wait }` or `{ workflow, channel }`.");
    if (address.runId !== undefined) return { runId: address.runId, wait: address.wait };
    return { workflow: address.workflow ?? null, channel: address.channel };
  };
  const signal = (address, value, options) =>
    E.sync(() => {
      needStep("signal");
      checkOptions("signal", options, ["id", "ttl"]);
      const to = addressOf(address);
      const ttl = options?.ttl === undefined ? undefined : msOf("signal's ttl", options.ttl);
      // Like T3, a signal without an id is named by its step, where it goes and how many it sent
      // there before, so a retried step does not send it twice.
      const where = (to.runId !== undefined ? ["run", to.runId, to.wait] : ["key", to.workflow, to.channel])
        .map((part) => encodeURIComponent(part ?? ""))
        .join("/");
      const sent = state.signalsSent ?? (state.signalsSent = new Map());
      const before = sent.get(where) ?? 0;
      sent.set(where, before + 1);
      return host("signal", {
        address: to,
        value,
        id: options?.id ?? `${state.run.id}/${state.stepName ?? "onEnd"}/signal/${where}/${before}`,
        // JSON has no infinity: one that never expires is kept as long as a time can say.
        ttlMs: ttl === undefined ? null : Math.min(Math.max(ttl, 0), 8.64e15),
      });
    });
  const signalAll = (address, value) =>
    E.sync(() => {
      needStep("signalAll");
      return host("signalall", { channel: address.channel, workflow: address.workflow ?? null, value });
    });
  const start = (handle, payload, options) =>
    E.sync(() => {
      needStep("start");
      checkOptions("start", options, ["key", "subject"]);
      if (typeof handle !== "object" || handle === null || handle._tag !== "Workflow") {
        throw new Error("start takes the definition workflow(...) returned, not its name.");
      }
      if (typeof options?.key !== "string" || options.key === "") throw new Error("start needs a `key`, which names the run.");
      return host("start", {
        workflow: handle.name,
        version: handle.version,
        payload: encodeFor(handle.payload, payload),
        key: options.key,
        subject: options.subject === undefined ? null : subjectOf("start's subject", options.subject),
      });
    });
  const runs = (filter) =>
    E.sync(() => {
      needStep("runs");
      checkOptions("runs", filter, ["workflow", "status", "keyPrefix", "kind", "tag", "subject", "before", "limit"]);
      const limit = filter?.limit;
      if (limit !== undefined && !(Number.isInteger(limit) && limit >= 1 && limit <= 500))
        throw new Error(`runs' \`limit\` is a whole number from 1 to 500, not ${String(limit)}.`);
      const f = { ...(filter ?? {}) };
      if (f.workflow !== undefined && typeof f.workflow === "object") f.workflow = f.workflow.name;
      if (f.subject !== undefined) f.subject = subjectOf("runs's subject", f.subject);
      return host("runs", f);
    });
  const cancel = (runId, reason) =>
    E.sync(() => {
      needStep("cancel");
      if (runId === state.run.id) throw new Error("A run cannot cancel itself. End it from its body with `stop`.");
      return host("cancel", { runId, reason: reason ?? "" });
    });
  const withdraw = (runId, waitName, reason) =>
    E.sync(() => {
      needStep("withdraw");
      return host("withdraw", { runId, wait: waitName, reason: reason ?? null });
    });

  // ---- issues and pull requests -----------------------------------------------------------------

  const forge = (op, args) =>
    E.sync(() => {
      needStep(op);
      return host("forge", { op, args });
    });
  const issues = {
    opened: (options) => {
      checkOptions("issues.opened", options, ["project", "labels", "query"]);
      return { kind: "issues", project: options.project, labels: [...(options.labels ?? [])], query: options.query ?? "" };
    },
    list: (query) => {
      checkOptions("issues.list", query, ["project", "state", "labels", "query", "assignee", "sort", "limit"]);
      return forge("issues.list", query);
    },
    read: (issue) => forge("issues.read", issue),
    comment: (issue, body) => forge("issues.comment", { issue, body }),
    setState: (issue, name) => forge("issues.setState", { issue, state: name }),
    create: (input) => {
      checkOptions("issues.create", input, ["project", "title", "body", "labels", "assignees"]);
      return forge("issues.create", input);
    },
  };
  const PullRequestStanding = S.Struct({
    state: S.Literals(["open", "closed", "merged"]),
    checks: S.Literals(["passing", "failing", "pending", "none"]),
    mergeability: S.Literals(["mergeable", "conflicting", "unknown"]),
    url: S.String,
  });
  const pullRequests = {
    opened: (options) => {
      checkOptions("pullRequests.opened", options, ["project", "query"]);
      return { kind: "pullRequests", project: options.project, query: options.query ?? "" };
    },
    list: (query) => {
      checkOptions("pullRequests.list", query, ["project", "state", "query", "limit"]);
      return forge("pullRequests.list", query);
    },
    read: (pr) => forge("pullRequests.read", pr),
    comment: (pr, body) => forge("pullRequests.comment", { pr, body }),
    act: (pr, action, options) => {
      checkOptions("pullRequests.act", options, ["mergeMethod"]);
      return forge("pullRequests.act", { pr, action, mergeMethod: options?.mergeMethod ?? null });
    },
    wait: (name, pr, options) =>
      E.suspend(() => {
        checkOptions(`pullRequests.wait("${name}")`, options, ["until", "timeout"]);
        if (!["checks", "merged", "closed"].includes(options?.until)) {
          throw new Error(`pullRequests.wait("${name}") needs \`until\`: "checks", "merged" or "closed".`);
        }
        const address =
          "url" in pr && "project" in pr
            ? { project: pr.project, url: pr.url }
            : { projectId: pr.projectId, host: pr.host, repository: pr.repository, number: pr.number };
        return waitImpl("wait", name, {
          returns: PullRequestStanding,
          timeout: options.timeout,
          watch: { kind: "pullRequest", until: options.until, pullRequest: address },
        });
      }),
  };

  // ---- triggers ---------------------------------------------------------------------------------

  const Tick = S.Struct({ scheduledAt: S.String });
  const WebhookRequest = S.Struct({
    method: S.String,
    headers: S.Record(S.String, S.String),
    query: S.String,
    body: S.String,
  });
  const parseTime = (text) => {
    const m = /^(\d{1,2}):(\d{2})$/.exec(String(text));
    if (!m) return null;
    const hour = Number(m[1]);
    const minute = Number(m[2]);
    return hour < 24 && minute < 60 ? { hour, minute } : null;
  };
  const pad = (n) => String(n).padStart(2, "0");
  const every = (interval) => {
    const label = `every(${JSON.stringify(interval)})`;
    const everyMs = msOf(label, interval);
    if (!Number.isFinite(everyMs)) throw new Error(`${label} needs a finite interval.`);
    if (everyMs < 60000) throw new Error(`${label} is shorter than the shortest, one minute.`);
    return { kind: "schedule", id: `every:${everyMs}`, schedule: { type: "interval", everyMs } };
  };
  const daily = (timeOfDay, options) => {
    checkOptions(`daily("${timeOfDay}")`, options, ["weekdays"]);
    const time = parseTime(timeOfDay);
    if (time === null) throw new Error(`daily("${timeOfDay}") needs a 24-hour time such as "09:00".`);
    const days = [...new Set(options?.weekdays ?? [])].sort();
    if (days.some((day) => !Number.isInteger(day) || day < 0 || day > 6)) {
      throw new Error(`daily's weekdays are 0 (Sunday) to 6 (Saturday), not ${(options?.weekdays ?? []).join(", ")}.`);
    }
    const shown = days.length === 0 || days.length === 7 ? "all" : days.join(",");
    return {
      kind: "schedule",
      id: `daily:${pad(time.hour)}:${pad(time.minute)}:${shown}`,
      schedule: { type: "fixed_time", hour: time.hour, minute: time.minute, weekdays: days.length === 7 ? [] : days },
    };
  };
  const webhook = (name, options) => {
    checkOptions(`webhook("${name}")`, options, ["key"]);
    const trigger = { kind: "webhook", name, hasKey: options?.key !== undefined };
    Object.defineProperty(trigger, "key", { value: options?.key, enumerable: false });
    return trigger;
  };

  // ---- workflow ---------------------------------------------------------------------------------

  const triggerId = (t) =>
    t.kind === "webhook"
      ? `webhook:${t.name}`
      : t.kind === "issues"
        ? JSON.stringify(["issues", t.project, [...new Set(t.labels)].sort(), t.query ?? ""])
        : t.kind === "pullRequests"
          ? JSON.stringify(["pullRequests", t.project, [], t.query ?? ""])
          : t.id;
  const defs = new Map();
  const DEFAULT_RESUME = ["5 minutes", "20 minutes", "80 minutes"];
  const workflow = (name, options, body) => {
    if (typeof name !== "string" || !/^[A-Za-z0-9_.-]+$/.test(name)) {
      throw new Error(`workflow(${JSON.stringify(name)}) needs a name of letters, digits, "-", "_" and ".".`);
    }
    checkOptions(`workflow("${name}")`, options, [
      "version",
      "payload",
      "returns",
      "triggers",
      "resumeAfter",
      "asks",
      "concurrency",
      "onEnd",
    ]);
    if (!Number.isInteger(options?.version) || options.version < 1) {
      throw new Error(`workflow("${name}") needs a \`version\`, a whole number from 1.`);
    }
    if (options.payload === undefined) throw new Error(`workflow("${name}") needs a \`payload\` Schema.`);
    if (typeof body !== "function") throw new Error(`workflow("${name}") needs a body: Effect.fn(function* (payload) { ... }).`);
    const key = `${name}@${options.version}`;
    if (defs.has(key)) throw new Error(`workflow("${name}") version ${options.version} is defined twice.`);
    const triggers = options.triggers ?? [];
    if (!Array.isArray(triggers)) throw new Error(`workflow("${name}")'s triggers are a list.`);
    const seen = new Set();
    for (const t of triggers) {
      const id = triggerId(t);
      if (seen.has(id)) {
        throw new Error(
          t.kind === "webhook"
            ? `workflow("${name}") has two hooks named "${t.name}". Give each its own name.`
            : `workflow("${name}") lists the same ${t.kind === "schedule" ? "schedule" : "trigger"} twice. List it once.`,
        );
      }
      seen.add(id);
    }
    const resume = (options.resumeAfter ?? DEFAULT_RESUME).map((d) => msOf(`workflow("${name}")'s resumeAfter`, d));
    if (options.concurrency !== undefined && (!Number.isInteger(options.concurrency) || options.concurrency < 1)) {
      throw new Error(`workflow("${name}")'s concurrency is a whole number from 1.`);
    }
    const def = { name, version: options.version, options, body, triggers, resume };
    defs.set(key, def);
    return { _tag: "Workflow", name, version: options.version, payload: options.payload, returns: options.returns };
  };

  const meta = () =>
    JSON.stringify(
      [...defs.values()].map((d) => ({
        name: d.name,
        version: d.version,
        triggers: d.triggers.map((t) => ({ ...t, id: triggerId(t) })),
        resumeAfterMs: d.resume,
        asks: d.options.asks ?? {},
        concurrency: d.options.concurrency ?? null,
        hasOnEnd: typeof d.options.onEnd === "function",
      })),
    );

  // A trigger's `key` function, called by the host with the request.
  const webhookKey = (name, version, hook, request) => {
    const def = defs.get(`${name}@${version}`);
    const t = def?.triggers.find((x) => x.kind === "webhook" && x.name === hook);
    if (!t || typeof t.key !== "function") return "";
    const k = t.key(request);
    return typeof k === "string" ? k : "";
  };

  // ---- the drive --------------------------------------------------------------------------------

  const classify = (exit, returns) => {
    if (X.isSuccess(exit)) {
      let value = null;
      try {
        value = returns === undefined ? (exit.value === undefined ? null : JSON.parse(JSON.stringify(exit.value))) : encodeFor(returns, exit.value);
      } catch (error) {
        return { status: "failed", reason: `The run's result does not fit its returns: ${text(error)}` };
      }
      return { status: "completed", value };
    }
    const squashed = C.squash(exit.cause);
    if (squashed instanceof StopRun) return { status: squashed.kind === "skip" ? "skipped" : "stopped", reason: squashed.reason };
    if (C.hasInterruptsOnly && C.hasInterruptsOnly(exit.cause)) return { status: "interrupted", reason: "interrupted" };
    return { status: "failed", reason: text(squashed) };
  };

  globalThis.__drive = (input) => {
    const def = defs.get(`${input.workflow}@${input.version}`);
    if (!def) {
      globalThis.__result = JSON.stringify({ status: "failed", reason: `workflow ${input.workflow} version ${input.version} is not defined` });
      return;
    }
    state.run = { id: input.runId };
    state.workflow = input.workflow;
    state.mode = input.mode;
    let program;
    try {
      const payload = S.decodeUnknownSync(S.toCodecJson(def.options.payload))(input.payload);
      if (input.mode === "check") {
        globalThis.__result = JSON.stringify({ status: "completed", value: null });
        return;
      }
      if (input.mode === "end") {
        state.stepDepth = 1;
        program = E.suspend(() => def.options.onEnd(payload, { id: input.runId, outcome: input.end.outcome, reason: input.end.reason ?? "" }));
      } else {
        program = E.suspend(() => def.body(payload, { id: input.runId }));
      }
    } catch (error) {
      globalThis.__result = JSON.stringify({ status: "failed", reason: `The payload does not fit the workflow: ${text(error)}` });
      return;
    }
    E.runPromiseExit(program).then(
      (exit) => {
        const out = classify(exit, input.mode === "end" ? undefined : def.options.returns);
        globalThis.__result = JSON.stringify(out);
      },
      (error) => {
        globalThis.__result = JSON.stringify({ status: "failed", reason: text(error) });
      },
    );
  };

  globalThis.__meta = meta;
  globalThis.__webhookKey = (name, version, hook, request) => webhookKey(name, version, hook, request);

  globalThis.T3 = {
    workflow,
    step,
    agent,
    ask,
    wait,
    sleep,
    invoke,
    within,
    title,
    tags,
    subject,
    stop,
    skip,
    store,
    signal,
    signalAll,
    start,
    runs,
    cancel,
    withdraw,
    issues,
    pullRequests,
    every,
    daily,
    webhook,
    Tick,
    WebhookRequest,
    Issue: S.Struct({
      projectId: S.String,
      projectTitle: S.optional(S.String),
      tracker: S.String,
      host: S.optional(S.String),
      scope: S.String,
      key: S.String,
      displayKey: S.optional(S.String),
      title: S.String,
      url: S.String,
      state: S.optional(S.String),
      labels: S.optional(S.Array(S.Unknown)),
      createdAt: S.optional(S.String),
      updatedAt: S.optional(S.String),
    }),
    IssueDetail: S.Struct({
      projectId: S.String,
      tracker: S.String,
      host: S.optional(S.String),
      scope: S.String,
      key: S.String,
      title: S.String,
      url: S.String,
      body: S.String,
      states: S.Array(S.Unknown),
      comments: S.Array(S.Unknown),
    }),
    PullRequest: S.Struct({
      projectId: S.String,
      projectTitle: S.optional(S.String),
      host: S.String,
      repository: S.String,
      number: S.Number,
      title: S.String,
      url: S.String,
      state: S.String,
      isDraft: S.optional(S.Boolean),
      headBranch: S.optional(S.String),
      baseBranch: S.optional(S.String),
      createdAt: S.optional(S.String),
      updatedAt: S.optional(S.String),
    }),
    PullRequestStanding,
  };
})();
