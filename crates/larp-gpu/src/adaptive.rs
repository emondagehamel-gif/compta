//! An adaptive render scale for the layer's upscalers (DLSS, FSR, DittoSR):
//! `LARP_UPSCALER_ADAPTIVE=1`. Off unless set. PROTOTYPE: unit-tested and
//! replayed against play.log frame-rate lines, not yet run in the game.
//!
//! The scale the settings ask for ([`crate::dlss::ask_scale`]) is the most
//! the title renders at. While the title's frames take longer than its frame
//! interval and the card is what they wait for, the scale goes down a mode
//! at a time (quality, balanced, performance; no further than
//! `LARP_UPSCALER_ADAPTIVE_FLOOR`), and back up once the frames have held
//! the interval for a while with the card to spare.
//!
//! A change of scale is taken as one from the menu is: at the title's frame
//! reset, which makes its render-size targets and its upscaler again
//! ([`crate::dlss`]'s module comment). That is a pause the player sees, so
//! this is no per-frame dynamic resolution: the steps are whole modes, each
//! waits for seconds of evidence, the frames around a reset, a load or a
//! menu are not counted, and a step up that does not hold doubles the wait
//! for the next one. A step down that does not shorten the frames by 5% is
//! undone and none is tried again for minutes: where the title's processor
//! work is the limit, as it usually is, the scale stays the settings'.
//!
//! [`Controller`] is the decision alone, with no clock and no globals, so
//! its tests run on any host. The statics under it are what the layer's
//! hooks feed: [`dispatched`] at each upscaler dispatch (one to a frame of
//! the title's), [`second`] with the frame-rate line's figures, and
//! [`reset_taken`] at the title's frame reset.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// The render scales stepped through, largest first: the settings' modes
/// (native, ultra quality, quality, balanced, performance, ultra
/// performance), as `larp-game`'s `upscaler_mode` names them.
const LADDER: [f32; 6] = [1.0, 0.77, 2.0 / 3.0, 0.58, 0.5, 1.0 / 3.0];

/// Two scales nearer than this are the same mode (a scale goes through an
/// `f64` and back on its way from the settings).
const SAME: f32 = 0.005;

/// A second of frames is judged at a time.
const WINDOW_MS: f32 = 1_000.0;
/// A window is slow when its frames average this much of the interval or
/// more, and holds the interval when they average no more than [`HOLDS`].
/// Between the two nothing is concluded.
const SLOW: f32 = 1.08;
const HOLDS: f32 = 1.03;
/// Slow for this long: a step down.
const DOWN_AFTER_MS: f32 = 3_000.0;
/// Holding for this long: a step up; doubled, up to [`UP_AFTER_MOST_MS`],
/// each time a step up is followed by a step down within
/// [`UP_FAILED_WITHIN_MS`], and back to this once one has held longer.
const UP_AFTER_MS: f32 = 20_000.0;
const UP_AFTER_MOST_MS: f32 = 300_000.0;
const UP_FAILED_WITHIN_MS: f32 = 30_000.0;
/// After a change, after any frame reset of the title's and after a menu,
/// this much time is not counted: the reset's own pause, the upscaler's new
/// history and the textures streamed in again.
const SETTLE_MS: f32 = 5_000.0;
/// At the start, and after the upscaler did not run for [`GAP_MS`] (a load),
/// this much is not counted: the world's first seconds are its streaming,
/// which a smaller render size does not shorten.
const WARM_UP_MS: f32 = 15_000.0;
const GAP_MS: f32 = 2_000.0;
/// A frame longer than this is a pause of another kind (a pipeline being
/// made, a window moved), not the rate: not counted.
const LONGEST_COUNTED_MS: f32 = 250.0;
/// The card limits the frame when it is at least this busy, in percent,
/// and has room for a larger render size when it is no busier than
/// [`BUSY_ROOM`]. Unknown (the card's clock is not watched), it is taken to
/// limit the frame, and a step up is tried by time alone.
const BUSY_BOUND: f32 = 85.0;
const BUSY_ROOM: f32 = 70.0;
/// A step down pays when the frames after it are shorter than this share
/// of the frames before it, judged over [`JUDGE_MS`]. One that does not is
/// undone: the frames wait for something a smaller render size does not
/// shorten (the title's own processor work is the usual limit, by
/// `docs/recommended-settings.md`), and no step down is tried again for
/// [`BLOCK_MS`], doubled after each that did not pay, up to
/// [`BLOCK_MOST_MS`].
const PAYS: f32 = 0.95;
const JUDGE_MS: f32 = 3_000.0;
const BLOCK_MS: f32 = 300_000.0;
const BLOCK_MOST_MS: f32 = 1_800_000.0;
/// Draws a frame from which the title draws its world, as
/// `crate::sessionwatch` counts it: under it (a menu, the map, a load's
/// picture) the frame rate says nothing of the render size.
const WORLD_DRAWS: f64 = 1000.0;

