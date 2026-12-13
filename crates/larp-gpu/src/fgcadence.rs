//! A steady frame interval while frame generation runs:
//! `LARP_FRAME_RATE_ADAPTIVE=fg`. Off unless set. PROTOTYPE: unit-tested,
//! not yet run in the game.
//!
//! Frame generation shows its pictures at even steps of the title's frame
//! time ([`crate::dlssfg`]'s pacer): the generated one at the title's
//! present, the title's own half an interval later. Where the title's
//! frames do not fit the cap's interval they come at uneven times, and so
//! do the pictures between them: in the run this was asked after, the title
//! made 23 to 28 frames a second under a cap of 30, a twentieth of them 44
//! to 64 ms after the one before, and the player found it not fluid.
//!
//! The interval the frames do fit, held steady, gives even steps again
//! (26 a second shown as 52). That is what [`crate::steadycap`] is for, and
//! its two versions both fell too low and stayed there: they work out what
//! a frame needs from the title's own time and the card's, and under frame
//! generation the title's own time is mostly its present showing pictures
//! that wait. This one goes by what happened alone:
//!
//! - a window with a quarter of its waits late: the interval nine in ten
//!   of its frames fit, as a whole rate, at most a fifth slower at a time;
//! - four windows in a row with next to none late: two frames a second
//!   faster, on trial. A late window within nine seconds of it takes the
//!   try back and the next one waits twice as long; one that held halves
//!   the wait again.
//!
//! So it finds the rate by trying, and cannot rest under one that would
//! hold. Menus and loads run at the cap's interval and are not judged (the
//! world's interval comes back with the world, whose first seconds are not
//! judged either), and without frame generation the clock keeps the cap's:
//! there the player asked for the cap's rate before even steps.
//!
//! [`Cadence`] is the decision alone, with no clock and no globals;
//! [`crate::steadycap`] feeds it.

/// The time a window judges, in milliseconds.
const WINDOW_MS: f32 = 1_500.0;
/// A window is late where this share of its waits found their tick passed,
/// and quiet where no more than [`QUIET_SHARE`] did.
const LATE_SHARE: f32 = 0.25;
const QUIET_SHARE: f32 = 0.05;
/// The interval taken for a late window: this quantile of its frames'
/// times (the late ones took longer than the interval, the others the
/// interval), and [`MARGIN`] of it. Of all its frames and not of the late
/// ones alone: a few long frames among the late ones are not what the
/// others need.
const NEED_QUANTILE: f32 = 0.9;
const MARGIN: f32 = 1.03;
/// The slowest a change may go, as a part of the rate before it, and the
/// slowest rate there is.
const DOWN_MOST: f32 = 0.8;
const FLOOR_RATE: f32 = 20.0;
/// Quiet windows before a faster interval is tried (6 s), up to
/// [`TRY_AFTER_MOST`] (48 s) after tries that failed; how much faster a
/// try is, in frames a second; and the windows within which a late one
/// takes it back (9 s).
const TRY_AFTER: u32 = 4;
const TRY_AFTER_MOST: u32 = 32;
const TRY_STEP: f32 = 2.0;
const FAILED_WINDOWS: u32 = 6;
/// The world's first milliseconds that are not judged.
const WARM_UP_MS: f32 = 6_000.0;
/// A time between two waits longer than this is a pause of another kind.
const LONGEST_COUNTED_MS: f32 = 250.0;
/// Frames' times kept of a window.
const MOST_KEPT: usize = 256;

/// One of the title's waits for the tick it is paced by.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wait {
    /// The time since the wait before it, in milliseconds.
    pub(crate) period_ms: f32,
    /// Its tick had passed: the frame took longer than the interval.
    pub(crate) late: bool,
    /// The cap's interval, in milliseconds.
    pub(crate) cap_ms: f32,
    /// The title is in the world (not a menu, a load or a cut).
    pub(crate) world: bool,
    /// Frame generation shows pictures between the title's.
    pub(crate) generating: bool,
}

