//! The world's detail held to the card's load: `LARP_DETAIL_ADAPTIVE=1`.
//! Off unless set. PROTOTYPE: unit-tested, not yet run in the game.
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
//! With this on, the value held is not fixed: once a second it is moved so
//! that the card's time for a frame stays near a share of the cap's
//! interval (`LARP_DETAIL_ADAPTIVE_CARD`, percent, 90 unless set) and the
//! title's own time for a frame under it too: down quickly where a scene
//! asks for more than that, up slowly where it leaves the card idle, within
//! `LARP_DETAIL_ADAPTIVE_RANGE` (`least-most`, `0.4-1` unless set; the
//! option's own values run from 0.25 to 4, the title's is 1).
//!
//! So the frames keep fitting the cap's interval where a fixed detail would
//! not, and the card is not left idle where a scene is light and the range
//! lets the detail go over the title's own. Nothing is made again and
//! nothing pauses: the title reads the scale every frame.
//!
//! Menus, loads and the first seconds of the world after them are not
//! judged, and nothing moves while the card's time is not counted.
//!
//! [`Governor`] is the decision alone, with no clock and no globals.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The share of the cap's interval the card's time for a frame is held
/// near, unless `LARP_DETAIL_ADAPTIVE_CARD` says another.
const CARD_SHARE: f32 = 0.90;
/// The share of it the title's own time for a frame may take.
const OWN_SHARE: f32 = 0.92;
/// A second in which this share of the blocking waits found their event
/// already happened is over the interval by at least [`LATE_LOAD`], whatever
/// the two times say.
const LATE_SHARE: f32 = 0.30;
const LATE_LOAD: f32 = 1.08;
/// Within this of the share nothing moves (as a logarithm: 3%).
const DEAD: f32 = 0.03;
/// How much of what is over or under is taken off or put on the scale in a
/// second, and the most of it either way (as logarithms: the detail goes
/// down by up to 14% a second and up by up to 4%).
const GAIN: f32 = 1.0;
const DOWN_MOST: f32 = 0.15;
const UP_MOST: f32 = 0.04;
/// The range of the scale unless `LARP_DETAIL_ADAPTIVE_RANGE` gives one,
/// and the widest one it may give (the option's own values).
const LEAST: f32 = 0.4;
const MOST: f32 = 1.0;
const WIDEST: (f32, f32) = (0.25, 4.0);
/// Under this many draws a frame the title is in a menu, a load or a cut,
/// and after them the world streams in for a while: neither is judged.
const WORLD_DRAWS: f32 = 1_000.0;
const WARM_UP_S: u32 = 5;
/// A frame longer than this is a pause of another kind, not the load.
const LONGEST_COUNTED_MS: f32 = 250.0;

/// The decision. Fed once a second ([`Governor::second`]).
#[derive(Clone, Debug)]
pub(crate) struct Governor {
    /// The scale held now, and its range.
    scale: f32,
    least: f32,
    most: f32,
    /// The share of the interval the card's time is held near.
    card_share: f32,
    /// Whether the title is in the world, and the seconds of it still not
    /// judged.
    world: bool,
    warm_up: u32,
}

/// A second of the title's frames, as the frame line and the pacing clock
/// count it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Second {
    /// The card's time for a frame (its busy share of the frame time), in
    /// milliseconds, where it is counted.
    pub(crate) card_ms: Option<f32>,
    /// The title's own time for a frame (the time between two blocking
    /// waits less the sleep before it), where a wait was counted.
    pub(crate) own_ms: Option<f32>,
    /// The share of the blocking waits that found their event happened.
    pub(crate) late_share: f32,
    /// The cap's interval, in milliseconds.
    pub(crate) interval_ms: f32,
    /// The draws of a frame.
    pub(crate) draws: f32,
}

impl Governor {
    /// From `scale` (the option's value, or the title's own), within
    /// `least..=most`, holding the card near `card_share` of the interval.
    pub(crate) fn new(scale: f32, (least, most): (f32, f32), card_share: f32) -> Self {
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
        Self {
            scale,
            least,
            most,
            card_share,
            world: true,
            warm_up: 0,
        }
    }

