//! Stands in for `ssh` (`OCHRE_SSH_BIN`), and for the computer it would reach. What happens is a
//! JSON file next to this program's copy, or the one in `OCHRE_FAKE_SSH`:
//!
//! - `log`: a file that gets one line with the arguments of every start;
//! - `strict`: what `-G` says of `StrictHostKeyChecking`;
//! - `asks`: questions put through `SSH_ASKPASS`, each with the `answer` that is right. A wrong
//!   one is asked again, three times at most, then this ends as `ssh` does. With `BatchMode` it
//!   ends at once, unless `jump` is true: the `ssh` to a jump host asks all the same;
//! - `touch`: words for a security key, shown through `SSH_ASKPASS` until the `asks` are answered;
//! - `helper`: a port that a program this starts connects to for as long as it lives, as the `ssh`
//!   to a jump host would;
//! - `says` and `prints`: text for stderr and stdout;
//! - `exit`: ends with this code instead of leading anywhere;
//! - `run`: a program and its arguments to run instead of the command, such as a real
//!   `ochre over-ssh`, with `env` added to its environment;
//! - `port`: leads to the Ochre at this port, whose pairing code is `code`, or never comes when
//!   `late` is true;
//! - `drop`: a file; the connection is lost when it is there.

use std::io::{self, Write as _};
use std::process::{Command, ExitCode, Stdio};

use serde_json::Value;

const HELPER: &str = "OCHRE_FAKE_SSH_HELPER";

struct There {
    port: u16,
    code: Option<String>,
    late: bool,
}

impl ochre_client::ssh::far::Host for There {
    async fn connect(&self) -> io::Result<tokio::net::TcpStream> {
        tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await
    }

    async fn code(&self, _: bool) -> Result<String, String> {
        if self.late {
            std::future::pending::<()>().await;
        }
        self.code.clone().ok_or_else(|| "no code".to_owned())
    }
}

fn plan() -> Option<Value> {
    let beside = std::env::current_exe().ok()?.with_extension("json");
    let file = std::env::var_os("OCHRE_FAKE_SSH").map_or(beside, Into::into);
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// Whether every question got its answer.
fn asks(plan: &Value, batch: bool) -> bool {
    for ask in plan["asks"].as_array().into_iter().flatten() {
        let (text, right) = (ask["text"].as_str(), ask["answer"].as_str());
        let Some(program) = std::env::var_os("SSH_ASKPASS").filter(|_| !batch) else {
            return false;
        };
        let answered = (0..3).any(|_| {
            let answer = Command::new(&program)
                .arg(text.unwrap_or_default())
                .stderr(Stdio::null())
                .output();
            answer.is_ok_and(|a| {
                String::from_utf8_lossy(&a.stdout).trim_end() == right.unwrap_or_default()
            })
        });
        if !answered {
            return false;
        }
    }
    true
}

/// What `ssh` starts for itself, which lives on unless somebody ends it.
fn help(port: &str) {
    let port = port.parse().unwrap_or(0);
    if let Ok(mut to) = std::net::TcpStream::connect(("127.0.0.1", port)) {
        let _ = io::Read::read(&mut to, &mut [0]);
    }
}

fn helper(port: u64) {
    let started = std::env::current_exe().and_then(|own| {
        Command::new(own)
            .env(HELPER, port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    });
    if let Err(error) = started {
        eprintln!("ochre-fake-ssh starts no helper: {error}");
    }
}

fn touch(text: &str) -> Option<std::process::Child> {
    Command::new(std::env::var_os("SSH_ASKPASS")?)
        .arg(text)
        .env("SSH_ASKPASS_PROMPT", "none")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn main() -> ExitCode {
    if let Ok(port) = std::env::var(HELPER) {
        help(&port);
        return ExitCode::SUCCESS;
    }
    if std::env::args().len() == 2
        && let Some(answered) = ochre_client::ssh::answer_if_asked()
    {
        return if answered {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let Some(plan) = plan() else {
        eprintln!("ochre-fake-ssh has no plan");
        return ExitCode::from(255);
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(log) = plan["log"].as_str() {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log);
        let _ = file.and_then(|mut file| writeln!(file, "{}", args.join("\u{1f}")));
    }
    if args.iter().any(|arg| arg == "-G") {
        println!(
            "user me\nstricthostkeychecking {}",
            plan["strict"].as_str().unwrap_or("ask")
        );
        return ExitCode::SUCCESS;
    }
    if let Some(port) = plan["helper"].as_u64() {
        helper(port);
    }
    let touched = plan["touch"].as_str().and_then(touch);
    let let_in = asks(
        &plan,
        plan["jump"] != true && args.iter().any(|arg| arg == "BatchMode=yes"),
    );
    if let Some(mut touched) = touched {
        let _ = touched.kill();
        let _ = touched.wait();
    }
    if !let_in {
        let why = plan["denied"].as_str();
        eprintln!(
            "{}",
            why.unwrap_or("me@box: Permission denied (publickey,password).")
        );
        return ExitCode::from(255);
    }
    eprint!("{}", plan["says"].as_str().unwrap_or_default());
    print!("{}", plan["prints"].as_str().unwrap_or_default());
    let _ = io::stdout().flush();
    if let Some(code) = plan["exit"].as_u64() {
        return ExitCode::from(u8::try_from(code).unwrap_or(255));
    }
    if let Some(run) = plan["run"].as_array() {
        let mut words = run.iter().filter_map(Value::as_str);
        let status = words.next().map(|program| {
            let env = plan["env"].as_object().into_iter().flatten();
            Command::new(program)
                .args(words)
                .envs(env.filter_map(|(name, value)| Some((name, value.as_str()?))))
                .env_remove("OCHRE_SSH_ASK")
                .status()
        });
        let ended = matches!(status, Some(Ok(status)) if status.success());
        return if ended {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(255)
        };
    }
    let there = There {
        port: plan["port"]
            .as_u64()
            .and_then(|port| port.try_into().ok())
            .unwrap_or(0),
        code: plan["code"].as_str().map(str::to_owned),
        late: plan["late"] == true,
    };
    if let Some(file) = plan["drop"].as_str().map(str::to_owned) {
        std::thread::spawn(move || {
            while !std::path::Path::new(&file).exists() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            std::process::exit(255);
        });
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::from(255);
    };
    let _ = runtime.block_on(ochre_client::ssh::far::serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        there,
    ));
    // A read of the standard input that still waits would hold the end up.
    std::process::exit(0)
}