/// The scales under `asked`, largest first, down to `floor`: what the
/// controller's levels 1, 2, ... stand for (level 0 is `asked` itself).
fn steps(asked: f32, floor: f32) -> impl Iterator<Item = f32> {
    LADDER
        .into_iter()
        .filter(move |&s| s < asked - SAME && s >= floor - SAME)
}

/// How many levels there are under `asked`, down to `floor`.
fn levels(asked: f32, floor: f32) -> u32 {
    steps(asked, floor).count() as u32
}

/// The scale at `level` under `asked`: `asked` itself at 0 (bit for bit:
/// what [`crate::dlss`] compares is the bits), else the level's mode, or the
/// lowest there is when the settings' scale changed under a level taken.
fn scale_at(asked: f32, floor: f32, level: u32) -> f32 {
    match level {
        0 => asked,
        n => steps(asked, floor).take(n as usize).last().unwrap_or(asked),
    }
}

/// What a frame made the controller do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    /// The level went up by one: a smaller render size.
    Down,
    /// The level went down by one: a larger render size.
    Up,
    /// The level went down by one because the step down before it did not
    /// pay ([`PAYS`]).
    Back,
}

/// The decision. Fed one frame at a time; every time is in milliseconds.
#[derive(Clone, Debug)]
pub(crate) struct Controller {
    /// Modes under the settings' scale: 0 is the settings' own.
    level: u32,
    /// The title draws its world ([`Controller::world`]); until told so, not.
    in_world: bool,
    /// The window being filled: its frames' time and their number.
    window_ms: f32,
    window_frames: u32,
    /// Time in windows that were slow, and in windows that held the
    /// interval, without a window of the other kind (or of neither) between.
    slow_ms: f32,
    slow_frames: u32,
    held_ms: f32,
    /// The average frame before the last step down, while that step is
    /// still to be judged (0: none is), and the frames gathered after it.
    before_ms: f32,
    judge_ms: f32,
    judge_frames: u32,
    /// Counted time during which no step down is taken, after one that did
    /// not pay, and how long the next such time is.
    blocked_ms: f32,
    block_ms: f32,
    /// Time still not counted: the start's, a load's, a reset's, a menu's.
    settle_ms: f32,
    /// How long frames must hold the interval before a step up.
    up_after_ms: f32,
    /// Counted time since the last step up; none yet: infinite.
    since_up_ms: f32,
    /// The last window's average, for the log line of a change.
    last_average_ms: f32,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            level: 0,
            in_world: false,
            window_ms: 0.0,
            window_frames: 0,
            slow_ms: 0.0,
            slow_frames: 0,
            held_ms: 0.0,
            before_ms: 0.0,
            judge_ms: 0.0,
            judge_frames: 0,
            blocked_ms: 0.0,
            block_ms: BLOCK_MS,
            settle_ms: WARM_UP_MS,
            up_after_ms: UP_AFTER_MS,
            since_up_ms: f32::INFINITY,
            last_average_ms: 0.0,
        }
    }
}

