//! Command-owned transport flights and repeated strikes for offline Battlefield Assist.

use std::collections::{BTreeMap, BTreeSet};

use crate::map::entities::EntityCategory;
use crate::rules::locomotor_type::LocomotorKind;
use crate::rules::object_type::{ObjectCategory, ObjectType, TechnoTypeCategory};
use crate::rules::ruleset::RuleSet;
use crate::rules::terrain_rules::LandType;
use crate::sim::combat::{TargetKind, combat_weapon};
use crate::sim::components::DriveCoord;
use crate::sim::intern::InternedId;
use crate::sim::mission::MissionType;
use crate::sim::movement::{air_movement, ground_pose};
use crate::sim::superweapon::paradrop::{self, Payload};

use crate::sim::world::PlacementEvidence;
use crate::sim::world::world_spawn::construct_object_limbo_at_height;
use crate::util::direction_tables::facing16_between;
use crate::util::fixed_math::ra2_speed_to_leptons_per_frame;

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
    strikes_enabled: bool,
    strikes: BTreeMap<u64, AirStrike>,
}

#[derive(Debug, Clone, Hash, serde::Serialize, serde::Deserialize)]
struct AirStrike {
    next_launch: u32,
    aircraft: Vec<u64>,
}

impl BattlefieldAssist {
    pub(in crate::sim::world) fn strikes_enabled(&self) -> bool {
        self.air_support.strikes_enabled
    }

    pub(crate) fn is_osprey_strike_target(
        &self,
        aircraft: &ObjectType,
        plane: u64,
        target: u64,
    ) -> bool {
        is_osprey(aircraft)
            && self
                .air_support
                .strikes
                .get(&target)
                .is_some_and(|strike| strike.aircraft.contains(&plane))
    }
}

impl Simulation {
    pub(crate) fn battlefield_air_support_for_save(&self) -> Option<&BattlefieldAirSupport> {
        let air = &self.session.battlefield_assist.air_support;
        (air.strikes_enabled || !air.drop_planes.is_empty()).then_some(air)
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
        if !air.strikes_enabled || house.is_none() {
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
                    .is_some_and(|e| live_assist_subject(&self.substrate.entities, e))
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

    /// Whether the offline player's J hotkey marks air strike targets.
    pub fn battlefield_strikes_enabled(&self) -> bool {
        self.session.battlefield_assist.strikes_enabled()
    }

    pub fn battlefield_strikes_have_targets(&self) -> bool {
        !self
            .session
            .battlefield_assist
            .air_support
            .strikes
            .is_empty()
    }

    /// A temporary combat plane on a custom strike leaves when its run ends.
    pub(in crate::sim::world) fn battlefield_strike_owns_plane(&self, id: u64) -> bool {
        self.battlefield_strike_aircraft().is_some()
            && self
                .session
                .battlefield_assist
                .air_support
                .strikes
                .values()
                .any(|strike| strike.aircraft.contains(&id))
    }

    pub fn battlefield_strike_is_target(&self, id: u64) -> bool {
        self.session
            .battlefield_assist
            .air_support
            .strikes
            .contains_key(&id)
    }

    pub fn battlefield_strike_actions(
        &self,
        ids: impl IntoIterator<Item = u64>,
        rules: &RuleSet,
    ) -> Vec<BattlefieldAssistAction> {
        let aircraft = self.battlefield_strike_aircraft_type(rules);
        let targets: Vec<_> = ids
            .into_iter()
            .filter(|&id| {
                self.battlefield_strike_is_target(id)
                    || self.battlefield_can_mark_strike_target(id, aircraft, rules)
            })
            .collect();
        let marked = !targets
            .iter()
            .all(|&id| self.battlefield_strike_is_target(id));
        targets
            .into_iter()
            .filter_map(|id| {
                (self.battlefield_strike_is_target(id) != marked)
                    .then_some(BattlefieldAssistAction::SetMigTarget { id, marked })
            })
            .collect()
    }

    /// Rules registry identity of the chosen aircraft. None selects Boris' MiGs.
    pub fn battlefield_strike_aircraft(&self) -> Option<u32> {
        self.session.battlefield_assist.strike_aircraft
    }

    pub(crate) fn restore_battlefield_strike_aircraft(&mut self, aircraft: u32) {
        if self.battlefield_assist_mode() {
            self.session.battlefield_assist.strike_aircraft = Some(aircraft);
        }
    }

    /// Attack aircraft and independent rocket flights offered by the active rules.
    pub fn battlefield_strike_choices(rules: &RuleSet) -> impl Iterator<Item = (u32, &ObjectType)> {
        let mig_type = boris_mig_type(rules);
        rules
            .all_objects()
            .enumerate()
            .filter_map(move |(index, unit)| {
                (!unit.id.eq_ignore_ascii_case(mig_type) && is_strike_aircraft(unit, rules))
                    .then_some((index as u32, unit))
            })
    }

    pub(super) fn set_battlefield_strike_aircraft(
        &mut self,
        aircraft: Option<u32>,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        if aircraft == self.battlefield_strike_aircraft()
            || aircraft.is_some_and(|index| strike_aircraft(rules, index).is_none())
        {
            return false;
        }
        self.session.battlefield_assist.strike_aircraft = aircraft;
        let strikes = &mut self.session.battlefield_assist.air_support.strikes;
        let flights: Vec<_> = strikes
            .values_mut()
            .flat_map(|strike| std::mem::take(&mut strike.aircraft))
            .collect();
        self.withdraw_battlefield_strike_planes(flights, rules, effects);
        true
    }

    fn battlefield_strike_aircraft_type<'r>(&self, rules: &'r RuleSet) -> Option<&'r ObjectType> {
        self.battlefield_strike_aircraft()
            .and_then(|index| strike_aircraft(rules, index))
            .or_else(|| rules.object_in_category(ObjectCategory::Aircraft, boris_mig_type(rules)))
    }