/// Why the interval changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Late,
    Try,
    TryFailed,
    NotJudged,
    World,
}

impl Why {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Why::Late => "lengthened to what nine in ten of the frames took",
            Why::Try => "a faster one tried, no frame was late",
            Why::TryFailed => "the try taken back, frames were late",
            Why::NotJudged => "the cap's own: no frame generation, a menu or a load",
            Why::World => "the world's again",
        }
    }
}

/// The decision: the interval the clock should take.
#[derive(Clone, Debug)]
pub(crate) struct Cadence {
    cap_ms: f32,
    /// The world's interval under frame generation; 0 for the cap's.
    stretch_ms: f32,
    /// What the clock was last told; 0 for the cap's.
    shown_ms: f32,
    world: bool,
    warm_ms: f32,
    frames: u32,
    span_ms: f32,
    late: u32,
    took: Vec<f32>,
    /// Quiet windows in a row, and how many a try waits for.
    quiet: u32,
    try_after: u32,
    /// A try under way: the interval before it (0 for the cap's) and the
    /// windows since.
    trial: Option<(f32, u32)>,
}

impl Default for Cadence {
    fn default() -> Self {
        Self {
            cap_ms: 0.0,
            stretch_ms: 0.0,
            shown_ms: 0.0,
            world: true,
            warm_ms: 0.0,
            frames: 0,
            span_ms: 0.0,
            late: 0,
            took: Vec::new(),
            quiet: 0,
            try_after: TRY_AFTER,
            trial: None,
        }
    }
}

impl Cadence {
    /// The interval the clock has now, in milliseconds.
    pub(crate) fn interval_ms(&self, cap_ms: f32) -> f32 {
        if self.shown_ms > cap_ms {
            self.shown_ms
        } else {
            cap_ms
        }
    }

    fn forget_window(&mut self) {
        (self.frames, self.span_ms, self.late) = (0, 0.0, 0);
        self.took.clear();
    }

    /// Tells the clock `ms` (0 or no more than the cap's: the cap's): the
    /// interval to take, where it is another than the clock has.
    fn show(&mut self, ms: f32, why: Why) -> Option<(f32, Why)> {
        let ms = if ms > self.cap_ms * 1.0005 { ms } else { 0.0 };
        if ms == self.shown_ms {
            return None;
        }
        self.shown_ms = ms;
        Some((if ms > 0.0 { ms } else { self.cap_ms }, why))
    }

