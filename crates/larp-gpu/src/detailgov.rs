//! The world's detail held to the card's load: `LARP_DETAIL_ADAPTIVE=1`.
//! Off unless set. PROTOTYPE.
//!
//! Under a frame-rate cap the card's time for a frame follows the scene:
//! in one player's logs 16 ms and 2.8 ms more for every thousand draws, so
//! 30 ms on a quiet street and 40 where the title draws 8000 times a frame,
//! and the cap's 30 frames a second hold on the one and not on the other.
//! The size the title renders at moved that time little (a tenth for twice
//! the pixels); what the title draws moves it most.
//!
//! The title has one number for how much of the world it draws in detail:
//! its world LOD scale, which `larp-hle` already holds at the value of the
//! `object_detail_distance` option, writing it whenever the title's own
//! code replaces it (`larp_hle::settings::lod_scale_once`, every frame).
//! With this on, the value held is not fixed: every half second it is moved
//! so that the card's time for a frame stays near a share of the cap's
//! interval (`LARP_DETAIL_ADAPTIVE_CARD`, percent, 90 unless set) and the
//! title's own time for a frame under it too: down where a scene asks for
//! more than that, up where it leaves the card idle, by up to an eighth in
//! a half second either way (`LARP_DETAIL_ADAPTIVE_UP`, a share of that for
//! the way up, 1 unless set), within `LARP_DETAIL_ADAPTIVE_RANGE`
//! (`least-most`, `0.4-1` unless set; the option's own values run from 0.25
//! to 4, the title's is 1).
//!
//! So the frames keep fitting the cap's interval where a fixed detail would
//! not, and the card is not left idle where a scene is light and the range
//! lets the detail go over the title's own. Nothing is made again and
//! nothing pauses: the title reads the scale every frame.
//!
//! The first run in the game (once a second, by the frame line's count of
//! the card's busy share, up at a quarter of the speed it went down) held
//! the card near its share: in one player's five minutes the scale moved
//! between 0.40 and 0.75, and a fifth less of it took a twentieth off the
//! card's time. Asked for after it, and done here: every half second, and
//! up as quickly as down. The half second's busy share is counted here,
//! from the card's idle time ([`crate::host::card_idle_us`]) between two of
//! the title's waits. Seen in that run too: once the steady interval
//! ([`crate::steadycap`]) had stretched the clock, the card sat at its
//! share of the cap's interval, a little over what the clock asks for to
//! go back, and the cap came back a minute late; so while the clock is
//! stretched the card is held a little under its share.
//!
//! Menus, loads and the first seconds of the world after them are not
//! judged, and nothing moves while the card's time is not counted.
//!
//! [`Governor`] is the decision alone, with no clock and no globals.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The share of the cap's interval the card's time for a frame is held
/// near, unless `LARP_DETAIL_ADAPTIVE_CARD` says another; and what is left
/// of that share while the clock is stretched.
const CARD_SHARE: f32 = 0.90;
const STRETCHED: f32 = 0.93;
/// The share of the interval the title's own time for a frame may take
/// (the time between two blocking waits less the sleep before it: its own
/// work, and its waits for the card where the card is the limit).
const OWN_SHARE: f32 = 0.92;
/// A step in which this share of the blocking waits found their event
/// already happened is over the interval by at least [`LATE_LOAD`], whatever
/// the two times say.
const LATE_SHARE: f32 = 0.30;
const LATE_LOAD: f32 = 1.08;
/// Nothing moves within this of the share (as logarithms): 3% over it, 6%
/// under it. The way up asks for more, so that a load at the edge does not
/// move the detail back and forth.
const DEAD_OVER: f32 = 0.03;
const DEAD_UNDER: f32 = 0.06;
/// How much of what is over or under is taken off or put on the scale in a
/// step, and the most of it (as logarithms: an eighth of the scale in a
/// half second). The card's time moved by a quarter of what the scale did
/// in the first run, so twice the difference comes to half of it a step.
const GAIN: f32 = 2.0;
const STEP_MOST: f32 = 0.125;
/// Where the frames no longer fit the interval (the load at [`LATE_LOAD`]
/// or over), the way down may take this much in a step instead (three
/// tenths of the scale in a half second). In the second run a heavy scene
/// met with the detail at its most, and an eighth a step took five seconds
/// to bring it to its least, with frames late all the while; the player
/// then asked that the cap's rate be kept before all else.
const STEP_MOST_LATE: f32 = 0.35;
/// The title's streamed memory (`crate::pager`) is full where it refused
/// this many hand-outs for its budget in a half second: the detail goes no
/// higher, since a higher scale asks for models the pool has no room for.
/// At [`STREAM_THRASH`] for [`THRASH_STEPS`] steps in a row it comes down a
/// step whatever the load (one step of it alone is a turn of the camera).
/// In the runs where the scale went over the settings' own the pool
/// refused 9 to 115 million hand-outs a minute (72 000 to 960 000 a half
/// second) and frames came late; in the runs that went well, 230 000 to
/// 1.2 million (1 900 to 9 800 a half second), the most of it in a minute
/// in which the scale stood between 0.40 and 0.61: what is refused goes by
/// the place as well as by the scale, so the line is drawn at twice the
/// most of a run that went well.
const STREAM_FULL: f32 = 20_000.0;
const STREAM_THRASH: f32 = 50_000.0;
const THRASH_STEPS: u32 = 2;
/// Steps without a step up after a step down, and after one that late
/// frames or the streamed memory asked for: in the third run the scale
/// went from 0.45 to 1.40 and back to 0.67 within five seconds, again and
/// again, each way up bringing the load that took it down.
const HOLD_AFTER_DOWN: u32 = 6;
const HOLD_AFTER_LATE: u32 = 10;
/// The time a step judges, in milliseconds.
const STEP_MS: f32 = 500.0;
/// The range of the scale unless `LARP_DETAIL_ADAPTIVE_RANGE` gives one,
/// and the widest one it may give (the option's own values).
const LEAST: f32 = 0.4;
const MOST: f32 = 1.0;
const WIDEST: (f32, f32) = (0.25, 4.0);
/// Under this many draws a frame the title is in a menu, a load or a cut,
/// and after them the world streams in for a while: neither is judged.
const WORLD_DRAWS: f32 = 1_000.0;
const WARM_UP_STEPS: u32 = 10;
/// A frame longer than this is a pause of another kind, not the load.
const LONGEST_COUNTED_MS: f32 = 250.0;

