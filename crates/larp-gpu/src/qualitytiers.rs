//! Quality tiers above the world's detail: `LARP_QUALITY_ADAPTIVE=1`, with
//! `LARP_DETAIL_ADAPTIVE=1`. Off unless set. PROTOTYPE: unit-tested, not yet
//! run in the game.
//!
//! [`crate::detailgov`] moves the title's world LOD scale so that the card's
//! time for a frame stays near its share of the cap's interval. Where a
//! scene is light the scale reaches the most its range allows and the card
//! is still idle part of the time. Asked for by the player whose runs that
//! module's comment tells of: that the rest of the picture's quality goes up
//! there too, and comes back down as the scene gets heavy.
//!
//! The rest is options of the title's settings block that take effect while
//! it runs (`larp_game::settings::When::Now`), in tiers the settings read
//! (`larp_hle::settings`, `LARP_QUALITY_ADAPTIVE_TIERS`): tier 0 is what the
//! settings file asks for, and each tier above it gives some options a
//! better value. This module decides the tier alone ([`tier`]); `larp-hle`
//! hands a tier's values to the title's settings manager the way a change
//! in the F10 menu goes.
//!
//! A tier is a step and the title is handed a settings block for it, so the
//! tier is the slow hand and the scale the quick one: a tier up after the
//! scale has rested at its most with room on the card for seconds, a tier
//! down once the scale has had to come well under its most, all tiers at
//! once where the frames stop fitting the interval, the scale nears its
//! least or the steady interval ([`crate::steadycap`]) has stretched the
//! clock. A tier up that is taken
//! back within seconds waits twice as long the next time, and what a tier
//! was seen to cost is what the card must have to spare before it is taken
//! again.
//!
//! None of these options is tested on this host by the project (its menu
//! lists them as untested), so every change says what it found: the card's
//! time for a frame before and after, and the longest frame around it.
//!
//! [`Tiers`] and [`Watch`] are the decision and the measure alone, with no
//! clock and no globals.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Tiers there can be at most above the settings' own values.
pub const TIERS_MOST: usize = 8;

/// The scale is at its most when within this of it (the log of their
/// ratio).
const AT_MOST: f32 = 0.02;
/// Room on the card asked for before a tier up, as a part of its share: the
/// load no higher than 1 less this...
const ROOM: f32 = 0.10;
/// ...and no less than this many times what the tier was seen to cost, up
/// to [`ROOM_MOST`].
const COST_MARGIN: f32 = 1.25;
const ROOM_MOST: f32 = 0.45;
/// Half seconds of that room before a tier up (6 s), doubled, up to
/// [`UP_AFTER_MOST`] (4 minutes), each time a tier up is taken back within
/// [`FAILED_WITHIN`] (20 s), and halved again once one has held longer.
const UP_AFTER: u32 = 12;
const UP_AFTER_MOST: u32 = 480;
const FAILED_WITHIN: u32 = 40;
/// A tier up that is taken back within [`FAILED_WITHIN`] is taken to cost
/// this many times what it was thought to.
const FAILED_COST: f32 = 1.5;
/// After a tier up nothing is judged for this many half seconds (4 s): the
/// title takes the values, streams what they ask for, and the scale answers.
/// After a tier down, for [`SETTLE_DOWN`].
const SETTLE_UP: u32 = 8;
const SETTLE_DOWN: u32 = 2;
/// A tier down once the scale has been under this part of its most for
/// [`DOWN_AFTER`] half seconds; all tiers where it is under [`ALL_DOWN`] of
/// its most or within [`NEAR_LEAST`] of its least.
const DOWN_UNDER: f32 = 0.75;
const DOWN_AFTER: u32 = 2;
const ALL_DOWN: f32 = 0.6;
const NEAR_LEAST: f32 = 1.05;
/// All tiers come down too where the load is this or more outside the
/// seconds after a change: the frames no longer fit the interval (what
/// [`crate::detailgov`] counts late frames as), and what the tiers add is
/// the first thing to give back.
const OVER: f32 = 1.08;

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
}

