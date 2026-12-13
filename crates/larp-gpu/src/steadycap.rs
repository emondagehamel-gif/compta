//! A steady frame interval under the frame-rate cap:
//! `LARP_FRAME_RATE_ADAPTIVE=1`. Off unless set. PROTOTYPE.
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
//! With this on, the clock's interval is stretched to what the frames do
//! fit, as a whole number of frames a second under the cap: the wait sleeps
//! again and the presents are even, at 24 or 27 frames a second where the
//! cap's 30 are not reached. What they fit is the longer of two measures:
//! the title's own time for a frame (the time between two waits less the
//! sleep before it), and the card's (its busy share of the frame time, as
//! the frame line counts it each second, [`second`]) with a little of the
//! interval left idle.
//!
//! The first run in the game (v1: the slowest fifth of a window's frames,
//! and two frames a second back every ten seconds) paced evenly but sat far
//! under what the machine held: it went to 15 a second in the loading that
//! follows the entry into the world and took a minute and a half to come
//! back, with the card half idle. So now:
//! - menus, loads and the first seconds of the world are not judged at all;
//! - a lengthening takes two late windows, the smaller of what they ask
//!   for, and no more than a quarter off the rate at a time;
//! - a shortening goes straight to the rate the two measures say fits with
//!   the card an eighth idle, after three windows with room (six seconds),
//!   and waits longer each time one had to be taken back.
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
/// The title's own time the interval is to hold: this share of a window's
/// frames, with [`MARGIN`] to spare. A frame over [`HITCH`] times the
/// window's median is a hitch and not the rate, while such frames are no
/// more than [`HITCH_SHARE`] of the window.
const FITS_SHARE: f32 = 0.80;
const MARGIN: f32 = 1.02;
const HITCH: f32 = 2.0;
const HITCH_SHARE: f32 = 0.10;
/// The share of the interval the card's time for a frame may take: the rest
/// is left idle, for the frames that take it a little longer. A shortening
/// asks for more idle time than a lengthening leaves ([`CARD_ROOM`]), so
/// that a load that comes and goes moves the rate now and then, not every
/// few seconds.
const CARD_FULL: f32 = 0.95;
const CARD_ROOM: f32 = 0.88;
/// A lengthening takes the rate down to no less than this share of it.
const DOWN_MOST: f32 = 0.75;
/// A window has room when no more than [`ROOM_LATE_SHARE`] of its waits
/// were late and what the frames ask for ([`CARD_ROOM`]) is under [`ROOM`]
/// of the interval.
const ROOM_LATE_SHARE: f32 = 0.05;
const ROOM: f32 = 0.97;
/// Windows with room in a row that shorten the interval; doubled, up to
/// [`MOST_ROOM_WINDOWS`], each time a shortening is taken back within
/// [`FAILED_MS`], and halved each time one holds that long.
const ROOM_WINDOWS: u32 = 3;
const MOST_ROOM_WINDOWS: u32 = 128;
const FAILED_MS: f32 = 20_000.0;
/// Without the card's busy share only the title's own time is known, which
/// says nothing of a card that is the limit: then the interval is shortened
/// by [`BLIND_RATE`] frames a second at a time, after no fewer than
/// [`BLIND_WINDOWS`] windows with room.
const BLIND_RATE: f32 = 2.0;
const BLIND_WINDOWS: u32 = 5;
/// The card's time for a frame is used this long after it was said.
const CARD_KEPT_MS: f32 = 3_000.0;
/// After a change this much is not counted (the card's time said in it is
/// partly of the interval before).
const SETTLE_MS: f32 = 2_000.0;
/// Under this many draws a frame the title is in a menu, a load or a cut,
/// and after them the world streams in for a while: neither is the rate.
const WORLD_DRAWS: f32 = 1_000.0;
const WARM_UP_MS: f32 = 8_000.0;
/// A frame longer than this is a pause of another kind, not the rate.
const LONGEST_COUNTED_MS: f32 = 250.0;
/// The slowest rate the interval is stretched to, frames a second.
const FLOOR_RATE: f32 = 15.0;
/// An interval that is a whole rate's own counts as that rate, whatever
/// the last bit of the division says.
const RATE_SLOP: f32 = 0.01;

