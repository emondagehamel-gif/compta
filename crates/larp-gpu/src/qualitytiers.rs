//! Quality tiers around the world's detail: `LARP_QUALITY_ADAPTIVE=1`, with
//! `LARP_DETAIL_ADAPTIVE=1`. Off unless set. PROTOTYPE: unit-tested; the
//! first build of it ran in the game once without taking a tier.
//!
//! [`crate::detailgov`] moves the title's world LOD scale so that the card's
//! time for a frame stays near its share of the cap's interval. The scale
//! has a range, and two things were asked for by the player whose runs that
//! module's comment tells of, for where it is at an end of it:
//!
//! - where a scene is light, the scale reaches its most and the card is
//!   still idle part of the time: that the rest of the picture's quality
//!   goes up there too, and comes back down as the scene gets heavy;
//! - where a scene is heavy, the scale reaches its least and the frames
//!   still do not fit the interval (in one run the card took 36 to 42 ms a
//!   frame there, under a 30 frames a second cap): that the cap's rate is
//!   kept all the same.
//!
//! The rest of the picture is options of the title's settings block that
//! take effect while it runs (`larp_game::settings::When::Now`), in tiers
//! the settings read (`larp_hle::settings`, `LARP_QUALITY_ADAPTIVE_TIERS`
//! and `LARP_QUALITY_ADAPTIVE_ECONOMY`): tier 0 is what the settings file
//! asks for, each tier above it gives some options a better value, each
//! tier under it a cheaper one. This module decides the tier alone
//! ([`tier`]); `larp-hle` hands a tier's values to the title's settings
//! manager the way a change in the F10 menu goes.
//!
//! A tier is a step and the title is handed a settings block for it, so the
//! tier is the slow hand and the scale the quick one, and a tier moves only
//! where the scale has run out:
//!
//! - up over 0 after the scale has rested at its most with room on the card
//!   for seconds; back down once the scale has had to come well under its
//!   most, all at once where the frames stop fitting the interval, the
//!   scale nears its least or the steady interval ([`crate::steadycap`])
//!   has stretched the clock;
//! - down under 0 where the scale is at its least and the card still over
//!   its share, once the world's first seconds are behind (in its second
//!   run every tier was taken while the world still streamed in, and kept
//!   for the rest of it): a tier after a second of it, at once where frames
//!   are late, two where it is far over; back up once the scale has come far
//!   enough off its least for what the tier saved, and kept there for
//!   seconds, several at once where the card has room for all they saved.
//!
//! A tier up that is taken back within seconds waits twice as long the next
//! time, and what a tier was seen to cost or save is what must be there to
//! spare before it is taken again. No tier goes up while the title's
//! streamed memory is full (`crate::pager`): what a better value asks to
//! be streamed in has no room there.
//!
//! None of these options is tested on this host by the project (its menu
//! lists them as untested), so every change says what it found: the card's
//! time for a frame before and after, the draws, and the longest frame
//! around it.
//!
//! [`Tiers`] and [`Watch`] are the decision and the measure alone, with no
//! clock and no globals.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Tiers there can be at most above the settings' own values, and under
/// them.
pub const TIERS_MOST: usize = 8;

/// The scale is at its most when within this of it (the log of their
/// ratio).
const AT_MOST: f32 = 0.02;
/// Room on the card asked for before a tier up over 0, as a part of its
/// share: the load no higher than 1 less this...
const ROOM: f32 = 0.10;
/// ...and no less than this many times what the tier was seen to cost, up
/// to [`ROOM_MOST`].
const COST_MARGIN: f32 = 1.25;
const ROOM_MOST: f32 = 0.45;
/// Half seconds of that before a tier up (6 s), doubled, up to
/// [`UP_AFTER_MOST`] (4 minutes), each time a tier up is taken back within
/// [`FAILED_WITHIN`] (20 s), and halved again once one has held longer.
const UP_AFTER: u32 = 12;
const UP_AFTER_MOST: u32 = 480;
const FAILED_WITHIN: u32 = 40;
/// A tier up that is taken back within [`FAILED_WITHIN`] is taken to cost
/// this many times what it was thought to, and a tier not seen yet this
/// much of the card's share.
const FAILED_COST: f32 = 1.5;
const COST_UNSEEN: f32 = ROOM / COST_MARGIN;
/// After a tier up nothing is judged for this many half seconds (4 s): the
/// title takes the values, streams what they ask for, and the scale answers.
/// After a tier down to 0 or over it, for [`SETTLE_DOWN`]; after one under
/// 0, for [`SETTLE_ECONOMY`] (3 s: what it saved is measured in them).
const SETTLE_UP: u32 = 8;
const SETTLE_DOWN: u32 = 2;
const SETTLE_ECONOMY: u32 = SKIP_STEPS + AFTER_STEPS;
/// A tier over 0 comes down once the scale has been under this part of its
/// most for [`DOWN_AFTER`] half seconds; all of them where it is under
/// [`ALL_DOWN`] of its most or within [`NEAR_LEAST`] of its least.
const DOWN_UNDER: f32 = 0.75;
const DOWN_AFTER: u32 = 2;
const ALL_DOWN: f32 = 0.6;
const NEAR_LEAST: f32 = 1.05;
/// All tiers over 0 come down too where the load is this or more outside
/// the seconds after a change: the frames no longer fit the interval (what
/// [`crate::detailgov`] counts late frames as), and what the tiers add is
/// the first thing to give back.
const OVER: f32 = 1.08;
/// With the scale within [`NEAR_LEAST`] of its least, a tier under 0 is
/// taken where the load has been this or more for [`ECONOMY_AFTER`] half
/// seconds (the card over its share by more than the detail's dead band,
/// and nothing left of the detail to answer with), at once where it is
/// [`OVER`]; two of them at [`ECONOMY_TWO`]. None before the world has been
/// judged for [`ECONOMY_SETTLED`] half seconds in a row (10 s, after the
/// 5 the detail leaves out itself): what it streams in at first is a load
/// that goes by itself.
const ECONOMY_OVER: f32 = 1.06;
const ECONOMY_AFTER: u32 = 2;
const ECONOMY_TWO: f32 = 1.12;
const ECONOMY_SETTLED: u32 = 20;
/// A tier under 0 is given back where the load is no more than this (the
/// detail's dead band) and the scale at least its least times
/// `exp(RELEASE_GAIN * saved)`, `saved` being what the tier was seen to
/// save as a part of the card's share, and no less than [`RELEASE_LEAST`]
/// times its least: the scale must have come far enough off its least to
/// take back, by going down again, what the tier gives up. The gain is one
/// and a half over the fifth of itself by which the card's time was seen
/// to follow the scale at most.
const RELEASE_LOAD: f32 = 1.03;
const RELEASE_GAIN: f32 = 6.0;
const RELEASE_LEAST: f32 = 1.4;

