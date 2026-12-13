//! A steady frame interval under the frame-rate cap:
//! `LARP_FRAME_RATE_ADAPTIVE=1`. Off unless set. PROTOTYPE: unit-tested,
//! not yet run in the game.
//!
//! The title is paced by a blocking wait for the flip event before each
//! present ([`crate::frame`]). While its frames fit the interval, that wait
//! sleeps to the next tick and the presents are evenly spaced. Once they do
//! not, the event has always happened already: every frame is presented as
//! soon as it is done, a little sooner or later than the one before, and
//! frames generated between two of them ([`crate::dlssfg`]) are spaced by a
//! frame time that keeps changing. The picture then moves unevenly at a
//! rate that would look smooth were it steady.
//!
//! With this on, the clock's interval is stretched to what the title's
//! frames do fit: the slowest fifth of the last seconds' frames, as a whole
//! number of frames a second under the cap. The wait sleeps again and the
//! presents are even, at 22 or 24 frames a second where the cap's 30 are
//! not reached. When the frames are done well before their tick for a
//! while, the interval is shortened again, two frames a second at a time,
//! up to the cap's.
//!
//! Nothing of the title's is changed and nothing is made again: the clock
//! takes a new interval as it does when the settings' cap changes
//! ([`crate::frame::set_cap`]).
//!
//! [`Controller`] is the decision alone, with no clock and no globals.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A window of frames is judged at a time.
const WINDOW_MS: f32 = 2_000.0;
/// The most frames a window keeps (two seconds at 120 a second and over).
const MOST_FRAMES: usize = 256;
/// A window is late when this share of its waits found the event already
/// happened; two late windows in a row lengthen the interval.
const LATE_SHARE: f32 = 0.30;
const LATE_WINDOWS: u32 = 2;
/// The interval taken then holds this share of the windows' frames, with
/// [`MARGIN`] to spare.
const FITS_SHARE: f32 = 0.80;
const MARGIN: f32 = 1.01;
/// A window has room when no more than [`ROOM_LATE_SHARE`] of its waits
/// were late and they slept, on average, at least [`ROOM_SLACK`] of the
/// interval; room for [`UP_AFTER_MS`] shortens the interval by
/// [`UP_RATE`] frames a second.
const ROOM_LATE_SHARE: f32 = 0.05;
const ROOM_SLACK: f32 = 0.12;
const UP_AFTER_MS: f32 = 10_000.0;
const UP_RATE: f32 = 2.0;
/// After a change this much is not counted.
const SETTLE_MS: f32 = 2_000.0;
/// A frame longer than this is a pause of another kind, not the rate.
const LONGEST_COUNTED_MS: f32 = 250.0;
/// The slowest rate the interval is stretched to, frames a second.
const FLOOR_RATE: f32 = 15.0;

/// The decision. Fed once per blocking wait for the flip event; every time
/// is in milliseconds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Controller {
    /// The cap's interval as last seen: a change of it starts over.
    cap_ms: f32,
    /// The stretched interval; 0: the cap's own.
    stretch_ms: f32,
    /// The window being filled: its frames' periods, how many waits were
    /// late, and the sleep of all.
    periods: Vec<f32>,
    late: u32,
    slack_ms: f32,
    /// Late windows in a row, and time in windows with room in a row.
    late_windows: u32,
    room_ms: f32,
    /// Time still not counted after a change.
    settle_ms: f32,
}

impl Controller {
    /// The interval frames are paced by: the stretched one, else `cap_ms`.
    pub(crate) fn interval_ms(&self, cap_ms: f32) -> f32 {
        if self.stretch_ms > cap_ms {
            self.stretch_ms
        } else {
            cap_ms
        }
    }

    fn forget(&mut self) {
        self.periods.clear();
        self.late = 0;
        self.slack_ms = 0.0;
        self.late_windows = 0;
        self.room_ms = 0.0;
    }