impl Controller {
    pub(crate) fn level(&self) -> u32 {
        self.level
    }

    /// The last judged window's average frame time.
    pub(crate) fn average_ms(&self) -> f32 {
        self.last_average_ms
    }

    /// What was gathered is let go: it is of a state that is over. A step
    /// down still to be judged stays so: its frames are gathered anew.
    fn forget(&mut self) {
        self.window_ms = 0.0;
        self.window_frames = 0;
        self.slow_ms = 0.0;
        self.slow_frames = 0;
        self.held_ms = 0.0;
        self.judge_ms = 0.0;
        self.judge_frames = 0;
    }

    /// The title's frame reset ran (ours or any other): what was gathered
    /// is of the sizes before it, and the next frames are the reset's.
    pub(crate) fn settle(&mut self) {
        self.settle_ms = self.settle_ms.max(SETTLE_MS);
        self.forget();
    }

    /// Whether the title draws its world, as the frame-rate line last
    /// counted. Leaving it lets go of what was gathered; coming back to it
    /// is not counted at once ([`SETTLE_MS`]).
    pub(crate) fn world(&mut self, in_world: bool) {
        if in_world != self.in_world {
            self.in_world = in_world;
            self.settle();
        }
    }

    /// A frame of the title's took `frame_ms`, against an interval of
    /// `target_ms`; the card was `busy` percent busy when last measured
    /// (`None`: not measured); there are `levels` modes under the settings'
    /// scale. Returns the step taken, if this frame ended a window that
    /// called for one.
    pub(crate) fn frame(
        &mut self,
        frame_ms: f32,
        target_ms: f32,
        busy: Option<f32>,
        levels: u32,
    ) -> Option<Step> {
        // The settings' scale went down under a level taken: the lowest
        // there is now (`scale_at` already answers so).
        self.level = self.level.min(levels);
        if !(frame_ms.is_finite() && target_ms.is_finite()) || frame_ms <= 0.0 || target_ms <= 0.0 {
            return None;
        }
        if frame_ms > GAP_MS {
            // The upscaler did not run for a while: a load. What comes
            // after it is another scene: nothing of the one before is
            // judged against it.
            self.settle_ms = self.settle_ms.max(WARM_UP_MS);
            self.before_ms = 0.0;
            self.forget();
            return None;
        }
        if frame_ms > LONGEST_COUNTED_MS || !self.in_world {
            return None;
        }
        self.since_up_ms += frame_ms;
        self.blocked_ms = (self.blocked_ms - frame_ms).max(0.0);
        if self.settle_ms > 0.0 {
            self.settle_ms -= frame_ms;
            return None;
        }
        self.window_ms += frame_ms;
        self.window_frames += 1;
        if self.window_ms < WINDOW_MS {
            return None;
        }
        let (window_ms, frames) = (self.window_ms, self.window_frames);
        let average = window_ms / frames as f32;
        self.window_ms = 0.0;
        self.window_frames = 0;
        self.last_average_ms = average;
        if self.before_ms > 0.0 {
            // The step down before this is judged first, on the frames
            // since it settled; nothing else is concluded meanwhile.
            self.judge_ms += window_ms;
            self.judge_frames += frames;
            if self.judge_ms < JUDGE_MS {
                return None;
            }
            let after = self.judge_ms / self.judge_frames as f32;
            let before = std::mem::take(&mut self.before_ms);
            self.judge_ms = 0.0;
            self.judge_frames = 0;
            self.last_average_ms = after;
            if after > before * PAYS && self.level > 0 {
                self.level -= 1;
                self.blocked_ms = self.block_ms;
                self.block_ms = (self.block_ms * 2.0).min(BLOCK_MOST_MS);
                self.settle();
                return Some(Step::Back);
            }
        }
        if average >= target_ms * SLOW {
            self.held_ms = 0.0;
            self.slow_ms += window_ms;
            self.slow_frames += frames;
            let bound = busy.is_none_or(|b| b >= BUSY_BOUND);
            let free = self.blocked_ms <= 0.0;
            if self.slow_ms >= DOWN_AFTER_MS && bound && free && self.level < levels {
                // A step up that is undone this soon did not hold: the next
                // one waits twice as long. One that held longer starts over.
                self.up_after_ms = if self.since_up_ms <= UP_FAILED_WITHIN_MS {
                    (self.up_after_ms * 2.0).min(UP_AFTER_MOST_MS)
                } else {
                    UP_AFTER_MS
                };
                let before = self.slow_ms / self.slow_frames as f32;
                self.level += 1;
                self.settle();
                self.before_ms = before;
                return Some(Step::Down);
            }
        } else if average <= target_ms * HOLDS {
            self.slow_ms = 0.0;
            self.slow_frames = 0;
            self.held_ms += window_ms;
            let room = busy.is_none_or(|b| b <= BUSY_ROOM);
            if self.held_ms >= self.up_after_ms && room && self.level > 0 {
                self.level -= 1;
                self.since_up_ms = 0.0;
                self.settle();
                return Some(Step::Up);
            }
        } else {
            self.slow_ms = 0.0;
            self.slow_frames = 0;
            self.held_ms = 0.0;
        }
        None
    }
}