/// What a half second looked like, as [`crate::detailgov`] judged it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    /// The card's time for a frame over its share of the interval (the
    /// title's own time and late frames counted as the detail counts them);
    /// `None` where nothing was judged (a menu, a load, the world's first
    /// seconds, the card's time not counted).
    pub(crate) load: Option<f32>,
    /// The world LOD scale after the half second, and its range.
    pub(crate) scale: f32,
    pub(crate) least: f32,
    pub(crate) most: f32,
    /// The steady interval has the clock stretched.
    pub(crate) stretched: bool,
    /// The title's streamed memory refused hand-outs for its budget in the
    /// half second ([`crate::detailgov`]'s count).
    pub(crate) streaming_full: bool,
}

/// Why a tier was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Room,
    DetailLow,
    DetailNearLeast,
    ClockStretched,
    FramesLate,
    CardOver,
    DetailRose,
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::Room => "the detail rested at its most with room on the card",
            Why::DetailLow => "the detail came well under its most",
            Why::DetailNearLeast => "the detail came far under its most",
            Why::ClockStretched => "the steady interval stretched the clock",
            Why::FramesLate => "the frames stopped fitting the interval",
            Why::CardOver => "the detail is at its least and the card still over its share",
            Why::DetailRose => "the detail came far enough off its least and stayed there",
        }
    }
}

/// Where the step between tier `lower` and the one over it is kept
/// ([`Tiers::cost`]).
fn edge(lower: i32) -> Option<usize> {
    usize::try_from(lower + TIERS_MOST as i32)
        .ok()
        .filter(|at| *at < 2 * TIERS_MOST)
}

/// The decision: which tier the settings should be at.
#[derive(Clone, Debug)]
pub(crate) struct Tiers {
    tier: i32,
    /// The highest tier and how many there are under 0.
    top: i32,
    bottom: i32,
    /// Half seconds in a row with room for a tier up, with the scale low
    /// under a tier over 0, and with the card over at the scale's least.
    room: u32,
    low: u32,
    over: u32,
    /// Half seconds left in which nothing is judged.
    settle: u32,
    /// Half seconds asked for before a tier up.
    up_after: u32,
    /// Half seconds since the last tier up.
    since_up: u32,
    /// Half seconds judged in a row ([`ECONOMY_SETTLED`]).
    judged: u32,
    /// What the step from a tier to the one over it was seen to cost, as a
    /// part of the card's share ([`edge`]); 0 where nothing was seen yet.
    cost: [f32; 2 * TIERS_MOST],
}

impl Tiers {
    /// `top` tiers over the settings' own values and `bottom` under them.
    pub(crate) fn new(top: u32, bottom: u32) -> Self {
        Self {
            tier: 0,
            top: top.min(TIERS_MOST as u32) as i32,
            bottom: bottom.min(TIERS_MOST as u32) as i32,
            room: 0,
            low: 0,
            over: 0,
            settle: 0,
            up_after: UP_AFTER,
            since_up: u32::MAX,
            judged: 0,
            cost: [0.0; 2 * TIERS_MOST],
        }
    }

    pub(crate) fn tier(&self) -> i32 {
        self.tier
    }

    /// What the step up from tier `tier` was seen to cost; 0 where it was
    /// not seen.
    fn cost_up(&self, tier: i32) -> f32 {
        edge(tier).map_or(0.0, |at| self.cost[at])
    }

    /// The room a tier up over 0 asks for, as a part of the card's share.
    fn need(&self) -> f32 {
        ROOM.max(self.cost_up(self.tier) * COST_MARGIN)
            .min(ROOM_MOST)
    }

    /// What tier `tier`, under 0, is taken to save: what it was seen to,
    /// [`COST_UNSEEN`] where it was not.
    fn saved(&self, tier: i32) -> f32 {
        match self.cost_up(tier) {
            seen if seen > 0.0 => seen,
            _ => COST_UNSEEN,
        }
    }

    /// The scale at which tier `tier`, under 0, is given back.
    fn release_at(&self, tier: i32, least: f32, most: f32) -> f32 {
        let most = most.max(least);
        (least * (RELEASE_GAIN * self.saved(tier)).exp())
            .clamp((least * RELEASE_LEAST).min(most), most)
    }

    /// Whether the scale is far enough off its least for tier `tier`, under
    /// 0, to be given back.
    fn risen(&self, tier: i32, l: Look) -> bool {
        l.scale >= self.release_at(tier, l.least, l.most) * 0.999
    }

    /// One half second: the tier to take, and why, when it changes.
    pub(crate) fn step(&mut self, l: Look) -> Option<(i32, Why)> {
        self.since_up = self.since_up.saturating_add(1);
        let ranged = l.scale.is_finite()
            && l.least.is_finite()
            && l.most.is_finite()
            && l.scale > 0.0
            && l.least > 0.0
            && l.most > 0.0;
        let Some(load) = l.load.filter(|load| load.is_finite() && ranged) else {
            (self.room, self.low, self.over, self.judged) = (0, 0, 0, 0);
            return None;
        };
        self.judged = self.judged.saturating_add(1);
        let near_least = l.scale <= l.least * NEAR_LEAST;
        if self.tier > 0 {
            let all = if l.stretched {
                Some(Why::ClockStretched)
            } else if near_least || l.scale < l.most * ALL_DOWN {
                Some(Why::DetailNearLeast)
            } else {
                None
            };
            if let Some(why) = all {
                return Some((self.down_to(0, SETTLE_DOWN), why));
            }
        }
        if self.settle > 0 {
            self.settle -= 1;
            (self.room, self.low, self.over) = (0, 0, 0);
            return None;
        }
        if self.tier > 0 && load >= OVER {
            return Some((self.down_to(0, SETTLE_DOWN), Why::FramesLate));
        }
        if self.tier > 0 && l.scale < l.most * DOWN_UNDER {
            self.room = 0;
            self.low += 1;
            if self.low >= DOWN_AFTER {
                return Some((self.down_to(self.tier - 1, SETTLE_DOWN), Why::DetailLow));
            }
            return None;
        }
        self.low = 0;
        if self.tier <= 0
            && self.tier > -self.bottom
            && self.judged >= ECONOMY_SETTLED
            && near_least
            && load >= ECONOMY_OVER
        {
            self.room = 0;
            self.over += 1;
            if load >= OVER || self.over >= ECONOMY_AFTER {
                let by = if load >= ECONOMY_TWO { 2 } else { 1 };
                let to = (self.tier - by).max(-self.bottom);
                return Some((self.down_to(to, SETTLE_ECONOMY), Why::CardOver));
            }
            return None;
        }
        self.over = 0;
        let (may, why) = if self.tier < 0 {
            (
                self.risen(self.tier, l) && load <= RELEASE_LOAD,
                Why::DetailRose,
            )
        } else {
            let at_most = (l.most / l.scale).ln() <= AT_MOST;
            (
                self.tier < self.top && !near_least && at_most && load <= 1.0 - self.need(),
                Why::Room,
            )
        };
        if may && !l.stretched && !l.streaming_full {
            self.room += 1;
            if self.room >= self.up_after {
                let mut to = self.tier + 1;
                if self.tier < 0 {
                    // More than one tier under 0 where the detail has risen
                    // far enough for the next too and the card has room for
                    // what they are all taken to save.
                    let mut after = load + self.saved(self.tier);
                    while to < 0 && self.risen(to, l) && after + self.saved(to) <= 1.0 - ROOM {
                        after += self.saved(to);
                        to += 1;
                    }
                }
                self.tier = to;
                (self.room, self.settle, self.since_up) = (0, SETTLE_UP, 0);
                return Some((self.tier, why));
            }
        } else {
            self.room = 0;
        }
        None
    }

