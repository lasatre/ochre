//! What a published page carries: T3's `injectHtmlRenderBootstrap`. A theme sheet that the page
//! overrides, the base sheet, and a script that applies the live theme, forwards link and image
//! clicks and reports the page's height to its host.
//!
//! T3 shows a page in an iframe and talks to it with `postMessage`. Ochre's page is the top
//! document of a web view, so the same script posts through `window.ipc` when it has no parent
//! frame, and the host sends its messages with `window.postMessage`.

use std::sync::OnceLock;

use fancy_regex::Regex;

use super::theme::{CONTAIN_SCROLL_FRAGMENT_KEY, THEME_FRAGMENT_KEY, Theme, default_theme};

pub const THEME_STYLE_ID: &str = "ochre-theme";
pub const HOST_CONTEXT_CHANGED_METHOD: &str = "ui/notifications/host-context-changed";
pub const OPEN_LINK_METHOD: &str = "ui/open-link";
pub const SIZE_CHANGED_METHOD: &str = "ui/notifications/size-changed";
/// The host sends the shortcuts the page may forward; the page sends back the key that matched.
pub const SHORTCUTS_METHOD: &str = "ochre/notifications/shortcuts";
pub const KEY_DOWN_METHOD: &str = "ochre/notifications/keydown";
pub const OPEN_IMAGE_METHOD: &str = "ochre/notifications/open-image";

/// Appended after the theme fragment for a page that must not scroll its host.
pub const CONTAIN_SCROLL_FRAGMENT: &str = "&ochre-contain-scroll";

pub const BASE_CSS: &str = concat!(
    "html{box-sizing:border-box;padding:8px;background:var(--background);color:var(--foreground);font-family:var(--font-sans);font-size:14px;line-height:1.5;-webkit-font-smoothing:antialiased;-webkit-text-size-adjust:100%;scrollbar-width:none}",
    "html::-webkit-scrollbar{display:none}body{margin:0}code,kbd,pre,samp{font-family:var(--font-mono)}",
    // Focus outlines paint inside the element, so the frame edge never clips them.
    ":where(:focus-visible){outline:2px solid var(--ring)}:focus-visible{outline-width:2px!important;outline-offset:-2px!important}",
    ":where(img:not(a[href] img,button img)){cursor:zoom-in}",
);

// Native scrollIntoView also scrolls every scroller outside a framed page, such as the chat around
// an inline render. In a contained page, it scrolls each scroller inside the page and then the
// page's own viewport, innermost first, aligning the target as the browser would (block, inline,
// scroll-margin, scroll-padding, clamped offsets), and stops there. A fixed target or ancestor
// leaves the viewport alone.
const CONTAINED_SCROLL_INTO_VIEW: &str = r####"Element.prototype.scrollIntoView=function(v){var o=v!==null&&(typeof v==="object"||typeof v==="function")?v:{block:v===undefined||v===null||v?"start":"end"},B=o.block||"start",I=o.inline||"nearest",H=o.behavior||"auto",m=function(z){return parseFloat(z)||0;},g=getComputedStyle(this),r=this.getBoundingClientRect(),t=r.top-m(g.scrollMarginTop),b=r.bottom+m(g.scrollMarginBottom),l=r.left-m(g.scrollMarginLeft),R=r.right+m(g.scrollMarginRight),x=0,y=0,e=this,f=g.position==="fixed",d=function(a,z,lo,hi,k){var L=z-a>hi-lo;return k==="start"?a-lo:k==="end"?z-hi:k==="center"?(a+z-lo-hi)/2:a<lo&&z>hi?0:a<lo?L?z-hi:a-lo:z>hi?L?a-lo:z-hi:0;},w=function(top,left,c,s,go){var p=function(n){return m(s["scrollPadding"+n]);},n=s.direction==="rtl"?c.clientWidth-c.scrollWidth:0,dy=d(t-y,b-y,top+p("Top"),top+c.clientHeight-p("Bottom"),B),dx=d(l-x,R-x,left+p("Left"),left+c.clientWidth-p("Right"),I);dy=Math.max(-c.scrollTop,Math.min(c.scrollHeight-c.clientHeight-c.scrollTop,dy));dx=Math.max(n-c.scrollLeft,Math.min(n+c.scrollWidth-c.clientWidth-c.scrollLeft,dx));if(dx||dy)go({left:dx,top:dy,behavior:H});x+=dx;y+=dy;},u=document.scrollingElement||document.documentElement;while(!f){e=e.parentElement||(e.getRootNode&&e.getRootNode().host);if(!e)break;if(e===u||e===document.documentElement)continue;var h=getComputedStyle(document.documentElement),s=getComputedStyle(e),c=e.getBoundingClientRect();if(e===document.body&&h.overflowX+h.overflowY==="visiblevisible")continue;if(/auto|scroll|hidden/.test(s.overflowX+s.overflowY))w(c.top+e.clientTop,c.left+e.clientLeft,e,s,e.scrollBy.bind(e));f=s.position==="fixed";}if(!f)w(0,0,u,getComputedStyle(u),window.scrollBy.bind(window));};"####;