/// `LARP_UPSCALER_ADAPTIVE` and its floor, read once.
#[derive(Clone, Copy)]
struct Config {
    floor: f32,
}

/// `LARP_UPSCALER_ADAPTIVE_FLOOR`'s words and their scales; unset: performance.
const FLOORS: [(&str, f32); 3] = [
    ("balanced", 0.58),
    ("performance", 0.5),
    ("ultra-performance", 1.0 / 3.0),
];

fn config() -> Option<Config> {
    static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
    *CONFIG.get_or_init(|| {
        if !larp_core::switch::on("LARP_UPSCALER_ADAPTIVE") {
            return None;
        }
        let words = FLOORS.map(|(word, _)| word);
        let floor = larp_core::switch::word("LARP_UPSCALER_ADAPTIVE_FLOOR", &words)
            .and_then(|word| FLOORS.iter().find(|(w, _)| *w == word))
            .map_or(0.5, |&(_, scale)| scale);
        tracing::info!(
            floor,
            "upscaler: adaptive render scale on (LARP_UPSCALER_ADAPTIVE): the settings' mode is the most, a mode \
             down while frames miss the interval with the card busy, no further than the floor; each change is a \
             frame reset of the title's"
        );
        Some(Config { floor })
    })
}

/// The level taken, for [`scale`]: read where [`crate::dlss`] works out
/// what is asked, on any thread.
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// The settings' scale as [`scale`] last saw it (an `f32`'s bits), for the
/// count of levels at a dispatch.
static ASKED: AtomicU32 = AtomicU32::new(0);
/// The card's busy share in percent (an `f32`'s bits); not a number: not
/// measured.
static BUSY: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
/// The frame-rate line last counted the world's draws ([`WORLD_DRAWS`]).
static WORLD: AtomicBool = AtomicBool::new(false);