/// Why the interval changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Why {
    /// The frames did not fit it.
    Late,
    /// The frames had room in it.
    Room,
    /// The cap changed.
    Cap,
}

/// A change of the interval, with what was measured for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Change {
    /// The interval to pace by from now on (the cap's own: no stretch).
    pub(crate) interval_ms: f32,
    pub(crate) why: Why,
    /// The title's own time for a frame the interval is to hold, and the
    /// card's where its busy share is known (0 with [`Why::Cap`]).
    pub(crate) own_ms: f32,
    pub(crate) card_ms: Option<f32>,
}

/// The decision. Fed once per blocking wait for the flip event
/// ([`Controller::wait`]) and once a second with the frame line's counts
/// ([`Controller::second`]); every time is in milliseconds.
#[derive(Clone, Debug)]
pub(crate) struct Controller {
    /// The cap's interval as last seen: a change of it starts over.
    cap_ms: f32,
    /// The stretched interval; 0: the cap's own.
    stretch_ms: f32,
    /// The window being filled: each frame's own time, how many frames and
    /// the time they span, how many of their waits were late, and the
    /// card's times for a frame said in it (their sum and count).
    own: Vec<f32>,
    frames: u32,
    span_ms: f32,
    late: u32,
    card: (f32, u32),
    /// The card's time for a frame last said, and how long ago.
    card_last: Option<(f32, f32)>,
    /// The sleep of the wait before this one: the frame's own time is the
    /// time since that wait less this.
    slept_ms: f32,
    /// What the late window before this one asked for, when it was late.
    late_need: Option<f32>,
    /// Windows with room in a row, and the most any of them asked for.
    room: (u32, f32),
    /// Time still not counted: after a change, and after the world came.
    settle_ms: f32,
    warm_ms: f32,
    /// Whether the title is in the world, by the last second's draws.
    world: bool,
    /// Time since the last shortening, whether it is still to hold, and
    /// the windows with room the next one takes.
    shortened_ms: f32,
    on_trial: bool,
    room_windows: u32,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            cap_ms: 0.0,
            stretch_ms: 0.0,
            own: Vec::new(),
            frames: 0,
            span_ms: 0.0,
            late: 0,
            card: (0.0, 0),
            card_last: None,
            slept_ms: 0.0,
            late_need: None,
            room: (0, 0.0),
            settle_ms: 0.0,
            warm_ms: 0.0,
            // Until a second says otherwise: nothing here waits for one.
            world: true,
            shortened_ms: f32::INFINITY,
            on_trial: false,
            room_windows: ROOM_WINDOWS,
        }
    }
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

    fn forget_window(&mut self) {
        self.own.clear();
        self.frames = 0;
        self.span_ms = 0.0;
        self.late = 0;
        self.card = (0.0, 0);
    }

    fn forget(&mut self) {
        self.forget_window();
        self.late_need = None;
        self.room = (0, 0.0);
    }

    /// Whether frames are counted now.
    fn counting(&self) -> bool {
        self.world && self.warm_ms <= 0.0 && self.settle_ms <= 0.0
    }

    /// Once a second: the card's time for a frame of the second (its busy
    /// share of the frame time), where it is counted, and the draws of a
    /// frame.
    pub(crate) fn second(&mut self, card_ms: Option<f32>, draws: f32) {
        let world = !(draws < WORLD_DRAWS);
        if world && !self.world {
            // The world came (back): it streams in for a while.
            self.warm_ms = WARM_UP_MS;
            self.forget();
        }
        self.world = world;
        match card_ms {
            Some(card_ms) if card_ms.is_finite() && card_ms >= 0.0 && self.counting() => {
                self.card.0 += card_ms;
                self.card.1 += 1;
                self.card_last = Some((card_ms, 0.0));
            }
            _ => {}
        }
    }

    /// A blocking wait for the flip: `period_ms` since the one before it,
    /// about to sleep `slack_ms` (0 when `late`: the event had happened),
    /// under a cap whose interval is `cap_ms`. Returns the change of the
    /// interval to pace by, when there is one.
    pub(crate) fn wait(
        &mut self,
        period_ms: f32,
        slack_ms: f32,
        late: bool,
        cap_ms: f32,
    ) -> Option<Change> {
        if !(period_ms.is_finite() && slack_ms.is_finite() && cap_ms.is_finite()) || cap_ms <= 0.0 {
            return None;
        }
        let slept_ms = std::mem::replace(&mut self.slept_ms, slack_ms.max(0.0));
        if cap_ms != self.cap_ms {
            // Another cap (the settings', or the first seen): from its own.
            let stretched = self.stretch_ms > 0.0;
            self.cap_ms = cap_ms;
            self.stretch_ms = 0.0;
            self.settle_ms = SETTLE_MS;
            self.forget();
            return stretched.then_some(Change {
                interval_ms: cap_ms,
                why: Why::Cap,
                own_ms: 0.0,
                card_ms: None,
            });
        }
        if period_ms <= 0.0 || period_ms > LONGEST_COUNTED_MS {
            return None;
        }
        self.shortened_ms += period_ms;
        if self.on_trial && self.shortened_ms > FAILED_MS {
            // The shortening held: the next comes sooner.
            self.on_trial = false;
            self.room_windows = (self.room_windows / 2).max(ROOM_WINDOWS);
        }
        if let Some((_, age)) = &mut self.card_last {
            *age += period_ms;
        }
        if !self.world {
            return None;
        }
        if self.warm_ms > 0.0 {
            self.warm_ms -= period_ms;
            return None;
        }
        if self.settle_ms > 0.0 {
            self.settle_ms -= period_ms;
            return None;
        }
        if self.own.len() < MOST_FRAMES {
            self.own.push((period_ms - slept_ms).max(0.0));
        }
        self.frames += 1;
        self.span_ms += period_ms;
        self.late += u32::from(late);
        if self.span_ms < WINDOW_MS {
            return None;
        }

        // The window is full: what its frames need.
        let frames = self.frames as f32;
        let late_share = self.late as f32 / frames;
        let card = match self.card {
            (sum, n) if n > 0 => Some(sum / n as f32),
            _ => self
                .card_last
                .filter(|(_, age)| *age <= CARD_KEPT_MS)
                .map(|(card, _)| card),
        };
        let mut own = std::mem::take(&mut self.own);
        self.forget_window();
        own.sort_by(f32::total_cmp);
        let median = own[own.len() / 2];
        let rate_frames = own.partition_point(|t| *t <= median * HITCH);
        let kept = if (own.len() - rate_frames) as f32 <= own.len() as f32 * HITCH_SHARE {
            &own[..rate_frames]
        } else {
            &own[..]
        };
        let own_ms = kept[((kept.len() - 1) as f32 * FITS_SHARE) as usize] * MARGIN;
        let card_ms = card.map(|card| card / CARD_FULL);
        let need = own_ms.max(card_ms.unwrap_or(0.0)).max(cap_ms);
        let interval = self.interval_ms(cap_ms);
        let rate = (1000.0 / interval).round();

        if late_share >= LATE_SHARE {
            self.room = (0, 0.0);
            // Two late windows in a row, and the smaller of what they ask.
            let need = match self.late_need.take() {
                Some(before) => before.min(need),
                None => {
                    self.late_need = Some(need);
                    return None;
                }
            };
            let lowest = (rate * DOWN_MOST).ceil().max(FLOOR_RATE);
            let slower = (1000.0 / need + RATE_SLOP)
                .floor()
                .min(rate - 1.0)
                .max(lowest);
            if slower >= rate {
                // At the floor: nothing slower to take.
                return None;
            }
            if self.on_trial {
                // The shortening before it is taken back: the next waits longer.
                self.on_trial = false;
                self.room_windows = (self.room_windows * 2).min(MOST_ROOM_WINDOWS);
            }
            self.stretch_ms = 1000.0 / slower;
            self.settle_ms = SETTLE_MS;
            return Some(Change {
                interval_ms: self.stretch_ms,
                why: Why::Late,
                own_ms,
                card_ms,
            });
        }
        self.late_need = None;

        // What a shortening asks for: more of the card left idle.
        let ask = own_ms
            .max(card.map_or(0.0, |card| card / CARD_ROOM))
            .max(cap_ms);
        if self.stretch_ms > cap_ms && late_share <= ROOM_LATE_SHARE && ask <= interval * ROOM {
            self.room = (self.room.0 + 1, self.room.1.max(ask));
            let windows = if card_ms.is_some() {
                self.room_windows
            } else {
                self.room_windows.max(BLIND_WINDOWS)
            };
            if self.room.0 < windows {
                return None;
            }
            // The most any of the windows asked for, as a whole rate.
            let mut faster = (1000.0 / self.room.1 + RATE_SLOP).floor();
            if card_ms.is_none() {
                faster = faster.min(rate + BLIND_RATE);
            }
            self.room = (0, 0.0);
            if faster <= rate {
                return None;
            }
            self.shortened_ms = 0.0;
            self.on_trial = true;
            self.settle_ms = SETTLE_MS;
            let shorter = 1000.0 / faster;
            if shorter <= cap_ms * 1.0005 {
                self.stretch_ms = 0.0;
                return Some(Change {
                    interval_ms: cap_ms,
                    why: Why::Room,
                    own_ms,
                    card_ms,
                });
            }
            self.stretch_ms = shorter;
            return Some(Change {
                interval_ms: shorter,
                why: Why::Room,
                own_ms,
                card_ms,
            });
        }
        self.room = (0, 0.0);
        None
    }
}

