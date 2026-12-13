//! The quality tiers' values (`LARP_QUALITY_ADAPTIVE`; prototype): which
//! options of the title's settings block each tier gives a better value,
//! over what the settings file asks for.
//!
//! `larp_gpu::qualitytiers` decides the tier from the card's load; the
//! settings hand its values to the title's settings manager
//! (`super::tier_once`) and keep them in every block the title makes
//! current while the tier stands (`super::applying`).
//!
//! A ladder is text, `LARP_QUALITY_ADAPTIVE_TIERS` or [`DEFAULT`]: tiers
//! from the first up, parted by `;`, each a list of `key=value` parted by
//! `,`, the keys and values those of the settings file. A tier keeps what
//! the tiers under it gave. Only an option of the title's block that takes
//! effect while the title runs (`When::Now`) can be in one: a change at the
//! title's frame reset is a pause, and the world's detail is the scale
//! `larp_gpu::detailgov` moves itself.

use larp_game::settings::{SETTINGS, Setting, Target, When};

/// The ladder where `LARP_QUALITY_ADAPTIVE_TIERS` names none: options the
/// menu lists as untested, so a first guess at what shows most for what it
/// costs, to be set right by what the runs' logs say each tier did. The
/// first tier's values are the title's own or near them (it draws grass to
/// 0.8 and has ray-traced moving shadows on).
pub(super) const DEFAULT: &str = "grass_lod=1,rt_dynamic_shadows=on;\
     lighting_quality=high,particle_quality=high;\
     tree_quality=medium,pom_quality=high;\
     rt_directional_shadows=medium,tessellation=medium";

/// The tiers a ladder may have (`larp_gpu::qualitytiers::TIERS_MOST`).
const TIERS_MOST: usize = larp_gpu::qualitytiers::TIERS_MOST;

