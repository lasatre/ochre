//! The QuickJS side: loading a definitions file and driving one run of a workflow body.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::loader::{Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Context, Ctx, Exception, Function, Module, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ts::strip_types;

const EFFECT: &str = include_str!("../js/effect.js");
const POLYFILLS: &str = include_str!("../js/polyfills.js");
const TIMERS: &str = include_str!("../js/timers.js");
const T3: &str = include_str!("../js/t3.js");

/// What a script asks of the engine, one JSON value in and one out.
pub trait Host: Send {
    fn op(&mut self, name: &str, arg: Value) -> Result<Value, String>;
}

/// A workflow as a definitions file describes it, before any run.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefMeta {
    pub name: String,
    pub version: u32,
    #[serde(default)]
    pub triggers: Vec<Value>,
    #[serde(default)]
    pub resume_after_ms: Vec<u64>,
    #[serde(default)]
    pub asks: Value,
    #[serde(default)]
    pub concurrency: Option<u32>,
    #[serde(default)]
    pub has_on_end: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveInput {
    pub workflow: String,
    pub version: u32,
    pub run_id: String,
    pub payload: Value,
    /// `body` or `end` (the `onEnd` hook).
    pub mode: &'static str,
    pub end: Value,
}

/// How a drive ended: the script's own result, or nothing when it is still waiting.
#[derive(Debug)]
pub struct DriveEnd {
    pub result: Option<Value>,
    pub cancelled: bool,
}

/// The local files a load imported, each as it was asked for, readable or not.
type Imports = Arc<Mutex<Vec<PathBuf>>>;

struct Files {
    root: PathBuf,
    imports: Imports,
}

fn norm(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Resolver for Files {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let fail = |why: &str| rquickjs::Error::new_resolving_message(base, name, why.to_owned());
        if !name.starts_with("./") && !name.starts_with("../") {
            return Err(fail(
                "only files next to the workflow can be imported; the workflow API is already global",
            ));
        }
        let dir = Path::new(base).parent().unwrap_or_else(|| Path::new(""));
        let mut path = PathBuf::new();
        for part in dir.join(name).components() {
            match part {
                std::path::Component::ParentDir => {
                    path.pop();
                }
                std::path::Component::CurDir => {}
                other => path.push(other),
            }
        }
        if path.extension().is_none() {
            path.set_extension("ts");
        }
        if !path.starts_with(&self.root) {
            return Err(fail("an import must stay inside the workflows folder"));
        }
        Ok(norm(&path))
    }
}

impl Loader for Files {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let fail = |why: String| rquickjs::Error::new_loading_message(name, why);
        self.imports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(PathBuf::from(name));
        let text = std::fs::read_to_string(name).map_err(|e| fail(e.to_string()))?;
        let js = if name.ends_with(".ts") {
            strip_types(name, &text).map_err(fail)?
        } else {
            text
        };
        Module::declare(ctx.clone(), name, js)
    }
}

fn caught(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    if matches!(error, rquickjs::Error::Exception) {
        let value = ctx.catch();
        if let Some(object) = value.as_object() {
            let message: Option<String> = object.get("message").ok();
            if let Some(message) = message {
                return message;
            }
        }
        if let Some(s) = value.as_string().and_then(|s| s.to_string().ok()) {
            return s;
        }
        return format!("{value:?}");
    }
    error.to_string()
}

/// A fresh context with Effect and the `T3` API loaded, `host` behind `__op`.
fn boot(
    root: &Path,
    host: Box<dyn Host>,
    cancel: Arc<AtomicBool>,
    imports: &Imports,
) -> Result<(Runtime, Context), String> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(512 << 20);
    rt.set_max_stack_size(8 << 20);
    let files = || Files {
        root: root.to_path_buf(),
        imports: imports.clone(),
    };
    rt.set_loader(files(), files());
    let flag = cancel.clone();
    rt.set_interrupt_handler(Some(Box::new(move || flag.load(Ordering::Relaxed))));
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    let host = Arc::new(Mutex::new(host));
    let result: Result<(), String> = ctx.with(|ctx| {
        let op = Function::new(ctx.clone(), {
            move |ctx: Ctx<'_>, name: String, arg: String| -> rquickjs::Result<String> {
                let arg: Value = serde_json::from_str(&arg).unwrap_or(Value::Null);
                let answer = host
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .op(&name, arg);
                match answer {
                    Ok(Value::Null) => Ok(String::new()),
                    Ok(v) => Ok(v.to_string()),
                    Err(message) => Err(Exception::throw_message(&ctx, &message)),
                }
            }
        })
        .map_err(|e| e.to_string())?;
        let globals = ctx.globals();
        globals.set("__op", op).map_err(|e| e.to_string())?;
        let print = Function::new(ctx.clone(), |line: String| tracing::debug!(target: "workflow", "{line}"))
            .map_err(|e| e.to_string())?;
        globals.set("__print", print).map_err(|e| e.to_string())?;
        for (name, src) in [
            ("console", "globalThis.console={log:(...a)=>__print(a.map(String).join(' ')),warn:(...a)=>__print(a.map(String).join(' ')),error:(...a)=>__print(a.map(String).join(' ')),info:(...a)=>__print(a.map(String).join(' '))}"),
            ("timers", TIMERS),
            ("polyfills", POLYFILLS),
            ("effect", EFFECT),
            ("t3", T3),
        ] {
            ctx.eval::<(), _>(src)
                .map_err(|e| format!("{name}: {}", caught(&ctx, e)))?;
        }
        Ok(())
    });
    result?;
    Ok((rt, ctx))
}