/// A click on an image asks the host to open it: the clicked image and the page's others.
const OPEN_IMAGE_LISTENER: &str = r####"window.addEventListener("click",function(e){var t=e.composedPath()[0],u;if(!e.isTrusted||e.defaultPrevented||e.button!==0||e.metaKey||e.ctrlKey||e.shiftKey||e.altKey||!t||t.tagName!=="IMG"||t.closest("a[href],button"))return;u=t.currentSrc||t.src;if(u)setTimeout(function(){var g=[],i=-1;if(e.defaultPrevented)return;Array.prototype.forEach.call(document.images,function(m){var v=m.currentSrc||m.src;if(!v||m.closest("a[href],button"))return;if(m===t)i=g.length;g.push({src:v,name:m.alt||m.title||""});});Q({jsonrpc:"2.0",method:@OPEN_IMAGE@,params:{src:u,name:t.alt||t.title||"",images:g,index:i}});});});"####;

// Applies overridable theme CSS before paint and strips the fragment before routing. The page
// forwards app shortcuts after its own handlers; text fields keep their keys.
const BOOTSTRAP_SCRIPT: &str = r####"(function(){var s=document.getElementById("@STYLE_ID@"),n=0,P=/[#&]@CONTAIN@(?:&|$)/.test(location.hash);if(!s)return;var b=@BASE_CSS@;function a(t){if(!t||typeof t!=="object"||!t.variables||typeof t.variables!=="object")return;var c=":root{color-scheme:"+(t.appearance==="light"?"light":"dark")+";";for(var k in t.variables){if(/^--[a-z0-9-]+$/.test(k))c+=k+":"+String(t.variables[k]).replace(/[;{}<>]/g,"")+";";}s.textContent=c+"}"+b;}try{var m=/[#&]@THEME@=([^&]*)/.exec(location.hash);if(m){a(JSON.parse(decodeURIComponent(m[1])));history.replaceState(history.state,"",location.pathname+location.search);}}catch(e){}var T=window.parent!==window,N=!T&&!!window.ipc&&typeof window.ipc.postMessage==="function",H=T||N;function Q(m){if(T)window.parent.postMessage(m,"*");else if(N)window.ipc.postMessage(JSON.stringify(m));}window.addEventListener("message",function(e){var d=e.data,p=d&&d.params;if(d&&d.jsonrpc==="2.0"&&d.method===@HOST_CONTEXT@&&p&&p.styles)a({appearance:p.theme,variables:p.styles.variables});});document.addEventListener("click",function(e){var l=e.isTrusted?e.composedPath().find(function(t){return t&&t.matches&&t.matches("a[href]");}):null,u;if(!l)return;try{u=new URL(l.getAttribute("href"),document.baseURI);}catch(x){return;}if(!/^https?:$/.test(u.protocol)||u.href.split("#")[0]===location.href.split("#")[0])return;if(H){e.preventDefault();Q({jsonrpc:"2.0",id:"ochre-link-"+(++n),method:@OPEN_LINK@,params:{url:u.href,metaKey:e.metaKey,ctrlKey:e.ctrlKey}});}else{l.setAttribute("target","_blank");l.setAttribute("rel","noopener");}},true);document.addEventListener("click",function(e){var t=e.composedPath()[0],l=t&&t.closest?t.closest("label,a[href],button,input,select,textarea"):null,c=l&&l.tagName==="LABEL"?l.control:null;if(e.isTrusted&&c&&document.activeElement!==c)c.focus({preventScroll:true});},true);if(H){if(P){@CONTAINED@}var h,o,z=function(){var r=document.documentElement,v=Math.ceil(r.scrollHeight>r.clientHeight?r.scrollHeight:r.getBoundingClientRect().height);if(v===h)return;h=v;Q({jsonrpc:"2.0",method:@SIZE_CHANGED@,params:{height:v}});};if(window.ResizeObserver){o=new ResizeObserver(z);o.observe(document.documentElement);}document.addEventListener("DOMContentLoaded",function(){if(o&&document.body)o.observe(document.body);z();});window.addEventListener("load",z);@OPEN_IMAGE_LISTENER@var K=[],B=[],C=@CODES@;window.addEventListener("message",function(e){var d=e.data,p=d&&d.params;if(e.source===window.parent&&d&&d.jsonrpc==="2.0"&&d.method===@SHORTCUTS@&&p&&Array.isArray(p.shortcuts)&&Array.isArray(p.blocked)){K=p.shortcuts;B=p.blocked;}});window.addEventListener("keydown",function(e){var t=e.composedPath()[0],c=e.code||"",l=e.key.toLowerCase(),x=/^[a-z]$/.test(l)?[l]:[l,/^Key[A-Z]$/.test(c)?c.slice(3).toLowerCase():"",l==="+"&&!e.shiftKey&&!e.altKey&&!/^Digit/.test(c)?"":C.hasOwnProperty(c)?C[c]:""],f,m=function(s){return s&&s.metaKey===e.metaKey&&s.ctrlKey===e.ctrlKey&&s.shiftKey===e.shiftKey&&s.altKey===e.altKey&&x.indexOf(s.key)>-1;};if(!e.isTrusted||e.isComposing||e.getModifierState("AltGraph")&&!/^[a-z0-9]$/i.test(e.key)||t&&(t.isContentEditable||/^(?:INPUT|TEXTAREA|SELECT)$/.test(t.tagName))||!K.some(m)||B.some(m))return;f=function(v){window.removeEventListener("keydown",f);if(v!==e||e.defaultPrevented)return;e.preventDefault();Q({jsonrpc:"2.0",method:@KEY_DOWN@,params:{key:e.key,code:e.code,metaKey:e.metaKey,ctrlKey:e.ctrlKey,shiftKey:e.shiftKey,altKey:e.altKey,repeat:e.repeat}});};window.addEventListener("keydown",f);setTimeout(function(){window.removeEventListener("keydown",f);});},true);}})();"####;