/// `LARP_FRAME_RATE_ADAPTIVE`, read once.
/// What `LARP_FRAME_RATE_ADAPTIVE` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    /// This module's interval, whenever the title's frames do not fit the
    /// cap's.
    Always,
    /// [`crate::fgcadence`]'s, while frame generation runs.
    Generated,
}

/// `LARP_FRAME_RATE_ADAPTIVE`'s word: `fg` for [`Mode::Generated`], else
/// as a switch.
fn mode_of(text: Option<&str>, switched_on: bool) -> Mode {
    match text.map(|text| text.trim().to_ascii_lowercase()).as_deref() {
        Some("fg") => Mode::Generated,
        _ if switched_on => Mode::Always,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = mode_of(
            std::env::var("LARP_FRAME_RATE_ADAPTIVE").ok().as_deref(),
            larp_core::switch::on("LARP_FRAME_RATE_ADAPTIVE"),
        );
        match mode {
            Mode::Always => tracing::info!(
                "frame pacing: steady interval on (LARP_FRAME_RATE_ADAPTIVE, second version): where the title's frames \
                 do not fit the cap's interval, the clock takes the interval they do fit, by the title's own time for a \
                 frame and the card's busy share, and the cap's again when they do"
            ),
            Mode::Generated => tracing::info!(
                "frame pacing: steady interval for frame generation on (LARP_FRAME_RATE_ADAPTIVE=fg): while frames \
                 are generated and the title's do not fit the cap's interval, the clock takes the interval they took, \
                 and tries a faster one after seconds without a late frame"
            ),
            Mode::Off => {}
        }
        mode
    })
}

