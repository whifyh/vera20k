//! Timed poison and weakness applied by offline Player Protection.

use std::collections::BTreeMap;

use super::{FrameEffects, ProtectionEffect, ProtectionEffects, Simulation, live_assist_subject};
use crate::map::entities::EntityCategory;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags};
use crate::util::{fixed_math::RA2_LOGIC_FRAMES_PER_SECOND, save_codec};

const POISON_DURATION_FRAMES: u32 = 240 * RA2_LOGIC_FRAMES_PER_SECOND;
const RADIATION_INF_DEATH: i32 = 7; // [General] InfantryNuked

#[derive(Debug, Clone, Copy, Hash, serde::Serialize, serde::Deserialize)]
struct Poison {
    full_health: i32,
    last_frame: u32,
    remaining_frames: u32,
}

impl Poison {
    fn new(full_health: i32, frame: u32) -> Self {
        Self {
            full_health,
            last_frame: frame,
            remaining_frames: POISON_DURATION_FRAMES,
        }
    }

    fn damage(&mut self, frame: u32, current_health: i32) -> i32 {
        let elapsed = frame.wrapping_sub(self.last_frame);
        if elapsed as i32 <= 0 {
            return 0;
        }
        self.last_frame = frame;
        // Subtract rounded cumulative totals so partial HP carries across ticks
        // and the total never exceeds 70% of maximum health.
        let cumulative = |remaining| {
            u64::from(POISON_DURATION_FRAMES - remaining) * self.full_health as u64 * 7
                / (10 * u64::from(POISON_DURATION_FRAMES))
        };
        let previous = cumulative(self.remaining_frames);
        self.remaining_frames = self.remaining_frames.saturating_sub(elapsed);
        (cumulative(self.remaining_frames) - previous).min(current_health as u64) as i32
    }
}

#[derive(serde::Deserialize)]
struct LegacyPoison {
    full_health: i32,
    last_frame: u32,
    remainder: u32,
}

#[derive(serde::Deserialize)]
struct LegacyProtectionDebuffs {
    poison: Option<LegacyPoison>,
    weakened_until: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, Hash, serde::Serialize, serde::Deserialize)]
pub struct ProtectionDebuffs {
    poison: Option<Poison>,
    weakened_until: Option<u32>,
}

impl ProtectionDebuffs {
    pub fn is_poisoned(&self) -> bool {
        self.poison.is_some()
    }

    pub fn is_weakened(&self) -> bool {
        self.weakened_until.is_some()
    }

    fn is_active(&self) -> bool {
        self.is_poisoned() || self.is_weakened()
    }
}

impl Simulation {
    pub fn battlefield_assist_has_debuffs(&self) -> bool {
        !self.session.battlefield_assist.debuffs.is_empty()
    }

    pub fn battlefield_assist_debuffs(&self, id: u64) -> Option<&ProtectionDebuffs> {
        self.session.battlefield_assist.debuffs.get(&id)
    }

    pub(in crate::sim::world) fn battlefield_assist_is_poisoned(&self, id: u64) -> bool {
        self.battlefield_assist_debuffs(id)
            .is_some_and(ProtectionDebuffs::is_poisoned)
    }

    pub(crate) fn battlefield_debuffs_for_save(&self) -> Option<&BTreeMap<u64, ProtectionDebuffs>> {
        self.battlefield_assist_has_debuffs()
            .then_some(&self.session.battlefield_assist.debuffs)
    }

    pub(crate) fn restore_legacy_battlefield_debuffs(
        &mut self,
        data: &[u8],
    ) -> Result<(), save_codec::Error> {
        let legacy: BTreeMap<u64, LegacyProtectionDebuffs> = save_codec::deserialize(data)?;
        let frame = self.session.binary_frame();
        self.restore_battlefield_debuffs(
            legacy
                .into_iter()
                .map(|(id, status)| {
                    // Old saves record the last tick and a fraction. Start the
                    // timed effect at load since its original start is unknown.
                    let poison = status.poison.filter(|poison| {
                        poison.remainder < 120 * RA2_LOGIC_FRAMES_PER_SECOND
                            && frame.wrapping_sub(poison.last_frame) as i32 >= 0
                    });
                    (
                        id,
                        ProtectionDebuffs {
                            poison: poison.map(|poison| Poison::new(poison.full_health, frame)),
                            weakened_until: status.weakened_until,
                        },
                    )
                })
                .collect(),
        );
        Ok(())
    }