/// The decision. Fed once a step, every half second ([`Governor::step`]).
#[derive(Clone, Debug)]
pub(crate) struct Governor {
    /// The scale held now, and its range.
    scale: f32,
    least: f32,
    most: f32,
    /// The share of the interval the card's time is held near.
    card_share: f32,
    /// The share of [`STEP_MOST`] a step up may take.
    up: f32,
    /// Whether the title is in the world, and the steps of it still not
    /// judged.
    world: bool,
    warm_up: u32,
    /// The load the last step judged: what it took most of, the card's time
    /// or the title's own, over its share of the interval; `None` where it
    /// judged nothing ([`crate::qualitytiers`] goes by it).
    judged: Option<f32>,
    /// Steps left without a step up ([`HOLD_AFTER_DOWN`]).
    hold: u32,
    /// Steps in a row at [`STREAM_THRASH`].
    thrash: u32,
    /// What the last step did other than the load asked ([`Kept`]).
    kept: Kept,
}

/// What a step did other than the load asked, for the log's count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kept {
    /// Nothing: the load alone moved the scale, or left it.
    #[default]
    No,
    /// A way up not taken: the streamed memory was full.
    Streaming,
    /// A way up not taken: the wait after a step down.
    Wait,
    /// A step down for the streamed memory far over its budget.
    Thrash,
}

/// A step's worth of the title's frames, as the pacing clock and the
/// card's clock count them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sample {
    /// The card's time for a frame (its busy share of the frame time), in
    /// milliseconds, where it is counted.
    pub(crate) card_ms: Option<f32>,
    /// The title's own time for a frame (the time between two blocking
    /// waits less the sleep before it), where a wait was counted.
    pub(crate) own_ms: Option<f32>,
    /// The share of the blocking waits that found their event happened.
    pub(crate) late_share: f32,
    /// The cap's interval, in milliseconds, and whether the clock is
    /// stretched over it now.
    pub(crate) interval_ms: f32,
    pub(crate) stretched: bool,
    /// The draws of a frame.
    pub(crate) draws: f32,
    /// The hand-outs the title's streamed memory refused for its budget in
    /// the step, as a count for a half second.
    pub(crate) refused: f32,
    /// Frame generation shows pictures between the title's.
    pub(crate) generated: bool,
}

impl Governor {
    /// From `scale` (the option's value, or the title's own), within
    /// `least..=most`, holding the card near `card_share` of the interval,
    /// a step up taking `up` of what a step down may.
    pub(crate) fn new(scale: f32, (least, most): (f32, f32), card_share: f32, up: f32) -> Self {
        let least = if least.is_finite() {
            least.clamp(WIDEST.0, WIDEST.1)
        } else {
            LEAST
        };
        let most = if most.is_finite() {
            most.clamp(least, WIDEST.1)
        } else {
            MOST.max(least)
        };
        let scale = if scale.is_finite() {
            scale.clamp(least, most)
        } else {
            most.min(1.0).max(least)
        };
        let card_share = if card_share.is_finite() {
            card_share.clamp(0.5, 0.98)
        } else {
            CARD_SHARE
        };
        let up = if up.is_finite() {
            up.clamp(0.05, 1.0)
        } else {
            1.0
        };
        Self {
            scale,
            least,
            most,
            card_share,
            up,
            world: true,
            warm_up: 0,
            judged: None,
            hold: 0,
            thrash: 0,
            kept: Kept::No,
        }
    }

    /// What the last step did other than the load asked.
    pub(crate) fn kept(&self) -> Kept {
        self.kept
    }

    /// The load the last step judged; `None` where it judged nothing (a
    /// menu, a load, the world's first seconds, the card's time not
    /// counted).
    pub(crate) fn judged(&self) -> Option<f32> {
        self.judged
    }

    /// The scale held now.
    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    /// How far a step is over (above 1) or under what it may take, where
    /// the card's time is counted.
    fn load(&self, s: Sample) -> Option<f32> {
        let card = s.card_ms.filter(|ms| ms.is_finite() && *ms >= 0.0)?;
        if !(s.interval_ms.is_finite() && s.interval_ms > 0.0) {
            return None;
        }
        let share = if s.stretched {
            self.card_share * STRETCHED
        } else {
            self.card_share
        };
        let mut load = card / (s.interval_ms * share);
        // Under frame generation the title's present shows the pictures
        // that still wait, so its own time is no measure of its work: 17 to
        // 48 ms a frame in the run that had it on, against 6 to 11 before.
        if let Some(own) = s
            .own_ms
            .filter(|ms| ms.is_finite() && *ms >= 0.0 && !s.generated)
        {
            load = load.max(own / (s.interval_ms * OWN_SHARE));
        }
        if s.late_share.is_finite() && s.late_share >= LATE_SHARE {
            load = load.max(LATE_LOAD);
        }
        Some(load)
    }

