use super::*;
use ochre_core::ThreadActivity;

fn running() -> AppState {
    let mut state = crate::palette::tests::state_with_threads();
    state.threads[0].activity = ThreadActivity::Running;
    state.selected = Some("t1".into());
    state.thread = Some(ochre_wire::ThreadView {
        summary: state.threads[0].clone(),
        turns: Vec::new(),
        items: Vec::new(),
        requests: Vec::new(),
    });
    state
}

fn escape(state: &mut AppState) {
    assert!(state.run_command("thread.stop", &mut Tx::default()));
}

#[test]
fn one_escape_asks_and_the_second_stops() {
    let mut state = running();
    escape(&mut state);
    assert!(state.stop_requested.is_none() && state.asks_to_stop());
    escape(&mut state);
    assert!(state.stop_requested.is_some() && !state.asks_to_stop());
}

#[test]
fn a_held_escape_is_one_press() {
    let mut state = running();
    escape(&mut state);
    state.extra.stop_key.asked.as_mut().expect("asked").released = false;
    escape(&mut state);
    assert!(state.stop_requested.is_none() && state.asks_to_stop());
}

#[test]
fn a_late_press_or_one_in_another_thread_asks_again() {
    let mut state = running();
    escape(&mut state);
    state.extra.stop_key.asked.as_mut().expect("asked").until = Instant::now();
    escape(&mut state);
    assert!(state.stop_requested.is_none() && state.asks_to_stop());

    state.extra.stop_key.asked.as_mut().expect("asked").thread = "t2".into();
    escape(&mut state);
    assert!(state.stop_requested.is_none());

    // The hint leaves with the run.
    state.threads[0].activity = ThreadActivity::Idle;
    assert!(!state.asks_to_stop());
}