/// Why a tier was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Room,
    DetailLow,
    DetailNearLeast,
    ClockStretched,
    FramesLate,
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Why::Room => "the detail rested at its most with room on the card",
            Why::DetailLow => "the detail came well under its most",
            Why::DetailNearLeast => "the detail came far under its most",
            Why::ClockStretched => "the steady interval stretched the clock",
            Why::FramesLate => "the frames stopped fitting the interval",
        }
    }
}

/// The decision: which tier the settings should be at.
#[derive(Clone, Debug)]
pub(crate) struct Tiers {
    tier: u32,
    top: u32,
    /// Half seconds in a row with room for a tier, and with the scale low.
    room: u32,
    low: u32,
    /// Half seconds left in which nothing is judged.
    settle: u32,
    /// Half seconds of room asked for before a tier up.
    up_after: u32,
    /// Half seconds since the last tier up.
    since_up: u32,
    /// What the step from tier `i` to `i + 1` was seen to cost, as a part of
    /// the card's share; 0 where nothing was seen yet.
    cost: [f32; TIERS_MOST],
}

impl Tiers {
    pub(crate) fn new(top: u32) -> Self {
        Self {
            tier: 0,
            top: top.min(TIERS_MOST as u32),
            room: 0,
            low: 0,
            settle: 0,
            up_after: UP_AFTER,
            since_up: u32::MAX,
            cost: [0.0; TIERS_MOST],
        }
    }

    pub(crate) fn tier(&self) -> u32 {
        self.tier
    }

    /// The room the next tier up asks for, as a part of the card's share.
    fn need(&self) -> f32 {
        let cost = self.cost.get(self.tier as usize).copied().unwrap_or(0.0);
        ROOM.max(cost * COST_MARGIN).min(ROOM_MOST)
    }

    /// One half second: the tier to take, and why, when it changes.
    pub(crate) fn step(&mut self, l: Look) -> Option<(u32, Why)> {
        self.since_up = self.since_up.saturating_add(1);
        let ranged = l.scale.is_finite()
            && l.least.is_finite()
            && l.most.is_finite()
            && l.scale > 0.0
            && l.least > 0.0
            && l.most > 0.0;
        let Some(load) = l.load.filter(|load| load.is_finite() && ranged) else {
            (self.room, self.low) = (0, 0);
            return None;
        };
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
                return Some((self.down_to(0), why));
            }
        }
        if self.settle > 0 {
            self.settle -= 1;
            (self.room, self.low) = (0, 0);
            return None;
        }
        if self.tier > 0 && load >= OVER {
            return Some((self.down_to(0), Why::FramesLate));
        }
        if self.tier > 0 && l.scale < l.most * DOWN_UNDER {
            self.room = 0;
            self.low += 1;
            if self.low >= DOWN_AFTER {
                return Some((self.down_to(self.tier - 1), Why::DetailLow));
            }
            return None;
        }
        self.low = 0;
        let at_most = (l.most / l.scale).ln() <= AT_MOST;
        if self.tier < self.top
            && !l.stretched
            && !near_least
            && at_most
            && load <= 1.0 - self.need()
        {
            self.room += 1;
            if self.room >= self.up_after {
                self.tier += 1;
                (self.room, self.settle, self.since_up) = (0, SETTLE_UP, 0);
                return Some((self.tier, Why::Room));
            }
        } else {
            self.room = 0;
        }
        None
    }

    fn down_to(&mut self, tier: u32) -> u32 {
        if self.since_up < FAILED_WITHIN {
            // The tier up just taken did not hold: a longer wait, and more
            // room, before it is taken again.
            self.up_after = (self.up_after * 2).min(UP_AFTER_MOST);
            if let Some(cost) = self.cost.get_mut(self.tier as usize - 1) {
                *cost = (cost.max(ROOM / COST_MARGIN) * FAILED_COST).min(ROOM_MOST);
            }
        } else {
            self.up_after = (self.up_after / 2).max(UP_AFTER);
        }
        self.tier = tier;
        (self.room, self.low, self.settle) = (0, 0, SETTLE_DOWN);
        tier
    }

    /// What the step up from tier `from` was seen to cost, as a part of the
    /// card's share: half of it and half of what was thought before.
    pub(crate) fn seen(&mut self, from: u32, cost: f32) {
        let Some(known) = self.cost.get_mut(from as usize) else {
            return;
        };
        if !cost.is_finite() {
            return;
        }
        let cost = cost.clamp(0.0, ROOM_MOST);
        *known = if *known > 0.0 {
            0.5 * (*known + cost)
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
const AFTER_STEPS: u32 = 4;
const PAUSE_STEPS: u32 = 2;
/// The measure says what the tier costs where the scale stayed within this
/// (the log of the ratio) and the draws within [`SAME_DRAWS`] of what they
/// were: else the scene or the detail changed under it.
const SAME_SCALE: f32 = 0.03;
const SAME_DRAWS: f32 = 0.12;

/// A half second's figures, for the measure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Figures {
    pub(crate) card_ms: f32,
    pub(crate) draws: f32,
    pub(crate) scale: f32,
    pub(crate) longest_ms: f32,
}

/// What a change of tier was seen to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Finding {
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) before: Figures,
    pub(crate) after: Figures,
    /// The scene and the detail stayed as they were: the difference is the
    /// tier's.
    pub(crate) clean: bool,
    /// Half seconds measured after the change (fewer than asked for where
    /// another change cut it short).
    pub(crate) measured: u32,
}