    fn battlefield_can_mark_strike_target(
        &self,
        id: u64,
        aircraft: Option<&ObjectType>,
        rules: &RuleSet,
    ) -> bool {
        let Some((target, status)) = self.substrate.entities.get_with_status(id) else {
            return false;
        };
        if !live_assist_subject(&self.substrate.entities, target)
            || self.substrate.entities.in_limbo(target.stable_id())
        {
            return false;
        }
        let Some(aircraft) = aircraft else {
            return true;
        };
        let terrain = self.map.resolved_terrain.as_ref();
        if aircraft.locomotor == LocomotorKind::Rocket || is_osprey(aircraft) {
            return !air_movement::is_high_flying(
                target,
                status,
                terrain,
                Some((rules, &self.interner)),
            );
        }
        if aircraft.land_targeting != 1 {
            return true;
        }
        // Other naval strike choices use their native water-target gate.
        let Some(target_type) = self.interner.object_type(target.type_ref(), rules) else {
            return false;
        };
        let facts = combat_weapon::techno_target_facts(
            target,
            status,
            target_type,
            terrain,
            false,
            self.session.binary_frame() as i32,
            rules,
            &self.interner,
        );
        matches!(facts, combat_weapon::TargetFacts::Techno { cell_land_type, on_bridge: false, .. }
            if cell_land_type == LandType::Water.as_index() || cell_land_type == LandType::Beach.as_index())
            && !air_movement::is_high_flying(target, status, terrain, Some((rules, &self.interner)))
            && combat_weapon::select_naval_targeting_weapon(aircraft, Some(&facts)) >= 0
    }

    pub(super) fn set_battlefield_strikes(
        &mut self,
        enabled: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let air = &mut self.session.battlefield_assist.air_support;
        if std::mem::replace(&mut air.strikes_enabled, enabled) == enabled {
            return false;
        }
        if !enabled {
            let strikes = std::mem::take(&mut air.strikes);
            for strike in strikes.into_values() {
                self.withdraw_battlefield_strike_planes(strike.aircraft, rules, effects);
            }
        }
        true
    }