struct State {
    controller: Controller,
    /// When the dispatch before this one was.
    last: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The scale to ask the title for, given the settings' `asked`: `asked`
/// itself (the same bits) unless the adaptive scale is on and has gone down.
pub(crate) fn scale(asked: f32) -> f32 {
    let Some(config) = config() else { return asked };
    ASKED.store(asked.to_bits(), Relaxed);
    scale_at(asked, config.floor, LEVEL.load(Relaxed))
}

/// The frame-rate line's figures, as often as the line is made: the card's
/// busy share and the draws a frame.
pub(crate) fn second(busy: Option<f64>, draws: f64) {
    BUSY.store(busy.map_or(f32::NAN, |b| b as f32).to_bits(), Relaxed);
    WORLD.store(draws >= WORLD_DRAWS, Relaxed);
}

/// The title's frame reset is taking what is asked: the frames gathered
/// are of the sizes before it.
pub(crate) fn reset_taken() {
    if config().is_none() {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = state.as_mut() {
        state.controller.settle();
    }
}

/// An upscaler dispatch: one to each frame of the title's while DLSS, FSR
/// or DittoSR answers. `interval_ms` is the frame interval the title is
/// paced by ([`crate::frame`]).
pub(crate) fn dispatched(interval_ms: f32) {
    let Some(config) = config() else { return };
    let now = Instant::now();
    let asked = f32::from_bits(ASKED.load(Relaxed));
    let busy = Some(f32::from_bits(BUSY.load(Relaxed))).filter(|b| b.is_finite());
    // The lock is held for the decision alone: the line is written after it.
    let (step, was, level, average_ms) = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = state.get_or_insert_with(|| State {
            controller: Controller::default(),
            last: None,
        });
        let Some(last) = state.last.replace(now) else {
            return;
        };
        if asked <= 0.0 {
            // Nothing asked yet through `scale`.
            return;
        }
        let frame_ms = now.duration_since(last).as_secs_f32() * 1000.0;
        let was = state.controller.level();
        state.controller.world(WORLD.load(Relaxed));
        let step = state
            .controller
            .frame(frame_ms, interval_ms, busy, levels(asked, config.floor));
        // Stored whatever the step: the level may have been brought within
        // the levels there are.
        let level = state.controller.level();
        LEVEL.store(level, Relaxed);
        (step, was, level, state.controller.average_ms())
    };
    let Some(step) = step else { return };
    tracing::info!(
        from = scale_at(asked, config.floor, was),
        to = scale_at(asked, config.floor, level),
        average_ms,
        interval_ms,
        busy = busy.map_or("not measured".to_owned(), |b| format!("{b:.0}%")),
        "upscaler: adaptive render scale: {}; taken at the title's next frame reset",
        match step {
            Step::Down => "a mode down, the frames missed the interval",
            Step::Up => "a mode up, the frames held the interval",
            Step::Back =>
                "a mode back up, the smaller render size did not shorten the frames (no step down for a while)",
        }
    );
}

#[cfg(test)]
mod tests {
    use super::{
        BLOCK_MS, Controller, DOWN_AFTER_MS, GAP_MS, JUDGE_MS, SETTLE_MS, Step, UP_AFTER_MS,
        WARM_UP_MS, levels, scale_at,
    };

    const QUALITY: f32 = 2.0 / 3.0;
    /// A 30 frames a second interval.
    const TARGET: f32 = 1000.0 / 30.0;

    /// A controller in the world, past its start's warm-up.
    fn warmed() -> Controller {
        Controller {
            in_world: true,
            settle_ms: 0.0,
            ..Controller::default()
        }
    }

    /// A run of frames whose time is the level's: `by_level[0]` at the
    /// settings' own scale, `by_level[1]` a mode down, and so on (the last
    /// for every level past it).
    struct Play {
        c: Controller,
        now_ms: f32,
        /// When each step was taken, and which.
        steps: Vec<(f32, Step)>,
    }

    impl Play {
        fn new() -> Self {
            Self {
                c: warmed(),
                now_ms: 0.0,
                steps: Vec::new(),
            }
        }

        /// Feeds `ms` of frames; the steps taken meanwhile, in order.
        fn play(&mut self, by_level: &[f32], ms: f32, busy: Option<f32>, levels: u32) -> Vec<Step> {
            let from = self.steps.len();
            let mut fed = 0.0;
            while fed < ms {
                let frame = by_level[(self.c.level() as usize).min(by_level.len() - 1)];
                if let Some(step) = self.c.frame(frame, TARGET, busy, levels) {
                    self.steps.push((self.now_ms + fed, step));
                }
                fed += frame;
            }
            self.now_ms += fed;
            self.steps[from..].iter().map(|&(_, step)| step).collect()
        }

