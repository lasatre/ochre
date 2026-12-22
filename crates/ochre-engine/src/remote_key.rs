//! Git remotes as the project scan names them: the origin of a `.git/config`, the key two
//! spellings of one repository share, and the `owner/repo` path (T3's `packages/shared/git.ts`
//! plus the per-host `repositoryKeyFromRemote` of its source control definitions).

const GIT_WHITESPACE: [char; 6] = [' ', '\t', '\n', '\r', '\u{c}', '\u{b}'];

fn trim_git_start(value: &str) -> &str {
    value.trim_start_matches(|c| GIT_WHITESPACE.contains(&c))
}

/// Config lines with continuation lines joined and unterminated quotes dropped.
fn config_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pending = String::new();
    let mut quoted = false;
    for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        let mut continued = false;
        if line.ends_with('\\') || !pending.is_empty() {
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if chars.next().is_none() {
                            continued = true;
                        }
                    }
                    '"' => quoted = !quoted,
                    '#' | ';' if !quoted => break,
                    _ => {}
                }
            }
        }
        if continued {
            pending.push_str(&line[..line.len() - 1]);
            continue;
        }
        if !quoted {
            out.push(format!("{pending}{line}"));
        }
        pending.clear();
        quoted = false;
    }
    if !pending.is_empty() && !quoted {
        out.push(pending);
    }
    out
}

fn parse_value(raw: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    // Whitespace outside quotes is dropped at the edges and is one space per character between
    // others, as Git's `parse_value` has it.
    let mut spaces = 0;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if !quoted && GIT_WHITESPACE.contains(&c) {
            spaces += usize::from(!out.is_empty());
            continue;
        }
        if !quoted && matches!(c, '#' | ';') {
            break;
        }
        out.extend(std::iter::repeat_n(' ', std::mem::take(&mut spaces)));
        match c {
            '\\' if chars.peek().is_some() => out.extend(chars.next().map(|e| match e {
                't' => '\t',
                'n' => '\n',
                'b' => '\u{8}',
                e => e,
            })),
            '"' => quoted = !quoted,
            _ => out.push(c),
        }
    }
    out
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// `[remote "name"]` or `[remote.name]`: the remote's name and what follows the bracket.
fn remote_header(line: &str) -> Option<(String, &str)> {
    let rest = line.strip_prefix('[')?.trim_start();
    let rest = strip_prefix_ci(rest, "remote")?;
    let (name, rest) = if let Some(quoted) = rest
        .strip_prefix(|c: char| c.is_whitespace())
        .map(str::trim_start)
        .and_then(|r| r.strip_prefix('"'))
    {
        let mut name = String::new();
        let mut chars = quoted.char_indices();
        let end = loop {
            match chars.next()? {
                (_, '\\') => name.push(chars.next()?.1),
                (i, '"') => break i,
                (_, c) => name.push(c),
            }
        };
        if name.is_empty() {
            return None;
        }
        (name, &quoted[end + 1..])
    } else {
        let dotted = rest.strip_prefix('.')?;
        let end = dotted
            .find(|c: char| c == ']' || c.is_whitespace())
            .unwrap_or(dotted.len());
        if end == 0 {
            return None;
        }
        (dotted[..end].to_lowercase(), &dotted[end..])
    };
    let rest = rest.trim_start().strip_prefix(']')?;
    Some((name, rest))
}

/// The origin's URL, else the first remote's.
pub fn parse_origin_url(config: &str) -> Option<String> {
    let mut section: Option<String> = None;
    let (mut origin, mut first): (Option<String>, Option<String>) = (None, None);
    for raw in config_lines(config) {
        let mut line = trim_git_start(&raw).to_owned();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((name, rest)) = remote_header(&line) {
            section = Some(name);
            line = trim_git_start(rest).to_owned();
        } else if line.starts_with('[') {
            section = None;
            continue;
        }
        let Some(section) = &section else { continue };
        let Some(rest) = strip_prefix_ci(&line, "url") else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let url = parse_value(value.trim_start());
        if url.is_empty() {
            continue;
        }
        if section == "origin" {
            origin.get_or_insert(url);
        } else {
            first.get_or_insert(url);
        }
    }
    // Git keeps a URL of only spaces, but it names no repository.
    origin.or(first).filter(|u| !trim_git_start(u).is_empty())
}