fn on() -> bool {
    mode() == Mode::Always
}

/// [`crate::fgcadence`]'s state: the decision, and the last wait's time
/// and count of draws.
struct Generated {
    cadence: crate::fgcadence::Cadence,
    last: Option<(Instant, u64)>,
}

static GENERATED: Mutex<Option<Generated>> = Mutex::new(None);

/// Under this many draws between two waits the title is in a menu, a load
/// or a cut.
const GENERATED_WORLD_DRAWS: u64 = 1_000;

/// [`flip_wait`] for [`Mode::Generated`].
fn generated_wait(late: bool, cap: Duration) -> Option<Duration> {
    let now = Instant::now();
    let drawn = crate::draw::drawn();
    let cap_ms = cap.as_secs_f32() * 1000.0;
    let (taken, was) = {
        let mut guard = GENERATED.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert_with(|| Generated {
            cadence: crate::fgcadence::Cadence::default(),
            last: None,
        });
        let (last, drawn_then) = state.last.replace((now, drawn))?;
        let was = state.cadence.interval_ms(cap_ms);
        let taken = state.cadence.wait(crate::fgcadence::Wait {
            period_ms: now.duration_since(last).as_secs_f32() * 1000.0,
            late,
            cap_ms,
            world: drawn.saturating_sub(drawn_then) >= GENERATED_WORLD_DRAWS,
            generating: crate::detailgov::generating(),
        });
        (taken, was)
    };
    let (interval_ms, why) = taken?;
    tracing::info!(
        from_fps = format_args!("{:.1}", 1000.0 / was),
        to_fps = format_args!("{:.1}", 1000.0 / interval_ms),
        cap_fps = format_args!("{:.1}", 1000.0 / cap_ms),
        "frame pacing: steady interval for frame generation: {}",
        why.text()
    );
    Some(if interval_ms <= cap_ms {
        cap
    } else {
        Duration::from_secs_f32(interval_ms / 1000.0)
    })
}

