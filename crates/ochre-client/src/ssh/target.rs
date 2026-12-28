//! Whom to call with `ssh`: a name of `~/.ssh/config` or an address, with a user and a port when
//! the config does not say them.

/// A checked destination: it can be nothing else to `ssh` or to a shell its config starts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BadTarget {
    #[error("there is no host")]
    Empty,
    #[error("this is not a host")]
    NotAHost,
    #[error("the port is not between 1 and 65535")]
    NotAPort,
}

const SCHEME: &str = "ssh://";

/// `ssh` itself refuses most of these since a config can hand the name to a shell (`%h` in
/// `ProxyCommand`). A leading `-` would be an option.
fn plain(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 255
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"'`\"$;&<>|(){}*?!#,/=^~".contains(&b))
}

impl Target {
    /// `host`, `user@host`, either with `:port`, `[::1]:port`, or all of it after `ssh://`. What
    /// is in `port` counts before a port in `text`.
    pub fn parse(text: &str, port: &str) -> Result<Self, BadTarget> {
        let text = text.trim();
        let text = match text.get(..SCHEME.len()) {
            Some(scheme) if scheme.eq_ignore_ascii_case(SCHEME) => {
                let rest = &text[SCHEME.len()..];
                rest.strip_suffix('/').unwrap_or(rest)
            }
            _ => text,
        };
        let (user, place) = match text.rsplit_once('@') {
            Some((user, place)) => (Some(user), place),
            None => (None, text),
        };
        let (host, inline) = if let Some(rest) = place.strip_prefix('[') {
            let (host, rest) = rest.split_once(']').ok_or(BadTarget::NotAHost)?;
            match rest {
                "" => (host, None),
                _ => (
                    host,
                    Some(rest.strip_prefix(':').ok_or(BadTarget::NotAHost)?),
                ),
            }
        } else {
            match place.split_once(':') {
                // More than one colon is an IPv6 address.
                Some((host, port)) if !port.contains(':') => (host, Some(port)),
                _ => (place, None),
            }
        };
        if host.is_empty() {
            return Err(BadTarget::Empty);
        }
        if !plain(host) || host.contains(['[', ']', '@', '\\']) {
            return Err(BadTarget::NotAHost);
        }
        if user.is_some_and(|user| !plain(user) || user.ends_with('\\')) {
            return Err(BadTarget::NotAHost);
        }
        let port = match (port.trim(), inline) {
            ("", None) => None,
            ("", Some(port)) | (port, _) => {
                let digits = port.bytes().all(|b| b.is_ascii_digit());
                let port = port.parse().ok().filter(|port| digits && *port > 0);
                Some(port.ok_or(BadTarget::NotAPort)?)
            }
        };
        Ok(Self {
            user: user.map(str::to_owned),
            host: host.to_owned(),
            port,
        })
    }

    /// How the list of machines keeps it.
    pub fn address(&self) -> String {
        format!("{SCHEME}{self}")
    }

    pub fn from_address(address: &str) -> Option<Self> {
        address
            .starts_with(SCHEME)
            .then(|| Self::parse(address, "").ok())?
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// `[user@]host`, as `ssh` takes it.
    pub(crate) fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        match self.port {
            Some(port) if self.host.contains(':') => write!(f, "[{}]:{port}", self.host),
            Some(port) => write!(f, "{}:{port}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_read_and_kept_as_it_was_meant() {
        for (text, port, shown) in [
            ("laptop", "", "laptop"),
            (" me@laptop ", "2222", "me@laptop:2222"),
            ("me@192.0.2.7:22", "", "me@192.0.2.7:22"),
            ("me@192.0.2.7:22", "23", "me@192.0.2.7:23"),
            ("ssh://me@box:22/", "", "me@box:22"),
            ("2001:db8::1", "", "2001:db8::1"),
            ("[2001:db8::1]:22", "", "[2001:db8::1]:22"),
            ("fe80::1%eth0", "", "fe80::1%eth0"),
            ("me@example.org@box", "", "me@example.org@box"),
            ("WORK\\me@box_1", "", "WORK\\me@box_1"),
        ] {
            let target = Target::parse(text, port).unwrap();
            assert_eq!(target.to_string(), shown);
            assert_eq!(Target::from_address(&target.address()), Some(target));
        }
        assert_eq!(Target::from_address("https://box"), None);
    }

    #[test]
    fn what_ssh_or_a_shell_would_read_as_something_else_is_no_host() {
        for text in [
            "-oOption=x",
            "me@-x",
            "-x@box",
            "a b",
            "a\nb",
            "a\u{0}b",
            "a\u{202e}b",
            "`x`",
            "$(x)",
            "a;b",
            "a|b",
            "a&b",
            "a>b",
            "'a'",
            "\"a\"",
            "a/b",
            "[a",
            "[a]b",
            "@box",
            "me@[a@b]",
        ] {
            assert_eq!(Target::parse(text, ""), Err(BadTarget::NotAHost), "{text}");
        }
        for text in ["", " ", "me@", "ssh://"] {
            assert_eq!(Target::parse(text, ""), Err(BadTarget::Empty), "{text}");
        }
        for port in ["0", "65536", "-1", "+22", "22 -x", "x"] {
            assert_eq!(Target::parse("box", port), Err(BadTarget::NotAPort));
            assert!(Target::parse(&format!("box:{port}"), "").is_err());
        }
        assert!(Target::parse(&"x".repeat(256), "").is_err());
    }
}