    /// A blocking wait for the flip: `period_ms` since the one before it,
    /// about to sleep `slack_ms` (0 when `late`: the event had happened),
    /// under a cap whose interval is `cap_ms`. Returns the interval to pace
    /// by from now on, when it changes (`cap_ms` itself: no stretch).
    pub(crate) fn wait(
        &mut self,
        period_ms: f32,
        slack_ms: f32,
        late: bool,
        cap_ms: f32,
    ) -> Option<f32> {
        if !(period_ms.is_finite() && slack_ms.is_finite() && cap_ms.is_finite()) || cap_ms <= 0.0 {
            return None;
        }
        if cap_ms != self.cap_ms {
            // Another cap (the settings', or the first seen): from its own.
            let stretched = self.stretch_ms > 0.0;
            self.cap_ms = cap_ms;
            self.stretch_ms = 0.0;
            self.settle_ms = SETTLE_MS;
            self.forget();
            return stretched.then_some(cap_ms);
        }
        if period_ms <= 0.0 || period_ms > LONGEST_COUNTED_MS {
            return None;
        }
        if self.settle_ms > 0.0 {
            self.settle_ms -= period_ms;
            return None;
        }
        if self.periods.len() < MOST_FRAMES {
            self.periods.push(period_ms);
        }
        self.late += u32::from(late);
        self.slack_ms += slack_ms.max(0.0);
        let window_ms: f32 = self.periods.iter().sum();
        if window_ms < WINDOW_MS {
            return None;
        }
        let frames = self.periods.len() as f32;
        let late_share = self.late as f32 / frames;
        let slack = self.slack_ms / frames;
        let interval = self.interval_ms(cap_ms);
        let mut periods = std::mem::take(&mut self.periods);
        self.late = 0;
        self.slack_ms = 0.0;
        if late_share >= LATE_SHARE {
            self.room_ms = 0.0;
            self.late_windows += 1;
            if self.late_windows < LATE_WINDOWS {
                return None;
            }
            // The interval four fifths of the window's frames fit, as a
            // whole number of frames a second, slower than now.
            periods.sort_by(f32::total_cmp);
            let fits = periods[((periods.len() - 1) as f32 * FITS_SHARE) as usize] * MARGIN;
            let rate = (1000.0 / fits).floor().max(FLOOR_RATE);
            let stretched = 1000.0 / rate;
            self.late_windows = 0;
            if stretched <= interval * 1.005 {
                // Already at it (or at the floor): nothing slower to take.
                return None;
            }
            self.stretch_ms = stretched;
            self.settle_ms = SETTLE_MS;
            return Some(stretched);
        }
        self.late_windows = 0;
        if late_share <= ROOM_LATE_SHARE
            && slack >= interval * ROOM_SLACK
            && self.stretch_ms > cap_ms
        {
            self.room_ms += window_ms;
            if self.room_ms >= UP_AFTER_MS {
                self.room_ms = 0.0;
                let rate = (1000.0 / interval).round() + UP_RATE;
                let shorter = 1000.0 / rate;
                self.settle_ms = SETTLE_MS;
                if shorter <= cap_ms {
                    self.stretch_ms = 0.0;
                    return Some(cap_ms);
                }
                self.stretch_ms = shorter;
                return Some(shorter);
            }
        } else {
            self.room_ms = 0.0;
        }
        None
    }
}

/// `LARP_FRAME_RATE_ADAPTIVE`, read once.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::on("LARP_FRAME_RATE_ADAPTIVE");
        if on {
            tracing::info!(
                "frame pacing: steady interval on (LARP_FRAME_RATE_ADAPTIVE): where the title's frames do not fit \
                 the cap's interval, the clock takes the interval they do fit, and the cap's again when they do"
            );
        }
        on
    })
}

struct State {
    controller: Controller,
    /// When the blocking wait before this one was.
    last: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// A blocking wait for the flip event is about to sleep `slack` (nothing
/// when `late`), under a cap whose interval is `cap`. Returns the interval
/// the clock is to take from now on, when it changes; `cap` itself for no
/// stretch.
pub(crate) fn flip_wait(slack: Duration, late: bool, cap: Duration) -> Option<Duration> {
    if !on() {
        return None;
    }
    let now = Instant::now();
    let cap_ms = cap.as_secs_f32() * 1000.0;
    let (taken, was) = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = state.get_or_insert_with(|| State {
            controller: Controller::default(),
            last: None,
        });
        let last = state.last.replace(now)?;
        let period_ms = now.duration_since(last).as_secs_f32() * 1000.0;
        let was = state.controller.interval_ms(cap_ms);
        (
            state
                .controller
                .wait(period_ms, slack.as_secs_f32() * 1000.0, late, cap_ms),
            was,
        )
    };
    let taken = taken?;
    tracing::info!(
        from_fps = format_args!("{:.1}", 1000.0 / was),
        to_fps = format_args!("{:.1}", 1000.0 / taken),
        cap_fps = format_args!("{:.1}", 1000.0 / cap_ms),
        "frame pacing: steady interval: {}",
        if taken > was {
            "lengthened, the title's frames did not fit it"
        } else {
            "shortened, the title's frames were done well before their tick"
        }
    );
    Some(if taken <= cap_ms {
        cap
    } else {
        Duration::from_secs_f32(taken / 1000.0)
    })
}

#[cfg(test)]
mod tests {
    use super::{Controller, FLOOR_RATE, SETTLE_MS, UP_AFTER_MS};

    /// A 30 frames a second cap.
    const CAP: f32 = 1000.0 / 30.0;

    /// The title's frames take `work_ms` each: what the clock does with
    /// them at the controller's interval, for `ms`. Returns the intervals
    /// taken, in order.
    fn run(c: &mut Controller, work_ms: f32, ms: f32, cap_ms: f32) -> Vec<f32> {
        let mut taken = Vec::new();
        let mut fed = 0.0;
        while fed < ms {
            let interval = c.interval_ms(cap_ms);
            // A frame that fits its interval waits for the tick; one that
            // does not is presented when it is done.
            let (period, slack, late) = if work_ms <= interval {
                (interval, interval - work_ms, false)
            } else {
                (work_ms, 0.0, true)
            };
            taken.extend(c.wait(period, slack, late, cap_ms));
            fed += period;
        }
        taken
    }