fn load_entry(ctx: &Ctx<'_>, entry: &Path, js: &str) -> Result<(), String> {
    let promise = Module::evaluate(ctx.clone(), norm(entry), js).map_err(|e| caught(ctx, e))?;
    // A file's top level only registers workflows; any job it queued runs now.
    ctx.drain_jobs().map_err(|e| format!("{e:?}"))?;
    promise.finish::<()>().map_err(|e| caught(ctx, e))
}

/// The workflows a file defines, found by running its top level once, and the local files that
/// imported (also when it failed).
pub fn definitions(
    root: &Path,
    entry: &Path,
    source: &str,
) -> (Result<Vec<DefMeta>, String>, Vec<PathBuf>) {
    let imports = Imports::default();
    let found = definitions_in(root, entry, source, &imports);
    let read = std::mem::take(&mut *imports.lock().unwrap_or_else(|e| e.into_inner()));
    (found, read)
}

fn definitions_in(
    root: &Path,
    entry: &Path,
    source: &str,
    imports: &Imports,
) -> Result<Vec<DefMeta>, String> {
    let js = strip_types(&norm(entry), source)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let (rt, ctx) = boot(root, Box::new(Inert), cancel, imports)?;
    let out = ctx.with(|ctx| -> Result<Vec<DefMeta>, String> {
        load_entry(&ctx, entry, &js)?;
        let meta: String = ctx.eval("__meta()").map_err(|e| caught(&ctx, e))?;
        serde_json::from_str(&meta).map_err(|e| e.to_string())
    });
    drop(ctx);
    drop(rt);
    out
}

/// The key a webhook trigger's `key` function gives a request, if it has one.
pub fn webhook_key(
    root: &Path,
    entry: &Path,
    source: &str,
    workflow: &str,
    version: u32,
    hook: &str,
    request: &Value,
) -> Result<Option<String>, String> {
    let js = strip_types(&norm(entry), source)?;
    let (_rt, ctx) = boot(
        root,
        Box::new(Inert),
        Arc::new(AtomicBool::new(false)),
        &Imports::default(),
    )?;
    ctx.with(|ctx| {
        load_entry(&ctx, entry, &js)?;
        let args = json!([workflow, version, hook, request]).to_string();
        let script = format!("(([a,b,c,d]) => __webhookKey(a,b,c,d))({args})");
        let key: String = ctx.eval(script).map_err(|e| caught(&ctx, e))?;
        Ok(if key.is_empty() { None } else { Some(key) })
    })
}

struct Inert;
impl Host for Inert {
    fn op(&mut self, name: &str, _arg: Value) -> Result<Value, String> {
        Err(format!(
            "`{name}` cannot run while a workflow file loads. Put it inside a step or the body."
        ))
    }
}

/// Runs one pass over a run's body (or its `onEnd`) until it finishes or nothing can move.
pub fn drive(
    root: &Path,
    entry: &Path,
    source: &str,
    input: &DriveInput,
    host: Box<dyn Host>,
    cancel: Arc<AtomicBool>,
) -> Result<DriveEnd, String> {
    let js = strip_types(&norm(entry), source)?;
    let (rt, ctx) = boot(root, host, cancel.clone(), &Imports::default())?;
    let out = ctx.with(|ctx| -> Result<DriveEnd, String> {
        load_entry(&ctx, entry, &js)?;
        let start = format!(
            "__drive({})",
            serde_json::to_string(input).map_err(|e| e.to_string())?
        );
        ctx.eval::<(), _>(start).map_err(|e| caught(&ctx, e))?;
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(DriveEnd {
                    result: None,
                    cancelled: true,
                });
            }
            if let Err(e) = ctx.drain_jobs() {
                return Err(format!("{e:?}"));
            }
            let done: Option<String> = ctx
                .eval("globalThis.__result === undefined ? null : globalThis.__result")
                .map_err(|e| caught(&ctx, e))?;
            if let Some(text) = done {
                return Ok(DriveEnd {
                    result: serde_json::from_str(&text).ok(),
                    cancelled: false,
                });
            }
            let delay: f64 = ctx
                .eval("__nextTimerDelay()")
                .map_err(|e| caught(&ctx, e))?;
            if delay < 0.0 {
                return Ok(DriveEnd {
                    result: None,
                    cancelled: false,
                });
            }
            if delay > 0.0 {
                std::thread::sleep(Duration::from_millis((delay as u64).min(50)));
                let again: f64 = ctx
                    .eval("__nextTimerDelay()")
                    .map_err(|e| caught(&ctx, e))?;
                if again > 0.0 {
                    continue;
                }
            }
            ctx.eval::<(), _>("__fireTimer()")
                .map_err(|e| caught(&ctx, e))?;
            if started.elapsed() > Duration::from_secs(60 * 60 * 6) {
                return Err("the run's code kept running for hours without finishing".into());
            }
        }
    });
    drop(ctx);
    drop(rt);
    out
}