/// The tiers' values: tier `n`'s own at `tiers[n - 1]`.
#[derive(Debug, Default)]
pub(super) struct Ladder {
    tiers: Vec<Vec<(&'static Setting, f64)>>,
}

impl Ladder {
    /// The ladder `text` spells, and why each entry left out was: a key
    /// that is no option, `lod_key` (the world's detail), an option that is
    /// not a field of the title's block or does not take effect while the
    /// title runs, a value that is none of the option's. A tier left with
    /// nothing is no tier.
    pub(super) fn parse(text: &str, lod_key: &str) -> (Self, Vec<String>) {
        let mut skipped = Vec::new();
        let mut tiers = Vec::new();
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
        (Self { tiers }, skipped)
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

    /// How many tiers there are over the settings' own values.
    pub(super) fn count(&self) -> u32 {
        self.tiers.len() as u32
    }

    /// Whether a tier gives the option `key` a value.
    pub(super) fn governs(&self, key: &str) -> bool {
        self.tiers.iter().flatten().any(|(def, _)| def.key == key)
    }

    /// Every option a tier names, once, with what tier `tier` asks of it:
    /// the value of the highest tier up to `tier` that names it, `None`
    /// (what the settings ask for) where none does.
    pub(super) fn values(&self, tier: u32) -> Vec<(&'static Setting, Option<f64>)> {
        let mut out: Vec<(&'static Setting, Option<f64>)> = Vec::new();
        for (n, values) in self.tiers.iter().enumerate() {
            for &(def, value) in values {
                let value = (n < tier as usize).then_some(value);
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
        out
    }

    /// The ladder as the log says it: `1: a=b, c=d; 2: e=f`.
    pub(super) fn text(&self) -> String {
        let tiers: Vec<String> = self
            .tiers
            .iter()
            .enumerate()
            .map(|(n, values)| {
                let values: Vec<String> = values
                    .iter()
                    .map(|(def, value)| format!("{}={}", def.key, number(def, *value)))
                    .collect();
                format!("{}: {}", n + 1, values.join(", "))
            })
            .collect();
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
    use larp_game::settings::{Target, When};

    use super::{DEFAULT, Ladder, TIERS_MOST};

    const LOD_KEY: &str = "object_detail_distance";

    fn keys(
        values: &[(&'static larp_game::settings::Setting, Option<f64>)],
    ) -> Vec<(&'static str, Option<f64>)> {
        values
            .iter()
            .map(|(def, value)| (def.key, *value))
            .collect()
    }

    /// The default ladder is whole: every entry an option of the title's
    /// block that takes effect while the title runs, with a value of its
    /// own choices.
    #[test]
    fn the_default_tier_ladder_names_only_options_that_change_while_the_title_runs() {
        let (ladder, skipped) = Ladder::parse(DEFAULT, LOD_KEY);
        assert_eq!(skipped, Vec::<String>::new());
        assert_eq!(ladder.count(), 4);
        let top = ladder.values(ladder.count());
        assert_eq!(top.len(), 8);
        for (def, value) in &top {
            assert!(matches!(def.target, Target::Field { .. }), "{}", def.key);
            assert_eq!(def.when, When::Now, "{}", def.key);
            let value = value.expect("the top tier gives every option of the ladder a value");
            assert!(def.choices.iter().any(|c| c.value == value), "{}", def.key);
            assert!(ladder.governs(def.key));
        }
        assert!(!ladder.governs(LOD_KEY));
        assert!(!ladder.governs("mirror_quality"));
        assert_eq!(
            ladder.text(),
            "1: grass_lod=1, rt_dynamic_shadows=on; 2: lighting_quality=high, particle_quality=high; \
             3: tree_quality=medium, pom_quality=high; 4: rt_directional_shadows=medium, tessellation=medium"
        );
    }

    /// A tier's values are its own and those of the tiers under it; an
    /// option only a higher tier names is the settings' own (`None`), and
    /// tier 0 gives every option back.
    #[test]
    fn a_tier_ladder_gives_each_tier_its_values_and_those_under_it() {
        let (ladder, skipped) = Ladder::parse(
            "grass_lod=1, lighting_quality=high; grass_lod=1.5 ;tree_quality=MEDIUM",
            LOD_KEY,
        );
        assert_eq!(skipped, Vec::<String>::new());
        assert_eq!(ladder.count(), 3);
        assert_eq!(
            keys(&ladder.values(0)),
            vec![
                ("grass_lod", None),
                ("lighting_quality", None),
                ("tree_quality", None)
            ]
        );
        assert_eq!(
            keys(&ladder.values(1)),
            vec![
                ("grass_lod", Some(1.0)),
                ("lighting_quality", Some(2.0)),
                ("tree_quality", None)
            ]
        );
        assert_eq!(
            keys(&ladder.values(2)),
            vec![
                ("grass_lod", Some(1.5)),
                ("lighting_quality", Some(2.0)),
                ("tree_quality", None)
            ]
        );
        // A tier over the ladder's top is its top.
        for tier in [3, 9] {
            assert_eq!(
                keys(&ladder.values(tier)),
                vec![
                    ("grass_lod", Some(1.5)),
                    ("lighting_quality", Some(2.0)),
                    ("tree_quality", Some(1.0))
                ]
            );
        }
    }

    /// What cannot be in a tier is left out and said: no option, no value
    /// of it, the world's detail, one of the layer's own options, a change
    /// that waits for the title's frame reset or the next start. A tier
    /// left empty is no tier, and the ladder stops at its most.
    #[test]
    fn a_tier_ladder_leaves_out_what_does_not_change_while_the_title_runs() {
        let (ladder, skipped) = Ladder::parse(
            "nope=1, grass_lod=7, grass_lod, object_detail_distance=2, upscaler_mode=quality, mirror_quality=high, \
             rt_local_shadows=high ;; grass_lod=1.5",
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
        assert_eq!(ladder.count(), 1);
        assert_eq!(keys(&ladder.values(1)), vec![("grass_lod", Some(1.5))]);
        let (none, skipped) = Ladder::parse(" ; ,, ;", LOD_KEY);
        assert_eq!((none.count(), skipped.len()), (0, 0));
        // An option named twice in a tier has its last value.
        let (twice, _) = Ladder::parse("grass_lod=1,grass_lod=2", LOD_KEY);
        assert_eq!(keys(&twice.values(1)), vec![("grass_lod", Some(2.0))]);
        let many = vec!["grass_lod=1"; TIERS_MOST + 3].join(";");
        let (ladder, skipped) = Ladder::parse(&many, LOD_KEY);
        assert_eq!(ladder.count() as usize, TIERS_MOST);
        assert_eq!(skipped.len(), 1);
    }
}
