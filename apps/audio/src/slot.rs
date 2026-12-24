//! A place for a stream, which takes its time to open, may fail to, and may end at any moment.
//!
//! Nobody waits for it: opening and closing happen on threads of their own, whose news come back
//! with the number of the opening, so that late ones are recognized. A stream that ends or stands
//! still is opened again, at first at once and then less and less often. An opening that hangs
//! cannot be ended, and so nothing else is tried with its device until it has come back.

use crate::state::{Code, Problem};
use std::thread;

/// A stream that stands still for so long, in seconds, is opened anew.
const STALL: f64 = 3.0;
/// If an opening takes longer, the person hears of it.
const HANG: f64 = 10.0;
/// The time that an opening gets which nobody is waiting for any more, before the next begins.
const GRACE: f64 = 2.0;
/// A stream that has run for so long is a good one.
const SETTLED: f64 = 5.0;
/// Seconds to wait before the next attempt.
const PAUSES: [f64; 5] = [0.1, 0.5, 1.0, 2.0, 5.0];
/// So many attempts have to fail before the person hears of it.
const ENOUGH: usize = 2;

/// What fills a slot: number of the recording or the request that it belongs to, and the device.
pub type Key = (u64, Option<String>);

/// Something whose progress can be watched.
pub trait Moving: Send + 'static {
    /// A number that changes whenever the stream has moved, or `None` if it may stand still.
    fn blocks(&self) -> Option<u32>;
}

pub struct Slot<T> {
    /// Number of the last opening, and what it was for.
    ticket: u64,
    key: Option<Key>,
    stage: Stage<T>,
    /// Number and device of every opening that has not come back, wanted or not.
    away: Vec<(u64, Option<String>)>,
    /// Attempts that have failed since the stream has last run well, and why the last one did.
    failures: usize,
    problem: Option<Problem>,
}

enum Stage<T> {
    Empty,
    /// It is being opened, or will be as soon as an older opening of the device has come back.
    Opening {
        since: f64,
    },
    Open {
        item: T,
        since: f64,
        blocks: Option<u32>,
        moved: f64,
        moves: bool,
    },
    Failed {
        again: f64,
    },
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            ticket: 0,
            key: None,
            stage: Stage::Empty,
            away: Vec::new(),
            failures: 0,
            problem: None,
        }
    }
}

impl<T: Moving> Slot<T> {
    /// Say what the slot should hold from now on. If something has to be opened for that, the
    /// number of the opening is returned. Its outcome has to be told with [`Slot::opened`],
    /// whatever it is.
    #[must_use]
    pub fn want(&mut self, key: Option<Key>, now: f64) -> Option<u64> {
        let same = key == self.key;
        let stay = match &self.stage {
            Stage::Empty => key.is_none(),
            Stage::Opening { since } => {
                let begun = self.away.iter().any(|(ticket, _)| *ticket == self.ticket);
                same || key.is_some() && begun && now - since < GRACE
            }
            Stage::Open { .. } => same,
            Stage::Failed { again } => same && now < *again,
        };
        if !stay {
            if !same {
                (self.failures, self.problem) = (0, None);
            }
            self.empty();
            self.key = key;
            if self.key.is_some() {
                self.stage = Stage::Opening { since: now };
            }
        }
        let Stage::Opening { .. } = self.stage else {
            return None;
        };
        let (_, device) = self.key.as_ref()?;
        // Where one opening hangs, the next would hang as well, and each of them keeps a thread.
        if self.away.iter().any(|(_, away)| away == device) {
            return None;
        }
        self.away.push((self.ticket, device.clone()));
        Some(self.ticket)
    }

    /// The outcome of the opening `ticket` is there. What nobody wants any more is closed.
    pub fn opened(&mut self, ticket: u64, result: Result<T, Problem>, now: f64) {
        self.away.retain(|(away, _)| *away != ticket);
        let since = match self.stage {
            Stage::Opening { since } if ticket == self.ticket => since,
            _ => return result.map_or((), discard),
        };
        match result {
            Ok(item) => {
                let blocks = item.blocks();
                self.stage = Stage::Open {
                    item,
                    since: now,
                    blocks,
                    moved: now,
                    moves: false,
                };
            }
            Err(problem) => {
                self.fail(problem, now);
                // Nobody wants to wait even longer.
                if now - since > HANG {
                    self.hurry();
                }
            }
        }
    }

