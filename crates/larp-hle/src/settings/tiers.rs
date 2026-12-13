//! The quality tiers' values (`LARP_QUALITY_ADAPTIVE`; prototype): which
//! options of the title's settings block each tier gives another value than
//! the settings file asks for, a better one in the tiers over 0, a cheaper
//! one in those under it.
//!
//! `larp_gpu::qualitytiers` decides the tier from the card's load; the
//! settings hand its values to the title's settings manager
//! (`super::tier_once`) and keep them in every block the title makes
//! current while the tier stands (`super::applying`).
//!
//! A side of the ladder is text: `LARP_QUALITY_ADAPTIVE_TIERS` or
//! [`DEFAULT`] for the tiers over 0, `LARP_QUALITY_ADAPTIVE_ECONOMY` or
//! [`ECONOMY`] for those under it, each from the tier next to 0 outwards,
//! tiers parted by `;`, each a list of `key=value` parted by `,`, the keys
//! and values those of the settings file; `off` is a side with no tier. A
//! tier keeps what the tiers between it and 0 gave. Only an option of the
//! title's block that takes effect while the title runs (`When::Now`) can be
//! in one: a change at the title's frame reset is a pause, and the world's
//! detail is the scale `larp_gpu::detailgov` moves itself.

use larp_game::settings::{SETTINGS, Setting, Target, When};

/// The tiers over 0 where `LARP_QUALITY_ADAPTIVE_TIERS` names none: options
/// the menu lists as untested, so a first guess at what shows most for what
/// it costs, to be set right by what the runs' logs say each tier did. The
/// first tier's values are the title's own or near them (it draws grass to
/// 0.8 and has ray-traced moving shadows on).
pub(super) const DEFAULT: &str = "grass_lod=1,rt_dynamic_shadows=on;\
     lighting_quality=high,particle_quality=high;\
     tree_quality=medium,pom_quality=high;\
     rt_directional_shadows=medium,tessellation=medium";

/// The tiers under 0 where `LARP_QUALITY_ADAPTIVE_ECONOMY` names none: as
/// much a first guess, at what saves the card most time for what it takes
/// from the picture. Left out of it on purpose: one screen-space sample
/// (blocky sun shadows are reported with it, `docs/recommended-settings.md`),
/// the volumetrics' and the water's presets (the title has them at
/// `custom`, and what `low` then is against that is not known), and
/// variable-rate shading (the layer ignores the shading rate).
pub(super) const ECONOMY: &str = "particle_quality=low,shadow_particle_shadows=off,water_reflection_ssr=off,decal_quality=medium;\
     small_cull_threshold=2,lighting_quality=low;\
     pom_quality=low,alpha_transmission=low,fur_display_quality=low,grass_lod=0.5;\
     small_cull_threshold=4,decal_quality=low,grass_lod=0.25";

/// The tiers a side may have (`larp_gpu::qualitytiers::TIERS_MOST`).
const TIERS_MOST: usize = larp_gpu::qualitytiers::TIERS_MOST;