    /// The scale held now.
    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    /// How far a second is over (above 1) or under what it may take, where
    /// the card's time is counted.
    fn load(&self, s: Second) -> Option<f32> {
        let card = s.card_ms.filter(|ms| ms.is_finite() && *ms >= 0.0)?;
        if !(s.interval_ms.is_finite() && s.interval_ms > 0.0) {
            return None;
        }
        let mut load = card / (s.interval_ms * self.card_share);
        if let Some(own) = s.own_ms.filter(|ms| ms.is_finite() && *ms >= 0.0) {
            load = load.max(own / (s.interval_ms * OWN_SHARE));
        }
        if s.late_share.is_finite() && s.late_share >= LATE_SHARE {
            load = load.max(LATE_LOAD);
        }
        Some(load)
    }

    /// A second went by. Returns the scale to hold from now on, when it
    /// moves.
    pub(crate) fn second(&mut self, s: Second) -> Option<f32> {
        let world = !(s.draws < WORLD_DRAWS);
        if world && !self.world {
            self.warm_up = WARM_UP_S;
        }
        self.world = world;
        if !world {
            return None;
        }
        if self.warm_up > 0 {
            self.warm_up -= 1;
            return None;
        }
        let over = self.load(s)?.max(f32::MIN_POSITIVE).ln();
        if over.abs() < DEAD {
            return None;
        }
        let step = (-GAIN * over).clamp(-DOWN_MOST, UP_MOST);
        let scale = (self.scale * step.exp()).clamp(self.least, self.most);
        if scale == self.scale {
            return None;
        }
        self.scale = scale;
        Some(scale)
    }
}

