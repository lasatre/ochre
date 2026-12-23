//! T3's code block chrome (`MarkdownCodeBlock`): the language, "Wrap lines" / "Disable line
//! wrap", "Run in terminal" for shell fences and "Copy code", in a header over the code.

use std::sync::OnceLock;

use fancy_regex::Regex;
use ochre_i18n::t;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use rune::{El, Icon, Tx, col, el, row, text};
use rune_kit::{CodeFrame, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// The fences T3 offers "Run in terminal" for.
const SHELLS: [&str; 7] = ["sh", "bash", "zsh", "fish", "shell", "powershell", "pwsh"];

/// T3's `extractFenceTitle`: the file a fence's info names after its language, as `title=…`,
/// `file=…` or a bare path.
pub(crate) fn fence_title(meta: &str) -> Option<&str> {
    static ATTR: OnceLock<Regex> = OnceLock::new();
    static PATH: OnceLock<Regex> = OnceLock::new();
    static DOTFILE: OnceLock<Regex> = OnceLock::new();
    let attr = ATTR.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:^|\s)(?:title|file(?:name)?)=(?:"(?!\s*")([^"]+)"|'(?!\s*')([^']+)'|([^\s"']\S*))"#,
        )
        .expect("fence title")
    });
    if let Ok(Some(found)) = attr.captures(meta) {
        return found.iter().skip(1).flatten().next().map(|m| m.as_str());
    }
    // Brackets must pair up, and a signed or priced number is not a name, so prose like
    // `(Next.js 15)` or `$1.5M` cannot hide the file name after it. A leading dot only opens a
    // folder.
    let path = PATH.get_or_init(|| {
        let c = r"[\p{L}\p{M}\p{N}_@./+$\-]";
        Regex::new(&format!(
            r"^(?:~?/|(?:\.{{1,2}}/)*)(?!\.(?!\p{{L}}[\p{{L}}\p{{M}}\p{{N}}_.\-]*/)|[/\-]|[+$]\$?[0-9]+\.[0-9])(?:{c}|\[{c}+\]|\[\[{c}+\]\]|\({c}+\))+\.[A-Za-z0-9]+$"
        ))
        .expect("fence path")
    });
    // Only when no ordinary file name is present, so a word like `.NET` cannot hide `app.cs`.
    let dotfile = DOTFILE.get_or_init(|| {
        Regex::new(r"^(?:~?/|(?:\.{1,2}/)*)\.\p{L}[\p{L}\p{M}\p{N}_.\-]*$").expect("fence dotfile")
    });
    let is = |re: &Regex, token: &str| re.is_match(token).unwrap_or(false);
    meta.split_whitespace()
        .find(|t| is(path, t))
        .or_else(|| meta.split_whitespace().find(|t| is(dotfile, t)))
}

/// Each code block of a document in order, with its title.
pub(crate) fn fence_titles(source: &str) -> Vec<(String, Option<String>)> {
    if !source.contains("```") && !source.contains("~~~") {
        return Vec::new();
    }
    let mut blocks: Vec<(String, Option<String>)> = Vec::new();
    let mut open = false;
    for event in Parser::new(source) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let title = match &kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_once(char::is_whitespace)
                        .and_then(|(_, meta)| fence_title(meta.trim()))
                        .map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                blocks.push((String::new(), title));
                open = true;
            }
            Event::End(TagEnd::CodeBlock) => open = false,
            Event::Text(text) if open => {
                if let Some((code, _)) = blocks.last_mut() {
                    code.push_str(&text);
                }
            }
            _ => {}
        }
    }
    blocks
}

/// The title of the block rune numbered `index` that shows `code`.
pub(crate) fn title_of<'a>(
    blocks: &'a [(String, Option<String>)],
    index: usize,
    code: &str,
) -> Option<&'a str> {
    let same =
        |b: &&(String, Option<String>)| b.0.trim_end_matches('\n') == code.trim_end_matches('\n');
    blocks
        .get(index)
        .filter(same)
        .or_else(|| blocks.iter().find(same))
        .and_then(|b| b.1.as_deref())
}

/// The command a fence would run, or `None` when running it is not offered: T3 needs a finished
/// shell fence (its last line ends in a newline; rune hands over the code without it, so an open
/// fence is the unfinished one), no trailing continuation and no control or invisible format
/// characters (a bidi override could make the shown command differ from what the terminal gets).
pub(crate) fn runnable(language: Option<&str>, code: &str, open: bool) -> Option<String> {
    let language = language?;
    let command = code.trim();
    if open || !SHELLS.contains(&language) || command.is_empty() || command.ends_with('\\') {
        return None;
    }
    let body = code.strip_suffix('\n').unwrap_or(code);
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    };
    (!body.chars().any(hidden)).then(|| command.to_owned())
}

fn tool(key: String, icon: &'static Icon, label: String, selected: bool, kit: &Kit) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover);
    if selected {
        button = button.fill(kit.c.layer_02);
    }
    button.child(glyph(icon, 13.0, kit.c.icon_muted))
}