    fn down_to(&mut self, tier: i32, settle: u32) -> i32 {
        if self.since_up < FAILED_WITHIN {
            // The tier up just taken did not hold: a longer wait, and more
            // to spare, before it is taken again.
            self.up_after = (self.up_after * 2).min(UP_AFTER_MOST);
            if let Some(at) = edge(self.tier - 1) {
                self.cost[at] = (self.cost[at].max(COST_UNSEEN) * FAILED_COST).min(ROOM_MOST);
            }
        } else {
            self.up_after = (self.up_after / 2).max(UP_AFTER);
        }
        self.tier = tier;
        (self.room, self.low, self.over, self.settle) = (0, 0, 0, settle);
        tier
    }

    /// What the step between tier `lower` and the one over it was seen to
    /// cost, as a part of the card's share: half of it and half of what was
    /// thought before.
    pub(crate) fn seen(&mut self, lower: i32, cost: f32) {
        let Some(at) = edge(lower) else {
            return;
        };
        if !cost.is_finite() {
            return;
        }
        let cost = cost.clamp(0.0, ROOM_MOST);
        self.cost[at] = if self.cost[at] > 0.0 {
            0.5 * (self.cost[at] + cost)
        } else {
            cost
        };
    }
}

/// Half seconds before a change whose card time is what the change is
/// measured against, half seconds after it that are left out (the title
/// takes the values and streams), and half seconds then measured. The
/// longest frame is looked for in the first [`PAUSE_STEPS`] after it.
const BEFORE_STEPS: usize = 4;
const SKIP_STEPS: u32 = 3;
const AFTER_STEPS: u32 = 3;
const PAUSE_STEPS: u32 = 2;
/// The measure says what the tier does where the scale stayed within this
/// (the log of the ratio) and the scene was steady on both sides of the
/// change: the card's time within [`STEADY_MS`] of its mean and the draws
/// within [`STEADY_DRAWS`] of theirs, among the half seconds before it and
/// among those after it (a tier may change the draws itself, so those
/// before are not compared with those after).
const SAME_SCALE: f32 = 0.03;
const STEADY_MS: f32 = 0.10;
const STEADY_DRAWS: f32 = 0.12;

/// A half second's figures, for the measure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Figures {
    pub(crate) card_ms: f32,
    pub(crate) draws: f32,
    pub(crate) scale: f32,
    pub(crate) longest_ms: f32,
}

/// The mean of some half seconds' card times and draws, and whether each
/// stayed near its mean.
#[derive(Clone, Copy, Debug)]
struct Spread {
    n: u32,
    ms: (f32, f32, f32),
    draws: (f32, f32, f32),
}

impl Spread {
    const NONE: Self = Self {
        n: 0,
        ms: (0.0, f32::INFINITY, 0.0),
        draws: (0.0, f32::INFINITY, 0.0),
    };

    fn add(&mut self, f: Figures) {
        self.n += 1;
        self.ms = (
            self.ms.0 + f.card_ms,
            self.ms.1.min(f.card_ms),
            self.ms.2.max(f.card_ms),
        );
        self.draws = (
            self.draws.0 + f.draws,
            self.draws.1.min(f.draws),
            self.draws.2.max(f.draws),
        );
    }

    fn mean(&self) -> (f32, f32) {
        let n = self.n.max(1) as f32;
        (self.ms.0 / n, self.draws.0 / n)
    }

    fn steady(&self) -> bool {
        let (ms, draws) = self.mean();
        let within = |(_, least, most): (f32, f32, f32), mean: f32, part: f32| {
            mean > 0.0 && most - mean <= part * mean && mean - least <= part * mean
        };
        self.n >= 2 && within(self.ms, ms, STEADY_MS) && within(self.draws, draws, STEADY_DRAWS)
    }
}

/// What a change of tier was seen to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Finding {
    pub(crate) from: i32,
    pub(crate) to: i32,
    pub(crate) before: Figures,
    pub(crate) after: Figures,
    /// The detail stayed where it was and the scene was steady before the
    /// change and after it: the difference is the tier's.
    pub(crate) clean: bool,
    /// Half seconds measured after the change (fewer than asked for where
    /// another change cut it short).
    pub(crate) measured: u32,
}

/// One change of tier being measured.
#[derive(Clone, Debug)]
pub(crate) struct Watch {
    from: i32,
    to: i32,
    before: Figures,
    steady_before: bool,
    steps: u32,
    after: Spread,
    scale: f32,
    longest_ms: f32,
}

impl Watch {
    /// A change from `from` to `to`, after the half seconds of `recent`
    /// (the latest last); `None` where fewer than two are known.
    pub(crate) fn begin(from: i32, to: i32, recent: &[Figures]) -> Option<Self> {
        let recent = &recent[recent.len().saturating_sub(BEFORE_STEPS)..];
        if recent.len() < 2 {
            return None;
        }
        let mut spread = Spread::NONE;
        for f in recent {
            spread.add(*f);
        }
        let (card_ms, draws) = spread.mean();
        let before = Figures {
            card_ms,
            draws,
            scale: recent.last()?.scale,
            longest_ms: recent.iter().map(|f| f.longest_ms).fold(0.0, f32::max),
        };
        Some(Self {
            from,
            to,
            before,
            steady_before: spread.steady(),
            steps: 0,
            after: Spread::NONE,
            scale: before.scale,
            longest_ms: 0.0,
        })
    }

    /// One half second after the change (`figures` is `None` where the
    /// card's time was not judged; the longest frame is known all the same):
    /// the finding once it is whole.
    pub(crate) fn step(&mut self, figures: Option<Figures>, longest_ms: f32) -> Option<Finding> {
        self.steps += 1;
        if self.steps <= PAUSE_STEPS && longest_ms.is_finite() {
            self.longest_ms = self.longest_ms.max(longest_ms);
        }
        if self.steps > SKIP_STEPS
            && let Some(f) = figures
        {
            self.after.add(f);
            self.scale = f.scale;
        }
        (self.steps >= SKIP_STEPS + AFTER_STEPS).then(|| self.finding())
    }

    /// The finding as far as it got.
    pub(crate) fn finding(&self) -> Finding {
        let (card_ms, draws) = self.after.mean();
        let after = Figures {
            card_ms,
            draws,
            scale: self.scale,
            longest_ms: self.longest_ms,
        };
        let same_scale = (after.scale / self.before.scale).ln().abs() <= SAME_SCALE;
        Finding {
            from: self.from,
            to: self.to,
            before: self.before,
            after,
            clean: same_scale && self.steady_before && self.after.steady(),
            measured: self.after.n,
        }
    }
}

/// [`tier`]'s value while the tiers are off.
const OFF: i32 = i32::MIN;
static TIER: AtomicI32 = AtomicI32::new(OFF);