    /// One wait: the interval the clock should take from now on, in
    /// milliseconds, and why, where it changes.
    pub(crate) fn wait(&mut self, w: Wait) -> Option<(f32, Why)> {
        if !(w.period_ms.is_finite() && w.cap_ms.is_finite()) || w.cap_ms <= 0.0 {
            return None;
        }
        if w.cap_ms != self.cap_ms {
            // Another cap (the settings', or the first seen): from its own.
            *self = Self {
                cap_ms: w.cap_ms,
                world: self.world,
                ..Self::default()
            };
        }
        if !w.generating {
            // The cap's rate before even steps, and nothing kept: what
            // held with frame generation says little of the title without.
            (self.stretch_ms, self.quiet, self.trial) = (0.0, 0, None);
            self.try_after = TRY_AFTER;
            self.forget_window();
            return self.show(0.0, Why::NotJudged);
        }
        if !w.world {
            self.world = false;
            self.forget_window();
            return self.show(0.0, Why::NotJudged);
        }
        if !self.world {
            // The world came back: its interval again, and it streams in
            // for a while.
            self.world = true;
            self.warm_ms = WARM_UP_MS;
            self.forget_window();
            (self.quiet, self.trial) = (0, None);
            return self.show(self.stretch_ms, Why::World);
        }
        if w.period_ms <= 0.0 || w.period_ms > LONGEST_COUNTED_MS {
            return None;
        }
        if self.warm_ms > 0.0 {
            self.warm_ms -= w.period_ms;
            return None;
        }
        self.frames += 1;
        self.span_ms += w.period_ms;
        self.late += u32::from(w.late);
        if self.took.len() < MOST_KEPT {
            self.took.push(w.period_ms);
        }
        if self.span_ms < WINDOW_MS {
            return None;
        }

        // The window is full.
        let share = self.late as f32 / self.frames as f32;
        let mut took = std::mem::take(&mut self.took);
        self.forget_window();
        let interval = if self.stretch_ms > self.cap_ms {
            self.stretch_ms
        } else {
            self.cap_ms
        };
        let rate = (1000.0 / interval).round();
        if let Some((_, windows)) = &mut self.trial {
            *windows += 1;
        }
        if share >= LATE_SHARE {
            self.quiet = 0;
            if let Some((before, windows)) = self.trial.take()
                && windows <= FAILED_WINDOWS
            {
                self.try_after = (self.try_after * 2).min(TRY_AFTER_MOST);
                self.stretch_ms = before;
                return self.show(before, Why::TryFailed);
            }
            took.sort_by(f32::total_cmp);
            let need = took
                .get(((took.len().saturating_sub(1)) as f32 * NEED_QUANTILE) as usize)
                .map_or(interval, |ms| ms * MARGIN)
                .max(interval);
            let lowest = (rate * DOWN_MOST).ceil().max(FLOOR_RATE);
            let slower = (1000.0 / need + 0.01).floor().min(rate - 1.0).max(lowest);
            if slower >= rate {
                // At the floor: nothing slower to take.
                return None;
            }
            self.stretch_ms = 1000.0 / slower;
            return self.show(self.stretch_ms, Why::Late);
        }
        if share > QUIET_SHARE {
            self.quiet = 0;
            return None;
        }
        if let Some((_, windows)) = self.trial
            && windows > FAILED_WINDOWS
        {
            // The try held: the next comes sooner.
            self.trial = None;
            self.try_after = (self.try_after / 2).max(TRY_AFTER);
        }
        if self.stretch_ms <= self.cap_ms {
            return None;
        }
        self.quiet += 1;
        if self.quiet < self.try_after {
            return None;
        }
        self.quiet = 0;
        let before = self.stretch_ms;
        let faster = 1000.0 / (rate + TRY_STEP);
        self.stretch_ms = if faster > self.cap_ms * 1.0005 {
            faster
        } else {
            0.0
        };
        self.trial = Some((before, 0));
        self.show(self.stretch_ms, Why::Try)
    }
}

#[cfg(test)]
mod tests {
    use super::{Cadence, FAILED_WINDOWS, TRY_AFTER, WARM_UP_MS, Wait, Why};

    const CAP: f32 = 1000.0 / 30.0;

    fn wait(period_ms: f32, late: bool) -> Wait {
        Wait {
            period_ms,
            late,
            cap_ms: CAP,
            world: true,
            generating: true,
        }
    }

    /// `windows` windows of frames that each take `period_ms`, late or
    /// not: the intervals taken, as whole rates, with why.
    fn play(c: &mut Cadence, period_ms: f32, late: bool, windows: u32) -> Vec<(u32, Why)> {
        let (mut taken, mut done, mut waits) = (Vec::new(), 0, 0);
        while done < windows {
            if let Some((ms, why)) = c.wait(wait(period_ms, late)) {
                taken.push(((1000.0 / ms).round() as u32, why));
            }
            // A window that ended has no frame left.
            done += u32::from(c.frames == 0);
            waits += 1;
            assert!(waits < 100_000, "the window never ends");
        }
        taken
    }

    /// Frames that fit the interval the clock has: `windows` of them.
    fn fitting(c: &mut Cadence, windows: u32) -> Vec<(u32, Why)> {
        let interval = c.interval_ms(CAP);
        play(c, interval, false, windows)
    }