/// `EVENT_CODE_SHORTCUT_KEYS`: the key a physical key stands for in shortcuts.
const CODE_KEYS: &str = r####"{"Backquote":"`","Backslash":"\\","BracketLeft":"[","BracketRight":"]","Comma":",","Digit0":"0","Digit1":"1","Digit2":"2","Digit3":"3","Digit4":"4","Digit5":"5","Digit6":"6","Digit7":"7","Digit8":"8","Digit9":"9","Equal":"=","Minus":"-","Period":".","Quote":"'","Semicolon":";","Slash":"/"}"####;

fn js_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

fn script() -> &'static str {
    static SCRIPT: OnceLock<String> = OnceLock::new();
    SCRIPT.get_or_init(|| {
        let listener = OPEN_IMAGE_LISTENER.replace("@OPEN_IMAGE@", &js_string(OPEN_IMAGE_METHOD));
        BOOTSTRAP_SCRIPT
            .replace("@OPEN_IMAGE_LISTENER@", &listener)
            .replace("@CONTAINED@", CONTAINED_SCROLL_INTO_VIEW)
            .replace("@STYLE_ID@", THEME_STYLE_ID)
            .replace("@CONTAIN@", CONTAIN_SCROLL_FRAGMENT_KEY)
            .replace("@THEME@", THEME_FRAGMENT_KEY)
            .replace("@BASE_CSS@", &js_string(BASE_CSS))
            .replace("@HOST_CONTEXT@", &js_string(HOST_CONTEXT_CHANGED_METHOD))
            .replace("@OPEN_LINK@", &js_string(OPEN_LINK_METHOD))
            .replace("@SIZE_CHANGED@", &js_string(SIZE_CHANGED_METHOD))
            .replace("@SHORTCUTS@", &js_string(SHORTCUTS_METHOD))
            .replace("@KEY_DOWN@", &js_string(KEY_DOWN_METHOD))
            .replace("@CODES@", CODE_KEYS)
    })
}