/// One change of tier being measured.
#[derive(Clone, Debug)]
pub(crate) struct Watch {
    from: u32,
    to: u32,
    before: Figures,
    steps: u32,
    sum_ms: f32,
    sum_draws: f32,
    measured: u32,
    scale: f32,
    longest_ms: f32,
}

impl Watch {
    /// A change from `from` to `to`, after the half seconds of `recent`
    /// (the latest last); `None` where fewer than two are known.
    pub(crate) fn begin(from: u32, to: u32, recent: &[Figures]) -> Option<Self> {
        let recent = &recent[recent.len().saturating_sub(BEFORE_STEPS)..];
        if recent.len() < 2 {
            return None;
        }
        let n = recent.len() as f32;
        let before = Figures {
            card_ms: recent.iter().map(|f| f.card_ms).sum::<f32>() / n,
            draws: recent.iter().map(|f| f.draws).sum::<f32>() / n,
            scale: recent.last()?.scale,
            longest_ms: recent.iter().map(|f| f.longest_ms).fold(0.0, f32::max),
        };
        Some(Self {
            from,
            to,
            before,
            steps: 0,
            sum_ms: 0.0,
            sum_draws: 0.0,
            measured: 0,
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
            self.sum_ms += f.card_ms;
            self.sum_draws += f.draws;
            self.scale = f.scale;
            self.measured += 1;
        }
        (self.steps >= SKIP_STEPS + AFTER_STEPS).then(|| self.finding())
    }

    /// The finding as far as it got.
    pub(crate) fn finding(&self) -> Finding {
        let n = self.measured.max(1) as f32;
        let after = Figures {
            card_ms: self.sum_ms / n,
            draws: self.sum_draws / n,
            scale: self.scale,
            longest_ms: self.longest_ms,
        };
        let same_scale = (after.scale / self.before.scale).ln().abs() <= SAME_SCALE;
        let same_draws =
            self.before.draws > 0.0 && (after.draws / self.before.draws - 1.0).abs() <= SAME_DRAWS;
        Finding {
            from: self.from,
            to: self.to,
            before: self.before,
            after,
            clean: self.measured >= 2 && same_scale && same_draws,
            measured: self.measured,
        }
    }
}

/// [`tier`]'s value while the tiers are off.
const OFF: u32 = u32::MAX;
static TIER: AtomicU32 = AtomicU32::new(OFF);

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
/// number of tiers from 1 up, every tier of the ladder where it is none.
fn most_of(text: Option<&str>, count: u32) -> u32 {
    text.and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|most| *most >= 1)
        .map_or(count, |most| most.min(count))
        .min(TIERS_MOST as u32)
}