    /// A step went by. Returns the scale to hold from now on, when it
    /// moves.
    pub(crate) fn step(&mut self, s: Sample) -> Option<f32> {
        self.judged = None;
        self.kept = Kept::No;
        let world = !(s.draws < WORLD_DRAWS);
        if world && !self.world {
            self.warm_up = WARM_UP_STEPS;
        }
        self.world = world;
        if !world {
            self.thrash = 0;
            return None;
        }
        if self.warm_up > 0 {
            self.warm_up -= 1;
            return None;
        }
        let load = self.load(s)?;
        self.judged = Some(load);
        self.hold = self.hold.saturating_sub(1);
        let over = load.max(f32::MIN_POSITIVE).ln();
        let mut step = if over < DEAD_OVER && over > -DEAD_UNDER {
            0.0
        } else {
            // The quick way down is for a card that is itself over: frames
            // late for another reason are not helped by less to draw.
            let card_over = s
                .card_ms
                .is_some_and(|card| card >= s.interval_ms * self.card_share * LATE_LOAD);
            let down_most = if card_over { STEP_MOST_LATE } else { STEP_MOST };
            (-GAIN * over).clamp(-down_most, STEP_MOST * self.up)
        };
        let refused = if s.refused.is_finite() {
            s.refused
        } else {
            0.0
        };
        self.thrash = if refused >= STREAM_THRASH {
            self.thrash.saturating_add(1)
        } else {
            0
        };
        let thrash = self.thrash >= THRASH_STEPS;
        let up = step > 0.0;
        if thrash {
            step = step.min(-STEP_MOST);
            self.kept = Kept::Thrash;
        } else if refused >= STREAM_FULL {
            step = step.min(0.0);
            if up {
                self.kept = Kept::Streaming;
            }
        } else if self.hold > 0 {
            step = step.min(0.0);
            if up {
                self.kept = Kept::Wait;
            }
        }
        if step < 0.0 {
            self.hold = if load >= LATE_LOAD || thrash {
                HOLD_AFTER_LATE
            } else {
                HOLD_AFTER_DOWN
            };
        }
        let scale = (self.scale * step.exp()).clamp(self.least, self.most);
        if step == 0.0 || scale == self.scale {
            return None;
        }
        self.scale = scale;
        Some(scale)
    }

    /// Whether the title's streamed memory was full in the step `s`: the
    /// detail went no higher for it ([`STREAM_FULL`]).
    pub(crate) fn streaming_full(s: Sample) -> bool {
        s.refused.is_finite() && s.refused >= STREAM_FULL
    }
}

/// Whether frame generation shows pictures between the title's now, by
/// either of the layer's paths.
pub(crate) fn generating() -> bool {
    crate::dlssfg::running().is_some() || crate::slfg::shown_per_frame() > 1
}

/// `LARP_DETAIL_ADAPTIVE`, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::on("LARP_DETAIL_ADAPTIVE"))
}

/// `least-most` of `LARP_DETAIL_ADAPTIVE_RANGE`, else the usual range.
fn range_of(text: Option<&str>) -> (f32, f32) {
    let parsed = text.and_then(|text| {
        let (least, most) = text.trim().split_once('-')?;
        let (least, most) = (
            least.trim().parse::<f32>().ok()?,
            most.trim().parse::<f32>().ok()?,
        );
        (least.is_finite() && most.is_finite() && least > 0.0 && least <= most)
            .then_some((least, most))
    });
    let (least, most) = parsed.unwrap_or((LEAST, MOST));
    (
        least.clamp(WIDEST.0, WIDEST.1),
        most.clamp(WIDEST.0, WIDEST.1),
    )
}

/// The share `LARP_DETAIL_ADAPTIVE_CARD` gives in percent, else the usual.
fn card_share_of(text: Option<&str>) -> f32 {
    text.and_then(|text| text.trim().trim_end_matches('%').trim().parse::<f32>().ok())
        .filter(|percent| percent.is_finite() && (50.0..=98.0).contains(percent))
        .map_or(CARD_SHARE, |percent| percent / 100.0)
}

/// The share of a step down that `LARP_DETAIL_ADAPTIVE_UP` gives a step up
/// (`0.05` to `1`), else all of it.
fn up_of(text: Option<&str>) -> f32 {
    text.and_then(|text| text.trim().parse::<f32>().ok())
        .filter(|up| up.is_finite() && (0.05..=1.0).contains(up))
        .unwrap_or(1.0)
}

struct State {
    governor: Option<Governor>,
    /// When the blocking wait before this one was, and its sleep.
    last: Option<Instant>,
    slept_ms: f32,
    /// The step being counted: since when, with the card's idle time and
    /// the draws so far at its start; the frames' own times, how many, and
    /// how many of their waits were late.
    since: Option<(Instant, Option<u64>, u64)>,
    own_ms: f32,
    frames: u32,
    late: u32,
    /// The longest time between two waits since the last step, a pause of
    /// another kind included ([`crate::qualitytiers`] says it beside a
    /// change of tier).
    longest_ms: f32,
    /// The streamed memory's refusals at the last step
    /// (`crate::pager::refused_for_budget`).
    refused: u64,
    /// The scale last said in the log, and the steps since.
    said: f32,
    quiet: u32,
    /// What the steps judged since the log's last count met ([`Tally`]).
    tally: Tally,
}

/// The judged steps since the log's last count: how many, what the
/// streamed memory refused in them (in all and at most in one), how many
/// were at [`STREAM_FULL`] and at [`STREAM_THRASH`], how many ways up were
/// not taken for the streamed memory and for the wait after a step down,
/// and how many steps down the streamed memory asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally {
    steps: u32,
    refused: f64,
    refused_most: f32,
    full: u32,
    thrash: u32,
    kept_streaming: u32,
    kept_wait: u32,
    down_thrash: u32,
}

/// Judged steps to a count in the log: half a minute.
const TALLY_STEPS: u32 = 60;

impl Tally {
    /// A judged step that the streamed memory refused `refused` hand-outs
    /// in, and what it did other than the load asked. The count to say,
    /// every [`TALLY_STEPS`] steps.
    fn step(&mut self, refused: f32, kept: Kept) -> Option<Tally> {
        let refused = if refused.is_finite() {
            refused.max(0.0)
        } else {
            0.0
        };
        self.steps += 1;
        self.refused += f64::from(refused);
        self.refused_most = self.refused_most.max(refused);
        self.full += u32::from(refused >= STREAM_FULL);
        self.thrash += u32::from(refused >= STREAM_THRASH);
        match kept {
            Kept::No => {}
            Kept::Streaming => self.kept_streaming += 1,
            Kept::Wait => self.kept_wait += 1,
            Kept::Thrash => self.down_thrash += 1,
        }
        (self.steps >= TALLY_STEPS).then(|| std::mem::take(self))
    }
}

