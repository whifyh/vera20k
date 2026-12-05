//! Command-owned transport flights and repeat MiG sorties for offline Battlefield Assist.

use std::collections::{BTreeMap, BTreeSet};

use crate::map::entities::EntityCategory;
use crate::rules::object_type::ObjectCategory;
use crate::rules::ruleset::RuleSet;
use crate::sim::combat::TargetKind;
use crate::sim::intern::InternedId;
use crate::sim::mission::MissionType;
use crate::sim::superweapon::paradrop::{self, Payload};

use super::{
    BattlefieldAssist, BattlefieldAssistAction, FrameEffects, Simulation, live_assist_subject,
};

const TRANSPORT_BATCH_SIZE: u32 = 5;
const MIG_TYPE: &str = "BPLN";
const MIG_COUNT: i32 = 2;
const MIG_RECHARGE: i32 = 100;

#[derive(Debug, Clone, Default, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct BattlefieldAirSupport {
    drop_planes: BTreeSet<u64>,
    mig_enabled: bool,
    strikes: BTreeMap<u64, MigStrike>,
}

#[derive(Debug, Clone, Hash, serde::Serialize, serde::Deserialize)]
struct MigStrike {
    next_launch: u32,
    aircraft: Vec<u64>,
}

impl BattlefieldAssist {
    pub(in crate::sim::world) fn mig_enabled(&self) -> bool {
        self.air_support.mig_enabled
    }
}

impl Simulation {
    pub(crate) fn battlefield_air_support_for_save(&self) -> Option<&BattlefieldAirSupport> {
        let air = &self.session.battlefield_assist.air_support;
        (air.mig_enabled || !air.drop_planes.is_empty()).then_some(air)
    }

    pub(crate) fn restore_battlefield_air_support(&mut self, mut air: BattlefieldAirSupport) {
        if !self.battlefield_assist_mode() {
            return;
        }
        let house = self.session.current_house();
        let own_mission_aircraft = |id| {
            self.substrate.entities.get(id).is_some_and(|entity| {
                Some(entity.owner()) == house
                    && entity.category() == EntityCategory::Aircraft
                    && entity.is_mission_only()
            })
        };
        air.drop_planes.retain(|&id| own_mission_aircraft(id));
        if !air.mig_enabled || house.is_none() {
            air.strikes.clear();
        } else {
            air.strikes.retain(|&target, strike| {
                strike.aircraft.retain(|&id| {
                    !air.drop_planes.contains(&id)
                        && (!self.substrate.entities.contains(id) || own_mission_aircraft(id))
                });
                self.substrate
                    .entities
                    .get(target)
                    .is_some_and(live_assist_subject)
            });
        }
        self.session.battlefield_assist.air_support = air;
    }

    pub(super) fn battlefield_transport_drop(
        &mut self,
        house: InternedId,
        unit: u32,
        cell: (u16, u16),
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some(unit) = rules
            .all_objects()
            .nth(unit as usize)
            .filter(|unit| unit.category != ObjectCategory::Building)
        else {
            return false;
        };
        if !self.battlefield_airdrop_contains(cell) {
            return false;
        }
        let plane = if rules.ares_form() {
            paradrop::house_paradrop_plane(&self.interner, &self.houses, rules, house)
        } else {
            paradrop::PDPLANE
        };
        if rules
            .object_in_category(ObjectCategory::Aircraft, plane)
            .is_none()
        {
            return false;
        }
        paradrop::send_planes(
            self,
            rules,
            house,
            plane,
            MissionType::ParadropApproach,
            cell,
            Payload::Battlefield(unit, TRANSPORT_BATCH_SIZE),
            effects,
        )
    }

    pub(crate) fn track_battlefield_drop_plane(&mut self, id: u64) {
        self.session
            .battlefield_assist
            .air_support
            .drop_planes
            .insert(id);
    }

    pub(crate) fn forget_battlefield_drop_plane(&mut self, id: u64) {
        self.session
            .battlefield_assist
            .air_support
            .drop_planes
            .remove(&id);
    }

    pub(crate) fn is_battlefield_drop_plane(&self, id: u64) -> bool {
        self.session
            .battlefield_assist
            .air_support
            .drop_planes
            .contains(&id)
    }

    /// Whether the offline player's J hotkey controls MiG strikes.
    pub fn battlefield_mig_enabled(&self) -> bool {
        self.session.battlefield_assist.mig_enabled()
    }

    pub fn battlefield_mig_has_targets(&self) -> bool {
        !self
            .session
            .battlefield_assist
            .air_support
            .strikes
            .is_empty()
    }

    pub fn battlefield_mig_is_target(&self, id: u64) -> bool {
        self.session
            .battlefield_assist
            .air_support
            .strikes
            .contains_key(&id)
    }