/// A side's tiers, from the one next to 0 outwards: each its own values.
type Side = Vec<Vec<(&'static Setting, f64)>>;

/// The tiers' values: tier `n`'s own at `up[n - 1]`, tier `-n`'s at
/// `down[n - 1]`.
#[derive(Debug, Default)]
pub(super) struct Ladder {
    up: Side,
    down: Side,
}

impl Ladder {
    /// The ladder `up` and `down` spell, and why each entry left out was: a
    /// key that is no option, `lod_key` (the world's detail), an option that
    /// is not a field of the title's block or does not take effect while
    /// the title runs, a value that is none of the option's. A tier left
    /// with nothing is no tier.
    pub(super) fn parse(up: &str, down: &str, lod_key: &str) -> (Self, Vec<String>) {
        let mut skipped = Vec::new();
        let ladder = Self {
            up: Self::side(up, lod_key, &mut skipped),
            down: Self::side(down, lod_key, &mut skipped),
        };
        (ladder, skipped)
    }

    fn side(text: &str, lod_key: &str, skipped: &mut Vec<String>) -> Side {
        let mut tiers = Side::new();
        if ["off", "none", "0"]
            .iter()
            .any(|off| text.trim().eq_ignore_ascii_case(off))
        {
            return tiers;
        }
        for part in text.split(';') {
            let mut tier: Vec<(&'static Setting, f64)> = Vec::new();
            for entry in part.split(',').map(str::trim).filter(|e| !e.is_empty()) {
                match Self::entry(entry, lod_key) {
                    Ok((def, value)) => {
                        tier.retain(|(d, _)| d.key != def.key);
                        tier.push((def, value));
                    }
                    Err(why) => skipped.push(format!("`{entry}` left out: {why}")),
                }
            }
            if tier.is_empty() {
                continue;
            }
            if tiers.len() == TIERS_MOST {
                skipped.push(format!("tiers past the first {TIERS_MOST} left out"));
                break;
            }
            tiers.push(tier);
        }
        tiers
    }

    fn entry(entry: &str, lod_key: &str) -> Result<(&'static Setting, f64), String> {
        let (key, value) = entry
            .split_once('=')
            .ok_or_else(|| "not `key=value`".to_owned())?;
        let (key, value) = (key.trim(), value.trim());
        let def = SETTINGS
            .iter()
            .find(|s| s.key == key)
            .ok_or_else(|| "no option has that key".to_owned())?;
        if key == lod_key {
            return Err("the world's detail is moved by LARP_DETAIL_ADAPTIVE itself".to_owned());
        }
        if !matches!(def.target, Target::Field { .. }) {
            return Err("not a field of the title's settings block".to_owned());
        }
        if def.when != When::Now {
            return Err(
                "it takes effect at the title's frame reset or at the next start, not while the title runs"
                    .to_owned(),
            );
        }
        let choice = def
            .choices
            .iter()
            .find(|c| c.text.eq_ignore_ascii_case(value))
            .ok_or_else(|| {
                let values: Vec<&str> = def.choices.iter().map(|c| c.text).collect();
                format!("not a value of it ({})", values.join(", "))
            })?;
        Ok((def, choice.value))
    }

    /// How many tiers there are over the settings' own values, and under
    /// them.
    pub(super) fn count(&self) -> (u32, u32) {
        (self.up.len() as u32, self.down.len() as u32)
    }

    /// Whether a tier gives the option `key` a value.
    pub(super) fn governs(&self, key: &str) -> bool {
        self.up
            .iter()
            .chain(&self.down)
            .flatten()
            .any(|(def, _)| def.key == key)
    }

    /// Every option a tier of either side names, once, with what tier
    /// `tier` asks of it: the value of the tier farthest from 0, on `tier`'s
    /// side and no farther than it, that names it; `None` (what the
    /// settings ask for) where none does.
    pub(super) fn values(&self, tier: i32) -> Vec<(&'static Setting, Option<f64>)> {
        let mut out: Vec<(&'static Setting, Option<f64>)> = Vec::new();
        let depth = tier.unsigned_abs() as usize;
        for (side, on) in [(&self.up, tier > 0), (&self.down, tier < 0)] {
            for (n, values) in side.iter().enumerate() {
                for &(def, value) in values {
                    let value = (on && n < depth).then_some(value);
                    match out.iter_mut().find(|(d, _)| d.key == def.key) {
                        Some(found) => {
                            if value.is_some() {
                                found.1 = value;
                            }
                        }
                        None => out.push((def, value)),
                    }
                }
            }
        }
        out
    }

    /// The ladder as the log says it: `1: a=b, c=d; 2: e=f` for the tiers
    /// over 0, `-1: ...` for those under it.
    pub(super) fn text(&self) -> String {
        let side = |side: &Side, sign: i32| -> Vec<String> {
            side.iter()
                .enumerate()
                .map(|(n, values)| {
                    let values: Vec<String> = values
                        .iter()
                        .map(|(def, value)| format!("{}={}", def.key, number(def, *value)))
                        .collect();
                    format!("{}: {}", sign * (n as i32 + 1), values.join(", "))
                })
                .collect()
        };
        let mut tiers = side(&self.up, 1);
        tiers.extend(side(&self.down, -1));
        tiers.join("; ")
    }
}

/// A value of `def` as its choice's text.
pub(super) fn number(def: &Setting, value: f64) -> String {
    def.choices
        .iter()
        .find(|c| (c.value - value).abs() < 1e-4)
        .map_or_else(|| format!("{value}"), |c| c.text.to_owned())
}

#[cfg(test)]
mod tests {
    use larp_game::settings::{Setting, Target, When};

    use super::{DEFAULT, ECONOMY, Ladder, TIERS_MOST};

    const LOD_KEY: &str = "object_detail_distance";

    fn keys(values: &[(&'static Setting, Option<f64>)]) -> Vec<(&'static str, Option<f64>)> {
        values
            .iter()
            .map(|(def, value)| (def.key, *value))
            .collect()
    }

    /// The value tier `tier` asks of `key`.
    fn asked(ladder: &Ladder, tier: i32, key: &str) -> Option<f64> {
        ladder
            .values(tier)
            .iter()
            .find(|(def, _)| def.key == key)
            .expect("an option of the ladder")
            .1
    }

    /// The default ladder is whole on both sides: every entry an option of
    /// the title's block that takes effect while the title runs, with a
    /// value of its own choices.
    #[test]
    fn the_default_tier_ladder_names_only_options_that_change_while_the_title_runs() {
        let (ladder, skipped) = Ladder::parse(DEFAULT, ECONOMY, LOD_KEY);
        assert_eq!(skipped, Vec::<String>::new());
        assert_eq!(ladder.count(), (4, 4));
        for (def, _) in ladder.values(0) {
            assert!(matches!(def.target, Target::Field { .. }), "{}", def.key);
            assert_eq!(def.when, When::Now, "{}", def.key);
            assert!(ladder.governs(def.key));
            for tier in [-4, 4] {
                if let Some(value) = asked(&ladder, tier, def.key) {
                    assert!(def.choices.iter().any(|c| c.value == value), "{}", def.key);
                }
            }
        }
        // The top gives every option of its side a value, the bottom every
        // one of its own, and neither one of the other's alone.
        assert_eq!(
            ladder.values(4).iter().filter(|(_, v)| v.is_some()).count(),
            8
        );
        assert_eq!(
            ladder
                .values(-4)
                .iter()
                .filter(|(_, v)| v.is_some())
                .count(),
            10
        );
        assert_eq!(asked(&ladder, 4, "tree_quality"), Some(1.0));
        assert_eq!(asked(&ladder, -4, "tree_quality"), None);
        assert_eq!(asked(&ladder, -4, "small_cull_threshold"), Some(4.0));
        assert_eq!(asked(&ladder, 4, "small_cull_threshold"), None);
        // An option of both sides has each side's value.
        assert_eq!(asked(&ladder, 1, "grass_lod"), Some(1.0));
        assert_eq!(asked(&ladder, -2, "grass_lod"), None);
        assert_eq!(asked(&ladder, -3, "grass_lod"), Some(0.5));
        assert_eq!(asked(&ladder, -4, "grass_lod"), Some(0.25));
        assert_eq!(asked(&ladder, 2, "lighting_quality"), Some(2.0));
        assert_eq!(asked(&ladder, -2, "lighting_quality"), Some(0.0));
        assert!(!ladder.governs(LOD_KEY));
        assert!(!ladder.governs("mirror_quality"));
        assert!(!ladder.governs("ssro_sample_count"));
        assert_eq!(
            ladder.text(),
            "1: grass_lod=1, rt_dynamic_shadows=on; 2: lighting_quality=high, particle_quality=high; \
             3: tree_quality=medium, pom_quality=high; 4: rt_directional_shadows=medium, tessellation=medium; \
             -1: particle_quality=low, shadow_particle_shadows=off, water_reflection_ssr=off, decal_quality=medium; \
             -2: small_cull_threshold=2, lighting_quality=low; \
             -3: pom_quality=low, alpha_transmission=low, fur_display_quality=low, grass_lod=0.5; \
             -4: small_cull_threshold=4, decal_quality=low, grass_lod=0.25"
        );
    }

    /// A tier's values are its own and those of the tiers between it and 0;
    /// an option only a farther tier names is the settings' own (`None`),
    /// and tier 0 gives every option back.
    #[test]
    fn a_tier_ladder_gives_each_tier_its_values_and_those_between_it_and_the_settings() {
        let (ladder, skipped) = Ladder::parse(
            "grass_lod=1, lighting_quality=high; grass_lod=1.5 ;tree_quality=MEDIUM",
            "lighting_quality=low; decal_quality=low",
            LOD_KEY,
        );
        assert_eq!(skipped, Vec::<String>::new());
        assert_eq!(ladder.count(), (3, 2));
        let none = vec![
            ("grass_lod", None),
            ("lighting_quality", None),
            ("tree_quality", None),
            ("decal_quality", None),
        ];
        assert_eq!(keys(&ladder.values(0)), none);
        let at = |tier: i32| -> Vec<Option<f64>> {
            ladder.values(tier).iter().map(|(_, v)| *v).collect()
        };
        assert_eq!(at(1), vec![Some(1.0), Some(2.0), None, None]);
        assert_eq!(at(2), vec![Some(1.5), Some(2.0), None, None]);
        // A tier past its side's last is its last.
        for tier in [3, 9] {
            assert_eq!(at(tier), vec![Some(1.5), Some(2.0), Some(1.0), None]);
        }
        assert_eq!(at(-1), vec![None, Some(0.0), None, None]);
        for tier in [-2, -9] {
            assert_eq!(at(tier), vec![None, Some(0.0), None, Some(0.0)]);
        }
        // A side that is off has no tier, and the other is as it was.
        let (ladder, skipped) = Ladder::parse("off", "lighting_quality=low", LOD_KEY);
        assert_eq!((ladder.count(), skipped.len()), ((0, 1), 0));
        assert_eq!(
            keys(&ladder.values(-1)),
            vec![("lighting_quality", Some(0.0))]
        );
        assert_eq!(keys(&ladder.values(1)), vec![("lighting_quality", None)]);
        let (ladder, _) = Ladder::parse("grass_lod=1", " NONE ", LOD_KEY);
        assert_eq!(ladder.count(), (1, 0));
    }

    /// What cannot be in a tier is left out and said: no option, no value
    /// of it, the world's detail, one of the layer's own options, a change
    /// that waits for the title's frame reset or the next start. A tier
    /// left empty is no tier, and a side stops at its most.
    #[test]
    fn a_tier_ladder_leaves_out_what_does_not_change_while_the_title_runs() {
        let (ladder, skipped) = Ladder::parse(
            "nope=1, grass_lod=7, grass_lod, object_detail_distance=2, upscaler_mode=quality, mirror_quality=high, \
             rt_local_shadows=high ;; grass_lod=1.5",
            "off",
            LOD_KEY,
        );
        assert_eq!(skipped.len(), 7, "{skipped:?}");
        for (said, why) in skipped.iter().zip([
            "no option has that key",
            "not a value of it (0.25, 0.5, 0.75, 1, 1.5, 2, 4)",
            "not `key=value`",
            "LARP_DETAIL_ADAPTIVE",
            "not a field of the title's settings block",
            "frame reset",
            "next start",
        ]) {
            assert!(said.contains(why), "{said} / {why}");
        }
        assert_eq!(ladder.count(), (1, 0));
        assert_eq!(keys(&ladder.values(1)), vec![("grass_lod", Some(1.5))]);
        let (none, skipped) = Ladder::parse(" ; ,, ;", "", LOD_KEY);
        assert_eq!((none.count(), skipped.len()), ((0, 0), 0));
        // An option named twice in a tier has its last value.
        let (twice, _) = Ladder::parse("grass_lod=1,grass_lod=2", "off", LOD_KEY);
        assert_eq!(keys(&twice.values(1)), vec![("grass_lod", Some(2.0))]);
        let many = vec!["grass_lod=1"; TIERS_MOST + 3].join(";");
        let (ladder, skipped) = Ladder::parse(&many, &many, LOD_KEY);
        assert_eq!(ladder.count(), (TIERS_MOST as u32, TIERS_MOST as u32));
        assert_eq!(skipped.len(), 2);
    }
}