    #[test]
    fn a_window_of_late_frames_takes_the_interval_they_took() {
        let mut c = Cadence::default();
        // Frames of 37 ms under a cap of 33.3: with 3% over them, 38.1 ms,
        // which is 26 a second as a whole rate.
        assert_eq!(play(&mut c, 37.0, true, 1), vec![(26, Why::Late)]);
        assert!((c.interval_ms(CAP) - 1000.0 / 26.0).abs() < 1e-3);
        // Frames that fit it: it stays.
        assert_eq!(fitting(&mut c, 3), vec![]);
        // A scene far heavier: at most a fifth slower at a time (26 -> 21),
        // then what the frames take (50 ms and 3%: 19, held at the floor of
        // 20).
        assert_eq!(play(&mut c, 50.0, true, 1), vec![(21, Why::Late)]);
        assert_eq!(play(&mut c, 50.0, true, 1), vec![(20, Why::Late)]);
        assert_eq!(play(&mut c, 80.0, true, 4), vec![], "none under the floor");
    }

    /// A quarter of the frames late, a few of them by far: the interval
    /// nine in ten of the frames fit, not the one the slowest took.
    #[test]
    fn a_few_long_frames_among_the_late_ones_do_not_set_the_interval() {
        let mut c = Cadence::default();
        let mut taken = Vec::new();
        // 30 frames on their tick, 8 of 36 ms and 4 of 60 ms: a second and
        // a half, 12 of its 42 frames late.
        for n in 0..42 {
            let (period_ms, late) = match n {
                0..=29 => (CAP, false),
                30..=37 => (36.0, true),
                _ => (60.0, true),
            };
            taken.extend(c.wait(wait(period_ms, late)));
        }
        // 36 ms and 3%: 26 a second (the 60 ms frames alone would ask for
        // 16).
        let rates: Vec<u32> = taken
            .iter()
            .map(|(ms, _)| (1000.0 / ms).round() as u32)
            .collect();
        assert_eq!(rates, vec![26]);
    }

    #[test]
    fn a_few_late_frames_change_nothing() {
        let mut c = Cadence::default();
        // One wait in five late (under a quarter), for a minute.
        let mut taken = Vec::new();
        for n in 0..1_800 {
            taken.extend(c.wait(wait(CAP, n % 5 == 0)));
        }
        assert_eq!(taken, vec![]);
        assert_eq!(c.interval_ms(CAP), CAP);
    }