    pub fn battlefield_mig_actions(
        &self,
        ids: impl IntoIterator<Item = u64>,
    ) -> Vec<BattlefieldAssistAction> {
        let targets: Vec<_> = ids
            .into_iter()
            .filter(|&id| {
                self.battlefield_mig_is_target(id) || self.battlefield_can_mark_mig_target(id)
            })
            .collect();
        let marked = !targets.iter().all(|&id| self.battlefield_mig_is_target(id));
        targets
            .into_iter()
            .filter_map(|id| {
                (self.battlefield_mig_is_target(id) != marked)
                    .then_some(BattlefieldAssistAction::SetMigTarget { id, marked })
            })
            .collect()
    }

    fn battlefield_can_mark_mig_target(&self, id: u64) -> bool {
        self.substrate
            .entities
            .get(id)
            .is_some_and(|entity| live_assist_subject(entity) && !entity.in_limbo())
    }

    pub(super) fn set_battlefield_mig_strikes(
        &mut self,
        enabled: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let air = &mut self.session.battlefield_assist.air_support;
        if std::mem::replace(&mut air.mig_enabled, enabled) == enabled {
            return false;
        }
        if !enabled {
            let strikes = std::mem::take(&mut air.strikes);
            for strike in strikes.into_values() {
                self.withdraw_battlefield_migs(strike.aircraft, rules, effects);
            }
        }
        true
    }

    pub(super) fn set_battlefield_mig_target(
        &mut self,
        id: u64,
        marked: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        if !self.battlefield_mig_enabled() {
            return false;
        }
        if marked && self.battlefield_can_mark_mig_target(id) {
            let now = self.session.binary_frame();
            let strikes = &mut self.session.battlefield_assist.air_support.strikes;
            if let std::collections::btree_map::Entry::Vacant(entry) = strikes.entry(id) {
                entry.insert(MigStrike {
                    next_launch: now,
                    aircraft: Vec::new(),
                });
                return true;
            }
        } else if !marked
            && let Some(strike) = self
                .session
                .battlefield_assist
                .air_support
                .strikes
                .remove(&id)
        {
            self.withdraw_battlefield_migs(strike.aircraft, rules, effects);
            return true;
        }
        false
    }

    pub(in crate::sim::world) fn tick_battlefield_mig_strikes(
        &mut self,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        if !self.battlefield_mig_has_targets() {
            return;
        }
        let Some(house) = self.session.current_house().filter(|house| {
            self.houses
                .get(house)
                .is_some_and(|house| !house.is_defeated())
        }) else {
            self.set_battlefield_mig_strikes(false, rules, effects);
            return;
        };
        let settings = rules
            .object_in_category(ObjectCategory::Infantry, "BORIS")
            .map(|boris| &boris.airstrike);
        let mig_type = settings
            .and_then(|settings| settings.normal_type.as_deref())
            .unwrap_or(MIG_TYPE);
        let count = settings.map_or(MIG_COUNT, |settings| settings.normal_count.clamp(1, 4));
        let recharge =
            settings.map_or(MIG_RECHARGE, |settings| settings.normal_recharge.max(1)) as u32;
        let ready_type = rules
            .object_in_category(ObjectCategory::Aircraft, mig_type)
            .is_some();
        let now = self.session.binary_frame();
        let mut strikes = std::mem::take(&mut self.session.battlefield_assist.air_support.strikes);
        strikes.retain(|&target, strike| {
            if !self
                .substrate
                .entities
                .get(target)
                .is_some_and(live_assist_subject)
            {
                self.withdraw_battlefield_migs(
                    std::mem::take(&mut strike.aircraft),
                    rules,
                    effects,
                );
                return false;
            }
            // Only aircraft that still have this target keep the sortie busy.
            let was_attacking = !strike.aircraft.is_empty();
            strike.aircraft.retain(|&id| {
                self.substrate.entities.get(id).is_some_and(|entity| {
                    live_assist_subject(entity)
                        && entity.attack_target.target() == Some(TargetKind::Entity(target))
                })
            });
            if was_attacking && strike.aircraft.is_empty() {
                strike.next_launch = now.wrapping_add(recharge);
            }
            if ready_type
                && self.battlefield_can_mark_mig_target(target)
                && strike.aircraft.is_empty()
                && now.wrapping_sub(strike.next_launch) as i32 >= 0
            {
                strike.aircraft = self
                    .spawn_airstrike_aircraft(
                        house,
                        TargetKind::Entity(target),
                        None,
                        mig_type,
                        count,
                        rules,
                        effects,
                    )
                    .aircraft;
                strike.next_launch = now.wrapping_add(recharge);
            }
            true
        });
        self.session.battlefield_assist.air_support.strikes = strikes;
    }

    fn withdraw_battlefield_migs(
        &mut self,
        aircraft: Vec<u64>,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        for id in aircraft {
            if !self
                .substrate
                .entities
                .get(id)
                .is_some_and(live_assist_subject)
            {
                continue;
            }
            let _ = self.assign_target_represented(id, None, rules, effects);
            self.assign_aircraft_destination(id, None, rules, effects);
            crate::sim::world::queue_and_commence(
                &mut self.substrate,
                &self.interner,
                &self.houses,
                self.map.resolved_terrain.as_ref(),
                self.session.binary_frame(),
                id,
                MissionType::Retreat,
                rules,
            );
        }
    }
}