struct State {
    tiers: Option<Tiers>,
    recent: Vec<Figures>,
    watch: Option<Watch>,
}

static STATE: Mutex<State> = Mutex::new(State {
    tiers: None,
    recent: Vec::new(),
    watch: None,
});

/// Whether the tiers are asked for (`LARP_QUALITY_ADAPTIVE`).
pub fn asked() -> bool {
    larp_core::switch::on("LARP_QUALITY_ADAPTIVE")
}

/// The highest tier taken, for `LARP_QUALITY_ADAPTIVE_MOST`'s text: a
/// number of tiers from 0 up (0: none over the settings' own values),
/// every tier of the ladder where it is none.
fn most_of(text: Option<&str>, count: u32) -> u32 {
    text.and_then(|text| text.trim().parse::<u32>().ok())
        .map_or(count, |most| most.min(count))
        .min(TIERS_MOST as u32)
}

/// The settings' ladder has `up` tiers above the settings' own values and
/// `down` under them (`larp_hle::settings`, when it reads them, before the
/// title runs): whether the tiers are decided from here on. They are where
/// they are asked for, the world's detail is held to the card's load
/// (`LARP_DETAIL_ADAPTIVE`), whose judgment they go by, and the ladder has a
/// tier.
pub fn ladder(up: u32, down: u32) -> bool {
    if !asked() {
        return false;
    }
    if (up == 0 && down == 0) || !crate::detailgov::on() {
        tracing::warn!(
            tiers_up = up,
            tiers_down = down,
            detail_adaptive = crate::detailgov::on(),
            "quality tiers: asked for (LARP_QUALITY_ADAPTIVE) and not on: they go by the judgment of the world's \
             detail (LARP_DETAIL_ADAPTIVE=1) and need a tier to take"
        );
        return false;
    }
    let top = most_of(
        std::env::var("LARP_QUALITY_ADAPTIVE_MOST").ok().as_deref(),
        up,
    );
    let tiers = Tiers::new(top, down);
    let (top, bottom) = (tiers.top, tiers.bottom);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.tiers = Some(tiers);
    TIER.store(0, Relaxed);
    tracing::info!(
        tiers_up = top,
        tiers_down = bottom,
        "quality tiers: on (LARP_QUALITY_ADAPTIVE): the settings' tiers over their own values are taken one at a \
         time where the world's detail rests at its most with room on the card, those under them where it is at \
         its least and the card still over its share"
    );
    true
}

/// The tier the title's settings should be at: `None` while the tiers are
/// off, 0 for the settings' own values, under 0 for the cheaper ones.
pub fn tier() -> Option<i32> {
    match TIER.load(Relaxed) {
        OFF => None,
        tier => Some(tier),
    }
}

fn say(f: Finding, whole: bool) {
    tracing::info!(
        from = f.from,
        to = f.to,
        card_ms = format_args!("{:.1} -> {:.1}", f.before.card_ms, f.after.card_ms),
        draws = format_args!("{:.0} -> {:.0}", f.before.draws, f.after.draws),
        detail = format_args!("{:.2} -> {:.2}", f.before.scale, f.after.scale),
        longest_frame_ms = format_args!("{:.0} -> {:.0}", f.before.longest_ms, f.after.longest_ms),
        half_seconds = f.measured,
        whole,
        clean = f.clean,
        "quality tiers: what the change of tier did (clean: the detail stayed where it was and the scene was \
         steady before and after, so the difference is the tier's)"
    );
}

/// What a finding says the step between two tiers next to each other
/// costs, as a part of the card's share of `share_ms`: the lower of the
/// two, and the card's time at the higher less that at the lower. `None`
/// where the finding is not clean or spans more than one step.
fn cost_of(f: Finding, share_ms: f32) -> Option<(i32, f32)> {
    if !f.clean || (f.to - f.from).abs() != 1 || !(share_ms > 0.0) {
        return None;
    }
    let (lower_ms, higher_ms) = if f.to > f.from {
        (f.before.card_ms, f.after.card_ms)
    } else {
        (f.after.card_ms, f.before.card_ms)
    };
    Some((f.from.min(f.to), (higher_ms - lower_ms) / share_ms))
}

