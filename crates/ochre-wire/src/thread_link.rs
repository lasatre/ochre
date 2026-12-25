//! The link that names a thread in text: `ochre-thread://<id>`. Text imported from T3 Code, and
//! what older versions of Ochre wrote, has `t3-thread://<id>` or
//! `t3-thread://v2/<environment>/<id>`.

use ochre_core::ThreadId;

const OWN: &str = "ochre-thread://";
/// What a thread link starts with, the one Ochre writes first.
pub const SCHEMES: [&str; 2] = [OWN, "t3-thread://"];

pub fn thread_link(id: &ThreadId) -> String {
    format!("{OWN}{id}")
}

/// The thread a link names (T3's `parseThreadLinkHref`).
pub fn thread_of(url: &str) -> Option<&str> {
    let url = url.trim();
    let rest = SCHEMES.iter().find_map(|scheme| url.strip_prefix(scheme))?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let id = match rest.strip_prefix("v2/") {
        Some(path) => {
            let (environment, thread) = path.split_once('/')?;
            (!environment.is_empty()).then_some(thread)?
        }
        None => rest,
    };
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_link_names_its_thread_in_either_scheme() {
        assert_eq!(thread_of(&thread_link(&ThreadId::from("abc"))), Some("abc"));
        assert_eq!(thread_of("t3-thread://abc"), Some("abc"));
        assert_eq!(thread_of("t3-thread://v2/env-1/thread-9"), Some("thread-9"));
        for other in [
            "t3-thread://v2/env-1",
            "ochre-thread://",
            "https://example.com",
        ] {
            assert_eq!(thread_of(other), None, "{other}");
        }
    }
}