static STATE: Mutex<State> = Mutex::new(State {
    governor: None,
    last: None,
    slept_ms: 0.0,
    since: None,
    own_ms: 0.0,
    frames: 0,
    late: 0,
    longest_ms: 0.0,
    refused: 0,
    said: 0.0,
    quiet: 0,
    tally: Tally {
        steps: 0,
        refused: 0.0,
        refused_most: 0.0,
        full: 0,
        thrash: 0,
        kept_streaming: 0,
        kept_wait: 0,
        down_thrash: 0,
    },
});

/// The scale held, as f32 bits; 0 until the first is asked for.
static SCALE: AtomicU32 = AtomicU32::new(0);

/// The world LOD scale to hold this frame, where the governor is on:
/// `asked` is what the `object_detail_distance` option asks for (`None`:
/// the title's own), which is where it starts from. `None` where it is off:
/// the option's value is held as before.
pub fn scale(asked: Option<f32>) -> Option<f32> {
    if !on() {
        return None;
    }
    let bits = SCALE.load(Relaxed);
    if bits != 0 {
        return Some(f32::from_bits(bits));
    }
    let range = range_of(std::env::var("LARP_DETAIL_ADAPTIVE_RANGE").ok().as_deref());
    let card_share = card_share_of(std::env::var("LARP_DETAIL_ADAPTIVE_CARD").ok().as_deref());
    let up = up_of(std::env::var("LARP_DETAIL_ADAPTIVE_UP").ok().as_deref());
    let governor = Governor::new(asked.unwrap_or(1.0), range, card_share, up);
    let scale = governor.scale();
    tracing::info!(
        from = format_args!("{scale:.2}"),
        least = format_args!("{:.2}", governor.least),
        most = format_args!("{:.2}", governor.most),
        card_percent = format_args!("{:.0}", governor.card_share * 100.0),
        up = format_args!("{:.2}", governor.up),
        "world detail: held to the card's load (LARP_DETAIL_ADAPTIVE, every half second): the title's world LOD scale \
         moves so that the card's time for a frame stays near that share of the cap's interval"
    );
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.said = scale;
    state.governor = Some(governor);
    SCALE.store(scale.to_bits(), Relaxed);
    Some(scale)
}

/// The card's time for a frame over a step: `elapsed_ms` of it, of which
/// the card had nothing of ours to run for the difference of `idle_us`
/// (the card's idle time at the step's start and at its end; `None` where
/// either is not counted), over `frames` frames.
fn card_time(idle_us: Option<(u64, u64)>, elapsed_ms: f32, frames: u32) -> Option<f32> {
    let (from, to) = idle_us?;
    if to < from || frames == 0 || !(elapsed_ms > 0.0) {
        return None;
    }
    let busy = (1.0 - (to - from) as f32 / 1000.0 / elapsed_ms).clamp(0.0, 1.0);
    Some(busy * elapsed_ms / frames as f32)
}