        /// When the `n`th step was taken.
        fn at(&self, n: usize) -> f32 {
            self.steps[n].0
        }
    }

    #[test]
    fn the_levels_are_the_modes_under_the_settings_scale_down_to_the_floor() {
        assert_eq!(levels(QUALITY, 0.5), 2);
        assert_eq!(levels(0.58, 0.5), 1);
        assert_eq!(levels(0.5, 0.5), 0);
        assert_eq!(levels(1.0, 1.0 / 3.0), 5);
        assert_eq!(levels(1.0 / 3.0, 1.0 / 3.0), 0);
        // A floor above the settings' scale leaves nothing under it.
        assert_eq!(levels(0.5, 0.58), 0);
        // Level 0 is what the settings ask, bit for bit.
        for asked in [1.0, 0.77, QUALITY, 0.58, 0.5, 1.0 / 3.0, 0.61] {
            assert_eq!(scale_at(asked, 0.5, 0).to_bits(), asked.to_bits());
        }
        assert_eq!(scale_at(QUALITY, 0.5, 1), 0.58);
        assert_eq!(scale_at(QUALITY, 0.5, 2), 0.5);
        // A level past the last there is: the last.
        assert_eq!(scale_at(QUALITY, 0.5, 9), 0.5);
        // No level under the scale: the scale itself.
        assert_eq!(scale_at(0.5, 0.5, 3), 0.5);
        // A scale that is no mode steps to the modes under it.
        assert_eq!(scale_at(0.61, 0.5, 1), 0.58);
    }

    #[test]
    fn slow_frames_on_a_busy_card_step_down_after_three_seconds_and_no_sooner() {
        let mut p = Play::new();
        // 22 frames a second against 30: slow. Two seconds are not enough.
        assert_eq!(p.play(&[45.0], 2_000.0, Some(95.0), 2), vec![]);
        assert_eq!(p.c.level(), 0);
        assert_eq!(
            p.play(&[45.0], DOWN_AFTER_MS, Some(95.0), 2),
            vec![Step::Down]
        );
        assert_eq!(p.c.level(), 1);
    }

    #[test]
    fn steps_down_that_pay_go_on_to_the_floor_each_after_the_one_before_is_judged() {
        // Each mode down shortens the frames by a tenth, and they stay slow.
        let mut p = Play::new();
        let steps = p.play(&[48.0, 43.0, 38.0], 60_000.0, Some(95.0), 2);
        assert_eq!(steps, vec![Step::Down, Step::Down]);
        assert_eq!(p.c.level(), 2);
        // The second came no sooner than the first's settling and judging.
        assert!(p.at(1) - p.at(0) >= SETTLE_MS + JUDGE_MS, "{:?}", p.steps);
        // At the floor nothing more is asked, however slow.
        assert_eq!(
            p.play(&[48.0, 43.0, 38.0], 120_000.0, Some(95.0), 2),
            vec![]
        );
    }

    #[test]
    fn a_step_down_that_does_not_shorten_the_frames_is_undone_and_none_tried_for_minutes() {
        // The frames wait for the processor: a mode down gains 1%.
        let by_level = [45.0, 44.5];
        let mut p = Play::new();
        assert_eq!(
            p.play(&by_level, 20_000.0, Some(95.0), 2),
            vec![Step::Down, Step::Back]
        );
        assert_eq!(p.c.level(), 0);
        // Judged on the frames after the step settled, not before.
        assert!(p.at(1) - p.at(0) >= SETTLE_MS + JUDGE_MS, "{:?}", p.steps);
        // Slow as ever, and nothing is tried for the block's time...
        assert_eq!(
            p.play(&by_level, BLOCK_MS - 20_000.0, Some(95.0), 2),
            vec![]
        );
        // ...then once more, undone again, and blocked twice as long.
        assert_eq!(
            p.play(&by_level, 40_000.0, Some(95.0), 2),
            vec![Step::Down, Step::Back]
        );
        assert_eq!(
            p.play(&by_level, 2.0 * BLOCK_MS - 30_000.0, Some(95.0), 2),
            vec![]
        );
        assert_eq!(
            p.play(&by_level, 60_000.0, Some(95.0), 2),
            vec![Step::Down, Step::Back]
        );
        assert_eq!(p.c.level(), 0);
    }