fn is_true_value(value: &str) -> bool {
    if matches!(value, "true" | "yes" | "on") {
        return true;
    }
    let value = trim_git_start(value);
    let (negative, rest) = match value.strip_prefix(['+', '-']) {
        Some(r) => (value.starts_with('-'), r),
        None => (false, value),
    };
    let (digits, scale) = match rest.chars().last() {
        Some('k') => (&rest[..rest.len() - 1], 1024_i128),
        Some('m') => (&rest[..rest.len() - 1], 1024 * 1024),
        Some('g') => (&rest[..rest.len() - 1], 1024 * 1024 * 1024),
        _ => (rest, 1),
    };
    let parsed = if let Some(hex) = digits.strip_prefix("0x") {
        i128::from_str_radix(hex, 16).ok()
    } else if digits.len() > 1 && digits.starts_with('0') {
        i128::from_str_radix(&digits[1..], 8).ok()
    } else if digits == "0" || digits.starts_with(|c: char| ('1'..='9').contains(&c)) {
        digits.parse::<i128>().ok()
    } else {
        None
    };
    let Some(magnitude) = parsed else {
        return false;
    };
    let number = magnitude * scale * if negative { -1 } else { 1 };
    number != 0 && (-2_147_483_648..=2_147_483_647).contains(&number)
}

/// Whether the config marks a bare repository.
pub fn is_bare_config(config: &str) -> bool {
    let mut in_core = false;
    let mut bare = false;
    for raw in config_lines(config) {
        let mut line = raw.trim();
        if let Some(open) = line.strip_prefix('[')
            && let Some(close) = open.find(']')
        {
            in_core = open[..close].trim().eq_ignore_ascii_case("core");
            line = open[close + 1..].trim();
        }
        if !in_core {
            continue;
        }
        let Some(rest) = strip_prefix_ci(line, "bare") else {
            continue;
        };
        let rest = rest.trim_start();
        let value = if rest.is_empty() || rest.starts_with(['#', ';']) {
            "true".to_owned()
        } else if let Some(v) = rest.strip_prefix('=') {
            parse_value(v).to_lowercase()
        } else {
            continue;
        };
        bare = is_true_value(&value);
    }
    bare
}

fn lower_remote(value: &str, strip_suffix: bool) -> String {
    let mut s = value.trim().trim_end_matches('/').to_owned();
    if strip_suffix && s.len() >= 4 && s[s.len() - 4..].eq_ignore_ascii_case(".git") {
        s.truncate(s.len() - 4);
    }
    s.to_lowercase()
}

fn percent_decode(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = segment.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// JavaScript's `encodeURIComponent`, lower-cased.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02x}"));
        }
    }
    out
}