/// `LARP_DETAIL_ADAPTIVE`, read once.
fn on() -> bool {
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

struct State {
    governor: Option<Governor>,
    /// When the blocking wait before this one was, and its sleep.
    last: Option<Instant>,
    slept_ms: f32,
    /// Of the second being counted: the frames' own times, how many, and
    /// how many of their waits were late.
    own_ms: f32,
    frames: u32,
    late: u32,
    /// The scale last said in the log, and the seconds since.
    said: f32,
    quiet: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    governor: None,
    last: None,
    slept_ms: 0.0,
    own_ms: 0.0,
    frames: 0,
    late: 0,
    said: 0.0,
    quiet: 0,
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
    let governor = Governor::new(asked.unwrap_or(1.0), range, card_share);
    let scale = governor.scale();
    tracing::info!(
        from = format_args!("{scale:.2}"),
        least = format_args!("{:.2}", governor.least),
        most = format_args!("{:.2}", governor.most),
        card_percent = format_args!("{:.0}", governor.card_share * 100.0),
        "world detail: held to the card's load (LARP_DETAIL_ADAPTIVE): the title's world LOD scale moves once a \
         second so that the card's time for a frame stays near that share of the cap's interval"
    );
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.said = scale;
    state.governor = Some(governor);
    SCALE.store(scale.to_bits(), Relaxed);
    Some(scale)
}

/// A blocking wait for the flip event is about to sleep `slack` (nothing
/// when `late`): the frame's own time is the time since the wait before
/// less that wait's sleep.
pub(crate) fn flip_wait(slack: Duration, late: bool) {
    if !on() {
        return;
    }
    let now = Instant::now();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let slept_ms = std::mem::replace(&mut state.slept_ms, slack.as_secs_f32() * 1000.0);
    let Some(last) = state.last.replace(now) else {
        return;
    };
    let period_ms = now.duration_since(last).as_secs_f32() * 1000.0;
    if period_ms > 0.0 && period_ms <= LONGEST_COUNTED_MS {
        state.own_ms += (period_ms - slept_ms).max(0.0);
        state.frames += 1;
        state.late += u32::from(late);
    }
}

/// Once a second, from the frame line: the card's busy share of the frame
/// time in percent (`None` where it is not counted), the frame time in
/// milliseconds, and the draws of a frame.
pub(crate) fn second(busy: Option<f64>, frame_ms: f64, draws: f64) {
    if !on() {
        return;
    }
    // The cap's interval (the clock's lock is taken before ours, never inside it).
    let interval_ms = crate::frame::paced_interval().as_secs_f32() * 1000.0;
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let (own_ms, frames, late) = (state.own_ms, state.frames, state.late);
    (state.own_ms, state.frames, state.late) = (0.0, 0, 0);
    let card_ms = busy.map(|busy| ((busy / 100.0).clamp(0.0, 1.0) * frame_ms) as f32);
    let second = Second {
        card_ms,
        own_ms: (frames > 0).then(|| own_ms / frames as f32),
        late_share: if frames > 0 {
            late as f32 / frames as f32
        } else {
            0.0
        },
        interval_ms,
        draws: draws as f32,
    };
    let Some(governor) = state.governor.as_mut() else {
        return;
    };
    let moved = governor.second(second);
    let scale = governor.scale();
    if let Some(scale) = moved {
        SCALE.store(scale.to_bits(), Relaxed);
    }
    // Said when it has moved by a twentieth since the last line, and no
    // more often than every five seconds.
    state.quiet += 1;
    if state.quiet >= 5 && (scale / state.said).ln().abs() >= 0.05 {
        tracing::info!(
            from = format_args!("{:.2}", state.said),
            to = format_args!("{scale:.2}"),
            card_ms = format_args!(
                "{}",
                card_ms.map_or_else(|| "unknown".to_owned(), |ms| format!("{ms:.1}"))
            ),
            own_ms = format_args!(
                "{}",
                second
                    .own_ms
                    .map_or_else(|| "unknown".to_owned(), |ms| format!("{ms:.1}"))
            ),
            interval_ms = format_args!("{interval_ms:.1}"),
            draws = format_args!("{draws:.0}"),
            "world detail: the world LOD scale moved with the card's load"
        );
        state.said = scale;
        state.quiet = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{CARD_SHARE, Governor, LEAST, MOST, Second, WARM_UP_S, card_share_of, range_of};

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

    fn second_of(s: Scene, scale: f32) -> Second {
        let draws = s.draws * scale.sqrt();
        let card = 16.0 + 2.8 * draws / 1000.0;
        let own = 8.0 + 1.6 * draws / 1000.0;
        let late = card.max(own) > CAP;
        Second {
            card_ms: s.counted.then_some(card),
            own_ms: Some(own),
            late_share: if late { 1.0 } else { 0.0 },
            interval_ms: CAP,
            draws,
        }
    }

    /// `seconds` of the scene: the scales taken, in order.
    fn play(g: &mut Governor, s: Scene, seconds: u32) -> Vec<f32> {
        (0..seconds)
            .filter_map(|_| g.second(second_of(s, g.scale())))
            .collect()
    }

    fn card_share(g: &Governor, s: Scene) -> f32 {
        second_of(s, g.scale()).card_ms.unwrap() / CAP
    }

    fn governor() -> Governor {
        Governor::new(1.0, (LEAST, MOST), CARD_SHARE)
    }

    #[test]
    fn a_scene_the_card_has_room_for_leaves_the_detail_at_the_most() {
        // 4000 draws: 27.2 ms on the card, 82% of the interval.
        let mut g = governor();
        assert_eq!(play(&mut g, scene(4_000.0), 600), vec![]);
        assert_eq!(g.scale(), MOST);
    }

    #[test]
    fn a_heavy_scene_brings_the_detail_down_until_the_card_is_at_its_share_and_then_rests() {
        // 7500 draws: 37 ms on the card at the title's own detail.
        let mut g = governor();
        let taken = play(&mut g, scene(7_500.0), 30);
        assert!(
            !taken.is_empty() && taken.windows(2).all(|w| w[1] < w[0]),
            "{taken:?}"
        );
        assert!(taken.len() <= 10, "settled within ten seconds: {taken:?}");
        let share = card_share(&g, scene(7_500.0));
        assert!((0.87..=0.93).contains(&share), "{share} at {}", g.scale());
        // And nothing moves any more.
        assert_eq!(play(&mut g, scene(7_500.0), 600), vec![]);
    }

    #[test]
    fn it_goes_down_quickly_and_up_slowly() {
        let mut g = governor();
        let down = play(&mut g, scene(9_000.0), 60);
        // No more than 14% off in a second.
        assert!(down[0] >= 0.86 && down[0] < 0.87, "{down:?}");
        let low = g.scale();
        // The scene gets light: back up by no more than 4.1% a second.
        let up = play(&mut g, scene(3_000.0), 120);
        assert!(
            up.windows(2).all(|w| w[1] > w[0] && w[1] <= w[0] * 1.0409),
            "{up:?}"
        );
        assert!(up[0] <= low * 1.0409);
        assert_eq!(g.scale(), MOST);
        assert!(up.len() >= 10, "{up:?}");
    }

    #[test]
    fn a_scene_too_heavy_for_the_range_rests_at_the_least() {
        let mut g = governor();
        play(&mut g, scene(20_000.0), 60);
        assert_eq!(g.scale(), LEAST);
        assert_eq!(play(&mut g, scene(20_000.0), 600), vec![]);
    }

    #[test]
    fn a_wider_range_fills_the_card_in_a_light_scene() {
        // 3000 draws: 24.4 ms at the title's own detail, 73% of the interval.
        let mut g = Governor::new(1.0, (0.4, 2.5), CARD_SHARE);
        play(&mut g, scene(3_000.0), 120);
        let share = card_share(&g, scene(3_000.0));
        assert!((0.87..=0.93).contains(&share), "{share} at {}", g.scale());
        assert!(g.scale() > 1.5, "{}", g.scale());
    }

    #[test]
    fn the_titles_own_time_counts_as_the_cards_does() {
        // The title's own frames take the interval before the card does.
        let slow_title = |scale: f32| {
            let draws = 6_000.0 * scale.sqrt();
            Second {
                card_ms: Some(10.0 + draws / 1000.0),
                own_ms: Some(6.0 * draws / 1000.0),
                late_share: if 6.0 * draws / 1000.0 > CAP { 1.0 } else { 0.0 },
                interval_ms: CAP,
                draws,
            }
        };
        let mut g = governor();
        for _ in 0..60 {
            g.second(slow_title(g.scale()));
        }
        let own = slow_title(g.scale()).own_ms.unwrap() / CAP;
        assert!((0.88..=0.95).contains(&own), "{own} at {}", g.scale());
    }

    #[test]
    fn frames_that_miss_the_interval_count_as_over_it_whatever_the_times_say() {
        let mut g = governor();
        let late = Second {
            card_ms: Some(20.0),
            own_ms: Some(10.0),
            late_share: 0.5,
            interval_ms: CAP,
            draws: 5_000.0,
        };
        let taken = g.second(late).expect("it moves");
        assert!(taken < 1.0 && taken > 0.9, "{taken}");
    }

    #[test]
    fn menus_loads_and_the_first_seconds_of_the_world_are_not_judged() {
        let mut g = governor();
        let load = Second {
            card_ms: Some(60.0),
            own_ms: Some(80.0),
            late_share: 1.0,
            interval_ms: CAP,
            draws: 200.0,
        };
        for _ in 0..120 {
            assert_eq!(g.second(load), None);
        }
        // The world comes back heavy: nothing for the warm-up, then down.
        let taken = play(&mut g, scene(9_000.0), WARM_UP_S);
        assert_eq!(taken, vec![]);
        assert!(g.second(second_of(scene(9_000.0), g.scale())).is_some());
    }

    #[test]
    fn nothing_moves_while_the_cards_time_is_not_counted() {
        let mut g = governor();
        let blind = Scene {
            draws: 9_000.0,
            counted: false,
        };
        assert_eq!(play(&mut g, blind, 600), vec![]);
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
            for _ in 0..60 {
                g.second(second_of(s, g.scale()));
                scales.push(g.scale());
            }
            // By the end of each minute the card is at its share or the
            // detail at the most.
            let share = card_share(&g, s);
            assert!(
                (0.87..=0.93).contains(&share) || g.scale() == MOST,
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
    fn values_that_are_no_time_change_nothing_and_the_range_is_kept() {
        let mut g = governor();
        for bad in [f32::NAN, f32::INFINITY, -1.0] {
            let s = Second {
                card_ms: Some(bad),
                own_ms: Some(bad),
                late_share: bad,
                interval_ms: CAP,
                draws: 5_000.0,
            };
            assert_eq!(g.second(s), None);
            let s = Second {
                card_ms: Some(40.0),
                own_ms: None,
                late_share: 0.0,
                interval_ms: bad,
                draws: 5_000.0,
            };
            assert_eq!(g.second(s), None);
        }
        assert_eq!(g.scale(), 1.0);
        // A range and a start that make no sense are brought to ones that do.
        let g = Governor::new(f32::NAN, (f32::NAN, f32::NAN), f32::NAN);
        assert!(g.scale() >= LEAST && g.scale() <= MOST);
        let g = Governor::new(9.0, (0.01, 99.0), 5.0);
        assert_eq!(g.scale(), 4.0);
    }

    #[test]
    fn the_range_and_the_share_are_read_from_their_words() {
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
    }
}
