//! The browser client (7.4, ADR-031): `ochre-ui` on the page's canvas. The page is a remote
//! window, so it has no files, programs or web views of its own (`Capabilities::BROWSER`); the
//! host it talks to is the one that served the page.

#[cfg(target_arch = "wasm32")]
mod platform;

/// Where a browser page's flags come from: `?debug`, `?lang=de`. `query` is `location.search`.
pub fn query_flag(query: &str, name: &str) -> Option<String> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|pair| !pair.is_empty())
        .find_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key == name).then(|| value.to_owned())
        })
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    platform::start();
}

#[cfg(test)]
mod tests {
    use super::query_flag;

    #[test]
    fn flags_come_from_the_query_string() {
        assert_eq!(query_flag("?debug&lang=de", "debug").as_deref(), Some(""));
        assert_eq!(query_flag("?debug&lang=de", "lang").as_deref(), Some("de"));
        assert_eq!(query_flag("", "lang"), None);
        assert_eq!(query_flag("?language=de", "lang"), None);
    }
}