/// The settings' ladder has `count` tiers above the settings' own values
/// (`larp_hle::settings`, when it reads them, before the title runs):
/// whether the tiers are decided from here on. They are where they are
/// asked for, the world's detail is held to the card's load
/// (`LARP_DETAIL_ADAPTIVE`), whose judgment they go by, and the ladder has a
/// tier.
pub fn ladder(count: u32) -> bool {
    if !asked() {
        return false;
    }
    if count == 0 || !crate::detailgov::on() {
        tracing::warn!(
            tiers = count,
            detail_adaptive = crate::detailgov::on(),
            "quality tiers: asked for (LARP_QUALITY_ADAPTIVE) and not on: they go by the judgment of the world's \
             detail (LARP_DETAIL_ADAPTIVE=1) and need a tier to take"
        );
        return false;
    }
    let top = most_of(
        std::env::var("LARP_QUALITY_ADAPTIVE_MOST").ok().as_deref(),
        count,
    );
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.tiers = Some(Tiers::new(top));
    TIER.store(0, Relaxed);
    tracing::info!(
        tiers = top,
        "quality tiers: on (LARP_QUALITY_ADAPTIVE): the settings' tiers are taken one at a time where the world's \
         detail rests at its most with room on the card, and given back as it comes down"
    );
    true
}