/// One half second of the world's detail ([`crate::detailgov`]'s step):
/// `card_ms` and `draws` are its figures, `share_ms` the card's share of the
/// interval in ms, `longest_ms` the longest time between two of the title's
/// waits in it.
pub(crate) fn step(look: Look, card_ms: Option<f32>, share_ms: f32, draws: f32, longest_ms: f32) {
    if TIER.load(Relaxed) == OFF {
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let State {
        tiers: Some(tiers),
        recent,
        watch,
    } = &mut *state
    else {
        return;
    };
    let figures = card_ms
        .filter(|ms| ms.is_finite() && look.load.is_some())
        .map(|card_ms| Figures {
            card_ms,
            draws,
            scale: look.scale,
            longest_ms,
        });
    if let Some(w) = watch.as_mut()
        && let Some(found) = w.step(figures, longest_ms)
    {
        say(found, true);
        if let Some((lower, cost)) = cost_of(found, share_ms) {
            tiers.seen(lower, cost);
        }
        *watch = None;
    }
    let before = tiers.tier();
    if let Some((to, why)) = tiers.step(look) {
        if let Some(cut) = watch.take() {
            say(cut.finding(), false);
        }
        *watch = Watch::begin(before, to, recent);
        TIER.store(to, Relaxed);
        tracing::info!(
            from = before,
            to,
            detail = format_args!("{:.2}", look.scale),
            load = format_args!("{:.2}", look.load.unwrap_or(f32::NAN)),
            "quality tiers: tier taken: {}",
            why.text()
        );
    }
    if let Some(f) = figures {
        if recent.len() >= BEFORE_STEPS {
            recent.remove(0);
        }
        recent.push(f);
    } else {
        recent.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AFTER_STEPS, DOWN_AFTER, ECONOMY_AFTER, ECONOMY_OVER, ECONOMY_SETTLED, FAILED_WITHIN,
        Figures, Finding, Look, OVER, ROOM, SETTLE_DOWN, SETTLE_ECONOMY, SETTLE_UP, SKIP_STEPS,
        Tiers, UP_AFTER, Watch, Why, cost_of, most_of,
    };

    const LEAST: f32 = 0.4;
    const MOST: f32 = 1.5;

    fn look(load: f32, scale: f32) -> Look {
        Look {
            load: Some(load),
            scale,
            least: LEAST,
            most: MOST,
            stretched: false,
            streaming_full: false,
        }
    }

    /// Tiers with the world's first seconds behind them: ten seconds of a
    /// scene that asks for nothing.
    fn settled(top: u32, bottom: u32) -> Tiers {
        let mut t = Tiers::new(top, bottom);
        assert_eq!(play(&mut t, look(1.0, 0.7), ECONOMY_SETTLED), vec![]);
        t
    }

    /// `steps` half seconds of the same look: the tiers taken, in order.
    fn play(t: &mut Tiers, l: Look, steps: u32) -> Vec<i32> {
        (0..steps)
            .filter_map(|_| t.step(l).map(|(tier, _)| tier))
            .collect()
    }

    #[test]
    fn a_light_scene_with_the_detail_at_its_most_takes_a_tier_after_six_seconds_and_the_next_after_it_settled()
     {
        let mut t = Tiers::new(3, 0);
        let light = look(0.8, MOST);
        assert_eq!(play(&mut t, light, UP_AFTER - 1), vec![]);
        assert_eq!(t.step(light), Some((1, Why::Room)));
        // Four seconds in which nothing is judged, then six of room again.
        assert_eq!(play(&mut t, light, SETTLE_UP + UP_AFTER - 1), vec![]);
        assert_eq!(t.step(light), Some((2, Why::Room)));
        assert_eq!(
            play(&mut t, light, 200),
            vec![3],
            "no tier over the ladder's top"
        );
        assert_eq!(t.tier(), 3);
    }

    #[test]
    fn no_tier_is_taken_without_room_or_with_the_detail_under_its_most() {
        let mut t = Tiers::new(3, 4);
        // The card at 95% of its share: no room for a tier.
        assert_eq!(play(&mut t, look(0.95, MOST), 400), vec![]);
        // Room, and the detail a tenth under its most: the detail goes first.
        assert_eq!(play(&mut t, look(0.7, MOST * 0.9), 400), vec![]);
        // Room that comes and goes is no room: five seconds, a heavy half
        // second, five seconds.
        for _ in 0..20 {
            assert_eq!(play(&mut t, look(0.8, MOST), UP_AFTER - 2), vec![]);
            assert_eq!(t.step(look(1.0, MOST)), None);
        }
        assert_eq!(t.tier(), 0);
        assert_eq!(t.need(), ROOM);
    }

    #[test]
    fn a_tier_comes_down_once_the_detail_has_come_well_under_its_most() {
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        // The scene got heavier, long after the last tier up: the detail
        // came down to 70% of its most and rests there.
        let low = look(1.0, MOST * 0.7);
        assert_eq!(play(&mut t, low, DOWN_AFTER - 1), vec![]);
        assert_eq!(t.step(low), Some((2, Why::DetailLow)));
        assert_eq!(play(&mut t, low, SETTLE_DOWN + DOWN_AFTER - 1), vec![]);
        assert_eq!(t.step(low), Some((1, Why::DetailLow)));
        // Back over three quarters of its most: the tier is kept, and none
        // is taken while the detail is under its most.
        assert_eq!(play(&mut t, look(0.99, MOST * 0.8), 400), vec![]);
        assert_eq!(t.tier(), 1);
    }

    #[test]
    fn all_tiers_come_down_at_once_where_the_detail_nears_its_least_or_the_clock_is_stretched() {
        let mut t = Tiers::new(3, 0);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        assert_eq!(
            t.step(look(1.1, MOST * 0.55)),
            Some((0, Why::DetailNearLeast))
        );
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        assert_eq!(t.step(look(1.1, LEAST)), Some((0, Why::DetailNearLeast)));
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        let stretched = Look {
            stretched: true,
            ..look(0.9, MOST)
        };
        assert_eq!(t.step(stretched), Some((0, Why::ClockStretched)));
        // And none is taken while it is stretched.
        let stretched = Look {
            stretched: true,
            ..look(0.5, MOST)
        };
        assert_eq!(play(&mut t, stretched, 400), vec![]);
        // Even in the seconds after a tier up, when nothing else is judged.
        let mut t = Tiers::new(3, 0);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        assert_eq!(t.step(look(1.2, LEAST)), Some((0, Why::DetailNearLeast)));
    }

    #[test]
    fn all_tiers_come_down_where_the_frames_stop_fitting_but_not_in_the_seconds_after_a_tier_up() {
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        // Long after the last tier up, with the detail still at its most:
        // a half second whose frames were late.
        assert_eq!(t.step(look(OVER, MOST)), Some((0, Why::FramesLate)));
        // A little over its share is the detail's to answer, not the tiers'.
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        assert_eq!(play(&mut t, look(1.05, MOST), 400), vec![]);
        assert_eq!(t.tier(), 3);
        // The tier's own first seconds (the title takes the values and
        // streams): late frames there are not the scene's.
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        assert_eq!(play(&mut t, look(1.3, MOST), SETTLE_UP), vec![]);
        assert_eq!(t.step(look(1.3, MOST)), Some((0, Why::FramesLate)));
        // With no tier taken there is none to give back, and with the
        // detail at its most none under 0 to take: the detail goes first.
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(1.3, MOST), 400), vec![]);
        assert_eq!(play(&mut t, look(1.3, LEAST * 1.2), 400), vec![]);
    }

    #[test]
    fn a_tier_taken_back_within_seconds_waits_twice_as_long_and_asks_for_more_room() {
        let mut t = Tiers::new(3, 0);
        // The card at 88% of its share: room for a tier, as far as is known.
        assert_eq!(play(&mut t, look(0.88, MOST), UP_AFTER), vec![1]);
        // It did not fit: the detail came well under its most within the
        // twenty seconds.
        let low = look(1.0, MOST * 0.7);
        assert_eq!(play(&mut t, low, SETTLE_UP + DOWN_AFTER), vec![0]);
        assert!(SETTLE_UP + DOWN_AFTER < FAILED_WITHIN);
        // The same room as before is not enough now...
        assert!(t.need() > 0.14, "{}", t.need());
        assert_eq!(play(&mut t, look(0.88, MOST), 600), vec![]);
        // ...and more room is waited for twice as long.
        let light = look(0.7, MOST);
        assert_eq!(play(&mut t, light, 2 * UP_AFTER - 1), vec![]);
        assert_eq!(t.step(light), Some((1, Why::Room)));
        // One that held for longer than twenty seconds halves the wait again.
        assert_eq!(play(&mut t, look(0.95, MOST), FAILED_WITHIN), vec![]);
        assert_eq!(play(&mut t, low, DOWN_AFTER), vec![0]);
        assert_eq!(play(&mut t, light, SETTLE_DOWN + UP_AFTER - 1), vec![]);
        assert_eq!(t.step(light), Some((1, Why::Room)));
    }

    #[test]
    fn what_a_tier_was_seen_to_cost_is_the_room_it_asks_for_and_a_quarter() {
        let mut t = Tiers::new(2, 0);
        t.seen(0, 0.2);
        assert!((t.need() - 0.25).abs() < 1e-6, "{}", t.need());
        assert_eq!(play(&mut t, look(0.8, MOST), 400), vec![]);
        assert_eq!(play(&mut t, look(0.74, MOST), UP_AFTER), vec![1]);
        // The next tier up was not seen yet: the tenth.
        assert_eq!(t.need(), ROOM);
        // A second look at the first is half of each.
        t.seen(0, 0.1);
        assert!((t.cost_up(0) - 0.15).abs() < 1e-6);
        // No time, a negative cost and a tier that is none change nothing
        // or count as none.
        t.seen(0, f32::NAN);
        t.seen(9, 0.3);
        t.seen(-9, 0.3);
        assert!((t.cost_up(0) - 0.15).abs() < 1e-6);
        t.seen(1, -0.2);
        assert_eq!(t.cost_up(1), 0.0);
    }

    #[test]
    fn menus_and_loads_are_not_judged_and_keep_the_tier() {
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        let menu = Look {
            load: None,
            ..look(0.0, MOST)
        };
        assert_eq!(play(&mut t, menu, 400), vec![]);
        assert_eq!(t.tier(), 1);
        // Room before a menu is not room after it.
        let mut t = Tiers::new(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER - 1), vec![]);
        assert_eq!(t.step(menu), None);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER - 1), vec![]);
        assert_eq!(t.step(look(0.7, MOST)), Some((1, Why::Room)));
        // Values that are no number change nothing.
        for bad in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            let l = Look {
                scale: bad,
                ..look(0.7, MOST)
            };
            assert_eq!(play(&mut t, l, 50), vec![], "{bad}");
        }
        assert_eq!(t.tier(), 1);
        // A half second over at the detail's least is no second of it.
        let mut t = settled(3, 4);
        assert_eq!(t.step(look(ECONOMY_OVER, LEAST)), None);
        assert_eq!(t.step(look(1.0, LEAST)), None);
        assert_eq!(t.step(look(ECONOMY_OVER, LEAST)), None);
        assert_eq!(t.tier(), 0);
    }

    #[test]
    fn a_range_with_no_room_between_its_least_and_its_most_takes_no_tier_over_the_settings() {
        let mut t = Tiers::new(3, 0);
        let pinned = Look {
            load: Some(0.5),
            scale: 0.75,
            least: 0.75,
            most: 0.75,
            stretched: false,
            streaming_full: false,
        };
        assert_eq!(play(&mut t, pinned, 1_000), vec![]);
        // And a ladder with no tier takes none.
        let mut t = Tiers::new(0, 0);
        assert_eq!(play(&mut t, look(0.5, MOST), 1_000), vec![]);
        assert_eq!(play(&mut t, look(1.5, LEAST), 1_000), vec![]);
    }

    /// A scene with room for the detail at its most and not for the tier
    /// over it: the tier costs 15% of the card's share, the scene leaves
    /// 12%, and the detail comes under three quarters of its most within
    /// three seconds of a tier that does not fit.
    #[test]
    fn a_scene_between_two_tiers_does_not_go_up_and_down_for_long() {
        let mut t = Tiers::new(2, 4);
        let (mut scale, mut taken) = (MOST, Vec::new());
        for step in 0..2_400 {
            let load = 0.88 + if t.tier() > 0 { 0.15 } else { 0.0 };
            // The detail's governor: down an eighth where over, up where not.
            scale = if load > 1.0 {
                (scale * 0.88).max(LEAST)
            } else {
                (scale * 1.13).min(MOST)
            };
            if let Some((tier, _)) = t.step(look(load, scale)) {
                taken.push((step, tier));
            }
        }
        // Twenty minutes: up and back once, and no more (the room it then
        // asks for is more than the scene leaves).
        assert_eq!(taken.len(), 2, "{taken:?}");
        assert_eq!(t.tier(), 0);
    }

    #[test]
    fn the_card_over_its_share_at_the_details_least_takes_a_cheaper_tier_after_a_second() {
        let mut t = settled(3, 3);
        // 7% over its share with nothing left of the detail: a second of it.
        let over = look(1.07, LEAST);
        assert_eq!(play(&mut t, over, ECONOMY_AFTER - 1), vec![]);
        assert_eq!(t.step(over), Some((-1, Why::CardOver)));
        // Three seconds in which what it saved is measured, then the next
        // if the card is still over, down to the ladder's last.
        assert_eq!(
            play(&mut t, over, SETTLE_ECONOMY + ECONOMY_AFTER - 1),
            vec![]
        );
        assert_eq!(t.step(over), Some((-2, Why::CardOver)));
        assert_eq!(play(&mut t, over, 400), vec![-3]);
        assert_eq!(t.tier(), -3);
        // Within the detail's dead band of its share: none.
        let mut t = settled(3, 3);
        assert_eq!(play(&mut t, look(1.04, LEAST), 400), vec![]);
        // Over, and the detail not at its least yet: the detail goes first.
        assert_eq!(play(&mut t, look(1.2, LEAST * 1.1), 400), vec![]);
        // A second of it that is not in a row is no second.
        for _ in 0..50 {
            assert_eq!(t.step(over), None);
            assert_eq!(t.step(look(1.0, LEAST)), None);
        }
        assert_eq!(t.tier(), 0);
    }

    /// The world's first seconds are not judged for a cheaper tier: what it
    /// streams in then is a load that goes by itself (in one run every tier
    /// was taken five seconds after the world came, and kept for the rest
    /// of the run).
    #[test]
    fn no_cheaper_tier_is_taken_in_the_worlds_first_ten_seconds() {
        let mut t = Tiers::new(3, 4);
        let entry = look(1.4, LEAST);
        assert_eq!(play(&mut t, entry, ECONOMY_SETTLED - 1), vec![]);
        // Still as heavy after them: then it is the scene.
        assert_eq!(t.step(entry), Some((-2, Why::CardOver)));
        // A menu or a load starts them anew.
        let mut t = settled(3, 4);
        let menu = Look {
            load: None,
            ..look(0.0, LEAST)
        };
        assert_eq!(t.step(menu), None);
        assert_eq!(play(&mut t, entry, ECONOMY_SETTLED - 1), vec![]);
        assert_eq!(t.step(entry), Some((-2, Why::CardOver)));
        // A tier taken before the menu is kept through it.
        assert_eq!(play(&mut t, menu, 50), vec![]);
        assert_eq!(t.tier(), -2);
    }

    #[test]
    fn late_frames_at_the_details_least_take_a_cheaper_tier_at_once_and_a_card_far_over_two() {
        let mut t = settled(3, 4);
        assert_eq!(t.step(look(OVER, LEAST)), Some((-1, Why::CardOver)));
        // A card 15% over its share, or 30%: two tiers at once, and two
        // more once what they saved was seen not to be enough.
        for load in [1.15, 1.3] {
            let mut t = settled(3, 4);
            assert_eq!(t.step(look(load, LEAST)), Some((-2, Why::CardOver)));
            assert_eq!(play(&mut t, look(load, LEAST), SETTLE_ECONOMY), vec![]);
            assert_eq!(t.step(look(load, LEAST)), Some((-4, Why::CardOver)));
            assert_eq!(
                play(&mut t, look(load, LEAST), 400),
                vec![],
                "none under the last"
            );
        }
        // From a tier over the settings' own: those first, then the cheaper.
        let mut t = settled(3, 4);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        assert_eq!(t.step(look(1.3, MOST)), Some((0, Why::FramesLate)));
        assert_eq!(play(&mut t, look(1.3, LEAST), SETTLE_DOWN), vec![]);
        assert_eq!(t.step(look(1.3, LEAST)), Some((-2, Why::CardOver)));
    }

    /// Every cheaper tier of a ladder of four taken: two, and two more
    /// three seconds later.
    fn at_the_bottom() -> Tiers {
        let mut t = settled(3, 4);
        assert_eq!(
            play(&mut t, look(1.3, LEAST), SETTLE_ECONOMY + 2),
            vec![-2, -4]
        );
        t
    }

    #[test]
    fn a_cheaper_tier_is_given_back_once_the_detail_has_come_off_its_least_and_stayed() {
        let mut t = settled(3, 2);
        assert_eq!(play(&mut t, look(1.1, LEAST), 1), vec![-1]);
        // The scene got lighter: the card at its share, the detail at half
        // as much again as its least. Not far enough for a tier not seen
        // (0.4 * exp(6 * 0.08) = 0.65).
        assert!(
            (t.release_at(-1, LEAST, MOST) - 0.646).abs() < 0.002,
            "{}",
            t.release_at(-1, LEAST, MOST)
        );
        assert_eq!(play(&mut t, look(1.0, LEAST * 1.5), 400), vec![]);
        // At 0.7: after the three seconds of the measure and six more.
        let risen = look(1.0, 0.7);
        assert_eq!(play(&mut t, risen, UP_AFTER - 1), vec![]);
        assert_eq!(t.step(risen), Some((0, Why::DetailRose)));
        // Not while the card is over its share, however far the detail is.
        let mut t = settled(3, 2);
        assert_eq!(play(&mut t, look(1.1, LEAST), 1), vec![-1]);
        assert_eq!(play(&mut t, look(1.04, MOST), 400), vec![]);
        // Tier by tier, each after its seconds.
        let mut t = settled(3, 2);
        assert_eq!(play(&mut t, look(1.3, LEAST), 1), vec![-2]);
        assert_eq!(play(&mut t, look(0.9, 0.7), 200), vec![-1, 0]);
        // And from 0 up only with the detail at its most.
        assert_eq!(play(&mut t, look(0.7, 0.7), 400), vec![]);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
    }

    #[test]
    fn several_cheaper_tiers_are_given_back_at_once_where_the_card_has_room_for_all_they_saved() {
        // A light scene after a heavy one: the detail back at its most and
        // the card at half its share. Four tiers not seen yet are taken to
        // save 8% each: all four fit under nine tenths of the share.
        let mut t = at_the_bottom();
        assert_eq!(
            play(&mut t, look(0.5, MOST), SETTLE_ECONOMY + UP_AFTER),
            vec![0]
        );
        // At 70% of its share: two of them (0.70 + 0.16), then the others
        // one at a time as the load they bring back is seen.
        let mut t = at_the_bottom();
        assert_eq!(
            play(&mut t, look(0.7, MOST), SETTLE_ECONOMY + UP_AFTER),
            vec![-2]
        );
        // With the detail only as far off its least as the first asks for,
        // and the next seen to save more: the first alone.
        let mut t = at_the_bottom();
        t.seen(-3, 0.2);
        assert_eq!(
            play(&mut t, look(0.5, 0.7), SETTLE_ECONOMY + UP_AFTER),
            vec![-3]
        );
    }

    /// No tier goes up while the title's streamed memory is full: what a
    /// better value asks to be streamed in has no room there.
    #[test]
    fn no_tier_goes_up_while_the_streamed_memory_is_full() {
        let full = |load: f32, scale: f32| Look {
            streaming_full: true,
            ..look(load, scale)
        };
        let mut t = settled(3, 2);
        assert_eq!(play(&mut t, full(0.5, MOST), 400), vec![]);
        // Room while it is full is not room after it.
        assert_eq!(play(&mut t, look(0.5, MOST), UP_AFTER - 1), vec![]);
        assert_eq!(t.step(full(0.5, MOST)), None);
        assert_eq!(play(&mut t, look(0.5, MOST), UP_AFTER - 1), vec![]);
        assert_eq!(t.step(look(0.5, MOST)), Some((1, Why::Room)));
        // A cheaper tier is not given back either, and is still taken.
        let mut t = settled(3, 2);
        assert_eq!(play(&mut t, full(1.1, LEAST), 1), vec![-1]);
        assert_eq!(play(&mut t, full(0.9, MOST), 400), vec![]);
        assert_eq!(play(&mut t, look(0.9, MOST), UP_AFTER), vec![0]);
    }

    #[test]
    fn what_a_cheaper_tier_was_seen_to_save_is_how_far_the_detail_must_come_off_its_least() {
        let mut t = settled(0, 2);
        assert_eq!(play(&mut t, look(1.1, LEAST), 1), vec![-1]);
        // It saved a fifth of the card's share: 0.4 * exp(1.2) = 1.33.
        t.seen(-1, 0.2);
        assert!(
            (t.release_at(-1, LEAST, MOST) - 1.328).abs() < 0.002,
            "{}",
            t.release_at(-1, LEAST, MOST)
        );
        assert_eq!(play(&mut t, look(0.95, 1.2), 400), vec![]);
        assert_eq!(play(&mut t, look(0.95, 1.35), UP_AFTER), vec![0]);
        // One that saved next to nothing is given back as soon as the
        // detail is off its least by four tenths; one that saved more than
        // the detail has in it, with the detail at its most.
        let mut t = settled(0, 2);
        assert_eq!(play(&mut t, look(1.1, LEAST), 1), vec![-1]);
        t.seen(-1, 0.01);
        assert!((t.release_at(-1, LEAST, MOST) - LEAST * 1.4).abs() < 1e-4);
        t.cost[super::edge(-1).unwrap()] = 0.4;
        assert_eq!(t.release_at(-1, LEAST, MOST), MOST);
        // A range with nothing between its ends: at that value.
        assert_eq!(t.release_at(-1, 0.75, 0.75), 0.75);
        assert_eq!(t.release_at(-1, 1.0, 1.2), 1.2);
    }

    #[test]
    fn a_cheaper_tier_given_back_too_soon_waits_twice_as_long_and_for_more_detail() {
        let mut t = settled(0, 2);
        assert_eq!(play(&mut t, look(1.1, LEAST), 1), vec![-1]);
        let risen = look(1.0, 0.7);
        assert_eq!(play(&mut t, risen, SETTLE_ECONOMY + UP_AFTER), vec![0]);
        // The scene was not that light: within the twenty seconds the
        // detail is back at its least with the card over.
        assert_eq!(play(&mut t, look(1.1, LEAST), SETTLE_UP + 1), vec![-1]);
        // What it saves is now taken for more (0.12: 0.4 * exp(0.72) =
        // 0.82), and the wait is twice as long.
        assert!(
            (t.release_at(-1, LEAST, MOST) - 0.822).abs() < 0.002,
            "{}",
            t.release_at(-1, LEAST, MOST)
        );
        assert_eq!(play(&mut t, risen, 600), vec![]);
        let higher = look(1.0, 0.9);
        assert_eq!(play(&mut t, higher, 2 * UP_AFTER - 1), vec![]);
        assert_eq!(t.step(higher), Some((0, Why::DetailRose)));
    }

    /// A fixed detail (a range of one value) has no detail to answer with:
    /// the cheaper tiers are taken where the card is over its share, and
    /// given back where it is not, with the longer wait where that did not
    /// hold.
    #[test]
    fn with_a_fixed_detail_the_cheaper_tiers_go_by_the_cards_load_alone() {
        let fixed = |load: f32| Look {
            load: Some(load),
            scale: 0.75,
            least: 0.75,
            most: 0.75,
            stretched: false,
            streaming_full: false,
        };
        let mut t = Tiers::new(2, 2);
        assert_eq!(play(&mut t, fixed(1.0), ECONOMY_SETTLED), vec![]);
        assert_eq!(play(&mut t, fixed(1.1), 1), vec![-1]);
        assert_eq!(play(&mut t, fixed(0.9), SETTLE_ECONOMY + UP_AFTER), vec![0]);
        assert_eq!(
            play(&mut t, fixed(0.5), 400),
            vec![],
            "none over the settings' own"
        );
        assert_eq!(play(&mut t, fixed(1.1), 1), vec![-1]);
    }

    #[test]
    fn the_highest_tier_taken_is_read_from_its_word() {
        assert_eq!(most_of(None, 4), 4);
        assert_eq!(most_of(Some("2"), 4), 2);
        assert_eq!(most_of(Some(" 9 "), 4), 4);
        assert_eq!(most_of(Some("0"), 4), 0);
        assert_eq!(most_of(Some("two"), 4), 4);
        assert_eq!(most_of(None, 40), 8);
    }

    fn figures(card_ms: f32, draws: f32, scale: f32, longest_ms: f32) -> Figures {
        Figures {
            card_ms,
            draws,
            scale,
            longest_ms,
        }
    }

    #[test]
    fn a_change_of_tier_is_measured_against_the_two_seconds_before_it() {
        let recent = [
            figures(99.0, 9_000.0, 1.0, 400.0), // older than the four counted
            figures(24.0, 4_000.0, 1.5, 34.0),
            figures(25.0, 4_100.0, 1.5, 36.0),
            figures(24.0, 3_900.0, 1.5, 34.0),
            figures(23.0, 4_000.0, 1.5, 35.0),
        ];
        let mut w = Watch::begin(0, 1, &recent).unwrap();
        // The first second: the longest frame; a second and a half left out.
        assert_eq!(
            w.step(Some(figures(40.0, 4_000.0, 1.5, 180.0)), 180.0),
            None
        );
        assert_eq!(w.step(None, 90.0), None);
        assert_eq!(w.step(Some(figures(35.0, 4_000.0, 1.5, 60.0)), 60.0), None);
        assert_eq!(SKIP_STEPS, 3);
        // Then a second and a half measured.
        for _ in 0..AFTER_STEPS - 1 {
            assert_eq!(w.step(Some(figures(27.0, 4_650.0, 1.5, 35.0)), 35.0), None);
        }
        let f = w
            .step(Some(figures(27.0, 4_650.0, 1.5, 35.0)), 35.0)
            .unwrap();
        assert_eq!((f.from, f.to, f.measured), (0, 1, AFTER_STEPS));
        assert_eq!(f.before, figures(24.0, 4_000.0, 1.5, 36.0));
        assert_eq!(f.after, figures(27.0, 4_650.0, 1.5, 180.0));
        // The tier drew more (a sixth more draws): the scene on each side
        // of it was steady all the same.
        assert!(f.clean);
        // A tenth of the card's share of 30 ms, for the step from 0 to 1.
        let (lower, cost) = cost_of(f, 30.0).unwrap();
        assert_eq!(lower, 0);
        assert!((cost - 0.1).abs() < 1e-6, "{cost}");
    }

    #[test]
    fn a_measure_is_not_clean_where_the_detail_or_the_scene_changed_under_it() {
        let steady = [figures(24.0, 4_000.0, 1.5, 34.0); 4];
        let run = |recent: &[Figures], after: &[Option<Figures>]| {
            let mut w = Watch::begin(1, 2, recent).unwrap();
            let mut found = None;
            for step in 0..SKIP_STEPS + AFTER_STEPS {
                let f = step.checked_sub(SKIP_STEPS).and_then(|i| after[i as usize]);
                found = w.step(f, 35.0);
            }
            found.unwrap()
        };
        let same = Some(figures(27.0, 4_100.0, 1.5, 35.0));
        assert!(run(&steady, &[same, same, same]).clean);
        // The detail came down a tenth meanwhile.
        let lower = Some(figures(27.0, 4_000.0, 1.35, 35.0));
        assert!(!run(&steady, &[same, same, lower]).clean);
        // The scene moved after the change: a fifth more card time in one
        // half second than in the others.
        let heavier = Some(figures(33.0, 4_100.0, 1.5, 35.0));
        assert!(!run(&steady, &[same, heavier, same]).clean);
        // Or before it: the draws went from 3000 to 5000.
        let moving = [
            figures(24.0, 3_000.0, 1.5, 34.0),
            figures(24.0, 4_000.0, 1.5, 34.0),
            figures(24.0, 5_000.0, 1.5, 34.0),
        ];
        assert!(!run(&moving, &[same, same, same]).clean);
        // One half second judged of the three is no measure.
        let f = run(&steady, &[same, None, None]);
        assert_eq!(f.measured, 1);
        assert!(!f.clean);
        // Nothing known before the change: nothing to measure against.
        assert!(Watch::begin(0, 1, &steady[..1]).is_none());
        assert!(Watch::begin(0, 1, &[]).is_none());
        // Cut short by the next change: what there is, said as it is.
        let mut w = Watch::begin(0, 1, &steady).unwrap();
        for _ in 0..SKIP_STEPS + 2 {
            assert_eq!(w.step(Some(figures(26.0, 4_000.0, 1.5, 35.0)), 35.0), None);
        }
        let f = w.finding();
        assert_eq!(f.measured, 2);
        assert!((f.after.card_ms - 26.0).abs() < 1e-4);
        assert!(f.clean);
    }

    #[test]
    fn what_a_step_costs_is_the_cards_time_at_the_higher_tier_less_that_at_the_lower() {
        let finding = |from: i32, to: i32, before_ms: f32, after_ms: f32, clean: bool| Finding {
            from,
            to,
            before: figures(before_ms, 6_000.0, 0.4, 40.0),
            after: figures(after_ms, 5_200.0, 0.4, 40.0),
            clean,
            measured: 3,
        };
        // A cheaper tier taken: 39 ms before, 36 after, of a share of 30.
        let (lower, cost) = cost_of(finding(0, -1, 39.0, 36.0, true), 30.0).unwrap();
        assert_eq!(lower, -1);
        assert!((cost - 0.1).abs() < 1e-6, "{cost}");
        // The same step given back: 27 ms before, 30 after.
        let (lower, cost) = cost_of(finding(-1, 0, 27.0, 30.0, true), 30.0).unwrap();
        assert_eq!(lower, -1);
        assert!((cost - 0.1).abs() < 1e-6, "{cost}");
        // Two steps at once, a measure that is not clean and no share say
        // nothing of one step.
        assert_eq!(cost_of(finding(0, -2, 39.0, 33.0, true), 30.0), None);
        assert_eq!(cost_of(finding(0, -1, 39.0, 36.0, false), 30.0), None);
        assert_eq!(cost_of(finding(0, -1, 39.0, 36.0, true), 0.0), None);
    }
}