    /// The stream that was opened as `ticket` has ended by itself.
    pub fn lost(&mut self, ticket: u64, problem: Problem, now: f64) {
        if ticket == self.ticket && !matches!(self.stage, Stage::Failed { .. }) {
            self.fail(problem, now);
        }
    }

    /// See whether the stream still moves, or whether its opening hangs.
    pub fn watch(&mut self, now: f64) {
        let Stage::Open {
            item,
            since,
            blocks,
            moved,
            moves,
        } = &mut self.stage
        else {
            if self.hangs(now) {
                self.failures = self.failures.max(ENOUGH);
                self.problem = Some(Problem::new(Code::Other, "The device does not answer."));
            }
            return;
        };
        let there = item.blocks();
        if there != *blocks || there.is_none() {
            (*blocks, *moved, *moves) = (there, now, true);
            self.problem = None;
            if now - *since > SETTLED {
                self.failures = 0;
            }
        } else if now - *moved > STALL {
            self.fail(Problem::new(Code::Other, "The device stands still."), now);
        }
    }

    /// Whether the device does not answer.
    pub fn hangs(&self, now: f64) -> bool {
        matches!(self.stage, Stage::Opening { since } if now - since > HANG)
    }

    fn fail(&mut self, problem: Problem, now: f64) {
        self.empty();
        // Somebody who has just given permission does not want to wait.
        let last = match problem.code {
            Code::Permission | Code::Asking => PAUSES.len() - 3,
            _ => PAUSES.len() - 1,
        };
        let again = now + PAUSES[self.failures.min(last)];
        self.failures += 1;
        self.problem = Some(problem);
        self.stage = Stage::Failed { again };
    }

    /// Make the next attempt at once.
    pub fn hurry(&mut self) {
        if let Stage::Failed { again } = &mut self.stage {
            *again = f64::MIN;
        }
    }

    /// Close what is there, or whatever is still to come.
    fn empty(&mut self) {
        self.ticket += 1;
        if let Stage::Open { item, .. } = std::mem::replace(&mut self.stage, Stage::Empty) {
            discard(item);
        }
    }

    /// What is open.
    pub fn item(&mut self) -> Option<&mut T> {
        match &mut self.stage {
            Stage::Open { item, .. } => Some(item),
            _ => None,
        }
    }

    /// Number of the opening that has led to what is open.
    pub fn number(&self) -> Option<u64> {
        matches!(self.stage, Stage::Open { .. }).then_some(self.ticket)
    }

    /// Whether a stream is open and has moved.
    pub fn moves(&self) -> bool {
        matches!(self.stage, Stage::Open { moves: true, .. })
    }

    /// What keeps the slot from being filled. A stream that has just ended is no reason to worry
    /// anybody, if it can be opened again.
    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref().filter(|_| self.failures >= ENOUGH)
    }

    /// What the slot should hold.
    pub fn key(&self) -> Option<&Key> {
        self.key.as_ref()
    }

    /// The device that the slot should hold.
    pub fn device(&self) -> String {
        self.key
            .as_ref()
            .and_then(|(_, device)| device.clone())
            .unwrap_or_default()
    }

    /// Whether anything is there, or should be.
    pub fn busy(&self) -> bool {
        !matches!(self.stage, Stage::Empty)
    }
}