/// A repository path in one lower-case spelling: `a%20(b)`, `a%20%28b%29` and `a (b)` agree.
fn canonical_path(path: &str) -> String {
    path.split('/')
        .map(|segment| match percent_decode(segment) {
            Some(decoded) => percent_encode(&decoded.to_lowercase()).to_lowercase(),
            None => segment.to_lowercase(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn strip_git(path: String) -> String {
    match path.strip_suffix(".git") {
        Some(p) => p.to_owned(),
        None => path,
    }
}

/// A host beyond ASCII in punycode, as an https URL has it: SCP remotes keep it raw and `ssh://`
/// ones escape it.
fn ascii_host(host: String) -> String {
    percent_decode(&host)
        .filter(|decoded| !decoded.is_ascii())
        .and_then(|decoded| url::Url::parse(&format!("https://{decoded}")).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or(host)
}

/// The host and repository path a remote names, lower case and without a port; `None` for a
/// remote that names no host (a local path).
pub fn parse_remote(value: &str, keep_git_suffix: bool) -> Option<(String, String)> {
    let drop = |p: String| if keep_git_suffix { p } else { strip_git(p) };
    let normalized = lower_remote(value, false);
    let is_url = ["ssh://", "http://", "https://", "git://"]
        .iter()
        .any(|s| normalized.starts_with(s));
    if is_url {
        let rest = &normalized[normalized.find("://")? + 3..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = if host_port.starts_with('[') {
            host_port.split_once(']').map(|(h, _)| format!("{h}]"))
        } else {
            Some(host_port.split(':').next().unwrap_or("").to_owned())
        };
        let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
        let pathname = tail[..path_end].trim_end_matches('/');
        let path = canonical_path(pathname);
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if let Some(host) = host.filter(|h| !h.is_empty())
            && segments.len() > 1
        {
            return Some((
                ascii_host(host),
                drop(segments.join("/")).trim_end_matches('/').to_owned(),
            ));
        }
    }
    // A one-letter prefix without a user is a Windows drive, not an SCP host.
    let b = normalized.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return None;
    }
    // `user@host:path`; the user may not hold a path separator or colon.
    let rest = match normalized.find('@') {
        Some(at)
            if !normalized[..at].contains(['/', '\\', ':']) && !normalized.starts_with('-') =>
        {
            &normalized[at + 1..]
        }
        _ => normalized.as_str(),
    };
    let (host, path) = if let Some(bracket) = rest.strip_prefix('[') {
        let (h, after) = bracket.split_once("]:")?;
        (format!("[{h}]"), after)
    } else {
        let (h, after) = rest.split_once(':')?;
        if h.is_empty() || h.contains(['/', '\\', '@', '[', ']']) {
            return None;
        }
        (h.to_owned(), after)
    };
    let path = path.strip_prefix('/').unwrap_or(path);
    let multi = path.split('/').filter(|s| !s.is_empty()).count() > 1
        && !path.contains(char::is_whitespace);
    if !multi {
        return None;
    }
    let collapsed = path
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let path = drop(canonical_path(&collapsed))
        .trim_end_matches('/')
        .to_owned();
    Some((ascii_host(host), path))
}

/// `host/path` for a remote that names a host, otherwise the remote itself in lower case.
fn normalize_remote(value: &str) -> String {
    if let Some((host, path)) = parse_remote(value, false) {
        return format!("{host}/{path}");
    }
    let remote = lower_remote(value, true);
    let Some(scheme_end) = remote.find("://") else {
        return remote;
    };
    let scheme = &remote[..scheme_end];
    let valid = scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
    if !valid {
        return remote;
    }
    let after = &remote[scheme_end + 3..];
    let cut = after.find(['/', '?', '#']).unwrap_or(after.len());
    let (userinfo, rest) = match after[..cut].rfind('@') {
        Some(at) => (&after[..at], &after[at + 1..]),
        None => ("", after),
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let user = userinfo.split(':').next().unwrap_or("");
    let login = if scheme == "ssh" && !user.is_empty() {
        format!("{user}@")
    } else {
        String::new()
    };
    lower_remote(&format!("{scheme}://{login}{rest}"), true)
}

/// The key two spellings of one repository share. GitLab, Bitbucket and Azure DevOps rewrite
/// their SSH-only hosts to the host their web pages use.
pub fn repository_key_from_remote(url: &str) -> String {
    let key = normalize_remote(url);
    let Some((host, path)) = parse_remote(url, true) else {
        return key;
    };
    let written = format!("{host}/{path}");
    if let Some(rest) = written.strip_prefix("altssh.gitlab.com/") {
        return strip_git(format!("gitlab.com/{rest}"));
    }
    for ssh in ["altssh.bitbucket.org/", "ssh.bitbucket.org/"] {
        if let Some(rest) = written.strip_prefix(ssh)
            && rest.split('/').count() == 2
            && !rest.split('/').any(str::is_empty)
        {
            return strip_git(format!("bitbucket.org/{rest}"));
        }
    }
    let parts: Vec<&str> = written.split('/').collect();
    if parts.len() == 5
        && parts[1] == "v3"
        && !parts[2..].iter().any(|p| p.is_empty())
        && (parts[0] == "ssh.dev.azure.com" || parts[0] == "vs-ssh.visualstudio.com")
    {
        return if parts[0] == "ssh.dev.azure.com" {
            format!("dev.azure.com/{}/{}/_git/{}", parts[2], parts[3], parts[4])
        } else {
            format!(
                "{}.visualstudio.com/{}/_git/{}",
                parts[2], parts[3], parts[4]
            )
        };
    }
    if host == "dev.azure.com"
        || host.ends_with(".dev.azure.com")
        || host.ends_with(".visualstudio.com")
    {
        return written;
    }
    key
}

/// The `owner/repo` path of a remote URL, or `None` when it has none.
pub fn repository_path_from_remote(url: Option<&str>) -> Option<String> {
    let remote = url?.trim();
    let lower = remote.to_ascii_lowercase();
    let trimmed = if ["ssh://", "http://", "https://", "git://"]
        .iter()
        .any(|s| lower.starts_with(s))
    {
        remote.split(['?', '#']).next().unwrap_or("")
    } else {
        remote
    };
    if trimmed.is_empty() {
        return None;
    }
    let plain = |c: char| !c.is_whitespace();
    let mut prefixes: Vec<usize> = Vec::new();
    // user@host:[/]
    if let Some(at) = trimmed.find('@')
        && at > 0
        && !trimmed[..at].contains(['/', ':'])
        && trimmed[..at].chars().all(plain)
    {
        let after = &trimmed[at + 1..];
        if let Some(colon) = after.find(':')
            && colon > 0
            && !after[..colon].contains(['/', '@'])
            && after[..colon].chars().all(plain)
        {
            let mut end = at + 1 + colon + 1;
            if trimmed[end..].starts_with('/') {
                end += 1;
            }
            prefixes.push(end);
        }
    }
    // name:[/] with a name of two or more characters, not `::`
    if let Some(colon) = trimmed.find(':')
        && trimmed[..colon].chars().count() >= 2
        && !trimmed[..colon].contains(['@', '/', '\\'])
        && trimmed[..colon].chars().all(plain)
        && !trimmed[colon + 1..].starts_with(':')
    {
        let mut end = colon + 1;
        if trimmed[end..].starts_with('/') {
            end += 1;
        }
        prefixes.push(end);
    }
    // scheme://host/
    if let Some(scheme) = ["ssh://", "http://", "https://", "git://"]
        .iter()
        .find(|s| lower.starts_with(**s))
    {
        let rest = &trimmed[scheme.len()..];
        if let Some(slash) = rest.find('/')
            && slash > 0
            && !rest[..slash].contains(char::is_whitespace)
        {
            prefixes.push(scheme.len() + slash + 1);
        }
    }
    for end in prefixes {
        let mut rest = &trimmed[end..];
        rest = rest.strip_suffix('/').unwrap_or(rest);
        let rest = match rest.strip_suffix(".git") {
            Some(r) if !r.is_empty() && !r.ends_with('/') => r,
            _ => rest,
        };
        let segments: Vec<&str> = rest.split('/').collect();
        // A name may hold spaces, but not start or end with one.
        let named = |s: &&str| {
            !s.is_empty() && s.trim() == *s && !s.contains(|c: char| c != ' ' && c.is_whitespace())
        };
        if segments.len() >= 2 && segments.iter().all(named) {
            return Some(rest.trim().to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_beats_other_remotes() {
        let config = "[core]\n\tbare = false\n[remote \"up\"]\n\turl = git@github.com:a/up.git\n[remote \"origin\"]\n\turl = https://github.com/Acme/App.git\n";
        assert_eq!(
            parse_origin_url(config).as_deref(),
            Some("https://github.com/Acme/App.git")
        );
        assert_eq!(
            parse_origin_url("[remote \"up\"]\nurl = git@x.org:a/up.git\n").as_deref(),
            Some("git@x.org:a/up.git")
        );
        assert_eq!(parse_origin_url("[core]\n"), None);
    }

    #[test]
    fn bare_config() {
        assert!(is_bare_config("[core]\n\tbare = true\n"));
        assert!(is_bare_config("[core]\n\tbare\n"));
        assert!(!is_bare_config("[core]\n\tbare = false\n"));
        assert!(!is_bare_config("[remote \"origin\"]\n\tbare = true\n"));
    }

    #[test]
    fn spellings_share_a_key() {
        let a = repository_key_from_remote("git@github.com:Acme/App.git");
        let b = repository_key_from_remote("https://github.com/acme/app");
        let c = repository_key_from_remote("ssh://git@github.com/Acme/App.git");
        assert_eq!(a, "github.com/acme/app");
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(
            repository_key_from_remote("git@altssh.gitlab.com:g/p.git"),
            "gitlab.com/g/p"
        );
        assert_eq!(
            repository_key_from_remote("git@ssh.dev.azure.com:v3/org/proj/repo"),
            "dev.azure.com/org/proj/_git/repo"
        );
    }

    #[test]
    fn repository_paths() {
        let p = |u: &str| repository_path_from_remote(Some(u));
        assert_eq!(
            p("git@github.com:Acme/App.git").as_deref(),
            Some("Acme/App")
        );
        assert_eq!(
            p("https://github.com/Acme/App.git?x=1").as_deref(),
            Some("Acme/App")
        );
        assert_eq!(
            p("ssh://git@host.org/group/sub/repo/").as_deref(),
            Some("group/sub/repo")
        );
        assert_eq!(p("C:\\src\\app"), None);
        assert_eq!(p(""), None);
        assert_eq!(repository_path_from_remote(None), None);
    }

    #[test]
    fn config_values_read_as_git_reads_them() {
        let url = |v: &str| parse_origin_url(&format!("[remote \"origin\"]\n\turl = {v}\n"));
        assert_eq!(url(r"/srv/a\tb").as_deref(), Some("/srv/a\tb"));
        assert_eq!(url("\" /srv/repo \"").as_deref(), Some(" /srv/repo "));
        assert_eq!(url(r"/srv/repo\  ").as_deref(), Some("/srv/repo "));
        assert_eq!(
            url("/srv/my\trepo  # note").as_deref(),
            Some("/srv/my repo")
        );
        assert_eq!(url("\"  \""), None);
        assert!(is_bare_config("[core]\n\tbare = \" 1\"\n"));
    }

    #[test]
    fn a_host_beyond_ascii_has_one_key() {
        let key = repository_key_from_remote("https://b\u{fc}cher.example/acme/app");
        assert_eq!(key, "xn--bcher-kva.example/acme/app");
        for other in [
            "git@b\u{fc}cher.example:acme/app.git",
            "ssh://git@b%C3%BCcher.example/acme/app",
            "https://xn--bcher-kva.example/acme/app",
        ] {
            assert_eq!(repository_key_from_remote(other), key, "{other}");
        }
    }

    #[test]
    fn repository_paths_keep_their_spaces() {
        let p = |u: &str| repository_path_from_remote(Some(u));
        assert_eq!(
            p("https://dev.example.com/Acme Inc/Web  App.git").as_deref(),
            Some("Acme Inc/Web  App")
        );
        assert_eq!(
            p("git@host.org:Acme Inc/app").as_deref(),
            Some("Acme Inc/app")
        );
        assert_eq!(p("https://host.org/a /b"), None);
        assert_eq!(p("https://host.org/a/b\tc"), None);
    }
}