/// A blocking wait for the flip event is about to sleep `slack` (nothing
/// when `late`), under a cap whose interval is `cap`, the clock `stretched`
/// over it or not: the frame's own time is the time since the wait before
/// less that wait's sleep. Every half second of these the scale is judged
/// anew.
pub(crate) fn flip_wait(slack: Duration, late: bool, cap: Duration, stretched: bool) {
    if !on() {
        return;
    }
    let now = Instant::now();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let slept_ms = std::mem::replace(&mut state.slept_ms, slack.as_secs_f32() * 1000.0);
    let period_ms = state
        .last
        .replace(now)
        .map(|last| now.duration_since(last).as_secs_f32() * 1000.0);
    let counted = period_ms.is_some_and(|ms| ms > 0.0 && ms <= LONGEST_COUNTED_MS);
    if let Some(ms) = period_ms.filter(|ms| ms.is_finite()) {
        state.longest_ms = state.longest_ms.max(ms);
    }
    let Some((since, idle_then, drawn_then)) = state.since.filter(|_| counted) else {
        // The first wait, or one after a pause of another kind: the step
        // starts here.
        state.since = Some((now, crate::host::card_idle_us(), crate::draw::drawn()));
        (state.own_ms, state.frames, state.late) = (0.0, 0, 0);
        return;
    };
    state.own_ms += (period_ms.unwrap_or(0.0) - slept_ms).max(0.0);
    state.frames += 1;
    state.late += u32::from(late);
    let elapsed_ms = now.duration_since(since).as_secs_f32() * 1000.0;
    if elapsed_ms < STEP_MS {
        return;
    }
    let (own_ms, frames, late) = (state.own_ms, state.frames, state.late);
    let (idle_now, drawn_now) = (crate::host::card_idle_us(), crate::draw::drawn());
    state.since = Some((now, idle_now, drawn_now));
    (state.own_ms, state.frames, state.late) = (0.0, 0, 0);
    let card_ms = card_time(idle_then.zip(idle_now), elapsed_ms, frames);
    let draws = drawn_now.saturating_sub(drawn_then) as f32 / frames as f32;
    let interval_ms = cap.as_secs_f32() * 1000.0;
    let refused_now = crate::pager::refused_for_budget();
    let refused = refused_now.saturating_sub(std::mem::replace(&mut state.refused, refused_now));
    let sample = Sample {
        card_ms,
        own_ms: Some(own_ms / frames as f32),
        late_share: late as f32 / frames as f32,
        interval_ms,
        stretched,
        draws,
        refused: refused as f32 * STEP_MS / elapsed_ms.max(1.0),
        generated: generating(),
    };
    let Some(governor) = state.governor.as_mut() else {
        return;
    };
    let moved = governor.step(sample);
    let scale = governor.scale();
    if let Some(scale) = moved {
        SCALE.store(scale.to_bits(), Relaxed);
    }
    let counted = governor.judged().map(|_| (sample.refused, governor.kept()));
    // The quality tiers go by the same half second (`LARP_QUALITY_ADAPTIVE`).
    let look = crate::qualitytiers::Look {
        load: governor.judged(),
        scale,
        least: governor.least,
        most: governor.most,
        stretched,
        streaming_full: Governor::streaming_full(sample),
    };
    let share_ms = interval_ms * governor.card_share;
    let longest_ms = std::mem::take(&mut state.longest_ms);
    crate::qualitytiers::step(look, card_ms, share_ms, draws, longest_ms);
    // Said when it has moved by a twentieth since the last line, and no
    // more often than every two and a half seconds.
    state.quiet += 1;
    if state.quiet >= 5 && state.said > 0.0 && (scale / state.said).ln().abs() >= 0.05 {
        tracing::info!(
            from = format_args!("{:.2}", state.said),
            to = format_args!("{scale:.2}"),
            card_ms = format_args!(
                "{}",
                card_ms.map_or_else(|| "unknown".to_owned(), |ms| format!("{ms:.1}"))
            ),
            own_ms = format_args!("{:.1}", own_ms / frames as f32),
            interval_ms = format_args!("{interval_ms:.1}"),
            stretched,
            draws = format_args!("{draws:.0}"),
            "world detail: the world LOD scale moved with the card's load"
        );
        state.said = scale;
        state.quiet = 0;
    }
    // Every half minute of judged steps: what the streamed memory refused
    // and what the detail did for it, so that a run says where the two
    // lines ([`STREAM_FULL`], [`STREAM_THRASH`]) stand in it.
    if let Some(t) = counted.and_then(|(refused, kept)| state.tally.step(refused, kept)) {
        tracing::info!(
            steps = t.steps,
            refused = format_args!("{:.0}", t.refused),
            most_in_a_step = format_args!("{:.0}", t.refused_most),
            steps_full = t.full,
            steps_far_over = t.thrash,
            ups_not_taken_full = t.kept_streaming,
            ups_not_taken_wait = t.kept_wait,
            downs_far_over = t.down_thrash,
            scale = format_args!("{scale:.2}"),
            "world detail: the streamed memory's refusals in the last {} judged half seconds (full at {STREAM_FULL:.0} \
             a half second: the detail goes no higher; far over at {STREAM_THRASH:.0}, twice in a row: it comes down)",
            t.steps
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CARD_SHARE, Governor, HOLD_AFTER_DOWN, HOLD_AFTER_LATE, Kept, LEAST, MOST, STEP_MOST,
        STEP_MOST_LATE, STREAM_FULL, STREAM_THRASH, Sample, TALLY_STEPS, Tally, WARM_UP_STEPS,
        card_share_of, card_time, range_of, up_of,
    };

    /// A 30 frames a second cap.
    const CAP: f32 = 1000.0 / 30.0;

    /// A scene: the draws of a frame at the title's own detail. The card
    /// takes 16 ms and 2.8 ms more for every thousand draws, the title
    /// itself 8 ms and 1.6 ms more, and the draws go with the square root
    /// of the scale (halving the scale takes three tenths of them away).
    #[derive(Clone, Copy)]
    struct Scene {
        draws: f32,
        counted: bool,
    }

    fn scene(draws: f32) -> Scene {
        Scene {
            draws,
            counted: true,
        }
    }

    fn sample_of(s: Scene, scale: f32) -> Sample {
        let draws = s.draws * scale.sqrt();
        let card = 16.0 + 2.8 * draws / 1000.0;
        let own = 8.0 + 1.6 * draws / 1000.0;
        let late = card.max(own) > CAP;
        Sample {
            card_ms: s.counted.then_some(card),
            own_ms: Some(own),
            late_share: if late { 1.0 } else { 0.0 },
            interval_ms: CAP,
            stretched: false,
            draws,
            refused: 0.0,
            generated: false,
        }
    }

    /// `steps` half seconds of the scene: the scales taken, in order.
    fn play(g: &mut Governor, s: Scene, steps: u32) -> Vec<f32> {
        (0..steps)
            .filter_map(|_| g.step(sample_of(s, g.scale())))
            .collect()
    }

    fn card_share(g: &Governor, s: Scene) -> f32 {
        sample_of(s, g.scale()).card_ms.unwrap() / CAP
    }

    fn governor() -> Governor {
        Governor::new(1.0, (LEAST, MOST), CARD_SHARE, 1.0)
    }

    #[test]
    fn a_scene_the_card_has_room_for_leaves_the_detail_at_the_most() {
        // 4000 draws: 27.2 ms on the card, 82% of the interval.
        let mut g = governor();
        assert_eq!(play(&mut g, scene(4_000.0), 1_200), vec![]);
        assert_eq!(g.scale(), MOST);
    }

    #[test]
    fn a_heavy_scene_brings_the_detail_down_until_the_card_is_at_its_share_and_then_rests() {
        // 7500 draws: 37 ms on the card at the title's own detail.
        let mut g = governor();
        let taken = play(&mut g, scene(7_500.0), 40);
        assert!(
            !taken.is_empty() && taken.windows(2).all(|w| w[1] < w[0]),
            "{taken:?}"
        );
        assert!(taken.len() <= 10, "settled within five seconds: {taken:?}");
        let share = card_share(&g, scene(7_500.0));
        assert!((0.85..=0.93).contains(&share), "{share} at {}", g.scale());
        // And nothing moves any more.
        assert_eq!(play(&mut g, scene(7_500.0), 1_200), vec![]);
    }

    #[test]
    fn it_goes_up_as_quickly_as_it_goes_down() {
        let mut g = governor();
        // 5750 draws: 32.1 ms on the card, 7% over its share, and no frame
        // late.
        let down = play(&mut g, scene(5_750.0), 60);
        // An eighth off in a half second, as a logarithm.
        assert!((down[0] - (-STEP_MOST).exp()).abs() < 1e-4, "{down:?}");
        let low = g.scale();
        // The scene gets light: back to the most in under four seconds.
        let up = play(&mut g, scene(3_000.0), 60);
        assert!((up[0] / low - STEP_MOST.exp()).abs() < 1e-4, "{up:?}");
        assert!(up.windows(2).all(|w| w[1] > w[0]), "{up:?}");
        assert!(up.len() <= 8, "{up:?}");
        assert_eq!(g.scale(), MOST);
    }

    /// Where frames are late the way down is not held to an eighth: a
    /// scene of 12000 draws met with the detail at one and a half times
    /// the title's own is at the least in two seconds, not in five.
    #[test]
    fn frames_that_are_late_bring_the_detail_down_by_three_tenths_a_step() {
        let mut g = Governor::new(1.5, (LEAST, 1.5), CARD_SHARE, 1.0);
        let down = play(&mut g, scene(12_000.0), 60);
        assert!(
            (down[0] / 1.5 - (-STEP_MOST_LATE).exp()).abs() < 1e-4,
            "{down:?}"
        );
        assert!(down.windows(2).all(|w| w[1] < w[0]), "{down:?}");
        assert!(down.len() <= 4, "{down:?}");
        assert_eq!(g.scale(), LEAST);
    }

    /// A half second of 5000 draws with the card at `card_ms`, the title's
    /// own time at 9 ms and no frame late.
    fn at(card_ms: f32) -> Sample {
        Sample {
            card_ms: Some(card_ms),
            own_ms: Some(9.0),
            late_share: 0.0,
            interval_ms: CAP,
            stretched: false,
            draws: 5_000.0,
            refused: 0.0,
            generated: false,
        }
    }

    /// The scale goes no higher while the title's streamed memory refuses
    /// hand-outs for its budget, and comes down where it refuses them by
    /// the tens of thousands, whatever the card's load: a higher scale asks
    /// for models the pool has no room for.
    #[test]
    fn the_detail_goes_no_higher_while_the_streamed_memory_is_full_and_comes_down_where_it_is_far_over()
     {
        let mut g = Governor::new(0.75, (LEAST, 1.5), CARD_SHARE, 1.0);
        // A light scene, the card at two thirds of its share.
        let light = at(20.0);
        let full = Sample {
            refused: STREAM_FULL,
            ..light
        };
        for _ in 0..200 {
            assert_eq!(g.step(full), None);
        }
        assert!(Governor::streaming_full(full));
        assert!(!Governor::streaming_full(light));
        assert_eq!(g.kept(), Kept::Streaming);
        // Far over for one step alone (a turn of the camera): no higher,
        // and no lower.
        let thrash = Sample {
            refused: STREAM_THRASH,
            ..light
        };
        assert_eq!(g.step(thrash), None);
        assert_eq!(g.step(full), None);
        assert_eq!(g.step(thrash), None);
        // Far over twice in a row: an eighth down a step, to the least.
        let first = g.step(thrash).expect("it comes down");
        assert!((first / 0.75 - (-STEP_MOST).exp()).abs() < 1e-4, "{first}");
        assert_eq!(g.kept(), Kept::Thrash);
        for _ in 0..40 {
            let _ = g.step(thrash);
        }
        assert_eq!(g.scale(), LEAST);
        // With the card at its share too (nothing would move by the load).
        let mut g = Governor::new(0.75, (LEAST, 1.5), CARD_SHARE, 1.0);
        let at_share = Sample {
            refused: STREAM_THRASH,
            ..at(CAP * CARD_SHARE)
        };
        assert_eq!(g.step(at_share), None);
        assert!(g.step(at_share).is_some_and(|scale| scale < 0.75));
        // No refusals: up, once the wait after a way down is over. A count
        // that is no number is none.
        assert_eq!(g.step(light), None);
        assert_eq!(g.kept(), Kept::Wait);
        for _ in 1..HOLD_AFTER_LATE {
            let _ = g.step(light);
        }
        let none = Sample {
            refused: f32::NAN,
            ..light
        };
        assert!(g.step(none).is_some_and(|scale| scale > g.least));
        assert_eq!(g.kept(), Kept::No);
    }

    /// The log's count: every sixty judged steps, what the streamed memory
    /// refused in them and what the detail did for it.
    #[test]
    fn the_refusals_are_counted_for_the_log_every_half_minute_of_judged_steps() {
        let mut t = Tally::default();
        for _ in 0..TALLY_STEPS - 3 {
            assert_eq!(t.step(1_000.0, Kept::No), None);
        }
        assert_eq!(t.step(STREAM_FULL, Kept::Streaming), None);
        assert_eq!(t.step(f32::NAN, Kept::Wait), None);
        let said = t
            .step(STREAM_THRASH * 2.0, Kept::Thrash)
            .expect("the count");
        assert_eq!(said.steps, TALLY_STEPS);
        let all = f64::from(TALLY_STEPS - 3) * 1_000.0
            + f64::from(STREAM_FULL)
            + f64::from(STREAM_THRASH) * 2.0;
        assert!((said.refused - all).abs() < 1.0, "{}", said.refused);
        assert_eq!(said.refused_most, STREAM_THRASH * 2.0);
        assert_eq!((said.full, said.thrash), (2, 1));
        assert_eq!(
            (said.kept_streaming, said.kept_wait, said.down_thrash),
            (1, 1, 1)
        );
        // And the next count starts over.
        assert_eq!(t, Tally::default());
    }

    /// After a step down the scale waits before it goes up again, longer
    /// where late frames took it down: in one run it went from 0.45 to 1.40
    /// and back to 0.67 within five seconds, again and again.
    #[test]
    fn after_a_step_down_the_detail_waits_before_it_goes_up_again() {
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        // 5% over its share: a step down by the load.
        assert!(
            g.step(at(CAP * CARD_SHARE * 1.05))
                .is_some_and(|scale| scale < 1.0)
        );
        let low = g.scale();
        // The scene gets light at once: nothing for three seconds, then up.
        let light = at(20.0);
        for step in 1..HOLD_AFTER_DOWN {
            assert_eq!(g.step(light), None, "step {step}");
        }
        assert!(g.step(light).is_some_and(|scale| scale > low));
        // Late frames: five seconds.
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        let late = Sample {
            late_share: 1.0,
            ..at(CAP * 1.2)
        };
        assert!(g.step(late).is_some_and(|scale| scale < 1.0));
        let low = g.scale();
        for step in 1..HOLD_AFTER_LATE {
            assert_eq!(g.step(light), None, "step {step}");
        }
        assert!(g.step(light).is_some_and(|scale| scale > low));
        // The way down is not waited for.
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        let over = at(CAP * CARD_SHARE * 1.05);
        let first = g.step(over).expect("down");
        assert!(g.step(over).is_some_and(|scale| scale < first));
    }

    /// Under frame generation the title's present shows the pictures that
    /// still wait, so its own time is not its work: 45 ms of it with the
    /// card at two thirds of its share is no load.
    #[test]
    fn under_frame_generation_the_titles_own_time_is_not_counted_as_load() {
        let waiting = Sample {
            own_ms: Some(45.0),
            ..at(20.0)
        };
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        assert!(g.step(waiting).is_some_and(|scale| scale < 1.0));
        assert!(g.judged().is_some_and(|load| load > 1.4));
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        let generated = Sample {
            generated: true,
            ..waiting
        };
        assert!(g.step(generated).is_some_and(|scale| scale > 1.0));
        assert!(g.judged().is_some_and(|load| load < 0.7));
        // Frames that are late still count, by the card's time or by none.
        let late = Sample {
            late_share: 1.0,
            ..generated
        };
        let mut g = Governor::new(1.0, (LEAST, 1.5), CARD_SHARE, 1.0);
        let taken = g.step(late).expect("it moves");
        // An eighth, not three tenths: the card itself is not over.
        assert!((taken - (-STEP_MOST).exp()).abs() < 1e-4, "{taken}");
    }

    #[test]
    fn the_way_up_can_be_made_slower_than_the_way_down() {
        let mut g = Governor::new(1.0, (LEAST, MOST), CARD_SHARE, 0.25);
        play(&mut g, scene(9_000.0), 60);
        let low = g.scale();
        let up = play(&mut g, scene(3_000.0), 200);
        assert!(
            (up[0] / low - (STEP_MOST * 0.25).exp()).abs() < 1e-4,
            "{up:?}"
        );
        assert!(up.len() >= 20, "{up:?}");
        assert_eq!(g.scale(), MOST);
    }

    #[test]
    fn a_scene_too_heavy_for_the_range_rests_at_the_least() {
        let mut g = governor();
        play(&mut g, scene(20_000.0), 60);
        assert_eq!(g.scale(), LEAST);
        assert_eq!(play(&mut g, scene(20_000.0), 1_200), vec![]);
    }

    #[test]
    fn a_wider_range_fills_the_card_in_a_light_scene() {
        // 3000 draws: 24.4 ms at the title's own detail, 73% of the interval.
        let mut g = Governor::new(1.0, (0.4, 2.5), CARD_SHARE, 1.0);
        play(&mut g, scene(3_000.0), 60);
        let share = card_share(&g, scene(3_000.0));
        assert!((0.84..=0.93).contains(&share), "{share} at {}", g.scale());
        assert!(g.scale() > 1.5, "{}", g.scale());
    }

    #[test]
    fn a_load_at_the_edge_of_its_share_does_not_move_the_detail_back_and_forth() {
        // The card's time wanders by 4% around its share from one half
        // second to the next: nothing moves.
        let mut g = Governor::new(0.7, (LEAST, MOST), CARD_SHARE, 1.0);
        let around = |k: u32| Sample {
            card_ms: Some(CAP * CARD_SHARE * if k % 2 == 0 { 1.025 } else { 0.96 }),
            own_ms: Some(9.0),
            late_share: 0.0,
            interval_ms: CAP,
            stretched: false,
            draws: 5_000.0,
            refused: 0.0,
            generated: false,
        };
        for k in 0..600 {
            assert_eq!(g.step(around(k)), None, "step {k}");
        }
    }

    #[test]
    fn a_load_that_follows_the_detail_a_step_late_is_still_brought_to_rest() {
        // The world streams in: what a scale costs shows a half second
        // after it is taken.
        let mut g = governor();
        let s = scene(7_500.0);
        let mut before = g.scale();
        let mut moves = Vec::new();
        for _ in 0..240 {
            let held = g.scale();
            if let Some(scale) = g.step(sample_of(s, before)) {
                moves.push(scale);
            }
            before = held;
        }
        let turns = moves
            .windows(3)
            .filter(|w| (w[1] - w[0]) * (w[2] - w[1]) < 0.0)
            .count();
        assert!(turns <= 2, "{turns} turns: {moves:?}");
        assert!(moves.len() <= 14, "{moves:?}");
        let share = card_share(&g, s);
        assert!((0.84..=0.94).contains(&share), "{share} at {}", g.scale());
    }

    #[test]
    fn while_the_clock_is_stretched_the_card_is_held_a_little_under_its_share() {
        // 29.5 ms on the card: within its share of the cap's interval, and
        // more than the clock asks for to go back to the cap.
        let mut g = Governor::new(0.7, (LEAST, MOST), CARD_SHARE, 1.0);
        let sample = |stretched| Sample {
            card_ms: Some(29.5),
            own_ms: Some(9.0),
            late_share: 0.0,
            interval_ms: CAP,
            stretched,
            draws: 5_000.0,
            refused: 0.0,
            generated: false,
        };
        assert_eq!(g.step(sample(false)), None);
        let taken = g.step(sample(true)).expect("it moves");
        assert!(taken < 0.7, "{taken}");
    }

    #[test]
    fn the_titles_own_time_counts_as_the_cards_does() {
        // The title's own frames take the interval before the card does.
        let slow_title = |scale: f32| {
            let draws = 6_000.0 * scale.sqrt();
            Sample {
                card_ms: Some(10.0 + draws / 1000.0),
                own_ms: Some(6.0 * draws / 1000.0),
                late_share: if 6.0 * draws / 1000.0 > CAP { 1.0 } else { 0.0 },
                interval_ms: CAP,
                stretched: false,
                draws,
                refused: 0.0,
                generated: false,
            }
        };
        let mut g = governor();
        for _ in 0..120 {
            g.step(slow_title(g.scale()));
        }
        let own = slow_title(g.scale()).own_ms.unwrap() / CAP;
        assert!((0.85..=0.95).contains(&own), "{own} at {}", g.scale());
    }

    #[test]
    fn frames_that_miss_the_interval_count_as_over_it_whatever_the_times_say() {
        let mut g = governor();
        let late = Sample {
            card_ms: Some(20.0),
            own_ms: Some(10.0),
            late_share: 0.5,
            interval_ms: CAP,
            stretched: false,
            draws: 5_000.0,
            refused: 0.0,
            generated: false,
        };
        let taken = g.step(late).expect("it moves");
        assert!(taken < 1.0 && taken > 0.85, "{taken}");
    }

    #[test]
    fn menus_loads_and_the_first_seconds_of_the_world_are_not_judged() {
        let mut g = governor();
        let load = Sample {
            card_ms: Some(60.0),
            own_ms: Some(80.0),
            late_share: 1.0,
            interval_ms: CAP,
            stretched: false,
            draws: 200.0,
            refused: 0.0,
            generated: false,
        };
        for _ in 0..240 {
            assert_eq!(g.step(load), None);
        }
        // The world comes back heavy: nothing for the warm-up, then down.
        let taken = play(&mut g, scene(9_000.0), WARM_UP_STEPS);
        assert_eq!(taken, vec![]);
        assert!(g.step(sample_of(scene(9_000.0), g.scale())).is_some());
    }

    #[test]
    fn nothing_moves_while_the_cards_time_is_not_counted() {
        let mut g = governor();
        let blind = Scene {
            draws: 9_000.0,
            counted: false,
        };
        assert_eq!(play(&mut g, blind, 1_200), vec![]);
        assert_eq!(g.scale(), 1.0);
    }

    #[test]
    fn a_scene_that_changes_is_followed_without_swinging() {
        let mut g = governor();
        let mut scales = Vec::new();
        for minute in 0..10 {
            let s = if minute % 2 == 0 {
                scene(7_500.0)
            } else {
                scene(5_500.0)
            };
            for _ in 0..120 {
                g.step(sample_of(s, g.scale()));
                scales.push(g.scale());
            }
            // By the end of each minute the card is near its share or the
            // detail at the most.
            let share = card_share(&g, s);
            assert!(
                (0.84..=0.93).contains(&share) || g.scale() == MOST,
                "minute {minute}: {share} at {}",
                g.scale()
            );
        }
        // It turns only where the scene does: once a minute.
        let turns = scales
            .windows(3)
            .filter(|w| (w[1] - w[0]) * (w[2] - w[1]) < 0.0)
            .count();
        assert!(turns <= 10, "{turns} turns");
    }

    #[test]
    fn the_cards_time_of_a_step_is_its_busy_share_of_the_frame_time() {
        // Half a second, 100 ms of it idle, fifteen frames: 80% of 33.3 ms.
        let ms = card_time(Some((1_000_000, 1_100_000)), 500.0, 15).unwrap();
        assert!((ms - 0.8 * 500.0 / 15.0).abs() < 1e-3, "{ms}");
        // Never idle, and idle throughout.
        assert!((card_time(Some((5, 5)), 500.0, 15).unwrap() - 500.0 / 15.0).abs() < 1e-3);
        assert_eq!(card_time(Some((0, 900_000)), 500.0, 15), Some(0.0));
        // Not counted, counted backwards, no frame, no time.
        assert_eq!(card_time(None, 500.0, 15), None);
        assert_eq!(card_time(Some((10, 5)), 500.0, 15), None);
        assert_eq!(card_time(Some((0, 10)), 500.0, 0), None);
        assert_eq!(card_time(Some((0, 10)), 0.0, 15), None);
        assert_eq!(card_time(Some((0, 10)), f32::NAN, 15), None);
    }

    #[test]
    fn values_that_are_no_time_change_nothing_and_the_range_is_kept() {
        let mut g = governor();
        for bad in [f32::NAN, f32::INFINITY, -1.0] {
            let s = Sample {
                card_ms: Some(bad),
                own_ms: Some(bad),
                late_share: bad,
                interval_ms: CAP,
                stretched: false,
                draws: 5_000.0,
                refused: 0.0,
                generated: false,
            };
            assert_eq!(g.step(s), None);
            let s = Sample {
                card_ms: Some(40.0),
                own_ms: None,
                late_share: 0.0,
                interval_ms: bad,
                stretched: false,
                draws: 5_000.0,
                refused: 0.0,
                generated: false,
            };
            assert_eq!(g.step(s), None);
        }
        assert_eq!(g.scale(), 1.0);
        // A range and a start that make no sense are brought to ones that do.
        let g = Governor::new(f32::NAN, (f32::NAN, f32::NAN), f32::NAN, f32::NAN);
        assert!(g.scale() >= LEAST && g.scale() <= MOST);
        let g = Governor::new(9.0, (0.01, 99.0), 5.0, 9.0);
        assert_eq!(g.scale(), 4.0);
    }

    #[test]
    fn the_range_the_share_and_the_way_up_are_read_from_their_words() {
        assert_eq!(range_of(None), (LEAST, MOST));
        assert_eq!(range_of(Some("0.5-1.5")), (0.5, 1.5));
        assert_eq!(range_of(Some(" 0.3 - 2 ")), (0.3, 2.0));
        assert_eq!(range_of(Some("0.1-9")), (0.25, 4.0));
        for bad in ["", "1", "2-1", "a-b", "0-1", "-1-2"] {
            assert_eq!(range_of(Some(bad)), (LEAST, MOST), "{bad:?}");
        }
        assert_eq!(card_share_of(None), CARD_SHARE);
        assert_eq!(card_share_of(Some("85")), 0.85);
        assert_eq!(card_share_of(Some(" 92% ")), 0.92);
        for bad in ["", "abc", "10", "100", "nan"] {
            assert_eq!(card_share_of(Some(bad)), CARD_SHARE, "{bad:?}");
        }
        assert_eq!(up_of(None), 1.0);
        assert_eq!(up_of(Some("0.3")), 0.3);
        for bad in ["", "abc", "0", "2", "nan"] {
            assert_eq!(up_of(Some(bad)), 1.0, "{bad:?}");
        }
    }
}