/// The block with its header: `card` is the code as the renderer drew it.
pub(crate) fn frame(
    card: El,
    block: &CodeFrame<'_>,
    scope: &str,
    can_run: bool,
    copied: Option<&str>,
    title: Option<&str>,
    kit: &Kit,
) -> El {
    let key = format!("{scope}#{}", block.index);
    let wrapped = block.wrapped;
    let code = block.source.to_owned();
    let language = block.language.unwrap_or("text").to_owned();
    let command = runnable(block.language, block.source, block.open).filter(|_| can_run);
    let wrap_key = key.clone();
    let wrap_label = if wrapped {
        t!("Disable line wrap")
    } else {
        t!("Wrap lines")
    };
    let wrap = tool(
        format!("code-wrap-{key}"),
        &icons::WRAP_TEXT,
        wrap_label,
        wrapped,
        kit,
    )
    .on_press(move |state: &mut AppState| {
        state.chat.wrap_override.insert(wrap_key.clone(), !wrapped);
    });
    let run = command.map(|command| {
        tool(
            format!("code-run-{key}"),
            &icons::PLAY,
            t!("Run in terminal"),
            false,
            kit,
        )
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.run_shell_command(command.clone(), tx)
        })
    });
    let copy_key = format!("code-copy-{key}");
    let ticked = copied.is_some_and(|c| c == copy_key);
    let label = if ticked {
        t!("Copied")
    } else {
        t!("Copy code")
    };
    let copy = el()
        .key(copy_key.clone())
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let text = code.strip_suffix('\n').unwrap_or(&code).to_owned();
            tx.copy(text);
            state.mark_copy_button(copy_key.clone());
        })
        .child(if ticked {
            glyph(&icons::CHECK, 13.0, kit.c.text_accent)
        } else {
            glyph(&icons::COPY, 13.0, kit.c.icon_muted)
        });
    col()
        .w_full()
        .my(10.0)
        .radius(8.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(
            row()
                .w_full()
                .pt(6.0)
                .pr(6.0)
                .pl(12.0)
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(match title {
                    Some(title) => row()
                        .gap(6.0)
                        .center_y()
                        .shrink()
                        .min_w(0.0)
                        .child(glyph(&icons::FILE, 14.0, kit.c.icon_muted))
                        .child(
                            text(title.to_owned())
                                .font(kit.ty.mono)
                                .color(kit.c.text_muted)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        ),
                    None => text(language).font(kit.ty.mono).color(kit.c.text_muted),
                })
                .child(
                    row()
                        .gap(2.0)
                        .center_y()
                        .child(wrap)
                        .children(run)
                        .child(copy),
                ),
        )
        .child(card)
}

#[cfg(test)]
mod tests {
    use super::{fence_title, fence_titles, runnable, title_of};

    #[test]
    fn a_fence_names_its_file_like_t3() {
        for (meta, title) in [
            (r#"title="   " app.ts"#, Some("app.ts")),
            ("title=' ' file=src/main.ts", Some("src/main.ts")),
            (r#"title="My file""#, Some("My file")),
            ("./src/index.ts", Some("./src/index.ts")),
            (
                "/Users/me/app/package.json {1,3}",
                Some("/Users/me/app/package.json"),
            ),
            ("~/.zshrc", Some("~/.zshrc")),
            ("~/app/main.rs", Some("~/app/main.rs")),
            (".gitignore", Some(".gitignore")),
            ("./.npmrc {2}", Some("./.npmrc")),
            (".github/workflows/ci.yml", Some(".github/workflows/ci.yml")),
            (".NET app.cs", Some("app.cs")),
            ("(auth)/[slug]/page.tsx", Some("(auth)/[slug]/page.tsx")),
            ("[[...slug]].tsx", Some("[[...slug]].tsx")),
            ("+page.svelte", Some("+page.svelte")),
            ("$postId.tsx", Some("$postId.tsx")),
            (
                "(Next.js 15) [Node.js 22] +1.5 $1.5M app/page.tsx",
                Some("app/page.tsx"),
            ),
            ("... metadata", None),
        ] {
            assert_eq!(fence_title(meta), title, "{meta}");
        }
    }

    #[test]
    fn each_block_keeps_its_own_title() {
        let blocks =
            fence_titles("```ts a.ts\nx\n```\n\n```ts\nx\n```\n\n- ```sh run.sh\n  ls\n  ```\n");
        assert_eq!(title_of(&blocks, 0, "x"), Some("a.ts"));
        assert_eq!(title_of(&blocks, 1, "x\n"), None);
        assert_eq!(title_of(&blocks, 2, "ls"), Some("run.sh"));
    }

    #[test]
    fn only_a_finished_plain_shell_line_runs() {
        assert_eq!(
            runnable(Some("bash"), "cargo test\n", false).as_deref(),
            Some("cargo test")
        );
        assert_eq!(runnable(Some("rust"), "cargo test\n", false), None);
        assert_eq!(
            runnable(Some("bash"), "cargo test", false).as_deref(),
            Some("cargo test")
        );
        assert_eq!(runnable(Some("bash"), "cargo test\n", true), None);
        assert_eq!(runnable(Some("sh"), "ls \\\n", false), None);
        assert_eq!(runnable(Some("sh"), "echo \u{202e}hi\n", false), None);
        assert_eq!(runnable(None, "ls\n", false), None);
    }
}
