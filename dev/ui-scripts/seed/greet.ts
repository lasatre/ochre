const { workflow, step, ask, stop, title } = T3;

workflow(
  "my-workflow",
  { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    yield* title(`Hello ${payload.name}`);
    const answer = yield* ask("ok", { title: `Run for ${payload.name}?`, choices: ["Yes", "No"] });
    if (Option.isNone(answer) || answer.value.choice === "No") return yield* stop("declined");
    return yield* step("done", { returns: Schema.String }, Effect.succeed(`Hello ${payload.name}`));
  }),
);