    #[test]
    fn a_step_down_is_still_judged_after_the_reset_that_takes_it() {
        let mut p = Play::new();
        assert_eq!(
            p.play(&[45.0, 44.5], 4_000.0, Some(95.0), 2),
            vec![Step::Down]
        );
        // The title's frame reset takes the new scale a few frames later.
        p.c.settle();
        assert_eq!(
            p.play(&[45.0, 44.5], 12_000.0, Some(95.0), 2),
            vec![Step::Back]
        );
    }

    #[test]
    fn slow_frames_the_card_does_not_cause_change_nothing() {
        // The card half idle: the frames wait for something a smaller
        // render size does not shorten.
        let mut p = Play::new();
        assert_eq!(p.play(&[45.0], 120_000.0, Some(60.0), 2), vec![]);
        assert_eq!(p.c.level(), 0);
    }

    #[test]
    fn a_card_that_is_not_measured_is_taken_to_limit_the_frame() {
        let mut p = Play::new();
        assert_eq!(p.play(&[45.0], 4_000.0, None, 2), vec![Step::Down]);
    }

    #[test]
    fn frames_that_hold_the_interval_with_room_step_up_after_the_wait() {
        // A mode down brings the frames to the interval.
        let by_level = [45.0, TARGET];
        let mut p = Play::new();
        assert_eq!(p.play(&by_level, 4_000.0, Some(95.0), 2), vec![Step::Down]);
        // Holding, but the card still busy: no room for a larger size.
        assert_eq!(p.play(&by_level, 120_000.0, Some(90.0), 2), vec![]);
        // With room: after the settling, the judging and the wait.
        let mut p = Play::new();
        assert_eq!(p.play(&by_level, 4_000.0, Some(95.0), 2), vec![Step::Down]);
        assert_eq!(
            p.play(&by_level, SETTLE_MS + UP_AFTER_MS - 2_000.0, Some(50.0), 2),
            vec![]
        );
        // (Back at the settings' own scale the frames are slow again, with
        // the card idle here: nothing follows.)
        assert_eq!(p.play(&by_level, 8_000.0, Some(50.0), 2), vec![Step::Up]);
        assert_eq!(p.c.level(), 0);
        // At the settings' own scale there is nothing above.
        assert_eq!(p.play(&[TARGET], 600_000.0, Some(50.0), 2), vec![]);
    }

    #[test]
    fn a_step_up_that_does_not_hold_doubles_the_wait_for_the_next() {
        // Slow at the settings' scale, at the interval a mode down.
        let by_level = [45.0, TARGET];
        let mut p = Play::new();
        assert_eq!(p.play(&by_level, 4_000.0, Some(95.0), 1), vec![Step::Down]);
        assert_eq!(p.play(&by_level, 40_000.0, Some(50.0), 1), vec![Step::Up]);
        let first_wait = p.at(1) - p.at(0);
        // Slow again at once: down, and the step up is remembered as failed.
        assert_eq!(
            p.play(&by_level, SETTLE_MS + 4_000.0, Some(95.0), 1),
            vec![Step::Down]
        );
        // The next step up waits about twice as long.
        assert_eq!(p.play(&by_level, 90_000.0, Some(50.0), 1), vec![Step::Up]);
        let second_wait = p.at(3) - p.at(2);
        assert!(
            second_wait >= first_wait + UP_AFTER_MS - 2_000.0,
            "{:?}",
            p.steps
        );
    }