    #[test]
    fn six_seconds_without_a_late_frame_try_two_frames_a_second_faster() {
        let mut c = Cadence::default();
        // Frames of 41 ms: 23 a second with the 3%, and a fifth off 30 at
        // most, so 24 (41.7 ms, which they fit).
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::Late)]);
        // Three quiet windows: nothing yet. The fourth: 26.
        assert_eq!(fitting(&mut c, TRY_AFTER - 1), vec![]);
        assert_eq!(fitting(&mut c, 1), vec![(26, Why::Try)]);
        // It holds: the next try comes after the same wait, and the one
        // after reaches the cap.
        assert_eq!(fitting(&mut c, TRY_AFTER - 1), vec![]);
        assert_eq!(fitting(&mut c, 1), vec![(28, Why::Try)]);
        assert_eq!(fitting(&mut c, TRY_AFTER), vec![(30, Why::Try)]);
        assert_eq!(c.interval_ms(CAP), CAP);
        // At the cap nothing faster is tried.
        assert_eq!(fitting(&mut c, 40), vec![]);
    }

    #[test]
    fn a_try_that_brings_late_frames_is_taken_back_and_the_next_waits_twice_as_long() {
        let mut c = Cadence::default();
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::Late)]);
        assert_eq!(fitting(&mut c, TRY_AFTER), vec![(26, Why::Try)]);
        // The frames still take 41 ms: late at 26 a second.
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::TryFailed)]);
        // Twice the wait before the next try...
        assert_eq!(fitting(&mut c, 2 * TRY_AFTER - 1), vec![]);
        assert_eq!(fitting(&mut c, 1), vec![(26, Why::Try)]);
        // ...which holds this time (nine seconds without a late window),
        // so the wait is the first one again.
        assert_eq!(fitting(&mut c, FAILED_WINDOWS), vec![]);
        assert_eq!(fitting(&mut c, 1), vec![(28, Why::Try)]);
        assert_eq!(fitting(&mut c, TRY_AFTER), vec![(30, Why::Try)]);
        // A late window long after a try is the scene's, not the try's:
        // lengthened by what the frames took (38 ms and 3%: 25 a second).
        assert_eq!(fitting(&mut c, FAILED_WINDOWS + 1), vec![]);
        assert_eq!(play(&mut c, 38.0, true, 1), vec![(25, Why::Late)]);
    }

    #[test]
    fn menus_and_loads_run_at_the_caps_interval_and_the_world_gets_its_own_back() {
        let mut c = Cadence::default();
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::Late)]);
        let menu = Wait {
            world: false,
            ..wait(CAP, false)
        };
        // The first wait of a menu: the cap's, and nothing more while it
        // lasts, late or not.
        assert_eq!(
            c.wait(menu).map(|(ms, why)| (ms.round() as u32, why)),
            Some((33, Why::NotJudged))
        );
        for _ in 0..600 {
            assert_eq!(c.wait(Wait { late: true, ..menu }), None);
        }
        assert_eq!(c.interval_ms(CAP), CAP);
        // The world again: its 24 a second, and its first six seconds are
        // not judged, however late.
        let back = c.wait(wait(41.0, true));
        assert_eq!(
            back.map(|(ms, why)| ((1000.0 / ms).round() as u32, why)),
            Some((24, Why::World))
        );
        let warm = (WARM_UP_MS / 60.0).ceil() as u32;
        for _ in 0..warm {
            assert_eq!(c.wait(wait(60.0, true)), None);
        }
        // Then judged as before.
        assert_eq!(play(&mut c, 60.0, true, 1), vec![(20, Why::Late)]);
        // A world that was at the cap's stays there through a menu.
        let mut c = Cadence::default();
        assert_eq!(fitting(&mut c, 2), vec![]);
        assert_eq!(c.wait(menu), None);
        assert_eq!(c.wait(wait(CAP, false)), None);
    }

    #[test]
    fn without_frame_generation_the_clock_keeps_the_caps_interval() {
        let mut c = Cadence::default();
        let plain = |period_ms: f32, late: bool| Wait {
            generating: false,
            ..wait(period_ms, late)
        };
        // Late frames for a minute: nothing.
        for _ in 0..1_500 {
            assert_eq!(c.wait(plain(41.0, true)), None);
        }
        // Switched on: judged. Switched off: the cap's again at once, and
        // nothing kept for the next time.
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::Late)]);
        assert_eq!(
            c.wait(plain(41.0, true))
                .map(|(ms, why)| (ms.round() as u32, why)),
            Some((33, Why::NotJudged))
        );
        assert_eq!(c.wait(wait(CAP, false)), None);
        assert_eq!(c.interval_ms(CAP), CAP);
    }

    #[test]
    fn another_cap_starts_from_its_own_and_values_that_are_no_time_change_nothing() {
        let mut c = Cadence::default();
        assert_eq!(play(&mut c, 41.0, true, 1), vec![(24, Why::Late)]);
        // A cap of 60: from its own interval (the clock starts over from
        // the cap's by itself, `crate::frame::set_cap`, so nothing is said).
        let other = Wait {
            cap_ms: 1000.0 / 60.0,
            ..wait(16.0, false)
        };
        assert_eq!(c.wait(other), None);
        assert_eq!(c.interval_ms(1000.0 / 60.0), 1000.0 / 60.0);
        let mut c = Cadence::default();
        for bad in [f32::NAN, f32::INFINITY, -1.0, 0.0, 400.0] {
            for _ in 0..200 {
                assert_eq!(c.wait(wait(bad, true)), None, "{bad}");
            }
        }
        for bad in [f32::NAN, 0.0, -5.0] {
            let w = Wait {
                cap_ms: bad,
                ..wait(41.0, true)
            };
            for _ in 0..200 {
                assert_eq!(c.wait(w), None, "{bad}");
            }
        }
        assert_eq!(c.interval_ms(CAP), CAP);
    }
}