/// Close something without waiting for it.
pub fn discard(item: impl Send + 'static) {
    // Without a thread, which means that the system is out of them, it is closed here.
    let _ = thread::Builder::new()
        .name("quell close".into())
        .spawn(move || drop(item));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::sync::Arc;

    /// A stream that moves when the test says so.
    struct Stream(Arc<AtomicU32>);

    impl Moving for Stream {
        fn blocks(&self) -> Option<u32> {
            Some(self.0.load(Relaxed))
        }
    }

    fn key(device: &str) -> Option<Key> {
        Some((0, Some(device.into())))
    }

    fn trouble() -> Problem {
        Problem::new(Code::Busy, "Not now.")
    }

    /// Wait until the thread that closes a stream has done so.
    fn closed(blocks: &Arc<AtomicU32>) -> bool {
        (0..1000).any(|_| {
            thread::sleep(std::time::Duration::from_millis(1));
            Arc::strong_count(blocks) == 1
        })
    }

    #[test]
    fn a_slot_holds_what_is_wanted_and_nothing_else() {
        let mut slot = Slot::default();
        assert_eq!(slot.want(None, 0.0), None);
        let first = slot.want(key("a"), 0.0).unwrap();
        assert_eq!(slot.want(key("a"), 1.0), None, "it is being opened");
        assert!(slot.busy() && slot.item().is_none() && !slot.moves());

        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(first, Ok(Stream(blocks.clone())), 1.0);
        assert_eq!(slot.number(), Some(first));
        slot.watch(1.1);
        assert!(!slot.moves());
        blocks.store(1, Relaxed);
        slot.watch(1.2);
        assert!(slot.moves());

        // Another device takes its place.
        let second = slot.want(key("b"), 2.0).unwrap();
        assert_ne!(second, first);
        assert!(closed(&blocks));
        assert_eq!(slot.want(None, 2.1), None);
        assert!(!slot.busy());
        // What comes too late is closed.
        slot.opened(second, Ok(Stream(blocks.clone())), 3.0);
        assert!(slot.item().is_none() && closed(&blocks));
        slot.lost(second, trouble(), 3.0);
        assert!(slot.problem().is_none() && !slot.busy());
    }

    #[test]
    fn a_new_wish_waits_a_moment_for_the_old_one() {
        let mut slot = Slot::<Stream>::default();
        let first = slot.want(key("a"), 0.0).unwrap();
        assert_eq!(slot.want(key("b"), 1.0), None);
        let second = slot.want(key("b"), GRACE + 0.1).unwrap();
        slot.opened(first, Err(trouble()), GRACE + 0.2);
        assert!(slot.busy(), "this was not the one");
        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(second, Ok(Stream(blocks.clone())), GRACE + 0.3);
        assert_eq!(slot.key(), key("b").as_ref());
        assert_eq!(slot.device(), "b");
    }

    /// Seconds between the attempts if all of them fail in 10 seconds.
    fn pauses(slot: &mut Slot<Stream>, problem: Problem) -> Vec<f64> {
        let mut tries = Vec::new();
        for now in (0..1000).map(|hundredths| hundredths as f64 / 100.0) {
            if let Some(ticket) = slot.want(key("a"), now) {
                slot.opened(ticket, Err(problem.clone()), now);
                tries.push(now);
                assert_eq!(slot.problem().is_some(), tries.len() > 1);
            }
        }
        let pauses = tries.windows(2).map(|pair| pair[1] - pair[0]);
        pauses.map(|pause| (10.0 * pause).round() / 10.0).collect()
    }

    #[test]
    fn it_tries_again_and_complains_only_when_that_does_not_help() {
        // The answer to a question may come at any moment.
        let question = Problem::new(Code::Permission, "May I?");
        let often = [0.1, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        assert_eq!(pauses(&mut Slot::default(), question), often);

        let mut slot = Slot::default();
        assert_eq!(pauses(&mut slot, trouble()), [0.1, 0.5, 1.0, 2.0, 5.0]);
        let now = 10.0;
        // Somebody knows that it is worth a try.
        slot.hurry();
        let ticket = slot.want(key("a"), now).unwrap();
        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(ticket, Ok(Stream(blocks.clone())), now);
        assert!(slot.problem().is_some(), "nothing has moved yet");
        blocks.store(1, Relaxed);
        slot.watch(now + 0.1);
        assert!(slot.problem().is_none());
    }

    #[test]
    fn streams_that_stand_still_are_given_up() {
        let mut slot = Slot::default();
        let first = slot.want(key("a"), 0.0).unwrap();
        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(first, Ok(Stream(blocks.clone())), 0.0);
        for i in 1..100 {
            blocks.store(i, Relaxed);
            slot.watch(i as f64 * 0.1);
            assert!(slot.moves());
        }
        slot.watch(9.9 + STALL - 0.1);
        assert!(slot.item().is_some());
        slot.watch(9.9 + STALL + 0.1);
        assert!(slot.item().is_none() && closed(&blocks));
        assert_ne!(slot.want(key("a"), 20.0).unwrap(), first);
    }

    /// Look at the slot every tenth of a second. Tells the openings that begin meanwhile.
    fn wait(slot: &mut Slot<Stream>, device: &str, from: f64, to: f64) -> Vec<u64> {
        let looks = (1..).map(|i| from + i as f64 * 0.1);
        let looks = looks.take_while(|now| *now <= to);
        looks
            .filter_map(|now| {
                slot.watch(now);
                slot.want(key(device), now)
            })
            .collect()
    }

    fn silent(slot: &Slot<Stream>) -> bool {
        let message = slot.problem().map(|problem| problem.message.as_str());
        message == Some("The device does not answer.")
    }

    #[test]
    fn a_device_that_hangs_is_tried_only_once() {
        let mut slot = Slot::default();
        let first = slot.want(key("a"), 0.0).unwrap();
        assert!(wait(&mut slot, "a", 0.0, HANG - 0.2).is_empty() && slot.problem().is_none());
        // The person hears of it, and nothing more is tried for a whole night.
        assert!(wait(&mut slot, "a", HANG - 0.2, HANG + 0.2).is_empty() && silent(&slot));
        assert!(wait(&mut slot, "a", HANG, 30_000.0).is_empty() && silent(&slot));
        // When it comes back without a stream, the next attempt is made at once.
        slot.opened(first, Err(trouble()), 30_000.0);
        assert_eq!(slot.problem(), Some(&trouble()));
        let second = slot.want(key("a"), 30_000.0).unwrap();
        assert_ne!(second, first);
        // A stream that comes late is as good as any other.
        assert!(wait(&mut slot, "a", 30_000.0, 30_020.0).is_empty() && silent(&slot));
        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(second, Ok(Stream(blocks.clone())), 30_020.0);
        blocks.store(1, Relaxed);
        slot.watch(30_020.1);
        assert!(slot.moves() && slot.problem().is_none());
    }

    #[test]
    fn another_device_does_not_wait_for_one_that_hangs() {
        let mut slot = Slot::default();
        let first = slot.want(key("a"), 0.0).unwrap();
        let second = slot.want(key("b"), GRACE).unwrap();
        // Back at the first one, there is nothing to do but to wait for it.
        assert_eq!(slot.want(key("a"), 5.0), None);
        assert_eq!(slot.want(key("a"), 6.0), None);
        // This one has not even begun. That another opening is under way does not matter either.
        let third = slot.want(key("c"), 6.1).unwrap();
        assert_eq!(slot.want(None, 6.2), None);
        assert!(!slot.busy());
        assert_eq!(slot.want(key("a"), 7.0), None);
        assert!(wait(&mut slot, "a", 7.0, 7.0 + HANG - 0.2).is_empty() && slot.problem().is_none());
        assert!(wait(&mut slot, "a", 7.0, 7.0 + HANG + 0.2).is_empty() && silent(&slot));
        // Others that come back change nothing. When the old one does, nobody wants its stream,
        // but a new one is opened at once.
        slot.opened(second, Err(trouble()), 18.0);
        slot.opened(third, Err(trouble()), 18.0);
        assert_eq!(slot.want(key("a"), 18.0), None);
        let blocks = Arc::new(AtomicU32::new(0));
        slot.opened(first, Ok(Stream(blocks.clone())), 18.1);
        assert!(slot.item().is_none() && closed(&blocks));
        assert!(slot.want(key("a"), 18.1).unwrap() > third);
        // The same device for another purpose has to wait as well.
        assert_eq!(slot.want(Some((1, Some("a".into()))), 30.0), None);
    }
}