fn root_rule(theme: &Theme) -> String {
    let declarations: String = theme
        .variables
        .iter()
        .map(|(name, value)| format!("{name}:{value};"))
        .collect();
    format!(
        ":root{{color-scheme:{};{declarations}}}",
        theme.appearance()
    )
}

/// The host's message that moves a loaded page to `theme` (what the page's script listens for).
pub fn theme_message(theme: &Theme) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": HOST_CONTEXT_CHANGED_METHOD,
        "params": { "theme": theme.appearance(), "styles": { "variables": theme.to_json()["variables"] } },
    })
}

/// The script that delivers a host message to the page, whose listeners read `window` messages.
pub fn deliver_script(message: &serde_json::Value) -> String {
    format!("window.postMessage({message},\"*\");")
}

fn pattern(source: &str) -> Regex {
    #[allow(clippy::expect_used)]
    Regex::new(source).expect("a fixed pattern")
}

// A tag's attributes end at the first `>` outside a quoted value, so matching stays linear in
// the length of the document.
const TAG_BODY: &str = r#"(?:[^"'<>]|"[^"]*"|'[^']*')*"#;

fn has_viewport_meta(markup: &str) -> bool {
    static META: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let meta = META.get_or_init(|| pattern(&format!("(?i)<meta([\\s/]{TAG_BODY})>")));
    let attribute = ATTR
        .get_or_init(|| pattern(r#"([^\s"'/<=>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?"#));
    for found in meta.captures_iter(markup).flatten() {
        let attrs = found.get(1).map_or("", |m| m.as_str());
        for attr in attribute.captures_iter(attrs).flatten() {
            let name = attr.get(1).map_or("", |m| m.as_str());
            if name.eq_ignore_ascii_case("name") {
                let value = attr
                    .get(2)
                    .or_else(|| attr.get(3))
                    .or_else(|| attr.get(4))
                    .map(|m| m.as_str());
                if value.is_some_and(|v| v.eq_ignore_ascii_case("viewport")) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

fn bootstrap_markup(markup: &str) -> String {
    static CHARSET: OnceLock<Regex> = OnceLock::new();
    let charset = CHARSET.get_or_init(|| pattern(r"(?i)<meta\s[^<>]*charset"));
    let mut head_end = markup.len().min(4096);
    while !markup.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let has_charset = charset.is_match(&markup[..head_end]).unwrap_or(false);
    let default_css = format!(
        "{}@media (prefers-color-scheme: light){{{}}}{BASE_CSS}",
        root_rule(&default_theme(true)),
        root_rule(&default_theme(false)),
    );
    [
        if has_charset {
            ""
        } else {
            "<meta charset=\"utf-8\">"
        },
        if has_viewport_meta(markup) {
            ""
        } else {
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
        },
        &format!("<style id=\"{THEME_STYLE_ID}\">{default_css}</style>"),
        &format!("<script>{}</script>", script()),
    ]
    .concat()
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The end of `</name\s*>` (case-insensitive) searching from `from`, or the end of the text.
fn closing_tag_end(bytes: &[u8], from: usize, name: &str) -> usize {
    let mut at = from;
    while at + 2 + name.len() <= bytes.len() {
        let Some(offset) = bytes[at..].windows(2).position(|w| w == b"</") else {
            break;
        };
        let start = at + offset;
        let after_name = start + 2 + name.len();
        if bytes.len() >= after_name
            && bytes[start + 2..after_name].eq_ignore_ascii_case(name.as_bytes())
        {
            let mut end = after_name;
            while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            if end < bytes.len() && bytes[end] == b'>' {
                return end + 1;
            }
        }
        at = start + 2;
    }
    bytes.len()
}

const INERT_ELEMENTS: [&str; 9] = [
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

/// Blanks inert content (comments and raw-text elements) without shifting offsets, so it cannot
/// receive the bootstrap.
fn blank_inert(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = bytes.to_vec();
    let mut blank = |from: usize, to: usize| out[from..to].fill(b' ');
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'<' {
            at += 1;
            continue;
        }
        let rest = &bytes[at + 1..];
        if rest.starts_with(b"!--") {
            let end = bytes[at + 4..]
                .windows(3)
                .position(|w| w == b"-->")
                .map_or(bytes.len(), |p| at + 4 + p + 3);
            blank(at, end);
            at = end;
            continue;
        }
        let named = |name: &str| {
            rest.len() >= name.len()
                && rest[..name.len()].eq_ignore_ascii_case(name.as_bytes())
                && rest.get(name.len()).is_none_or(|b| !is_word(*b))
        };
        if named("plaintext") {
            blank(at, bytes.len());
            break;
        }
        if let Some(name) = INERT_ELEMENTS.iter().find(|name| named(name)) {
            let end = closing_tag_end(bytes, at + 1 + name.len(), name);
            blank(at, end);
            at = end;
            continue;
        }
        at += 1;
    }
    // Only whole ASCII-delimited regions became spaces, so this stays valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|_| html.to_owned())
}

/// Also blanks inert `<template>` content, nested ones counted, on top of [`blank_inert`].
fn blank_non_markup(html: &str) -> String {
    static TEMPLATE: OnceLock<Regex> = OnceLock::new();
    let template =
        TEMPLATE.get_or_init(|| pattern(&format!("(?i)<(/?)template(?:\\s{TAG_BODY})?/?>")));
    let scan = blank_inert(html);
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for found in template.captures_iter(&scan).flatten() {
        let Some(whole) = found.get(0) else { continue };
        if found.get(1).is_none_or(|m| m.as_str().is_empty()) {
            if depth == 0 {
                start = whole.start();
            }
            depth += 1;
        } else if depth > 0 {
            depth -= 1;
            if depth == 0 {
                spans.push((start, whole.end()));
            }
        }
    }
    if depth > 0 {
        spans.push((start, scan.len()));
    }
    if spans.is_empty() {
        return scan;
    }
    let mut out = scan.clone().into_bytes();
    for (from, to) in spans {
        out[from..to].fill(b' ');
    }
    String::from_utf8(out).unwrap_or(scan)
}

/// T3's `injectHtmlRenderBootstrap`: the bootstrap goes first in the page's head (made when
/// the page has none), so the page's own rules still override the theme.
pub fn inject(html: &str) -> String {
    static HEAD: OnceLock<Regex> = OnceLock::new();
    static HTML: OnceLock<Regex> = OnceLock::new();
    static DOCTYPE: OnceLock<Regex> = OnceLock::new();
    let head = HEAD.get_or_init(|| pattern(&format!("(?i)<head(?:\\s{TAG_BODY})?>")));
    let html_open = HTML.get_or_init(|| pattern(&format!("(?i)<html(?:\\s{TAG_BODY})?>")));
    let doctype = DOCTYPE.get_or_init(|| pattern(r"(?i)^\s*<!doctype[^>]*>"));
    let scan = blank_non_markup(html);
    let markup = bootstrap_markup(&scan);
    if let Ok(Some(open)) = head.find(&scan) {
        let at = open.end();
        return format!("{}{markup}{}", &html[..at], &html[at..]);
    }
    if let Ok(Some(open)) = html_open.find(&scan) {
        let at = open.end();
        return format!("{}<head>{markup}</head>{}", &html[..at], &html[at..]);
    }
    if let Ok(Some(found)) = doctype.find(html) {
        let at = found.end();
        return format!("{}<head>{markup}</head>{}", &html[..at], &html[at..]);
    }
    format!("<!doctype html><head>{markup}</head>{html}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: &str = "<style id=\"ochre-theme\">";

    #[test]
    fn the_theme_goes_ahead_of_the_pages_own_head_content() {
        let html = "<!doctype html><html><head><style>:root{--background:red}</style></head><body>x</body></html>";
        let injected = inject(html);
        let theme_at = injected.find(STYLE).expect("theme");
        assert!(theme_at > injected.find("<head>").expect("head"));
        assert!(theme_at < injected.find(":root{--background:red}").expect("page css"));
        assert!(injected.contains("<meta charset=\"utf-8\">"));
        assert!(injected.contains("name=\"viewport\""));
        assert!(injected.contains("@media (prefers-color-scheme: light)"));
    }

    #[test]
    fn the_bootstrap_follows_the_complete_opening_tag() {
        for opening in [
            "<html><head data-condition='x > 0'>",
            "<html><head data-condition=\"x > 0\" data-label='it \"works\"'>",
            "<html data-condition='x > 0'>",
            "<html data-condition=\"x > 0\" data-label=\"it 'works'\">",
        ] {
            let prefix = format!("<!doctype html>{opening}");
            let head = opening.starts_with("<html><head");
            let content = format!(
                "{}<body><p>Report</p></body></html>",
                if head {
                    ""
                } else {
                    "<title>Report</title></head>"
                }
            );
            let wrapper = if head { "" } else { "<head>" };
            let injected = inject(&format!("{prefix}{content}"));
            assert!(
                injected.starts_with(&format!("{prefix}{wrapper}<meta charset=\"utf-8\">")),
                "{opening}: {injected:.160}"
            );
            assert!(injected.find(STYLE).expect("theme") > prefix.len());
            assert!(injected.contains("<script>"));
            assert!(injected.ends_with(&content));
        }
    }

    #[test]
    fn fragments_get_a_head_and_keep_their_meta_tags() {
        let fragment = "<meta charset=\"utf-8\"><meta data-if=\"a<b\" name=\"viewport\" content=\"width=device-width\"><p>hi</p>";
        let injected = inject(fragment);
        assert!(injected.starts_with("<!doctype html><head>"));
        assert_eq!(injected.matches("charset").count(), 1);
        assert_eq!(injected.matches("name=\"viewport\"").count(), 1);
        assert!(injected.ends_with("<p>hi</p>"));
    }

    const DEFAULT_VIEWPORT: &str =
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">";

    #[test]
    fn a_viewport_like_meta_still_gets_the_default() {
        for fragment in [
            "<meta data-name=\"viewport\" content=\"card\">",
            "<meta name=\"viewport-fit\" content=\"cover\">",
            "<meta name=viewport-fit content=cover>",
        ] {
            let injected = inject(fragment);
            assert!(injected.contains(DEFAULT_VIEWPORT), "{fragment}");
            assert!(injected.ends_with(fragment));
        }
    }

    #[test]
    fn a_genuine_viewport_declaration_is_kept() {
        for fragment in [
            "<meta name='viewport' content='width=600'>",
            "<meta name=viewport />",
            "<meta data-x=\"1\"name=\"viewport\" content=\"width=600\">",
            "<meta data-if=\"a>b\" name=\"viewport\" content=\"width=600\">",
        ] {
            let injected = inject(fragment);
            assert!(!injected.contains(DEFAULT_VIEWPORT), "{fragment}");
            assert!(injected.ends_with(fragment));
        }
    }

    #[test]
    fn inert_content_never_receives_the_bootstrap() {
        for tag in ["textarea", "iframe", "plaintext", "SCRIPT"] {
            let fragment = format!("<{tag}><head><meta name=\"viewport\"></head></{tag}>");
            let injected = inject(&fragment);
            assert!(injected.starts_with("<!doctype html><head>"), "{tag}");
            assert!(
                injected.find(STYLE).expect("theme")
                    < injected.find(&format!("<{tag}>")).expect("tag")
            );
            assert!(injected.contains("<meta name=\"viewport\" content=\"width=device-width"));
            assert!(injected.ends_with(&fragment));
        }
    }

    #[test]
    fn template_content_is_inert_too() {
        for fragment in [
            "<template><head><meta name=\"viewport\"></head></template>",
            "<template><template>inner</template><head><meta name=\"viewport\"></head></template>",
            "<template data-if=\"a<b\"><head><meta name=\"viewport\"></head></template>",
        ] {
            let injected = inject(fragment);
            assert!(injected.starts_with("<!doctype html><head>"), "{fragment}");
            assert!(
                injected.find(STYLE).expect("theme") < injected.find("<template").expect("tag")
            );
            assert!(injected.contains("<meta name=\"viewport\" content=\"width=device-width"));
            assert!(injected.ends_with(fragment));
        }
    }

    #[test]
    fn runs_of_unclosed_tags_are_scanned_in_one_pass() {
        for tag in [
            "<template ",
            "<template '",
            "<meta ",
            "<meta name ",
            "<meta \"",
            "<head ",
            "<head '",
            "<html a=\"b\" ",
        ] {
            let fragment = tag.repeat(200_000 / tag.len());
            let injected = inject(&fragment);
            assert!(injected.starts_with("<!doctype html><head>"), "{tag}");
            assert!(injected.ends_with(&fragment));
        }
    }

    #[test]
    fn tags_written_inside_comments_and_scripts_are_ignored() {
        let html = "<!-- copy <head> and <meta name=\"viewport\"> here --><html><head><script>const tag = '<meta name=\"viewport\">';</script></head><body>x</body></html>";
        let injected = inject(html);
        assert!(
            injected.find(STYLE).expect("theme") > injected.find("<html><head>").expect("head")
        );
        assert!(injected.contains("<meta name=\"viewport\" content=\"width=device-width"));
    }

    #[test]
    fn the_script_has_no_placeholders_left_and_posts_through_ipc() {
        let script = script();
        assert!(
            !script.contains('@'),
            "{}",
            script.split('@').nth(1).unwrap_or_default()
        );
        assert!(script.contains("window.ipc.postMessage(JSON.stringify(m))"));
        assert!(script.contains("\"ui/open-link\""));
        assert!(script.contains("\"ochre/notifications/open-image\""));
        assert!(script.contains("ochre-theme"));
    }

    #[test]
    fn a_host_message_reaches_the_page_as_a_window_message() {
        let message = theme_message(&default_theme(false));
        let script = deliver_script(&message);
        assert!(script.starts_with("window.postMessage({"));
        assert!(script.contains("\"theme\":\"light\""));
        assert!(script.contains("host-context-changed"));
    }
}
