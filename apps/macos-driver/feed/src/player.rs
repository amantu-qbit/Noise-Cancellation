//! Keeps the sound of a feed alive exactly as long as Core Audio may ask for it.

use crate::Render;
use std::cell::UnsafeCell;
use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Core Audio asks for some 100 blocks per second. If there was none for so long, there will be
/// no more.
const SILENCE: Duration = Duration::from_secs(1);

/// The first block may take longer, on a Mac that has just been started or is very busy.
const START: Duration = Duration::from_secs(10);

const IDLE: u32 = 0;
const BUSY: u32 = 1;
const CLOSED: u32 = 2;

/// Calls `render`, until [`close`](Self::close) puts an end to it.
///
/// Apple does not say whether a callback can still be running, or even come, after the functions
/// that stop a device have returned. So the player is there for ever, and it is the player that
/// knows whether it is over.
pub struct Player {
    /// `IDLE`, `BUSY` while a callback is inside, or `CLOSED`.
    state: AtomicU32,
    /// Belongs to whoever has changed the state from `IDLE` to something else.
    render: UnsafeCell<Option<Render>>,
    opened: Instant,
    /// Milliseconds from `opened` to the last callback, 0 before the first one.
    last: AtomicU64,
}

// SAFETY: `render` may be sent to other threads, and `state` lets in only one at a time.
unsafe impl Sync for Player {}

impl Player {
    pub fn new(render: Render) -> Self {
        Self {
            state: AtomicU32::new(IDLE),
            render: UnsafeCell::new(Some(render)),
            opened: Instant::now(),
            last: AtomicU64::new(0),
        }
    }

    /// Fills a block with sound, or with silence once it is over. Never waits.
    pub fn play(&self, samples: &mut [f32]) {
        if !self.enter(BUSY) {
            samples.fill(0.0);
            return;
        }
        // Lets go of `render` however this ends.
        let inside = Inside(self);
        // SAFETY: the state is `BUSY` until `inside` is dropped, so nobody else touches `render`.
        if let Some(render) = unsafe { &mut *self.render.get() } {
            render(samples);
        }
        self.last
            .store(self.age().as_millis() as u64, Ordering::Relaxed);
        drop(inside);
    }

    /// Waits for the callback that may be inside, and drops `render`. There is no way back.
    pub fn close(&self) {
        while !self.enter(CLOSED) {
            thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: nobody gets in any more, and whoever was inside has left.
        drop(unsafe { &mut *self.render.get() }.take());
    }

    /// Whether a callback came lately, or may still be the first one to come.
    pub fn is_running(&self) -> bool {
        let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
        let patience = if last.is_zero() { START } else { SILENCE };
        self.age().saturating_sub(last) < patience
    }

    fn age(&self) -> Duration {
        self.opened.elapsed()
    }

    fn enter(&self, state: u32) -> bool {
        self.state
            .compare_exchange(IDLE, state, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }
}

struct Inside<'a>(&'a Player);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.0.state.store(IDLE, Ordering::Release);
    }
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Player")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{self, AssertUnwindSafe};
    use std::sync::mpsc;
    use std::sync::Arc;

    #[test]
    fn a_player_plays_until_it_is_closed() {
        let counter = Arc::new(());
        let held = counter.clone();
        let mut next = 0.0;
        let player = Player::new(Box::new(move |samples| {
            let _ = &held;
            for sample in samples {
                next += 1.0;
                *sample = next;
            }
        }));
        let mut samples = [f32::NAN; 3];
        player.play(&mut samples);
        assert_eq!(samples, [1.0, 2.0, 3.0]);
        player.play(&mut samples);
        assert_eq!(samples, [4.0, 5.0, 6.0]);
        assert_eq!(Arc::strong_count(&counter), 2);
        player.close();
        assert_eq!(Arc::strong_count(&counter), 1);
        player.play(&mut samples);
        assert_eq!(samples, [0.0; 3]);
    }

    #[test]
    fn closing_waits_for_the_callback_inside() {
        let (inside, is_inside) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        let player = Player::new(Box::new(move |samples| {
            inside.send(()).expect("the test waits");
            may_go_on.recv().expect("the test goes on");
            samples.fill(1.0);
        }));
        thread::scope(|scope| {
            let callback = scope.spawn(|| {
                let mut samples = [0.0; 4];
                player.play(&mut samples);
                samples
            });
            is_inside.recv().expect("the callback runs");
            let closing = scope.spawn(|| player.close());
            thread::sleep(Duration::from_millis(20));
            assert!(!closing.is_finished());
            // A second callback does not wait, and is silent.
            let mut samples = [1.0; 4];
            player.play(&mut samples);
            assert_eq!(samples, [0.0; 4]);
            go_on.send(()).expect("the callback waits");
            assert_eq!(callback.join().expect("no panic"), [1.0; 4]);
        });
    }

    #[test]
    fn a_render_that_panics_does_not_keep_the_player_from_closing() {
        let player = Player::new(Box::new(|_| panic!("on purpose")));
        let result = panic::catch_unwind(AssertUnwindSafe(|| player.play(&mut [0.0; 4])));
        assert!(result.is_err());
        player.close();
        let mut samples = [1.0; 4];
        player.play(&mut samples);
        assert_eq!(samples, [0.0; 4]);
    }

    #[test]
    fn callbacks_that_stay_away_are_noticed() {
        let mut player = Player::new(Box::new(|_| ()));
        player.opened -= START / 2;
        assert!(player.is_running());
        player.opened -= START / 2;
        assert!(!player.is_running());
        player.play(&mut []);
        assert!(player.is_running());
        player.opened -= SILENCE;
        assert!(!player.is_running());
    }
}