    pub(crate) fn restore_battlefield_debuffs(&mut self, mut debuffs: BTreeMap<u64, ProtectionDebuffs>) {
        if !self.battlefield_assist_mode() {
            return;
        }
        let frame = self.session.binary_frame();
        debuffs.retain(|&id, status| {
            status.poison = status.poison.filter(|poison| {
                poison.full_health > 0
                    && (1..=POISON_DURATION_FRAMES).contains(&poison.remaining_frames)
                    && frame.wrapping_sub(poison.last_frame) as i32 >= 0
            });
            status.weakened_until = status
                .weakened_until
                .filter(|until| until.wrapping_sub(frame) <= super::PROTECTION_EFFECT_FRAMES);
            let Some(actor) = self
                .substrate
                .entities
                .get(id)
                .filter(|a| live_assist_subject(&self.substrate.entities, a))
                .map(|_| ())
                .and_then(|_| self.substrate.entities.get_mut(id))
            else {
                return false;
            };
            actor.set_battlefield_weakened(status.is_weakened());
            status.is_active()
        });
        self.session.battlefield_assist.debuffs = debuffs;
    }

    pub(super) fn apply_protection_debuffs(
        &mut self,
        attacker: u64,
        responses: ProtectionEffects,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        let poison = responses.contains(ProtectionEffect::Poison);
        let weaken = responses.contains(ProtectionEffect::Weaken);
        if !poison && !weaken {
            return;
        }
        let Some(actor) = self
            .substrate
            .entities
            .get(attacker)
            .filter(|actor| live_assist_subject(&self.substrate.entities, actor))
        else {
            return;
        };
        let full_health = poison
            .then(|| {
                self.object_type(actor.type_ref(), rules)
                    .map(|kind| kind.strength)
            })
            .flatten()
            .filter(|&strength| strength > 0);
        if !weaken && full_health.is_none() {
            return;
        }

        let frame = self.session.binary_frame();
        let status = self
            .session
            .battlefield_assist
            .debuffs
            .entry(attacker)
            .or_default();
        if let Some(full_health) = full_health {
            status.poison.get_or_insert(Poison::new(full_health, frame));
        }
        if weaken && status.weakened_until.is_none() {
            status.weakened_until = Some(frame.wrapping_add(super::PROTECTION_EFFECT_FRAMES));
            self.substrate
                .entities
                .get_mut(attacker)
                .unwrap()
                .set_battlefield_weakened(true);
            self.refresh_object_sight(attacker, rules, 0, effects);
        }
    }

    pub(in crate::sim::world) fn tick_protection_debuffs(
        &mut self,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        if !self.battlefield_assist_has_debuffs() {
            return;
        }
        let frame = self.session.binary_frame();
        let mut hits = Vec::new();
        let mut restored_sight = Vec::new();
        self.session
            .battlefield_assist
            .debuffs
            .retain(|&id, status| {
                let Some(_) = self
                    .substrate
                    .entities
                    .get(id)
                    .filter(|actor| live_assist_subject(&self.substrate.entities, actor))
                else {
                    return false;
                };
                if let Some(poison) = &mut status.poison {
                    let damage =
                        poison.damage(frame, self.substrate.entities.health(id).unwrap().current());
                    if damage > 0 {
                        hits.push((id, damage));
                    }
                    if poison.remaining_frames == 0 {
                        status.poison = None;
                    }
                }
                if status
                    .weakened_until
                    .is_some_and(|until| frame.wrapping_sub(until) as i32 >= 0)
                {
                    status.weakened_until = None;
                    self.substrate
                        .entities
                        .get_mut(id)
                        .unwrap()
                        .set_battlefield_weakened(false);
                    restored_sight.push(id);
                }
                status.is_active()
            });

        for id in restored_sight {
            self.refresh_object_sight(id, rules, 0, effects);
        }

        if !hits.is_empty() {
            // A null warhead and ignoreDefenses deliver exact HP loss through
            // the usual health and death receivers without a weapon hit.
            let warhead = self.interner.intern("");
            for (id, damage) in hits {
                let Some(actor) = self
                    .substrate
                    .entities
                    .get(id)
                    .filter(|actor| live_assist_subject(&self.substrate.entities, actor))
                else {
                    continue;
                };
                let event = EntityDamageEvent {
                    infantry_death_override: (actor.category() == EntityCategory::Infantry)
                        .then_some(RADIATION_INF_DEATH),
                    ..EntityDamageEvent::direct_receiver(
                        id,
                        damage,
                        0,
                        RAD_NO_ATTACKER,
                        None,
                        warhead,
                        ReceiverCallFlags {
                            ignore_defenses: true,
                            arg6: false,
                        },
                    )
                };
                self.commit_direct_damage_receiver(rules, registry, event, effects);
            }
        }
    }
}