    #[test]
    fn pauses_and_values_that_are_no_time_are_not_counted() {
        let mut c = warmed();
        for bad in [f32::NAN, f32::INFINITY, 0.0, -5.0, 251.0, 4_000.0] {
            for _ in 0..1_000 {
                assert_eq!(c.frame(bad, TARGET, Some(95.0), 2), None);
            }
        }
        assert_eq!(c.frame(45.0, f32::NAN, Some(95.0), 2), None);
        assert_eq!(c.frame(45.0, 0.0, Some(95.0), 2), None);
        assert_eq!(c.level(), 0);
    }

    #[test]
    fn a_rate_between_slow_and_holding_concludes_nothing() {
        // 28.5 frames a second against 30: neither slow nor holding.
        let mut p = Play::new();
        assert_eq!(p.play(&[TARGET * 1.05], 300_000.0, Some(95.0), 2), vec![]);
        let mut p = Play::new();
        assert_eq!(
            p.play(&[45.0, TARGET * 1.05], 4_000.0, Some(95.0), 2),
            vec![Step::Down]
        );
        assert_eq!(
            p.play(&[45.0, TARGET * 1.05], 300_000.0, Some(50.0), 2),
            vec![]
        );
        assert_eq!(p.c.level(), 1);
    }

    #[test]
    fn a_settings_scale_lowered_under_a_level_taken_brings_the_level_within_it() {
        let mut p = Play::new();
        assert_eq!(
            p.play(&[48.0, 43.0, 38.0], 60_000.0, Some(95.0), 2),
            vec![Step::Down, Step::Down]
        );
        // The settings now ask performance itself: no level under it.
        assert_eq!(p.c.frame(TARGET, TARGET, Some(50.0), 0), None);
        assert_eq!(p.c.level(), 0);
    }

    #[test]
    fn the_start_and_a_load_are_warmed_up_before_anything_is_counted() {
        // A new controller is not in the world: nothing counts, however long.
        let mut p = Play::new();
        p.c = Controller::default();
        assert_eq!(p.play(&[45.0], 120_000.0, Some(95.0), 2), vec![]);
        // In the world, the start's first seconds are its streaming.
        p.c.world(true);
        assert_eq!(p.play(&[45.0], WARM_UP_MS + 2_000.0, Some(95.0), 2), vec![]);
        assert_eq!(p.play(&[45.0], 2_000.0, Some(95.0), 2), vec![Step::Down]);
        // The upscaler did not run for a while (a load): warmed up again,
        // and what was gathered before it is let go.
        let mut p = Play::new();
        assert_eq!(p.play(&[45.0], 2_500.0, Some(95.0), 2), vec![]);
        assert_eq!(p.c.frame(GAP_MS + 1.0, TARGET, Some(95.0), 2), None);
        assert_eq!(p.play(&[45.0], WARM_UP_MS + 2_000.0, Some(95.0), 2), vec![]);
        assert_eq!(p.play(&[45.0], 2_000.0, Some(95.0), 2), vec![Step::Down]);
    }

    #[test]
    fn a_menu_is_not_the_world_and_changes_nothing() {
        // Down a mode, then a pause menu: 30 frames a second with the card
        // idle would be room for a step up, were it the world.
        let mut p = Play::new();
        assert_eq!(
            p.play(&[45.0, 40.0], 4_000.0, Some(95.0), 2),
            vec![Step::Down]
        );
        p.c.world(false);
        assert_eq!(p.play(&[TARGET], 600_000.0, Some(20.0), 2), vec![]);
        assert_eq!(p.c.level(), 1);
        // Back in the world its first seconds are not counted, and slow
        // seconds from before the menu are not added to those after it.
        let mut p = Play::new();
        assert_eq!(p.play(&[45.0], 2_500.0, Some(95.0), 2), vec![]);
        p.c.world(false);
        p.c.world(true);
        assert_eq!(p.play(&[45.0], SETTLE_MS + 2_000.0, Some(95.0), 2), vec![]);
        assert_eq!(p.play(&[45.0], 2_000.0, Some(95.0), 2), vec![Step::Down]);
    }
}
