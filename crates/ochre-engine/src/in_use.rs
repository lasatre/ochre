//! Whether anybody uses this owner: a window, a phone, an agent's tools. An owner that was started
//! for one visitor (`ochre serve --while-used`) ends when nobody does.

use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Use {
    users: usize,
    /// When the last one left, or this was first asked.
    since: Option<Instant>,
}

static USE: Mutex<Use> = Mutex::new(Use {
    users: 0,
    since: None,
});

fn with<T>(change: impl FnOnce(&mut Use) -> T) -> T {
    change(&mut USE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Somebody uses it while this lives.
pub struct User(());

pub fn enter() -> User {
    with(|it| it.users += 1);
    User(())
}

impl Drop for User {
    fn drop(&mut self) {
        with(|it| {
            it.users = it.users.saturating_sub(1);
            it.since = Some(Instant::now());
        });
    }
}

/// How long nobody has.
pub fn idle_for() -> Duration {
    with(|it| match it.users {
        0 => it.since.get_or_insert_with(Instant::now).elapsed(),
        _ => Duration::ZERO,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_idle_from_when_the_last_one_left() {
        let (one, two) = (enter(), enter());
        std::thread::sleep(Duration::from_millis(20));
        drop(one);
        assert_eq!(idle_for(), Duration::ZERO);
        drop(two);
        std::thread::sleep(Duration::from_millis(20));
        assert!(idle_for() >= Duration::from_millis(20));
        let _back = enter();
        assert_eq!(idle_for(), Duration::ZERO);
    }
}
