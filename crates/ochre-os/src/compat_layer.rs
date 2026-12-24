//! `__COMPAT_LAYER`, which Windows hands from a program to everything it starts.

#[cfg(windows)]
const NAME: &str = "__COMPAT_LAYER";

/// The layers without Windows' own `Detectors*`; `None` when nothing is left. Others are the
/// user's choice.
#[cfg(any(windows, test))]
fn without_detectors(layers: &str) -> Option<String> {
    let kept: Vec<&str> = layers
        .split(' ')
        .filter(|layer| {
            !layer
                .get(..9)
                .is_some_and(|start| start.eq_ignore_ascii_case("detectors"))
        })
        .collect();
    let kept = kept.join(" ");
    (!kept.trim().is_empty()).then_some(kept)
}

/// Keeps Windows' health detector to this process (T3 #63293). Inherited by an agent's commands
/// it makes a headless Edge start itself again under another process id. Call it first in `main`.
pub fn keep_detectors_from_children() {
    #[cfg(windows)]
    if let Ok(layers) = std::env::var(NAME) {
        let kept = without_detectors(&layers);
        if kept.as_ref() != Some(&layers) {
            // SAFETY: on Windows the environment may change while other threads run, says `std`.
            unsafe {
                match kept {
                    Some(kept) => std::env::set_var(NAME, kept),
                    None => std::env::remove_var(NAME),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::without_detectors;

    #[test]
    fn only_the_detectors_go() {
        assert_eq!(without_detectors("DetectorsAppHealth"), None);
        assert_eq!(
            without_detectors("~ HIGHDPIAWARE detectorsAppHealth"),
            Some("~ HIGHDPIAWARE".into())
        );
        assert_eq!(without_detectors("WIN7RTM"), Some("WIN7RTM".into()));
        assert_eq!(without_detectors(""), None);
    }
}