/// The tier the title's settings should be at: `None` while the tiers are
/// off, 0 for the settings' own values.
pub fn tier() -> Option<u32> {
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
        "quality tiers: what the change of tier did (clean: the scene and the detail stayed as they were, so the \
         difference is the tier's)"
    );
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
        if found.clean && found.to == found.from + 1 && share_ms > 0.0 {
            tiers.seen(
                found.from,
                (found.after.card_ms - found.before.card_ms) / share_ms,
            );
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
        AFTER_STEPS, DOWN_AFTER, FAILED_WITHIN, Figures, Look, OVER, ROOM, SETTLE_DOWN, SETTLE_UP,
        SKIP_STEPS, Tiers, UP_AFTER, Watch, Why, most_of,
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
        }
    }

    /// `steps` half seconds of the same look: the tiers taken, in order.
    fn play(t: &mut Tiers, l: Look, steps: u32) -> Vec<u32> {
        (0..steps)
            .filter_map(|_| t.step(l).map(|(tier, _)| tier))
            .collect()
    }

    #[test]
    fn a_light_scene_with_the_detail_at_its_most_takes_a_tier_after_six_seconds_and_the_next_after_it_settled()
     {
        let mut t = Tiers::new(3);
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
        let mut t = Tiers::new(3);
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
        let mut t = Tiers::new(3);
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
        let mut t = Tiers::new(3);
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
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        assert_eq!(t.step(look(1.2, LEAST)), Some((0, Why::DetailNearLeast)));
    }

    #[test]
    fn all_tiers_come_down_where_the_frames_stop_fitting_but_not_in_the_seconds_after_a_tier_up() {
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        // Long after the last tier up, with the detail still at its most:
        // a half second whose frames were late.
        assert_eq!(t.step(look(OVER, MOST)), Some((0, Why::FramesLate)));
        // A little over its share is the detail's to answer, not the tiers'.
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(0.7, MOST), 100), vec![1, 2, 3]);
        assert_eq!(play(&mut t, look(1.05, MOST), 400), vec![]);
        assert_eq!(t.tier(), 3);
        // The tier's own first seconds (the title takes the values and
        // streams): late frames there are not the scene's.
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        assert_eq!(play(&mut t, look(1.3, MOST), SETTLE_UP), vec![]);
        assert_eq!(t.step(look(1.3, MOST)), Some((0, Why::FramesLate)));
        // And with no tier taken there is none to give back.
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(1.3, MOST), 400), vec![]);
    }

    #[test]
    fn a_tier_taken_back_within_seconds_waits_twice_as_long_and_asks_for_more_room() {
        let mut t = Tiers::new(3);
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
        let mut t = Tiers::new(2);
        t.seen(0, 0.2);
        assert!((t.need() - 0.25).abs() < 1e-6, "{}", t.need());
        assert_eq!(play(&mut t, look(0.8, MOST), 400), vec![]);
        assert_eq!(play(&mut t, look(0.74, MOST), UP_AFTER), vec![1]);
        // The next tier up was not seen yet: the tenth.
        assert_eq!(t.need(), ROOM);
        // A second look at the first is half of each.
        t.seen(0, 0.1);
        assert!((t.cost[0] - 0.15).abs() < 1e-6, "{}", t.cost[0]);
        // No time, a negative cost and a tier that is none change nothing
        // or count as none.
        t.seen(0, f32::NAN);
        t.seen(9, 0.3);
        assert!((t.cost[0] - 0.15).abs() < 1e-6);
        t.seen(1, -0.2);
        assert_eq!(t.cost[1], 0.0);
    }

    #[test]
    fn menus_and_loads_are_not_judged_and_keep_the_tier() {
        let mut t = Tiers::new(3);
        assert_eq!(play(&mut t, look(0.7, MOST), UP_AFTER), vec![1]);
        let menu = Look {
            load: None,
            ..look(0.0, MOST)
        };
        assert_eq!(play(&mut t, menu, 400), vec![]);
        assert_eq!(t.tier(), 1);
        // Room before a menu is not room after it.
        let mut t = Tiers::new(3);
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
    }

    #[test]
    fn a_range_with_no_room_between_its_least_and_its_most_takes_no_tier() {
        let mut t = Tiers::new(3);
        let pinned = Look {
            load: Some(0.5),
            scale: 0.75,
            least: 0.75,
            most: 0.75,
            stretched: false,
        };
        assert_eq!(play(&mut t, pinned, 1_000), vec![]);
        // And a ladder with no tier takes none.
        let mut t = Tiers::new(0);
        assert_eq!(play(&mut t, look(0.5, MOST), 1_000), vec![]);
    }

    /// A scene with room for the detail at its most and not for the tier
    /// over it: the tier costs 15% of the card's share, the scene leaves
    /// 12%, and the detail comes under three quarters of its most within
    /// three seconds of a tier that does not fit.
    #[test]
    fn a_scene_between_two_tiers_does_not_go_up_and_down_for_long() {
        let mut t = Tiers::new(2);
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
    fn the_highest_tier_taken_is_read_from_its_word() {
        assert_eq!(most_of(None, 4), 4);
        assert_eq!(most_of(Some("2"), 4), 2);
        assert_eq!(most_of(Some(" 9 "), 4), 4);
        assert_eq!(most_of(Some("0"), 4), 4);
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
        // Then two seconds measured.
        for _ in 0..AFTER_STEPS - 1 {
            assert_eq!(w.step(Some(figures(27.0, 4_050.0, 1.5, 35.0)), 35.0), None);
        }
        let f = w
            .step(Some(figures(27.0, 4_050.0, 1.5, 35.0)), 35.0)
            .unwrap();
        assert_eq!((f.from, f.to, f.measured), (0, 1, 4));
        assert_eq!(f.before, figures(24.0, 4_000.0, 1.5, 36.0));
        assert_eq!(f.after, figures(27.0, 4_050.0, 1.5, 180.0));
        assert!(f.clean);
    }

    #[test]
    fn a_measure_is_not_clean_where_the_detail_or_the_scene_changed_under_it() {
        let recent = [figures(24.0, 4_000.0, 1.5, 34.0); 4];
        let run = |after: Figures, known: u32| {
            let mut w = Watch::begin(1, 2, &recent).unwrap();
            let mut found = None;
            for step in 0..SKIP_STEPS + AFTER_STEPS {
                let judged = step < SKIP_STEPS + known;
                found = w.step(judged.then_some(after), 35.0);
            }
            found.unwrap()
        };
        assert!(run(figures(27.0, 4_100.0, 1.5, 35.0), 4).clean);
        // The detail came down a tenth meanwhile.
        assert!(!run(figures(27.0, 4_000.0, 1.35, 35.0), 4).clean);
        // The scene: a fifth more draws.
        assert!(!run(figures(27.0, 4_800.0, 1.5, 35.0), 4).clean);
        // One half second judged of the four is no measure.
        let f = run(figures(27.0, 4_000.0, 1.5, 35.0), 1);
        assert_eq!(f.measured, 1);
        assert!(!f.clean);
        // Nothing known before the change: nothing to measure against.
        assert!(Watch::begin(0, 1, &recent[..1]).is_none());
        assert!(Watch::begin(0, 1, &[]).is_none());
        // Cut short by the next change: what there is, said as it is.
        let mut w = Watch::begin(0, 1, &recent).unwrap();
        for _ in 0..SKIP_STEPS + 2 {
            assert_eq!(w.step(Some(figures(26.0, 4_000.0, 1.5, 35.0)), 35.0), None);
        }
        let f = w.finding();
        assert_eq!(f.measured, 2);
        assert!((f.after.card_ms - 26.0).abs() < 1e-4);
        assert!(f.clean);
    }
}