    pub(super) fn set_battlefield_strike_target(
        &mut self,
        id: u64,
        marked: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        if !self.battlefield_strikes_enabled() {
            return false;
        }
        if marked
            && self.battlefield_can_mark_strike_target(
                id,
                self.battlefield_strike_aircraft_type(rules),
                rules,
            )
        {
            let now = self.session.binary_frame();
            let strikes = &mut self.session.battlefield_assist.air_support.strikes;
            if let std::collections::btree_map::Entry::Vacant(entry) = strikes.entry(id) {
                entry.insert(AirStrike {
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
            self.withdraw_battlefield_strike_planes(strike.aircraft, rules, effects);
            return true;
        }
        false
    }

    pub(in crate::sim::world) fn tick_battlefield_strikes(
        &mut self,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        if !self.battlefield_strikes_have_targets() {
            return;
        }
        let Some(house) = self.session.current_house().filter(|house| {
            self.houses
                .get(house)
                .is_some_and(|house| !house.is_defeated())
        }) else {
            self.set_battlefield_strikes(false, rules, effects);
            return;
        };
        let settings = rules
            .object_in_category(ObjectCategory::Infantry, "BORIS")
            .map(|boris| &boris.airstrike);
        let aircraft = self.battlefield_strike_aircraft_type(rules);
        let count = settings.map_or(MIG_COUNT, |settings| settings.normal_count.clamp(1, 4));
        let recharge =
            settings.map_or(MIG_RECHARGE, |settings| settings.normal_recharge.max(1)) as u32;
        let now = self.session.binary_frame();
        let mut strikes = std::mem::take(&mut self.session.battlefield_assist.air_support.strikes);
        strikes.retain(|&target, strike| {
            if !self
                .substrate
                .entities
                .get(target)
                .is_some_and(|e| live_assist_subject(&self.substrate.entities, e))
            {
                self.withdraw_battlefield_strike_planes(
                    std::mem::take(&mut strike.aircraft),
                    rules,
                    effects,
                );
                return false;
            }
            // Aircraft follow the object. Rockets own a fixed impact point and
            // stay active until the native flight ends.
            let was_attacking = !strike.aircraft.is_empty();
            if was_attacking
                && let Some(naval) = aircraft
                    .filter(|ty| ty.locomotor == LocomotorKind::Fly && ty.land_targeting == 1)
                && !self.battlefield_can_mark_strike_target(target, Some(naval), rules)
            {
                self.withdraw_battlefield_strike_planes(
                    std::mem::take(&mut strike.aircraft),
                    rules,
                    effects,
                );
            }
            strike.aircraft.retain(|&id| {
                self.substrate.entities.get(id).is_some_and(|entity| {
                    live_assist_subject(&self.substrate.entities, entity)
                        && (is_rocket_in_flight(entity)
                            || self.substrate.entities.attack_target_of(id)
                                == Some(TargetKind::Entity(target)))
                })
            });
            if was_attacking && strike.aircraft.is_empty() {
                strike.next_launch = now.wrapping_add(recharge);
            }
            if let Some(aircraft) = aircraft
                && strike.aircraft.is_empty()
                && now.wrapping_sub(strike.next_launch) as i32 >= 0
                && self.battlefield_can_mark_strike_target(target, Some(aircraft), rules)
            {
                strike.aircraft = if aircraft.missile_spawn
                    && aircraft.locomotor == LocomotorKind::Rocket
                {
                    self.launch_battlefield_strike_rocket(house, target, aircraft, rules, effects)
                        .into_iter()
                        .collect()
                } else {
                    self.spawn_airstrike_aircraft(
                        house,
                        TargetKind::Entity(target),
                        None,
                        &aircraft.id,
                        count,
                        rules,
                        effects,
                    )
                    .aircraft
                };
                strike.next_launch = now.wrapping_add(recharge);
            }
            true
        });
        self.session.battlefield_assist.air_support.strikes = strikes;
    }

    fn launch_battlefield_strike_rocket(
        &mut self,
        house: InternedId,
        target: u64,
        aircraft: &ObjectType,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> Option<u64> {
        let target = self.substrate.entities.get(target)?;
        let terrain = self.map.resolved_terrain.as_ref();
        let impact = ground_pose::object_get_coords(
            target,
            self.substrate.entities.on_bridge(target.stable_id()),
            terrain,
        );
        let (rx, ry) = self.airstrike_edge_seed(house)?;
        if !self.map_cell_in_bounds((rx as i16, ry as i16)) {
            return None;
        }
        let (block, _) = rules.rocket_block(&aircraft.id);
        let height = block.altitude.max(1);
        let mut launch = DriveCoord::cell(rx, ry, 0);
        launch.z = ground_pose::ground_surface_z_at(
            [launch.x, launch.y],
            false,
            self.map.resolved_terrain.as_ref(),
            self.map.path_grid.as_deref(),
        )?
        .max(impact.z)
        .saturating_add(height);
        let facing = (facing16_between([launch.x, launch.y], [impact.x, impact.y]) >> 8) as u8;
        let bracket = self.object_placement_scope.open();
        let rocket = construct_object_limbo_at_height(
            &mut self.substrate,
            &mut self.interner,
            &self.session,
            &self.object_placement_scope,
            &mut self.scenario_rng,
            &mut self.native_unique_ids,
            &mut self.houses,
            &mut self.planning,
            &aircraft.id,
            house,
            rx,
            ry,
            facing,
            0,
            rules,
            effects,
        );
        self.object_placement_scope.close(bracket);
        let rocket = rocket?;
        let entity = self.substrate.entities.get_mut(rocket).unwrap();
        entity.seldom.mission_only.mark();
        entity
            .locomotor
            .as_mut()
            .and_then(|locomotor| locomotor.rocket_runtime_mut())
            .expect("constructed strike rocket")
            .start_airborne(impact, ra2_speed_to_leptons_per_frame(aircraft.speed));
        let bracket = self.object_placement_scope.open();
        let placed = self.reveal_constructed_object_at_coord_with_overlay_context(
            rocket,
            launch,
            facing,
            PlacementEvidence::MarkSucceeded,
            rules,
            Some(rules.overlay_registry()),
            effects,
        );
        self.object_placement_scope.close(bracket);
        if placed.is_none() {
            let _ = self.discard_constructed_limbo(rocket, rules, effects);
            return None;
        }
        Self::aircraft_tracker_add(&self.session, &mut self.substrate, rocket);
        Some(rocket)
    }

    fn withdraw_battlefield_strike_planes(
        &mut self,
        aircraft: Vec<u64>,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        for id in aircraft {
            if !self.substrate.entities.get(id).is_some_and(|entity| {
                live_assist_subject(&self.substrate.entities, entity)
                    && !is_rocket_in_flight(entity)
            }) {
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

fn is_osprey(aircraft: &ObjectType) -> bool {
    aircraft.locomotor == LocomotorKind::Fly && aircraft.id.eq_ignore_ascii_case("ASW")
}

fn boris_mig_type(rules: &RuleSet) -> &str {
    rules
        .object_in_category(ObjectCategory::Infantry, "BORIS")
        .and_then(|boris| boris.airstrike.normal_type.as_deref())
        .unwrap_or(MIG_TYPE)
}

fn strike_aircraft(rules: &RuleSet, index: u32) -> Option<&ObjectType> {
    rules.all_objects().nth(index as usize).filter(|unit| {
        !unit.id.eq_ignore_ascii_case(boris_mig_type(rules)) && is_strike_aircraft(unit, rules)
    })
}

fn is_strike_aircraft(unit: &ObjectType, rules: &RuleSet) -> bool {
    if unit.category != ObjectCategory::Aircraft || unit.speed <= 0 {
        return false;
    }
    match unit.locomotor {
        LocomotorKind::Rocket => {
            let (block, _) = rules.rocket_block(&unit.id);
            unit.missile_spawn
                && rules.spawn_missile_wait_frames(&unit.id).is_some()
                && ((block.damage > 0 && rules.warhead(&block.warhead).is_some())
                    || rules
                        .rocket_type_ext(&unit.id)
                        .weapon(false)
                        .is_some_and(|name| rules.weapon(name).is_some()))
        }
        LocomotorKind::Fly => {
            !unit.missile_spawn
                && unit.techno_category != TechnoTypeCategory::AirTransport
                && !unit.carryall
                && unit.passengers <= 0
                && !unit.id.eq_ignore_ascii_case(paradrop::PDPLANE)
                && unit.ammo > 0
                && unit.initial_ammo != 0
                && unit
                    .weapon_at(0)
                    .and_then(|name| rules.weapon(name))
                    .is_some_and(|weapon| {
                        weapon.damage > 0 && !weapon.spawner && !weapon.never_use && !weapon.camera
                    })
        }
        _ => false,
    }
}

fn is_rocket_in_flight(entity: &crate::sim::game_entity::GameEntity) -> bool {
    entity
        .locomotor
        .as_ref()
        .and_then(|locomotor| locomotor.rocket_runtime())
        .is_some_and(|rocket| rocket.is_moving())
}
