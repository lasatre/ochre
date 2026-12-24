// Runs T3 Code's own code against a benchmark database. Needs a T3 source checkout with its
// dependencies installed; nothing here starts an installed T3 or opens a window.
//
//   node t3check/t3.mjs schema <checkout> <out.sql> [migration]   write the schema seed.py starts from
//   node t3check/t3.mjs verify <checkout> <statev2.sqlite>        migrate a COPY and decode every row
import { readdirSync, copyFileSync, mkdtempSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";

const [mode, checkoutArg, file, migration] = process.argv.slice(2);
if (!["schema", "verify"].includes(mode) || !file) {
  console.error("usage: t3.mjs schema|verify <t3 checkout> <file> [migration]");
  process.exit(2);
}
const server = path.join(path.resolve(checkoutArg), "apps/server");
const load = (relative) => import(pathToFileURL(path.join(server, relative)).href);
const Effect = await import(
  pathToFileURL(path.join(server, "node_modules/effect/dist/Effect.js")).href
);
const NodeServices = await import(
  pathToFileURL(path.join(server, "node_modules/@effect/platform-node/dist/NodeServices.js")).href
);
const Sqlite = await load("../../packages/shared/src/nodeSqliteClient.ts");
const { runMigrations } = await load("src/persistence/Migrations.ts");

const migrate = (filename, to) =>
  Effect.runPromise(
    runMigrations(to === undefined ? {} : { toMigrationInclusive: to }).pipe(
      Effect.provide(Sqlite.layer({ filename })),
      Effect.provide(NodeServices.layer),
    ),
  );
const scratch = mkdtempSync(path.join(tmpdir(), "ochre-bench-t3-"));
const log = console.log;
try {
  const copy = path.join(scratch, "statev2.sqlite");
  if (mode === "schema") {
    console.log = () => {};
    await migrate(copy, Number(migration ?? 160));
    console.log = log;
    const db = new DatabaseSync(copy, { readOnly: true });
    const rows = db.prepare("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY rowid").all();
    const virtual = rows.filter((r) => /^CREATE VIRTUAL/i.test(r.sql)).map((r) => r.name);
    const shadow = (name) => virtual.some((v) => ["_data", "_idx", "_content", "_docsize", "_config"].some((s) => name === v + s));
    const quote = (v) => (v === null ? "NULL" : typeof v === "number" ? String(v) : `'${String(v).replaceAll("'", "''")}'`);
    // One-space indents: the statements are data, and SQLite keeps their text.
    const out = rows
      .filter((r) => !shadow(r.name) && !r.name.startsWith("sqlite_"))
      .map((r) => r.sql.replace(/[ \t]+$/gm, "").replace(/^\s+/gm, " ").trim() + ";");
    for (const table of ["effect_sql_migrations", "orchestration_v2_projection_metadata"]) {
      for (const row of db.prepare(`SELECT * FROM ${table}`).all()) {
        if ("created_at" in row) row.created_at = "2026-01-01 00:00:00";
        if ("updated_at" in row) row.updated_at = "2026-01-01T00:00:00.000Z";
        out.push(`INSERT INTO ${table} (${Object.keys(row).join(", ")}) VALUES (${Object.values(row).map(quote).join(", ")});`);
      }
    }
    db.close();
    writeFileSync(file, `-- T3 Code's database after its migration ${migration ?? 160}, written by t3check/t3.mjs.\n-- Copyright (c) 2026 T3 Tools Inc., MIT licence: see ../NOTICE-T3.md.\n${out.join("\n")}\n`);
    log(`${rows.length} statements`);
  } else {
    for (const suffix of ["", "-wal"]) if (existsSync(file + suffix)) copyFileSync(file + suffix, copy + suffix);
    console.log = () => {};
    await migrate(copy);
    console.log = log;
    const contracts = await load("../../packages/contracts/src/orchestrationV2.ts");
    const Schema = await import(pathToFileURL(path.join(server, "node_modules/effect/dist/Schema.js")).href);
    const tables = {
      orchestration_v2_projection_threads: contracts.OrchestrationV2AppThreadJson,
      orchestration_v2_projection_runs: contracts.OrchestrationV2RunJson,
      orchestration_v2_projection_run_attempts: contracts.OrchestrationV2RunAttemptJson,
      orchestration_v2_projection_nodes: contracts.OrchestrationV2ExecutionNodeJson,
      orchestration_v2_projection_provider_threads: contracts.OrchestrationV2ProviderThreadJson,
      orchestration_v2_projection_provider_turns: contracts.OrchestrationV2ProviderTurnJson,
      orchestration_v2_projection_messages: contracts.OrchestrationV2ConversationMessageJson,
      orchestration_v2_projection_turn_items: contracts.OrchestrationV2TurnItemJson,
    };
    const db = new DatabaseSync(copy, { readOnly: true });
    const report = { migrations: db.prepare("SELECT MAX(migration_id) AS n FROM effect_sql_migrations").get().n };
    let bad = 0;
    for (const [table, schema] of Object.entries(tables)) {
      const decode = Schema.decodeUnknownSync(schema);
      let count = 0;
      for (const row of db.prepare(`SELECT payload_json FROM ${table}`).iterate()) {
        count++;
        try {
          decode(JSON.parse(row.payload_json));
        } catch (error) {
          if (bad++ < 5) console.error(table, String(error.message).slice(0, 400), row.payload_json.slice(0, 300));
        }
      }
      report[table.replace("orchestration_v2_projection_", "")] = count;
    }
    report.integrity = db.prepare("PRAGMA integrity_check").get().integrity_check;
    db.close();
    log(JSON.stringify({ ...report, undecodable: bad }));
    if (bad > 0 || report.integrity !== "ok") process.exitCode = 1;
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
