//! `ochre-i18n generate [--check] [--t3 <dir>] [--root <dir>]`: see `ochre_i18n::generate`.

use std::path::PathBuf;
use std::process::ExitCode;

use ochre_i18n::generate::{Options, T3Source, export_missing, run};

const USAGE: &str = "usage: ochre-i18n generate [--check] [--export-missing <file>] [--t3-repo <dir>] [--t3-ref <rev>] [--t3 <translations dir>] [--root <workspace>]
    
    Scans crates/*/src for t!() and msg!() calls and writes crates/ochre-i18n/i18n/<locale>.json
    with T3's translations of the keys Ochre uses. --check writes nothing and exits 1 when a key
    is untranslated, a catalog is out of date or an .ochre.json entry is stale.
    --export-missing writes the keys no locale translates (key, source, context, format, file:line)
    as JSON for translators.
    T3's catalogs are read from a git revision of its repository, so a stale checkout does not
    matter: --t3-repo defaults to ../t3coderust beside the workspace and --t3-ref to origin/main
    (run `git fetch` there first). --t3 reads <locale>.json files from a folder instead.";

/// The workspace root: the nearest folder up from here whose Cargo.toml has `[workspace]`.
fn find_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let manifest = dir.join("Cargo.toml");
        if std::fs::read_to_string(&manifest).is_ok_and(|text| text.contains("[workspace]")) {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("generate") {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let (mut check, mut t3, mut root, mut export) = (false, None, None, None);
    let (mut t3_repo, mut t3_ref) = (None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--t3" => t3 = args.next().map(PathBuf::from),
            "--export-missing" => export = args.next().map(PathBuf::from),
            "--t3-repo" => t3_repo = args.next().map(PathBuf::from),
            "--t3-ref" => t3_ref = args.next(),
            "--root" => root = args.next().map(PathBuf::from),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(root) = root.or_else(find_root) else {
        eprintln!("no workspace found; pass --root");
        return ExitCode::from(2);
    };
    let t3 = match t3 {
        Some(dir) => T3Source::Dir(dir),
        None => T3Source::Git {
            repo: t3_repo.unwrap_or_else(|| root.join("../t3coderust")),
            rev: t3_ref.unwrap_or_else(|| "origin/main".to_owned()),
        },
    };
    let report = match run(&Options { root, t3, check }) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error:#}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(path) = export {
        let written =
            export_missing(&report.untranslated).and_then(|text| Ok(std::fs::write(&path, text)?));
        if let Err(error) = written {
            eprintln!("error: {error:#}");
            return ExitCode::FAILURE;
        }
    }
    println!("{} keys", report.calls);
    for call in &report.unscannable {
        println!("not a string literal: {}:{}", call.file, call.line);
    }
    for locale in &report.locales {
        println!(
            "{:<6} T3 {} (renamed {}), kept {}, Ochre {}, missing {}{}",
            locale.locale,
            locale.from_t3,
            locale.from_t3_renamed,
            locale.kept,
            locale.from_ochre,
            locale.missing.len(),
            if locale.out_of_date {
                ", out of date"
            } else {
                ""
            },
        );
        if check {
            for (key, source, context) in &locale.missing {
                match context {
                    Some(context) => println!("  missing {key} {source:?} ({context})"),
                    None => println!("  missing {key} {source:?}"),
                }
            }
            for key in &locale.stale_ochre {
                println!("  stale {key} in {}.ochre.json", locale.locale);
            }
        }
    }
    if check && !report.is_clean() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
