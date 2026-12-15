//! Chess clock. All times are passed in, so the logic can be tested without waiting.

use std::time::{Duration, Instant};

use shakmaty::Color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeControl {
    pub name: &'static str,
    /// Minutes per side (0 = no clock).
    pub minutes: u64,
    /// Seconds added after each move.
    pub increment: u64,
}

pub const TIME_CONTROLS: &[TimeControl] = &[
    TimeControl {
        name: "No clock",
        minutes: 0,
        increment: 0,
    },
    TimeControl {
        name: "3 min + 2 s",
        minutes: 3,
        increment: 2,
    },
    TimeControl {
        name: "5 min + 3 s",
        minutes: 5,
        increment: 3,
    },
    TimeControl {
        name: "10 min",
        minutes: 10,
        increment: 0,
    },
    TimeControl {
        name: "10 min + 5 s",
        minutes: 10,
        increment: 5,
    },
    TimeControl {
        name: "15 min + 10 s",
        minutes: 15,
        increment: 10,
    },
    TimeControl {
        name: "30 min",
        minutes: 30,
        increment: 0,
    },
    TimeControl {
        name: "60 min",
        minutes: 60,
        increment: 0,
    },
];

#[derive(Clone, Debug)]
pub struct Clock {
    /// Time left for [White, Black].
    left: [Duration; 2],
    increment: Duration,
    /// Whose clock runs, and since when.
    running: Option<(Color, Instant)>,
    /// Sides whose clock never runs (e.g. Claude when only your time counts).
    untimed: [bool; 2],
}

fn idx(c: Color) -> usize {
    if c == Color::White { 0 } else { 1 }
}

impl Clock {
    pub fn new(tc: TimeControl, untimed: Option<Color>) -> Self {
        let base = Duration::from_secs(tc.minutes * 60);
        let mut u = [false; 2];
        if let Some(c) = untimed {
            u[idx(c)] = true;
        }
        Self {
            left: [base; 2],
            increment: Duration::from_secs(tc.increment),
            running: None,
            untimed: u,
        }
    }

    pub fn is_timed(&self, c: Color) -> bool {
        !self.untimed[idx(c)]
    }

    /// Time left for `c` right now.
    pub fn left(&self, c: Color, now: Instant) -> Duration {
        let mut t = self.left[idx(c)];
        if let Some((side, since)) = self.running {
            if side == c && self.is_timed(c) {
                t = t.saturating_sub(now.saturating_duration_since(since));
            }
        }
        t
    }

    pub fn running(&self) -> Option<Color> {
        self.running.map(|(c, _)| c)
    }

    /// `mover` just moved: charge their time, add the increment, start `!mover`.
    pub fn moved(&mut self, mover: Color, now: Instant) {
        if let Some((side, _)) = self.running {
            if side == mover {
                let left = self.left(mover, now);
                self.left[idx(mover)] = if self.is_timed(mover) {
                    left + self.increment
                } else {
                    left
                };
            }
        }
        self.running = Some((!mover, now));
    }

    /// Stop both clocks (game over, or paused).
    pub fn stop(&mut self, now: Instant) {
        if let Some((side, _)) = self.running {
            self.left[idx(side)] = self.left(side, now);
        }
        self.running = None;
    }

    /// The side whose time has run out, if any.
    pub fn flagged(&self, now: Instant) -> Option<Color> {
        let (side, _) = self.running?;
        (self.is_timed(side) && self.left(side, now).is_zero()).then_some(side)
    }

    /// Snapshot of both times (stopped), for undo.
    pub fn snapshot(&self, now: Instant) -> [Duration; 2] {
        [self.left(Color::White, now), self.left(Color::Black, now)]
    }

    /// Restore a snapshot and start `to_move`'s clock (or leave stopped if `start` is false).
    pub fn restore(&mut self, snap: [Duration; 2], to_move: Color, start: bool, now: Instant) {
        self.left = snap;
        self.running = start.then_some((to_move, now));
    }
}

pub fn format(d: Duration) -> String {
    let s = d.as_secs();
    if s < 20 {
        // Show tenths when time is short.
        format!("{}:{:02}.{}", s / 60, s % 60, d.subsec_millis() / 100)
    } else if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TC: TimeControl = TimeControl {
        name: "t",
        minutes: 1,
        increment: 2,
    };

    #[test]
    fn clock_runs_and_adds_increment() {
        let t0 = Instant::now();
        let mut c = Clock::new(TC, None);
        assert_eq!(c.left(Color::White, t0), Duration::from_secs(60));
        // White's first move starts Black's clock.
        c.moved(Color::White, t0);
        assert_eq!(c.running(), Some(Color::Black));
        let t1 = t0 + Duration::from_secs(10);
        assert_eq!(c.left(Color::Black, t1), Duration::from_secs(50));
        c.moved(Color::Black, t1);
        assert_eq!(c.left(Color::Black, t1), Duration::from_secs(52));
        let t2 = t1 + Duration::from_secs(5);
        assert_eq!(c.left(Color::White, t2), Duration::from_secs(55));
        assert_eq!(c.flagged(t2), None);
        assert_eq!(c.flagged(t1 + Duration::from_secs(61)), Some(Color::White));
        c.stop(t2);
        assert_eq!(c.running(), None);
        assert_eq!(
            c.left(Color::White, t2 + Duration::from_secs(100)),
            Duration::from_secs(55)
        );
    }

    #[test]
    fn untimed_side_never_flags() {
        let t0 = Instant::now();
        let mut c = Clock::new(TC, Some(Color::Black));
        c.moved(Color::White, t0);
        let late = t0 + Duration::from_secs(500);
        assert_eq!(c.left(Color::Black, late), Duration::from_secs(60));
        assert_eq!(c.flagged(late), None);
        c.moved(Color::Black, late);
        assert_eq!(c.left(Color::Black, late), Duration::from_secs(60));
    }

    #[test]
    fn snapshot_and_restore() {
        let t0 = Instant::now();
        let mut c = Clock::new(TC, None);
        let snap = c.snapshot(t0);
        c.moved(Color::White, t0);
        c.moved(Color::Black, t0 + Duration::from_secs(30));
        c.restore(snap, Color::White, false, t0);
        assert_eq!(
            c.left(Color::Black, t0 + Duration::from_secs(99)),
            Duration::from_secs(60)
        );
        assert_eq!(c.running(), None);
    }

    #[test]
    fn formats_times() {
        assert_eq!(format(Duration::from_secs(65)), "1:05");
        assert_eq!(format(Duration::from_millis(9_400)), "0:09.4");
        assert_eq!(format(Duration::from_secs(3725)), "1:02:05");
    }
}