    /// A controller that has seen its cap and settled.
    fn started() -> Controller {
        let mut c = Controller::default();
        assert_eq!(run(&mut c, CAP * 0.5, SETTLE_MS + 500.0, CAP), vec![]);
        c
    }

    #[test]
    fn frames_that_fit_the_cap_leave_the_interval_alone() {
        let mut c = started();
        assert_eq!(run(&mut c, 20.0, 120_000.0, CAP), vec![]);
        assert_eq!(run(&mut c, 33.0, 120_000.0, CAP), vec![]);
        assert_eq!(c.interval_ms(CAP), CAP);
    }

    #[test]
    fn frames_that_do_not_fit_stretch_the_interval_to_the_rate_they_hold() {
        // 44 ms of work under a 30 cap: 22 frames a second fit it.
        let mut c = started();
        let taken = run(&mut c, 44.0, 10_000.0, CAP);
        assert_eq!(taken.len(), 1, "{taken:?}");
        assert!((1000.0 / taken[0] - 22.0).abs() < 0.01, "{taken:?}");
        // Not before two late windows.
        let mut c = started();
        assert_eq!(run(&mut c, 44.0, 3_000.0, CAP), vec![]);
        // From then on every frame waits for its tick and nothing changes.
        let mut c = started();
        run(&mut c, 44.0, 10_000.0, CAP);
        assert_eq!(run(&mut c, 44.0, 300_000.0, CAP), vec![]);
        assert!((1000.0 / c.interval_ms(CAP) - 22.0).abs() < 0.01);
    }

    #[test]
    fn heavier_frames_stretch_it_further_down_to_the_floor() {
        let mut c = started();
        run(&mut c, 44.0, 10_000.0, CAP);
        let taken = run(&mut c, 52.0, 10_000.0, CAP);
        assert_eq!(taken.len(), 1, "{taken:?}");
        assert!((1000.0 / taken[0] - 19.0).abs() < 0.01, "{taken:?}");
        // Slower than the floor's rate: the floor, once.
        let taken = run(&mut c, 90.0, 60_000.0, CAP);
        assert_eq!(taken.len(), 1, "{taken:?}");
        assert!((1000.0 / taken[0] - FLOOR_RATE).abs() < 0.01, "{taken:?}");
    }

    #[test]
    fn frames_done_well_before_their_tick_shorten_it_step_by_step_up_to_the_cap() {
        let mut c = started();
        run(&mut c, 44.0, 10_000.0, CAP);
        // The scene gets lighter: 30 ms of work at a 45.5 ms interval. Not
        // before the frames had room for the whole wait.
        assert_eq!(run(&mut c, 30.0, UP_AFTER_MS - 2_500.0, CAP), vec![]);
        let taken = run(&mut c, 30.0, 4_000.0, CAP);
        assert_eq!(taken.len(), 1, "{taken:?}");
        assert!((1000.0 / taken[0] - 24.0).abs() < 0.01, "{taken:?}");
        // On it goes, two frames a second at a time, up to the cap's own
        // interval, which 30 ms of work fit, and no further.
        let taken = run(&mut c, 30.0, 300_000.0, CAP);
        let rates: Vec<f32> = taken.iter().map(|t| (1000.0 / t).round()).collect();
        assert_eq!(rates, vec![26.0, 28.0, 30.0], "{taken:?}");
        assert_eq!(taken.last().copied(), Some(CAP), "{taken:?}");
        assert_eq!(c.interval_ms(CAP), CAP);
        assert_eq!(run(&mut c, 20.0, 300_000.0, CAP), vec![]);
    }

    #[test]
    fn a_little_room_is_not_enough_to_shorten_it() {
        // 42 ms of work in a 45.5 ms interval: 8% to spare.
        let mut c = started();
        run(&mut c, 44.0, 10_000.0, CAP);
        assert_eq!(run(&mut c, 42.0, 600_000.0, CAP), vec![]);
    }

    #[test]
    fn another_cap_starts_over_from_its_own_interval() {
        let mut c = started();
        run(&mut c, 44.0, 10_000.0, CAP);
        let cap40 = 25.0;
        // The first wait under the new cap gives the stretch up.
        assert_eq!(c.wait(45.0, 0.0, true, cap40), Some(cap40));
        assert_eq!(c.interval_ms(cap40), cap40);
        // With no stretch a change of cap is nothing to tell.
        let mut c = started();
        assert_eq!(c.wait(33.0, 5.0, false, cap40), None);
    }

    #[test]
    fn pauses_and_values_that_are_no_time_are_not_counted() {
        let mut c = started();
        for bad in [f32::NAN, f32::INFINITY, 0.0, -1.0, 251.0, 5_000.0] {
            for _ in 0..500 {
                assert_eq!(c.wait(bad, 0.0, true, CAP), None);
            }
        }
        assert_eq!(c.wait(44.0, f32::NAN, true, CAP), None);
        assert_eq!(c.wait(44.0, 0.0, true, 0.0), None);
        assert_eq!(c.interval_ms(CAP), CAP);
    }
}