struct State {
    controller: Controller,
    /// When the blocking wait before this one was.
    last: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state(state: &mut Option<State>) -> &mut State {
    state.get_or_insert_with(|| State {
        controller: Controller::default(),
        last: None,
    })
}

/// Once a second, from the frame line: the card's busy share of the frame
/// time in percent (`None` where it is not counted), the frame time in
/// milliseconds, and the draws of a frame.
pub(crate) fn second(busy: Option<f64>, frame_ms: f64, draws: f64) {
    if !on() {
        return;
    }
    let card_ms = busy.map(|busy| ((busy / 100.0).clamp(0.0, 1.0) * frame_ms) as f32);
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state(&mut guard).controller.second(card_ms, draws as f32);
}

/// A blocking wait for the flip event is about to sleep `slack` (nothing
/// when `late`), under a cap whose interval is `cap`. Returns the interval
/// the clock is to take from now on, when it changes; `cap` itself for no
/// stretch.
pub(crate) fn flip_wait(slack: Duration, late: bool, cap: Duration) -> Option<Duration> {
    if mode() == Mode::Generated {
        return generated_wait(late, cap);
    }
    if !on() {
        return None;
    }
    let now = Instant::now();
    let cap_ms = cap.as_secs_f32() * 1000.0;
    let (change, was) = {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = state(&mut guard);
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
    let change = change?;
    tracing::info!(
        from_fps = format_args!("{:.1}", 1000.0 / was),
        to_fps = format_args!("{:.1}", 1000.0 / change.interval_ms),
        cap_fps = format_args!("{:.1}", 1000.0 / cap_ms),
        own_ms = format_args!("{:.1}", change.own_ms),
        card_ms = format_args!(
            "{}",
            change
                .card_ms
                .map_or_else(|| "unknown".to_owned(), |ms| format!("{ms:.1}"))
        ),
        "frame pacing: steady interval: {}",
        match change.why {
            Why::Late => "lengthened, the title's frames did not fit it",
            Why::Room => "shortened, the title's frames had room in it",
            Why::Cap => "the cap's own again, the cap changed",
        }
    );
    Some(if change.interval_ms <= cap_ms {
        cap
    } else {
        Duration::from_secs_f32(change.interval_ms / 1000.0)
    })
}

#[cfg(test)]
mod tests {
    use super::{Controller, FLOOR_RATE, SETTLE_MS, WARM_UP_MS, Why};

    #[test]
    fn the_word_fg_asks_for_the_interval_of_frame_generation_alone() {
        use super::{Mode, mode_of};
        assert_eq!(mode_of(None, false), Mode::Off);
        assert_eq!(mode_of(Some("0"), false), Mode::Off);
        assert_eq!(mode_of(Some("1"), true), Mode::Always);
        assert_eq!(mode_of(Some(" FG "), false), Mode::Generated);
        assert_eq!(mode_of(Some("fg"), true), Mode::Generated);
    }

    /// A 30 frames a second cap.
    const CAP: f32 = 1000.0 / 30.0;

    /// A scene: the title's own time for a frame, the card's, and whether
    /// the frame line counts the card's busy share.
    #[derive(Clone, Copy)]
    struct Scene {
        own: f32,
        card: f32,
        counted: bool,
        draws: f32,
    }

    fn scene(own: f32, card: f32) -> Scene {
        Scene {
            own,
            card,
            counted: true,
            draws: 6_000.0,
        }
    }

    /// What the clock does with a frame of `s` at `interval`: the time
    /// between its wait and the one before, the sleep of its wait, whether
    /// the wait found its event happened, and the card's busy share of it.
    /// A frame is done when the title and the card both are; one that fits
    /// the interval waits for the tick, one that does not is presented when
    /// it is done.
    fn frame(s: Scene, interval: f32) -> (f32, f32, bool, f32) {
        let done = s.own.max(s.card);
        if done <= interval {
            (interval, interval - s.own, false, s.card / interval)
        } else {
            (done, 0.0, true, s.card / done)
        }
    }

    /// `ms` of the scene `at(time)` gives, with the frame line's second
    /// every second. Returns the rates taken, in order, each with the time
    /// it was taken at.
    fn play(
        c: &mut Controller,
        ms: f32,
        cap_ms: f32,
        at: impl Fn(f32) -> Scene,
    ) -> Vec<(f32, f32)> {
        let mut taken = Vec::new();
        let (mut now, mut second, mut card, mut frames) = (0.0, 0.0, 0.0, 0.0);
        while now < ms {
            let s = at(now);
            let (period, slack, late, share) = frame(s, c.interval_ms(cap_ms));
            if let Some(change) = c.wait(period, slack, late, cap_ms) {
                taken.push(((1000.0 / change.interval_ms).round(), now));
            }
            now += period;
            second += period;
            card += share * period;
            frames += 1.0;
            if second >= 1000.0 {
                // The card's time for a frame of the second: its busy
                // share of the frame time, as the frame line counts it.
                c.second(s.counted.then_some(card / frames), s.draws);
                (second, card, frames) = (0.0, 0.0, 0.0);
            }
        }
        taken
    }

    fn rates(taken: &[(f32, f32)]) -> Vec<f32> {
        taken.iter().map(|(rate, _)| *rate).collect()
    }

    /// A controller that has seen its cap and settled, in the world.
    fn started() -> Controller {
        let mut c = Controller::default();
        assert_eq!(
            play(&mut c, SETTLE_MS + 1_500.0, CAP, |_| scene(15.0, 15.0)),
            vec![]
        );
        c
    }

    #[test]
    fn frames_that_fit_the_cap_leave_the_interval_alone() {
        let mut c = started();
        assert_eq!(play(&mut c, 120_000.0, CAP, |_| scene(20.0, 25.0)), vec![]);
        assert_eq!(play(&mut c, 120_000.0, CAP, |_| scene(30.0, 33.0)), vec![]);
        assert_eq!(c.interval_ms(CAP), CAP);
    }

    #[test]
    fn a_card_that_is_the_limit_stretches_the_interval_to_the_rate_that_leaves_it_a_little_idle() {
        // The card takes 37 ms a frame: 25 a second leave it 7% idle.
        let mut c = started();
        let taken = play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        assert_eq!(rates(&taken), vec![25.0], "{taken:?}");
        // Not before two late windows.
        let mut c = started();
        assert_eq!(play(&mut c, 3_500.0, CAP, |_| scene(20.0, 37.0)), vec![]);
        // From then on every frame waits for its tick and nothing changes.
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        assert_eq!(play(&mut c, 600_000.0, CAP, |_| scene(20.0, 37.0)), vec![]);
        assert!((1000.0 / c.interval_ms(CAP) - 25.0).abs() < 0.01);
    }

    #[test]
    fn the_titles_own_slow_frames_stretch_it_to_the_rate_they_hold() {
        // 44 ms of the title's own time with the card half idle: 22 a
        // second, by way of the most a lengthening takes off at a time.
        let mut c = started();
        let taken = play(&mut c, 20_000.0, CAP, |_| scene(44.0, 20.0));
        assert_eq!(rates(&taken), vec![23.0, 22.0], "{taken:?}");
        assert_eq!(play(&mut c, 600_000.0, CAP, |_| scene(44.0, 20.0)), vec![]);
    }

    #[test]
    fn a_lighter_scene_shortens_it_within_seconds_and_straight_to_what_fits() {
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        // The card's frames go from 37 ms to 33: 26 a second leave it an
        // eighth idle. The window the change falls in may ask for a little
        // less first.
        let taken = play(&mut c, 30_000.0, CAP, |_| scene(20.0, 33.0));
        assert_eq!(rates(&taken).last(), Some(&26.0), "{taken:?}");
        assert!(
            taken.len() <= 2 && taken.last().unwrap().1 <= 12_000.0,
            "{taken:?}"
        );
        // To 29 ms: the cap's own interval again.
        let taken = play(&mut c, 30_000.0, CAP, |_| scene(20.0, 29.0));
        assert_eq!(rates(&taken).last(), Some(&30.0), "{taken:?}");
        assert!(
            taken.len() <= 2 && taken.last().unwrap().1 <= 12_000.0,
            "{taken:?}"
        );
        assert!(rates(&taken).windows(2).all(|w| w[0] < w[1]), "{taken:?}");
        assert_eq!(c.interval_ms(CAP), CAP);
        assert_eq!(play(&mut c, 300_000.0, CAP, |_| scene(20.0, 29.0)), vec![]);
    }

    #[test]
    fn a_little_room_is_not_enough_to_shorten_it() {
        // 35 ms on the card in a 40 ms interval: 87.5% busy, and 26 a
        // second would leave it less than an eighth idle.
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        assert_eq!(play(&mut c, 600_000.0, CAP, |_| scene(20.0, 35.0)), vec![]);
    }

    #[test]
    fn a_lengthening_takes_no_more_than_a_quarter_off_the_rate_at_a_time_down_to_the_floor() {
        let mut c = started();
        let taken = play(&mut c, 60_000.0, CAP, |_| scene(20.0, 90.0));
        assert_eq!(rates(&taken), vec![23.0, 18.0, FLOOR_RATE], "{taken:?}");
        assert_eq!(play(&mut c, 300_000.0, CAP, |_| scene(20.0, 90.0)), vec![]);
    }

    #[test]
    fn a_few_hitches_are_not_the_rate() {
        // One frame in twelve takes the title 110 ms; the others fit.
        let hitching = |own: f32, card: f32| {
            move |now: f32| {
                if (now / 37.0) as u32 % 12 == 0 {
                    scene(110.0, card)
                } else {
                    scene(own, card)
                }
            }
        };
        let mut c = started();
        assert_eq!(play(&mut c, 300_000.0, CAP, hitching(20.0, 25.0)), vec![]);
        // And where the card is the limit, they do not make the stretch longer.
        let mut c = started();
        let taken = play(&mut c, 60_000.0, CAP, hitching(20.0, 37.0));
        assert_eq!(rates(&taken), vec![25.0], "{taken:?}");
    }

    #[test]
    fn menus_loads_and_the_first_seconds_of_the_world_are_not_judged() {
        // A load: few draws, slow frames. Nothing changes however long.
        let load = Scene {
            own: 80.0,
            card: 10.0,
            counted: true,
            draws: 200.0,
        };
        let mut c = started();
        assert_eq!(play(&mut c, 120_000.0, CAP, |_| load), vec![]);
        // The world comes and streams in for seven seconds, then runs well.
        let taken = play(&mut c, 120_000.0, CAP, |now| {
            if now < 7_000.0 {
                scene(70.0, 30.0)
            } else {
                scene(20.0, 30.0)
            }
        });
        assert_eq!(taken, vec![]);
        assert_eq!(c.interval_ms(CAP), CAP);
        // A stretch is kept through a menu, and judged again after it.
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        assert_eq!(play(&mut c, 60_000.0, CAP, |_| load), vec![]);
        assert!((1000.0 / c.interval_ms(CAP) - 25.0).abs() < 0.01);
        let taken = play(&mut c, WARM_UP_MS + 12_000.0, CAP, |_| scene(20.0, 28.0));
        assert_eq!(rates(&taken), vec![30.0], "{taken:?}");
    }

    #[test]
    fn the_entry_into_the_world_of_the_first_run_costs_seconds_not_minutes() {
        // As in the first run in the game: the world streams in for twenty
        // seconds with frames of 45 to 120 ms, then the card's 34 ms are
        // the limit. The stretch is bounded while it streams, and the rate
        // that fits is taken within twelve seconds of the end.
        let mut c = started();
        play(&mut c, 30_000.0, CAP, |_| Scene {
            own: 20.0,
            card: 5.0,
            counted: true,
            draws: 100.0,
        });
        let streaming = |now: f32| match (now / 50.0) as u32 % 10 {
            0 => scene(120.0, 30.0),
            1..=3 => scene(70.0, 30.0),
            _ => scene(45.0, 30.0),
        };
        let taken = play(&mut c, 90_000.0, CAP, |now| {
            if now < 20_000.0 {
                streaming(now)
            } else {
                scene(22.0, 34.0)
            }
        });
        let while_streaming: Vec<f32> = taken
            .iter()
            .filter(|(_, at)| *at < 20_000.0)
            .map(|(rate, _)| *rate)
            .collect();
        assert!(
            while_streaming.iter().all(|rate| *rate >= 18.0),
            "{taken:?}"
        );
        let after: Vec<(f32, f32)> = taken
            .iter()
            .copied()
            .filter(|(_, at)| *at >= 20_000.0)
            .collect();
        assert_eq!(rates(&after), vec![25.0], "{taken:?}");
        assert!(after[0].1 <= 32_000.0, "{taken:?}");
        assert_eq!(play(&mut c, 300_000.0, CAP, |_| scene(22.0, 34.0)), vec![]);
    }

    #[test]
    fn without_the_cards_busy_share_a_shortening_is_tried_step_by_step_and_less_often_when_taken_back()
     {
        // The card is the limit at 37 ms and is not counted: only the
        // title's 20 ms are known, which always seem to have room.
        let blind = Scene {
            own: 20.0,
            card: 37.0,
            counted: false,
            draws: 6_000.0,
        };
        let mut c = started();
        let taken = play(&mut c, 12_000.0, CAP, |_| blind);
        assert_eq!(rates(&taken), vec![26.0], "{taken:?}");
        // Ten minutes: each try is two frames a second and is taken back,
        // and the tries get rarer.
        let taken = play(&mut c, 600_000.0, CAP, |_| blind);
        let tries: Vec<f32> = taken
            .iter()
            .filter(|(rate, _)| *rate == 28.0)
            .map(|(_, at)| *at)
            .collect();
        assert!((2..=8).contains(&tries.len()), "{taken:?}");
        assert!(
            taken.iter().all(|(rate, _)| *rate == 28.0 || *rate == 26.0),
            "{taken:?}"
        );
        let gaps: Vec<f32> = tries.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps[0] >= 15_000.0 && gaps.windows(2).all(|w| w[1] >= w[0]),
            "{gaps:?}"
        );
        assert!(*gaps.last().unwrap() >= 120_000.0, "{gaps:?}");
        // The same scene with the card counted: nothing is tried at all.
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        assert_eq!(play(&mut c, 600_000.0, CAP, |_| scene(20.0, 37.0)), vec![]);
    }

    #[test]
    fn another_cap_starts_over_from_its_own_interval() {
        let mut c = started();
        play(&mut c, 12_000.0, CAP, |_| scene(20.0, 37.0));
        let cap40 = 25.0;
        // The first wait under the new cap gives the stretch up.
        let change = c
            .wait(45.0, 0.0, true, cap40)
            .expect("the stretch is given up");
        assert_eq!((change.interval_ms, change.why), (cap40, Why::Cap));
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
        c.second(Some(f32::NAN), f32::NAN);
        c.second(Some(-1.0), 6_000.0);
        c.second(None, 6_000.0);
        assert_eq!(c.interval_ms(CAP), CAP);
    }
}
