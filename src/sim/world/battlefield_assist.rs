//! Offline Battlefield Assist switches and temporary ownership records.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

use crate::map::entities::EntityCategory;
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::combat::TargetKind;
use crate::sim::components::NavTargetRef;
use crate::sim::game_entity::GameEntity;
use crate::sim::intern::InternedId;
use crate::sim::mission::{MissionId, MissionType, authority::LiveReadyInputProvider};
use crate::util::fixed_math::RA2_LOGIC_FRAMES_PER_SECOND;
use crate::util::state_hasher::StateHasher;

use super::{FrameEffects, Simulation};

#[path = "battlefield_air_support.rs"]
mod air_support;
pub(crate) use air_support::BattlefieldAirSupport;
#[path = "battlefield_protection_debuffs.rs"]
mod debuffs;
pub use debuffs::ProtectionDebuffs;

pub use crate::sim::command::{BattlefieldAssistAction, ProtectionEffect, ProtectionResponse};
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub(crate) struct LegacyPlayerProtection {
    enabled: bool,
    response: ProtectionResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ProtectionEffects(u8);

impl ProtectionEffects {
    const LEGACY_STOP: u8 = 1 << 3;
    const SUPPORTED: u8 =
        ((1 << (ProtectionEffect::SuperweaponImmunity as u8 + 1)) - 1) & !Self::LEGACY_STOP;

    pub fn contains(self, effect: ProtectionEffect) -> bool {
        self.0 & (1 << effect as u8) != 0
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn set(&mut self, effect: ProtectionEffect, enabled: bool) {
        let bit = 1 << effect as u8;
        self.0 &= !(Self::LEGACY_STOP | bit);
        if enabled {
            let conflicting_bit = match effect {
                ProtectionEffect::Berserk => 1 << ProtectionEffect::Neutralize as u8,
                ProtectionEffect::Neutralize => 1 << ProtectionEffect::Berserk as u8,
                _ => 0,
            };
            self.0 = (self.0 & !conflicting_bit) | bit;
        }
    }

    fn from_legacy(response: ProtectionResponse) -> Self {
        match response {
            ProtectionResponse::Stop | ProtectionResponse::Retreat => Self::default(),
            ProtectionResponse::Berserk => Self(1 << ProtectionEffect::Berserk as u8),
        }
    }
}

impl Default for ProtectionEffects {
    fn default() -> Self {
        Self(1 << ProtectionEffect::Retreat as u8)
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct PlayerProtection {
    pub enabled: bool,
    pub effects: ProtectionEffects,
}

#[derive(Clone, Copy)]
enum ProtectionContact {
    Order,
    Action,
}

#[derive(Debug, Clone, Copy, Hash, serde::Serialize, serde::Deserialize)]
struct NeutralizedAttacker {
    original: InternedId,
    neutral: InternedId,
    expires: u32,
}

#[derive(Debug, Clone, Default, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct BattlefieldProtection {
    settings: BTreeMap<InternedId, PlayerProtection>,
    neutralized: BTreeMap<u64, NeutralizedAttacker>,
    berserk_retreats: BTreeSet<u64>,
}

const PROTECTION_EFFECT_FRAMES: u32 = 60 * RA2_LOGIC_FRAMES_PER_SECOND;

#[derive(Clone, Copy)]
pub(super) enum AssistTransfer {
    Borrow,
    Return { borrower: InternedId },
    Neutralize { attacker: u64, expires: u32 },
    RestoreNeutralized { attacker: u64 },
}

#[derive(Debug, Clone, Copy, Default, Hash, serde::Serialize, serde::Deserialize)]
struct Switches {
    force: bool,
    borrow: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct BattlefieldAssist {
    /// The current campaign or skirmish House enables its own controls.
    switches: BTreeMap<i8, Switches>,
    /// Borrower House -> stable object ID -> original House. Every ownership
    /// store and object retirement updates this table with its actual subject.
    loans: BTreeMap<InternedId, BTreeMap<u64, InternedId>>,
    /// Stored in its own snapshot trailer so the original assist layout stays readable.
    #[serde(skip)]
    protection: BattlefieldProtection,
    #[serde(skip)]
    debuffs: BTreeMap<u64, ProtectionDebuffs>,
    #[serde(skip)]
    pub(super) superweapon_curtains: super::battlefield_superweapon_immunity::SuperweaponCurtains,
    /// Open-topped riders take separate Logic turns during one volley. Only
    /// the first interception in the frame retasks their shared carrier.
    #[serde(skip)]
    carrier_reactions: (u32, BTreeSet<u64>),
    #[serde(skip)]
    air_support: BattlefieldAirSupport,
    #[serde(skip)]
    strike_aircraft: Option<u32>,
}

impl BattlefieldAssist {
    pub(in crate::sim::world) fn has_control_settings(&self) -> bool {
        !self.switches.is_empty()
    }

    pub(in crate::sim::world) fn force(&self, source: i8) -> bool {
        self.switches
            .get(&source)
            .is_some_and(|switches| switches.force)
    }

    pub(in crate::sim::world) fn borrow(&self, source: i8) -> bool {
        self.switches
            .get(&source)
            .is_some_and(|switches| switches.borrow)
    }

    fn forget_loan(&mut self, borrower: InternedId, id: u64) -> Option<InternedId> {
        let loans = self.loans.get_mut(&borrower)?;
        let original = loans.remove(&id);
        if loans.is_empty() {
            self.loans.remove(&borrower);
        }
        original
    }
}

pub(crate) fn battlefield_assist_mode(
    session: &crate::sim::scenario_session::ScenarioSession,
) -> bool {
    use crate::sim::scenario_session::ScenarioGameMode::{Campaign, Skirmish};
    !session.execution_topology().is_lockstep()
        && matches!(session.game_mode(), Campaign | Skirmish)
}

/// The currently played house owns protection in an offline match.
pub(super) fn active_protection(
    session: &crate::sim::scenario_session::ScenarioSession,
    houses: &crate::sim::houses::Houses,
) -> Option<(InternedId, ProtectionEffects)> {
    let settings = &session.battlefield_assist.protection.settings;
    if settings.is_empty() || !battlefield_assist_mode(session) {
        return None;
    }
    let house = session.current_house()?;
    let settings = settings.get(&house)?;
    (settings.enabled
        && !settings.effects.is_empty()
        && houses.get(&house).is_some_and(|house| !house.is_defeated()))
    .then_some((house, settings.effects))
}

impl Simulation {
    pub fn battlefield_assist_protection(&self, house: InternedId) -> PlayerProtection {
        self.session
            .battlefield_assist
            .protection
            .settings
            .get(&house)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn battlefield_protection_for_save(&self) -> Option<&BattlefieldProtection> {
        let protection = &self.session.battlefield_assist.protection;
        (!protection.settings.is_empty()
            || !protection.neutralized.is_empty()
            || !protection.berserk_retreats.is_empty())
        .then_some(protection)
    }

    pub(crate) fn restore_legacy_battlefield_protection(
        &mut self,
        protection: BTreeMap<InternedId, LegacyPlayerProtection>,
    ) {
        self.restore_battlefield_protection(BattlefieldProtection {
            settings: protection
                .into_iter()
                .map(|(house, old)| {
                    let effects = ProtectionEffects::from_legacy(old.response);
                    (
                        house,
                        PlayerProtection {
                            enabled: old.enabled,
                            effects,
                        },
                    )
                })
                .collect(),
            ..BattlefieldProtection::default()
        });
    }

    pub(crate) fn restore_battlefield_protection(&mut self, mut protection: BattlefieldProtection) {
        if !self.battlefield_assist_mode() {
            return;
        }
        protection.settings.retain(|house, settings| {
            let legacy_stop = settings.effects.0 & ProtectionEffects::LEGACY_STOP != 0;
            settings.effects.0 &= ProtectionEffects::SUPPORTED;
            if legacy_stop && settings.effects.is_empty() {
                settings.effects = ProtectionEffects::default();
            }
            if settings.effects.contains(ProtectionEffect::Neutralize) {
                // Older saves could select both effects and have no ordering to restore.
                settings.effects.set(ProtectionEffect::Neutralize, true);
            }
            settings.enabled &= !settings.effects.is_empty();
            *settings != PlayerProtection::default()
                && self.houses.contains_key(house)
                && self.interner.try_resolve(*house).is_some()
        });
        protection.neutralized.retain(|&id, status| {
            self.houses.contains_key(&status.original)
                && self
                    .houses
                    .get(&status.neutral)
                    .is_some_and(|house| house.multiplay_passive())
                && self.substrate.entities.get(id).is_some_and(|entity| {
                    entity.owner() == status.neutral
                        && live_assist_subject(&self.substrate.entities, entity)
                })
        });
        protection.berserk_retreats.retain(|&id| {
            self.substrate.entities.get(id).is_some_and(|entity| {
                live_assist_subject(&self.substrate.entities, entity)
                    && entity.berserk().is_active()
            })
        });
        self.session.battlefield_assist.protection = protection;
    }

    fn active_protection(&self) -> Option<(InternedId, ProtectionEffects)> {
        active_protection(&self.session, &self.houses)
    }

    /// Team scripts install their attack missions directly. Catch those orders
    /// before the unit acts on them. Guard/Hunt may acquire and fire in the same
    /// turn, so the FireAt boundary also checks direct shots.
    pub(super) fn protect_against_assigned_order(
        &mut self,
        attacker: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        let Some((house, _)) = self.active_protection() else {
            return;
        };
        let Some(actor) = self.substrate.entities.get(attacker) else {
            return;
        };
        if self
            .house_alliances
            .is_allied(self.interner(), house, actor.owner())
        {
            return;
        }
        let target = self.substrate.entities.attack_target_of(actor.stable_id());
        let destination = actor.navigation.nav_com().map(Into::into);
        for mission in [
            self.substrate
                .entities
                .mission(actor.stable_id())
                .unwrap()
                .current(),
            self.substrate
                .entities
                .mission(actor.stable_id())
                .unwrap()
                .queued(),
        ] {
            if let Some(mission) = mission.known()
                && self.protect_against_order(
                    attacker,
                    mission,
                    target,
                    destination,
                    rules,
                    registry,
                    effects,
                )
            {
                break;
            }
        }
    }

    pub(super) fn protect_against_order(
        &mut self,
        attacker: u64,
        mission: MissionType,
        target: Option<TargetKind>,
        destination: Option<TargetKind>,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        match mission {
            MissionType::Attack | MissionType::AttackMove => self.apply_attack_protection(
                attacker,
                target,
                ProtectionContact::Order,
                rules,
                registry,
                effects,
            ),
            MissionType::Capture | MissionType::Sabotage => destination
                .and_then(TargetKind::object_id)
                .or_else(|| target.and_then(TargetKind::object_id))
                .is_some_and(|building| {
                    self.apply_building_entry_protection(
                        attacker,
                        building,
                        mission,
                        ProtectionContact::Order,
                        rules,
                        registry,
                        effects,
                    )
                }),
            _ => false,
        }
    }

    /// Catch an infantry building entry before its side effects. Capture is
    /// also used for allied engineers' repairs, while a Sabotage order can
    /// plant its charge even on an allied building.
    pub(crate) fn protect_against_building_entry(
        &mut self,
        attacker: u64,
        building: u64,
        mission: MissionType,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        self.apply_building_entry_protection(
            attacker,
            building,
            mission,
            ProtectionContact::Action,
            rules,
            registry,
            effects,
        )
    }

    fn apply_building_entry_protection(
        &mut self,
        attacker: u64,
        building: u64,
        mission: MissionType,
        contact: ProtectionContact,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some((house, _)) = self.active_protection() else {
            return false;
        };
        if !self.substrate.entities.get(building).is_some_and(|entity| {
            entity.category() == EntityCategory::Structure && entity.owner() == house
        }) || !self.substrate.entities.get(attacker).is_some_and(|actor| {
            actor.category() == EntityCategory::Infantry
                && !self.substrate.entities.in_limbo(actor.stable_id())
                && (mission == MissionType::Sabotage
                    || !self
                        .house_alliances
                        .is_allied(self.interner(), actor.owner(), house))
        }) {
            return false;
        }
        if !self.apply_attack_protection(
            attacker,
            Some(TargetKind::Entity(building)),
            contact,
            rules,
            registry,
            effects,
        ) {
            return false;
        }
        // In particular, Berserk clears TarCom but can retain the Walk
        // destination. Cancel a retained entry without clearing a retreat.
        if self
            .substrate
            .entities
            .get(attacker)
            .is_some_and(|actor| actor.navigation.nav_com() == Some(NavTargetRef::object(building)))
        {
            let _ = self.assign_destination_represented(attacker, None, rules, effects);
        }
        true
    }

    /// Apply protection to an attack on a live Techno of the protected player.
    /// Returns true when the original order or shot is intercepted.
    pub(crate) fn protect_against_attack(
        &mut self,
        attacker: u64,
        target: Option<TargetKind>,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        self.apply_attack_protection(
            attacker,
            target,
            ProtectionContact::Action,
            rules,
            registry,
            effects,
        )
    }

    fn apply_attack_protection(
        &mut self,
        attacker: u64,
        target: Option<TargetKind>,
        contact: ProtectionContact,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some((house, response)) = self.active_protection() else {
            return false;
        };
        if response.0 & !(1 << ProtectionEffect::SuperweaponImmunity as u8) == 0 {
            return false;
        }
        let Some(TargetKind::Entity(target)) = target else {
            return false;
        };
        if !self.substrate.entities.get(target).is_some_and(|entity| {
            entity.owner() == house
                && live_assist_subject(&self.substrate.entities, entity)
                && !self.substrate.entities.in_limbo(entity.stable_id())
        }) || attacker == target
        {
            return false;
        }
        let Some(shooter) = self
            .substrate
            .entities
            .get(attacker)
            .filter(|entity| live_assist_subject(&self.substrate.entities, entity))
        else {
            return false;
        };
        let transport = shooter.passenger_role().open_transport_id();
        let actor = transport.unwrap_or(attacker);
        let Some(executor) = self.substrate.entities.get(actor).filter(|entity| {
            live_assist_subject(&self.substrate.entities, entity)
                && !self.substrate.entities.in_limbo(entity.stable_id())
        }) else {
            return false;
        };
        let riders = executor
            .passenger_role()
            .cargo()
            .map(|cargo| cargo.passengers())
            .filter(|riders| {
                !riders.is_empty()
                    && self
                        .object_type(executor.type_ref(), rules)
                        .is_some_and(|kind| kind.open_topped)
            });
        if transport.is_some() && riders.is_none_or(|riders| !riders.contains(&attacker)) {
            return false;
        }
        // Protection runs after admission. Weakness, berserk and ownership
        // changes can invalidate the worker's damage and firepower snapshot.
        // Let a surviving shot take the normal live emission path.
        if matches!(contact, ProtectionContact::Action) {
            self.fire_answers.discard_parked_prepared(attacker);
        }
        if !response.contains(ProtectionEffect::Retreat) {
            if response.contains(ProtectionEffect::Neutralize)
                && matches!(contact, ProtectionContact::Action)
                && !self.battlefield_assist_is_neutralized(actor)
            {
                // Ownership changes clear the current target. Wait until the
                // shot has been admitted so an order can first get into range.
                self.neutralize_protection_attacker(actor, rules, registry, effects);
            }
            if response.contains(ProtectionEffect::Berserk)
                && let Some(actor) = self
                    .substrate
                    .entities
                    .get_mut_if(actor, |actor| !actor.berserk().is_active())
            {
                actor.berserk_mut().start(PROTECTION_EFFECT_FRAMES as i32);
            }
            self.apply_protection_debuffs(actor, response, rules, effects);
            if attacker != actor {
                self.apply_protection_debuffs(attacker, response, rules, effects);
            }
            return false;
        }
        let riders = riders.map(<[u64]>::to_vec);
        if riders.is_some() {
            let frame = self.session.binary_frame();
            let (last_frame, reacted) = &mut self.session.battlefield_assist.carrier_reactions;
            if *last_frame != frame {
                *last_frame = frame;
                reacted.clear();
            }
            if !reacted.insert(actor) {
                self.clear_intercepted_target(attacker, target, rules, effects);
                return true;
            }
        }
        self.apply_retreat_protection(actor, target, response, rules, registry, effects);
        for rider in riders.into_iter().flatten() {
            if let Some(victim) = self
                .substrate
                .entities
                .get(rider)
                .filter(|entity| entity.passenger_role().open_transport_id() == Some(actor))
                .and_then(|entity| self.substrate.entities.attack_target_of(entity.stable_id()))
                .and_then(TargetKind::object_id)
                .filter(|&victim| self.substrate.entities.owner_of(victim) == Some(house))
            {
                self.clear_intercepted_target(rider, victim, rules, effects);
            }
        }
        true
    }

    fn apply_retreat_protection(
        &mut self,
        attacker: u64,
        target: u64,
        responses: ProtectionEffects,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        use ProtectionEffect::{Berserk, Neutralize};

        if !self.battlefield_assist_is_neutralized(attacker) {
            // Look up the original House's base before any ownership transfer.
            let retreat = self.protection_retreat_cell(attacker, rules);
            let neutralize = responses.contains(Neutralize);
            if neutralize || retreat.is_none() {
                let _ = self.apply_stop_order(attacker, rules, registry, effects);
            }
            if neutralize {
                self.clear_intercepted_target(attacker, target, rules, effects);
                self.neutralize_protection_attacker(attacker, rules, registry, effects);
            }
            if let Some(cell) = retreat {
                self.leave_protection_attacker_team(attacker, true, rules, effects);
                self.move_protection_attacker(attacker, cell, rules, effects);
            }
            if responses.contains(Berserk) {
                self.protection_berserk(attacker, retreat.is_some(), rules, effects);
            }
        }
        self.apply_protection_debuffs(attacker, responses, rules, effects);
        // A native Stop may leave an order alone during a tethered action.
        // Retire the intercepted target even then so the retained order
        // cannot keep triggering protection on later object turns.
        self.clear_intercepted_target(attacker, target, rules, effects);
    }

    fn clear_intercepted_target(
        &mut self,
        attacker: u64,
        target: u64,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        if self.substrate.entities.get(attacker).is_some_and(|actor| {
            self.substrate.entities.attack_target_of(actor.stable_id())
                == Some(TargetKind::Entity(target))
        }) {
            let _ = self.assign_target_represented(attacker, None, rules, effects);
        }
    }

    fn leave_protection_attacker_team(
        &mut self,
        attacker: u64,
        no_idle: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        crate::sim::teams::leave_team(
            self.object_placement_scope_depth(),
            &mut self.substrate.entities,
            &mut self.substrate.call_follow_ups,
            &self.session,
            &mut *self.team_script_vm,
            &self.houses,
            &mut self.trigger_runtime,
            attacker,
            no_idle,
        );
        self.apply_call_follow_ups(rules, effects);
    }

    fn protection_berserk(
        &mut self,
        attacker: u64,
        retreating: bool,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) {
        let Some(actor) = self.substrate.entities.get(attacker) else {
            return;
        };
        let already_berserk = actor.berserk().is_active();
        if !already_berserk {
            // The Psychedelic receiver also leaves the team before setting its
            // timer, then clears its target and queues Hunt.
            if !retreating {
                self.leave_protection_attacker_team(attacker, false, rules, effects);
            }
            let Some(actor) = self.substrate.entities.get_mut(attacker) else {
                return;
            };
            actor.berserk_mut().start(PROTECTION_EFFECT_FRAMES as i32);
        }
        let _ = self.assign_target_represented(attacker, None, rules, effects);
        if retreating {
            self.session
                .battlefield_assist
                .protection
                .berserk_retreats
                .insert(attacker);
        } else if !already_berserk {
            let _ = self.mission_queue_exact(
                attacker,
                MissionId::from_known(MissionType::Hunt),
                0,
                self.session.binary_frame(),
                &LiveReadyInputProvider { rules },
            );
        }
    }

    pub fn battlefield_assist_has_neutralized(&self) -> bool {
        !self
            .session
            .battlefield_assist
            .protection
            .neutralized
            .is_empty()
    }

    pub fn battlefield_assist_is_neutralized(&self, id: u64) -> bool {
        self.session
            .battlefield_assist
            .protection
            .neutralized
            .contains_key(&id)
    }

    pub(super) fn expire_protection_berserk_retreat(&mut self, id: u64) -> bool {
        if self
            .session
            .battlefield_assist
            .protection
            .berserk_retreats
            .is_empty()
        {
            return false;
        }
        let Some(actor) = self.substrate.entities.get(id) else {
            return false;
        };
        if !actor.berserk().is_active() || actor.berserk().timer() > 1 {
            return false;
        }
        let still_moving = actor.navigation.nav_com().is_some()
            && [
                self.substrate
                    .entities
                    .mission(actor.stable_id())
                    .unwrap()
                    .current(),
                self.substrate
                    .entities
                    .mission(actor.stable_id())
                    .unwrap()
                    .queued(),
            ]
            .contains(&MissionId::from_known(MissionType::Move));
        self.session
            .battlefield_assist
            .protection
            .berserk_retreats
            .remove(&id)
            && still_moving
    }

    fn neutralize_protection_attacker(
        &mut self,
        attacker: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        let Some(actor) = self.substrate.entities.get(attacker) else {
            return;
        };
        if !loan_preserves_mind_control(actor) {
            return;
        }
        let original = actor.owner();
        let neutral = match self.battlefield_airdrop_neutral(rules) {
            Some(neutral) => neutral,
            None => {
                let neutral = self.intern("Neutral");
                if self.houses.contains_key(&neutral) {
                    return;
                }
                let side = rules.country_side_index_raw("Neutral").unwrap_or(-1);
                let country = rules.country_index("Neutral").map(|_| neutral);
                let mut house =
                    crate::sim::house_state::HouseState::new(neutral, side, country, false, 0, 0);
                house.make_multiplay_passive();
                self.houses.register(house);
                neutral
            }
        };
        self.leave_protection_attacker_team(attacker, false, rules, effects);
        let expires = self
            .session
            .binary_frame()
            .wrapping_add(PROTECTION_EFFECT_FRAMES);
        if original == neutral {
            self.session
                .battlefield_assist
                .protection
                .neutralized
                .insert(
                    attacker,
                    NeutralizedAttacker {
                        original,
                        neutral,
                        expires,
                    },
                );
            return;
        }

        self.change_owner_impl(
            attacker,
            neutral,
            rules,
            registry,
            effects,
            false,
            Some(AssistTransfer::Neutralize { attacker, expires }),
        );
    }

    pub(super) fn tick_neutralized_attackers(
        &mut self,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) {
        if !self.battlefield_assist_has_neutralized() {
            return;
        }
        let frame = self.session.binary_frame();
        let due: Vec<_> = self
            .session
            .battlefield_assist
            .protection
            .neutralized
            .iter()
            .filter(|(_, status)| frame.wrapping_sub(status.expires) as i32 >= 0)
            .map(|(&id, &status)| (id, status))
            .collect();
        for (attacker, status) in due {
            if status.original != status.neutral
                && self
                    .houses
                    .get(&status.original)
                    .is_some_and(|house| !house.is_defeated())
                && self.substrate.entities.get(attacker).is_some_and(|actor| {
                    actor.owner() == status.neutral
                        && live_assist_subject(&self.substrate.entities, actor)
                })
            {
                self.change_owner_impl(
                    attacker,
                    status.original,
                    rules,
                    registry,
                    effects,
                    false,
                    Some(AssistTransfer::RestoreNeutralized { attacker }),
                );
            } else {
                self.session
                    .battlefield_assist
                    .protection
                    .neutralized
                    .remove(&attacker);
            }
        }
    }

    fn protection_retreat_cell(&self, attacker: u64, rules: &RuleSet) -> Option<(u16, u16)> {
        use crate::rules::locomotor_type::SpeedType;
        use crate::sim::find_nearby_cell::{
            NearbyArgs, NearbyFootprint, PassabilityArgs, nearby_passable_cell,
        };

        let actor = self.substrate.entities.get(attacker)?;
        if !actor.category().is_foot() {
            return None;
        }
        let house = self.houses.get(&actor.owner())?;
        let object = self.object_type(actor.type_ref(), rules)?;
        let from = (actor.position.rx(), actor.position.ry());
        let origin = house.base_center().unwrap_or(from);
        let terrain = self.map.resolved_terrain.as_ref()?;
        let required_zone_id = if object.speed_type == SpeedType::Winged {
            None
        } else {
            self.map.zone_grid.as_ref().and_then(|zones| {
                zones.get_zone_id_native(
                    terrain,
                    from,
                    object.movement_zone,
                    self.substrate.entities.on_bridge(actor.stable_id()),
                )
            })
        };
        let mut buildings: Vec<_> = house
            .base_projection()
            .buildings()
            .iter()
            .filter_map(|&id| self.substrate.entities.get(id))
            .filter(|building| {
                building.owner() == actor.owner()
                    && live_assist_subject(&self.substrate.entities, building)
                    && !self.substrate.entities.in_limbo(building.stable_id())
            })
            .map(|building| (building.position.rx(), building.position.ry()))
            .collect();
        buildings.sort_by_key(|&(x, y)| x.abs_diff(origin.0) as u32 + y.abs_diff(origin.1) as u32);
        buildings.into_iter().find_map(|anchor| {
            let seed = (i32::from(anchor.0), i32::from(anchor.1));
            let mut args = NearbyArgs::plain(
                PassabilityArgs {
                    speed_type: object.speed_type,
                    required_zone_id,
                    movement_zone: object.movement_zone,
                    bridge_aware_zone: self.substrate.entities.on_bridge(actor.stable_id()),
                },
                NearbyFootprint::SINGLE,
            );
            args.check_occupancy = true;
            args.target_cell = Some(seed);
            nearby_passable_cell(
                self.playfield_bounds(),
                self.playfield_size_height(),
                &self.substrate.occupancy,
                &self.substrate.raw_cell_occupation,
                &self.substrate.entities,
                &self.terrain_objects,
                self.map.zone_grid.as_ref(),
                self.map.path_grid.as_deref(),
                Some(terrain),
                self.map.overlay_grid.as_ref(),
                self.session.binary_frame(),
                seed,
                args,
            )
            .filter(|&(x, y)| x.abs_diff(anchor.0).max(y.abs_diff(anchor.1)) <= 5)
        })
    }

    pub(in crate::sim::world) fn battlefield_assist_mode(&self) -> bool {
        battlefield_assist_mode(&self.session)
    }

    pub fn battlefield_assist_force(&self, source: i8) -> bool {
        self.session.battlefield_assist.force(source)
    }

    pub fn battlefield_assist_borrow(&self, source: i8) -> bool {
        self.session.battlefield_assist.borrow(source)
    }

    /// Client-crate fixtures: store the switches the panel's command writes,
    /// without a command envelope for the admitted local source.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_battlefield_assist_switches_for_test(
        &mut self,
        source: i8,
        force: bool,
        borrow: bool,
    ) {
        self.session
            .battlefield_assist
            .switches
            .insert(source, Switches { force, borrow });
    }

    pub fn battlefield_assist_has_loans(&self) -> bool {
        !self.session.battlefield_assist.loans.is_empty()
    }

    /// A House leaving the match hands out what it lent: every loan from it
    /// ends without a return, and the borrower owns the object outright. Runs
    /// before the departing House's `Blowup_All`, so the sweep no longer
    /// reaches those objects.
    pub(super) fn release_battlefield_assist_loans(&mut self, original: InternedId) {
        if !self.battlefield_assist_has_loans() {
            return;
        }
        let mut released = false;
        self.session.battlefield_assist.loans.retain(|_, loans| {
            let before = loans.len();
            loans.retain(|_, donor| *donor != original);
            released |= loans.len() != before;
            !loans.is_empty()
        });
        if released {
            self.note_revision();
        }
    }

    pub fn battlefield_assist_loan_count(&self, house: InternedId) -> usize {
        self.session
            .battlefield_assist
            .loans
            .get(&house)
            .map_or(0, BTreeMap::len)
    }

    pub fn battlefield_assist_is_borrowed(&self, id: u64, house: InternedId) -> bool {
        self.session
            .battlefield_assist
            .loans
            .get(&house)
            .is_some_and(|loans| loans.contains_key(&id))
    }

    /// What one borrow/return press does to the current selection.
    ///
    /// The selection as a whole decides the direction: only when every loan
    /// candidate in it is already on loan does the press return them. A mixed
    /// selection borrows what is not on loan yet and leaves the existing loans
    /// with this House, so the press never hands back what an earlier one
    /// borrowed. Objects the House already owns outright are no candidates.
    pub fn battlefield_assist_loan_actions(
        &self,
        house: InternedId,
        buildings: bool,
        selected: impl IntoIterator<Item = u64>,
    ) -> Vec<BattlefieldAssistAction> {
        let candidates: Vec<_> = selected
            .into_iter()
            .filter_map(|id| {
                let entity = self.substrate.entities.get(id)?;
                if (entity.category() == EntityCategory::Structure) != buildings
                    || !live_assist_subject(&self.substrate.entities, entity)
                    || self.substrate.entities.in_limbo(entity.stable_id())
                    || !loan_preserves_mind_control(entity)
                {
                    return None;
                }
                let borrowed = self.battlefield_assist_is_borrowed(id, house);
                (borrowed
                    || (entity.owner() != house
                        && self.battlefield_assist_can_borrow(house, entity)))
                .then_some((id, borrowed))
            })
            .collect();
        let returning = !candidates.is_empty() && candidates.iter().all(|&(_, borrowed)| borrowed);
        candidates
            .into_iter()
            .filter(|&(_, borrowed)| borrowed == returning)
            .map(|(id, _)| {
                if buildings {
                    BattlefieldAssistAction::ToggleBuilding { id, returning }
                } else {
                    BattlefieldAssistAction::ToggleUnit { id, returning }
                }
            })
            .collect()
    }

    pub(in crate::sim::world) fn apply_battlefield_assist(
        &mut self,
        source: i8,
        house: InternedId,
        action: BattlefieldAssistAction,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let applied = match action {
            BattlefieldAssistAction::SetForce(on) | BattlefieldAssistAction::SetBorrow(on) => {
                let switches = self
                    .session
                    .battlefield_assist
                    .switches
                    .entry(source)
                    .or_default();
                let was = if matches!(action, BattlefieldAssistAction::SetForce(_)) {
                    std::mem::replace(&mut switches.force, on)
                } else {
                    std::mem::replace(&mut switches.borrow, on)
                };
                if !switches.force && !switches.borrow {
                    self.session.battlefield_assist.switches.remove(&source);
                }
                was != on
            }
            BattlefieldAssistAction::SetProtectionEnabled(_)
            | BattlefieldAssistAction::SetProtectionResponse(_)
            | BattlefieldAssistAction::SetProtectionEffect { .. } => {
                let old = self.battlefield_assist_protection(house);
                let mut settings = old;
                match action {
                    BattlefieldAssistAction::SetProtectionEnabled(enabled) => {
                        settings.enabled = enabled
                    }
                    BattlefieldAssistAction::SetProtectionResponse(response) => {
                        settings.effects = ProtectionEffects::from_legacy(response);
                    }
                    BattlefieldAssistAction::SetProtectionEffect { effect, enabled } => {
                        settings.effects.set(effect, enabled);
                    }
                    _ => unreachable!(),
                }
                settings.enabled &= !settings.effects.is_empty();
                let protection = &mut self.session.battlefield_assist.protection.settings;
                if settings == PlayerProtection::default() {
                    protection.remove(&house);
                } else {
                    protection.insert(house, settings);
                }
                old != settings
            }
            BattlefieldAssistAction::SetUnlimitedSupers(on) => {
                self.set_battlefield_unlimited_supers(house, on, rules, effects)
            }
            BattlefieldAssistAction::TransportDrop { unit, cell } => {
                self.battlefield_transport_drop(house, unit, cell, rules, effects)
            }
            BattlefieldAssistAction::SetMigStrikes(enabled) => {
                self.set_battlefield_strikes(enabled, rules, effects)
            }
            BattlefieldAssistAction::SetStrikeAircraft(aircraft) => {
                self.set_battlefield_strike_aircraft(aircraft, rules, effects)
            }
            BattlefieldAssistAction::SetMigTarget { id, marked } => {
                self.set_battlefield_strike_target(id, marked, rules, effects)
            }
            BattlefieldAssistAction::AirDrop { unit, cell } => {
                self.battlefield_airdrop(house, unit, cell, rules, effects)
            }
            BattlefieldAssistAction::AirDropFor {
                unit,
                cell,
                recipient,
            } => {
                let Some(owner) = self.houses.order().get(recipient as usize).copied() else {
                    return false;
                };
                self.battlefield_airdrop_recipient_allowed(owner, rules)
                    && self.battlefield_airdrop(owner, unit, cell, rules, effects)
            }
            BattlefieldAssistAction::ToggleUnit { id, returning }
            | BattlefieldAssistAction::ToggleBuilding { id, returning } => {
                if !self.battlefield_assist_borrow(source) {
                    return false;
                }
                let Some(entity) = self.substrate.entities.get(id).filter(|entity| {
                    live_assist_subject(&self.substrate.entities, entity)
                        && !self.substrate.entities.in_limbo(entity.stable_id())
                        && (entity.category() == EntityCategory::Structure)
                            == matches!(action, BattlefieldAssistAction::ToggleBuilding { .. })
                }) else {
                    return false;
                };
                if returning {
                    self.return_battlefield_loan(house, id, rules, registry, effects)
                } else if entity.owner() == house
                    || !self.battlefield_assist_can_borrow(house, entity)
                {
                    false
                } else {
                    self.change_owner_impl(
                        id,
                        house,
                        rules,
                        registry,
                        effects,
                        false,
                        Some(AssistTransfer::Borrow),
                    );
                    self.substrate
                        .entities
                        .get(id)
                        .is_some_and(|entity| entity.owner() == house)
                }
            }
            BattlefieldAssistAction::ReturnAll => {
                let Some(loans) = self.session.battlefield_assist.loans.get(&house) else {
                    return false;
                };
                let mut pending: Vec<_> = loans
                    .keys()
                    .map(|&id| {
                        let structure =
                            self.substrate.entities.get(id).is_some_and(|entity| {
                                entity.category() == EntityCategory::Structure
                            });
                        (!structure, id)
                    })
                    .collect();
                // Buildings go first so their return can keep compatible
                // aircraft or other docked loans attached.
                pending.sort_unstable();
                let mut applied = false;
                for (_, id) in pending {
                    applied |= self.return_battlefield_loan(house, id, rules, registry, effects);
                }
                applied
            }
        };
        if applied {
            self.note_revision();
        }
        applied
    }

    fn return_battlefield_loan(
        &mut self,
        borrower: InternedId,
        id: u64,
        rules: &RuleSet,
        registry: Option<&OverlayTypeRegistry>,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        let Some(&original) = self
            .session
            .battlefield_assist
            .loans
            .get(&borrower)
            .and_then(|loans| loans.get(&id))
        else {
            return false;
        };
        if !self.substrate.entities.get(id).is_some_and(|entity| {
            entity.owner() == borrower && live_assist_subject(&self.substrate.entities, entity)
        }) {
            self.session.battlefield_assist.forget_loan(borrower, id);
            return true;
        }
        self.change_owner_impl(
            id,
            original,
            rules,
            registry,
            effects,
            false,
            Some(AssistTransfer::Return { borrower }),
        );
        !self.battlefield_assist_is_borrowed(id, borrower)
    }

    /// Whether a borrow may take this object. The borrow switch is the opt-in,
    /// and the band box already selects objects the shroud covers, so shroud
    /// is no barrier here. A fully cloaked object still needs the borrower's
    /// sensors, or the mutual alliance that makes its cloak visible.
    fn battlefield_assist_can_borrow(&self, viewer: InternedId, entity: &GameEntity) -> bool {
        let allied = |a, b| self.house_alliances.is_allied(&self.interner, a, b);
        let owner = entity.owner();
        !self.battlefield_assist_is_neutralized(entity.stable_id())
            && (!entity.cloak().is_some_and(|cloak| cloak.is_fully_cloaked())
                || allied(viewer, owner) && allied(owner, viewer)
                || self.fog.senses_object_for_house(viewer, entity))
    }

    /// Every loan transfer, including the stock follow/dock callbacks, must
    /// preserve active mind-control relationships. A return may only take
    /// objects loaned to the present owner from the same House.
    pub(super) fn battlefield_assist_can_transfer(
        &self,
        entity: &GameEntity,
        new_owner: InternedId,
        loan: AssistTransfer,
    ) -> bool {
        loan_preserves_mind_control(entity)
            && match loan {
                AssistTransfer::Borrow => {
                    !self.battlefield_assist_is_neutralized(entity.stable_id())
                }
                AssistTransfer::Return { borrower } => {
                    entity.owner() == borrower
                        && live_assist_subject(&self.substrate.entities, entity)
                        && self
                            .session
                            .battlefield_assist
                            .loans
                            .get(&borrower)
                            .and_then(|loans| loans.get(&entity.stable_id()))
                            == Some(&new_owner)
                }
                AssistTransfer::Neutralize { attacker, .. } => {
                    entity.stable_id() == attacker
                        && live_assist_subject(&self.substrate.entities, entity)
                }
                AssistTransfer::RestoreNeutralized { attacker } => {
                    entity.stable_id() == attacker
                        && live_assist_subject(&self.substrate.entities, entity)
                        && self
                            .session
                            .battlefield_assist
                            .protection
                            .neutralized
                            .get(&attacker)
                            .is_some_and(|status| {
                                status.original == new_owner && status.neutral == entity.owner()
                            })
                }
            }
    }

    pub(super) fn battlefield_assist_owner_changed(
        &mut self,
        id: u64,
        old_owner: InternedId,
        new_owner: InternedId,
        transfer: Option<AssistTransfer>,
    ) {
        let assist = &mut self.session.battlefield_assist;
        assist.protection.neutralized.remove(&id);
        if let Some(AssistTransfer::Neutralize { expires, .. }) = transfer {
            assist.protection.neutralized.insert(
                id,
                NeutralizedAttacker {
                    original: old_owner,
                    neutral: new_owner,
                    expires,
                },
            );
        }

        let previous_original = assist.forget_loan(old_owner, id);
        let original = previous_original.unwrap_or(old_owner);
        if matches!(transfer, Some(AssistTransfer::Borrow))
            && original != new_owner
            && self
                .substrate
                .entities
                .get(id)
                .is_some_and(|e| live_assist_subject(&self.substrate.entities, e))
        {
            self.session
                .battlefield_assist
                .loans
                .entry(new_owner)
                .or_default()
                .insert(id, original);
        }
    }

    pub(super) fn forget_battlefield_assist_unit(&mut self, id: u64) {
        self.session.battlefield_assist.debuffs.remove(&id);
        let protection = &mut self.session.battlefield_assist.protection;
        protection.neutralized.remove(&id);
        protection.berserk_retreats.remove(&id);
        if self.battlefield_assist_has_loans()
            && let Some(entity) = self.substrate.entities.get(id)
        {
            self.session
                .battlefield_assist
                .forget_loan(entity.owner(), id);
        }
    }

    /// Native deploy/repack replaces a Techno with a new incarnation.
    /// Carry Battlefield Assist ownership and debuffs through the hand-off.
    pub(super) fn move_battlefield_assist_unit(&mut self, source: u64, destination: u64) {
        let debuffs = &mut self.session.battlefield_assist.debuffs;
        if let Some(status) = debuffs.remove(&source) {
            if let Some(actor) = self.substrate.entities.get_mut(source) {
                actor.set_battlefield_weakened(false);
            }
            if let Some(actor) = self.substrate.entities.get_mut(destination) {
                actor.set_battlefield_weakened(status.is_weakened());
                debuffs.insert(destination, status);
            }
        }
        let protection = &mut self.session.battlefield_assist.protection;
        if let Some(status) = protection.neutralized.remove(&source) {
            protection.neutralized.insert(destination, status);
        }
        protection.berserk_retreats.remove(&source);
        if self.battlefield_assist_has_loans()
            && let Some(borrower) = self.substrate.entities.get(source).map(GameEntity::owner)
            && self
                .substrate
                .entities
                .get(destination)
                .is_some_and(|entity| {
                    entity.owner() == borrower
                        && live_assist_subject(&self.substrate.entities, entity)
                })
            && let Some(loans) = self.session.battlefield_assist.loans.get_mut(&borrower)
            && let Some(original) = loans.remove(&source)
        {
            loans.insert(destination, original);
        }
    }

    pub(crate) fn battlefield_assist_state_for_save(&self) -> Option<&BattlefieldAssist> {
        (self.session.battlefield_assist.has_control_settings()
            || self.battlefield_assist_has_loans())
        .then_some(&self.session.battlefield_assist)
    }

    pub(crate) fn restore_battlefield_assist(&mut self, mut assist: BattlefieldAssist) {
        if !self.battlefield_assist_mode() {
            return;
        }
        assist.switches.retain(|&source, switches| {
            (switches.force || switches.borrow)
                && super::world_commands::command_sender_owner(&self.session, &self.houses, source)
                    .is_some()
        });
        assist.loans.retain(|borrower, loans| {
            if !self.houses.contains_key(borrower) || self.interner.try_resolve(*borrower).is_none()
            {
                return false;
            }
            loans.retain(|&id, original| {
                *original != *borrower
                    && self.houses.contains_key(original)
                    && self.interner.try_resolve(*original).is_some()
                    && self.substrate.entities.get(id).is_some_and(|entity| {
                        entity.owner() == *borrower
                            && live_assist_subject(&self.substrate.entities, entity)
                    })
            });
            !loans.is_empty()
        });
        self.session.battlefield_assist = assist;
    }

    /// Save only active target marks. The ordinary TarCom keeps the target.
    pub(crate) fn battlefield_assist_attack_targets(&self) -> Vec<(u64, u64)> {
        self.substrate
            .entities
            .values()
            .filter_map(|entity| {
                let target = self.substrate.entities.attack_target(entity.stable_id())?;
                if target.is_force_order() {
                    Some((entity.stable_id(), target.target()?.object_id()?))
                } else {
                    None
                }
            })
            .collect()
    }

    pub(crate) fn restore_battlefield_assist_attack_targets(&mut self, targets: Vec<(u64, u64)>) {
        if !self.battlefield_assist_mode() {
            return;
        }
        for (actor, target) in targets {
            if let Some((_, held)) = self.substrate.entities.get_mut_with_attack_target(actor) {
                held.mark_force_order(target);
            }
        }
    }

    pub(crate) fn battlefield_unlimited_supers_for_save(&self) -> Option<InternedId> {
        self.super_weapons.unlimited_house()
    }

    pub(crate) fn restore_battlefield_unlimited_supers(&mut self, house: InternedId) {
        if self.battlefield_assist_mode()
            && self.session.current_house() == Some(house)
            && self.houses.contains_key(&house)
            && self.super_weapons.get(&house).is_some()
        {
            self.super_weapons.set_unlimited_house(Some(house));
        }
    }

    pub(crate) fn battlefield_assist_digest(&self) -> Option<u64> {
        let controls = self.battlefield_assist_state_for_save();
        let protection = self.battlefield_protection_for_save();
        let debuffs = self.battlefield_debuffs_for_save();
        let unlimited_supers = self.battlefield_unlimited_supers_for_save();
        let superweapon_curtains = self.battlefield_superweapon_curtains();
        let air_support = self.battlefield_air_support_for_save();
        let strike_aircraft = self.battlefield_strike_aircraft();
        if controls.is_none()
            && protection.is_none()
            && debuffs.is_none()
            && unlimited_supers.is_none()
            && superweapon_curtains.is_empty()
            && air_support.is_none()
            && strike_aircraft.is_none()
        {
            return None;
        }
        let mut hasher = StateHasher::new();
        if let Some(assist) = controls {
            b"battlefield-assist-v1".hash(&mut hasher);
            assist.switches.hash(&mut hasher);
            assist.loans.hash(&mut hasher);
        }
        if let Some(protection) = protection {
            b"battlefield-assist-protection-v2".hash(&mut hasher);
            protection.hash(&mut hasher);
        }
        if let Some(debuffs) = debuffs {
            b"battlefield-assist-debuffs-v1".hash(&mut hasher);
            debuffs.hash(&mut hasher);
        }
        if let Some(house) = unlimited_supers {
            b"battlefield-assist-unlimited-supers-v1".hash(&mut hasher);
            house.hash(&mut hasher);
        }
        if !superweapon_curtains.is_empty() {
            b"battlefield-superweapon-curtains-v1".hash(&mut hasher);
            superweapon_curtains.hash(&mut hasher);
        }
        if let Some(air_support) = air_support {
            b"battlefield-assist-air-support-v1".hash(&mut hasher);
            air_support.hash(&mut hasher);
        }
        if let Some(aircraft) = strike_aircraft {
            b"battlefield-assist-strike-aircraft-v1".hash(&mut hasher);
            aircraft.hash(&mut hasher);
        }
        Some(hasher.finish())
    }

    /// The scenario's existing neutral House, including Civilian-side maps.
    pub fn battlefield_airdrop_neutral(&self, rules: &RuleSet) -> Option<InternedId> {
        let eligible = |id: &InternedId| {
            self.houses.get(id).is_some_and(|house| {
                house.multiplay_passive()
                    && !house.is_defeated()
                    && !self.session.is_observer_house(*id)
            })
        };
        rules
            .country_index("Neutral")
            .and_then(|country| {
                super::house_by_country_index(&self.interner, &self.houses, country, rules)
            })
            .filter(eligible)
            .or_else(|| self.interner.get("Neutral").filter(eligible))
            .or_else(|| {
                super::house_defeat::civilian_side_house(&self.interner, &self.houses, rules)
                    .filter(eligible)
            })
    }

    pub fn battlefield_airdrop_recipient_allowed(
        &self,
        owner: InternedId,
        rules: &RuleSet,
    ) -> bool {
        self.houses.get(&owner).is_some_and(|house| {
            !house.is_defeated()
                && !self.session.is_observer_house(owner)
                && (!house.multiplay_passive()
                    || self.battlefield_airdrop_neutral(rules) == Some(owner))
        })
    }

    /// Whether the requested drop target is a real cell in the playable field.
    pub fn battlefield_airdrop_contains(&self, cell: (u16, u16)) -> bool {
        let terrain = self.map.resolved_terrain.as_ref();
        terrain.is_some_and(|grid| grid.cell(cell.0, cell.1).is_some())
            && crate::sim::cell_rect::cell_is_in_playfield_height_aware(
                (i32::from(cell.0), i32::from(cell.1)),
                self.playfield_bounds(),
                terrain,
            )
    }

    fn battlefield_airdrop(
        &mut self,
        house: InternedId,
        unit: u32,
        cell: (u16, u16),
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> bool {
        use crate::rules::object_type::ObjectCategory;
        use crate::sim::find_nearby_cell::{
            NearbyArgs, NearbyFootprint, PassabilityArgs, nearby_passable_cell,
        };

        let Some(ty) = rules
            .all_objects()
            .nth(unit as usize)
            .filter(|ty| ty.category != ObjectCategory::Building)
        else {
            return false;
        };
        if !self.battlefield_airdrop_contains(cell) {
            return false;
        }
        let Some(id) = self.construct_resolved_object_limbo_at_height(
            ty, house, cell.0, cell.1, 0, 0, rules, effects,
        ) else {
            return false;
        };
        if self
            .drop_battlefield_unit(id, cell, ty.category, None, rules, effects)
            .is_some()
        {
            return true;
        }
        let seed = (i32::from(cell.0), i32::from(cell.1));
        let nearby = nearby_passable_cell(
            self.playfield_bounds(),
            self.playfield_size_height(),
            &self.substrate.occupancy,
            &self.substrate.raw_cell_occupation,
            &self.substrate.entities,
            &self.terrain_objects,
            self.map.zone_grid.as_ref(),
            self.map.path_grid.as_deref(),
            self.map.resolved_terrain.as_ref(),
            self.map.overlay_grid.as_ref(),
            self.session.binary_frame(),
            seed,
            NearbyArgs {
                passability: PassabilityArgs {
                    speed_type: ty.speed_type,
                    movement_zone: ty.movement_zone,
                    required_zone_id: None,
                    bridge_aware_zone: false,
                },
                footprint: NearbyFootprint::new(1, 1),
                allow_bridge_cells: false,
                check_height: false,
                require_burrowable: false,
                check_occupancy: true,
                target_cell: Some(seed),
                options: Default::default(),
            },
        );
        if nearby.is_some_and(|nearby| {
            nearby != cell
                && self
                    .drop_battlefield_unit(id, nearby, ty.category, None, rules, effects)
                    .is_some()
        }) {
            return true;
        }
        self.discard_constructed_limbo(id, rules, effects);
        false
    }

    pub(crate) fn drop_battlefield_unit(
        &mut self,
        id: u64,
        cell: (u16, u16),
        category: crate::rules::object_type::ObjectCategory,
        altitude: Option<i32>,
        rules: &RuleSet,
        effects: &mut FrameEffects<'_>,
    ) -> Option<crate::sim::components::DriveCoord> {
        use crate::sim::components::DriveCoord;
        if !self.substrate.entities.in_limbo(id) {
            return None;
        }
        self.substrate
            .entities
            .status_mut(id)?
            .on_bridge_mut()
            .store(false);
        let entity = self.substrate.entities.get_mut(id)?;
        // The retail parachute call can leave this bit set on a refused drop.

        if let Some(locomotor) = entity.locomotor.as_mut() {
            locomotor.store_ground_layer(false);
        }

        let point = crate::sim::projectile::cell_ground_coord(
            self.map.resolved_terrain.as_ref(),
            cell.0,
            cell.1,
        );
        let mut landing = DriveCoord {
            x: point.x,
            y: point.y,
            z: altitude.map_or_else(
                || point.z.saturating_add(rules.general.flight_level.max(500)),
                |altitude| altitude.max(point.z.saturating_add(104)),
            ),
        };
        let mut spot = 0;
        if category == crate::rules::object_type::ObjectCategory::Infantry {
            spot = Self::place_infantry_in_ground_cell(
                &self.interner,
                &mut self.scenario_rng,
                &self.substrate,
                &self.map.resolved_terrain,
                rules,
                landing,
            )?;
            let head =
                crate::sim::movement::walk_head::selected_head(landing, spot, landing.z, false);
            landing.x = head.x;
            landing.y = head.y;
        }
        crate::sim::aircraft::drop_payload::spawn_parachuted(
            self, rules, id, landing, spot, effects,
        )
        .ok()
        .map(|()| landing)
    }
}

fn live_assist_subject(
    entities: &crate::sim::entity_store::EntityStore,
    entity: &GameEntity,
) -> bool {
    entities.is_object_alive(entity.stable_id())
        && entities.is_alive(entity.stable_id())
        && !entity.crash.is_crashing()
        && !entity.sinking().is_active()
}

/// FreeUnit (0x00471FF0) still follows the live controller node after
/// ChangeOwner (0x007014A0), which also clears a trigger-controlled House's
/// saved owner. Leave those relationships intact until their owners end them.
fn loan_preserves_mind_control(entity: &GameEntity) -> bool {
    let control = &entity.seldom.mind_control;
    control.controller().is_none()
        && control.house_controller().is_none()
        && !entity
            .capture_manager()
            .is_some_and(|manager| manager.has_any())
}

use crate::util::save_codec;
const BATTLEFIELD_ASSIST_TRAILER: &[u8] = b"VERA20K Battlefield Assist\x01";
const LEGACY_BATTLEFIELD_PROTECTION_TRAILER: &[u8] = b"VERA20K Player Protection\x01";
const BATTLEFIELD_PROTECTION_TRAILER: &[u8] = b"VERA20K Player Protection\x02";
const BATTLEFIELD_UNLIMITED_SUPERS_TRAILER: &[u8] = b"VERA20K Unlimited Supers\x01";
const BATTLEFIELD_AIR_SUPPORT_TRAILER: &[u8] = b"VERA20K Battlefield Air Support\x01";
const BATTLEFIELD_STRIKE_AIRCRAFT_TRAILER: &[u8] = b"VERA20K Battlefield Strike Aircraft\x01";
const BATTLEFIELD_ASSIST_ATTACK_TRAILER: &[u8] = b"VERA20K Battlefield Assist Attack\x01";
const LEGACY_BATTLEFIELD_DEBUFFS_TRAILER: &[u8] = b"VERA20K Battlefield Debuffs\x01";
const BATTLEFIELD_DEBUFFS_TRAILER: &[u8] = b"VERA20K Battlefield Debuffs\x02";
const SUPERWEAPON_IMMUNITY_TRAILER: &[u8] = b"VERA20K Superweapon Immunity\x01";

impl Simulation {
    pub fn append_battlefield_snapshot(
        &self,
        bytes: &mut Vec<u8>,
    ) -> Result<(), save_codec::Error> {
        let sim = self;
        if let Some(assist) = sim.battlefield_assist_state_for_save() {
            bytes.extend_from_slice(BATTLEFIELD_ASSIST_TRAILER);
            bytes.extend(save_codec::serialize(assist)?);
        }
        if let Some(protection) = sim.battlefield_protection_for_save() {
            bytes.extend_from_slice(BATTLEFIELD_PROTECTION_TRAILER);
            bytes.extend(save_codec::serialize(protection)?);
        }
        if let Some(house) = sim.battlefield_unlimited_supers_for_save() {
            bytes.extend_from_slice(BATTLEFIELD_UNLIMITED_SUPERS_TRAILER);
            bytes.extend(save_codec::serialize(&house)?);
        }
        if let Some(air_support) = sim.battlefield_air_support_for_save() {
            bytes.extend_from_slice(BATTLEFIELD_AIR_SUPPORT_TRAILER);
            bytes.extend(save_codec::serialize(air_support)?);
        }
        if let Some(aircraft) = sim.battlefield_strike_aircraft() {
            bytes.extend_from_slice(BATTLEFIELD_STRIKE_AIRCRAFT_TRAILER);
            bytes.extend(save_codec::serialize(&aircraft)?);
        }
        let attacks = sim.battlefield_assist_attack_targets();
        if !attacks.is_empty() {
            bytes.extend_from_slice(BATTLEFIELD_ASSIST_ATTACK_TRAILER);
            bytes.extend(save_codec::serialize(&attacks)?);
        }
        if let Some(debuffs) = sim.battlefield_debuffs_for_save() {
            bytes.extend_from_slice(BATTLEFIELD_DEBUFFS_TRAILER);
            bytes.extend(save_codec::serialize(debuffs)?);
        }
        if let Some(immunity) = sim.battlefield_superweapon_immunity_for_save() {
            bytes.extend_from_slice(SUPERWEAPON_IMMUNITY_TRAILER);
            bytes.extend(save_codec::serialize(&immunity)?);
        }
        Ok(())
    }
    pub fn load_battlefield_snapshot(
        &mut self,
        mut trailing: &[u8],
    ) -> Result<(), save_codec::Error> {
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_ASSIST_TRAILER) {
            let (assist, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_assist(assist);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(LEGACY_BATTLEFIELD_PROTECTION_TRAILER) {
            let (protection, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_legacy_battlefield_protection(protection);
            trailing = remainder;
        } else if let Some(data) = trailing.strip_prefix(BATTLEFIELD_PROTECTION_TRAILER) {
            let (protection, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_protection(protection);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_UNLIMITED_SUPERS_TRAILER) {
            let (house, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_unlimited_supers(house);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_AIR_SUPPORT_TRAILER) {
            let (air_support, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_air_support(air_support);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_STRIKE_AIRCRAFT_TRAILER) {
            let (aircraft, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_strike_aircraft(aircraft);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_ASSIST_ATTACK_TRAILER) {
            let (attacks, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_assist_attack_targets(attacks);
            trailing = remainder;
        }
        if let Some(data) = trailing.strip_prefix(BATTLEFIELD_DEBUFFS_TRAILER) {
            let (debuffs, remainder) = save_codec::deserialize_with_remainder(data)?;
            self.restore_battlefield_debuffs(debuffs);
            trailing = remainder;
        } else if let Some(data) = trailing.strip_prefix(LEGACY_BATTLEFIELD_DEBUFFS_TRAILER) {
            self.restore_legacy_battlefield_debuffs(data)?;
        }
        if let Some(data) = trailing.strip_prefix(SUPERWEAPON_IMMUNITY_TRAILER) {
            self.restore_battlefield_superweapon_immunity(save_codec::deserialize(data)?);
        }
        Ok(())
    }
}
#[cfg(all(test, tests_sim_world_a_b))]
mod tests {
    use super::*;
    use crate::rules::ini_parser::IniFile;
    use crate::sim::command::{BattlefieldAssistRecord, Command};
    use crate::sim::house_state::HouseState;
    use crate::sim::snapshot::GameSnapshot;
    use BattlefieldAssistAction::{ReturnAll, SetBorrow, ToggleBuilding, ToggleUnit};

    fn scenario() -> (Simulation, RuleSet, [InternedId; 3]) {
        let rules = RuleSet::from_ini_with_fixed_art_for_test(
            &IniFile::from_str(
                "[VehicleTypes]\n0=TANK\n[TANK]\nStrength=100\nSpeed=6\n\
                 [InfantryTypes]\n0=YURI\n[YURI]\nStrength=100\nSpeed=4\nPrimary=MindControl\n\
                 [MindControl]\nDamage=1\nProjectile=PsychicControl\nWarhead=Controller\n\
                 [PsychicControl]\nInviso=yes\n[Warheads]\n0=Controller\n[Controller]\nMindControl=yes\n\
                 [BuildingTypes]\n0=PLANT\n[PLANT]\nStrength=200\nPower=25\n",
            ),
            &IniFile::from_str("[PLANT]\nFoundation=1x1\n"),
        )
        .unwrap();
        let mut sim = Simulation::with_seed(17);
        let houses = ["Local", "Enemy", "Rival"].map(|name| sim.intern(name));
        for (index, id) in houses.into_iter().enumerate() {
            sim.register_house(HouseState::new(id, index as u8, None, index == 0, 0, 10));
        }
        sim.session.set_current_house_for_test(Some(houses[0]));
        (sim, rules, houses)
    }

    fn apply(sim: &mut Simulation, rules: &RuleSet, action: BattlefieldAssistAction) -> bool {
        let record = BattlefieldAssistRecord::encode(0, 0, action).unwrap();
        sim.apply_command_with_overlays(
            crate::sim::command::CommandSender::Player(Some(0)),
            "Local",
            &Command::SynchronizedRecord { record },
            rules,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
        )
        .is_ok()
    }

    #[test]
    fn battlefield_airdrop_parachutes_player_units_and_refuses_invalid_orders() {
        let (mut sim, _, [local, _, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[Water]\nFloat=100%\nTrack=0%\nFoot=0%\n\
             [InfantryTypes]\n0=RIDER\n[RIDER]\nStrength=100\nSpeed=4\n\
             [VehicleTypes]\n0=TANK\n1=SHIP\n[TANK]\nStrength=200\nSpeed=6\n\
             Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
             [SHIP]\nStrength=200\nSpeed=6\nNaval=yes\nSpeedType=Float\nMovementZone=Water\n\
             Locomotor={2BEA74E1-7CCA-11D3-BE14-00104B62A16C}\n\
             [AircraftTypes]\n0=PLANE\n[PLANE]\nStrength=200\nSpeed=12\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\n\
             [BuildingTypes]\n0=PLANT\n[PLANT]\nStrength=200\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        crate::sim::arena_fixture::flood(&mut sim, &rules, 32, [(14, 14), (14, 15)]);
        let index = |name| rules.all_objects().position(|ty| ty.id == name).unwrap() as u32;
        for (name, cell) in [
            ("RIDER", (10, 10)),
            ("TANK", (11, 11)),
            ("PLANE", (12, 12)),
            ("SHIP", (14, 14)),
        ] {
            assert!(
                apply(
                    &mut sim,
                    &rules,
                    BattlefieldAssistAction::AirDrop {
                        unit: index(name),
                        cell,
                    }
                ),
                "{name}"
            );
            let entity = sim
                .entities()
                .values()
                .find(|entity| sim.interner().resolve(entity.type_ref()) == name)
                .unwrap();
            assert_eq!(entity.owner(), local);
            assert_eq!((entity.position.rx(), entity.position.ry()), cell);
            assert!(entity.is_falling_down());
        }
        let count = sim.entities().values().count();
        for (unit, cell) in [
            (index("PLANT"), (10, 10)),
            (u32::MAX, (10, 10)),
            (index("RIDER"), (u16::MAX, 10)),
        ] {
            assert!(!apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::AirDrop { unit, cell }
            ));
        }
        assert_eq!(sim.entities().values().count(), count);
    }

    #[test]
    fn battlefield_airdrop_assigns_recipient_through_the_record() {
        let (mut sim, _, [local, enemy, rival]) = scenario();
        let neutral = sim.intern("Neutral");
        let mut civilian = HouseState::new(neutral, 3, None, false, 0, 0);
        civilian.make_multiplay_passive();
        sim.register_house(civilian);
        let special = sim.intern("Special");
        let mut passive = HouseState::new(special, 4, None, false, 0, 0);
        passive.make_multiplay_passive();
        sim.register_house(passive);
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[VehicleTypes]\n0=TANK\n[TANK]\nStrength=200\nSpeed=6\n\
             Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        assert_eq!(sim.battlefield_airdrop_neutral(&rules), Some(neutral));
        let unit = rules.all_objects().position(|ty| ty.id == "TANK").unwrap() as u32;

        for (action, expected, cell) in [
            (
                BattlefieldAssistAction::AirDrop {
                    unit,
                    cell: (10, 10),
                },
                local,
                (10, 10),
            ),
            (
                BattlefieldAssistAction::AirDropFor {
                    unit,
                    cell: (11, 11),
                    recipient: 1,
                },
                enemy,
                (11, 11),
            ),
            (
                BattlefieldAssistAction::AirDropFor {
                    unit,
                    cell: (12, 12),
                    recipient: 3,
                },
                neutral,
                (12, 12),
            ),
        ] {
            let record = BattlefieldAssistRecord::encode(0, 17, action).unwrap();
            let admitted =
                crate::sim::command::CommandRecord::admit_exact(record.as_bytes()).unwrap();
            assert_eq!(admitted.house_id(), 0);
            assert_eq!(BattlefieldAssistRecord::decode(&admitted), Some(action));
            assert!(apply(&mut sim, &rules, action));
            assert!(sim.entities().values().any(|entity| {
                entity.owner() == expected
                    && (entity.position.rx(), entity.position.ry()) == cell
                    && entity.is_falling_down()
            }));
        }

        // A departed player, a passive non-neutral house and an out-of-range
        // array index must not create any unit or fall back to the sender.
        sim.houses_mut_for_test()
            .get_mut(&rival)
            .unwrap()
            .set_is_defeated_for_test(true);
        sim.session.install_observer_houses_for_test(vec![enemy]);
        let before = sim.entities().values().count();
        for recipient in [1, 2, 4, u32::MAX] {
            assert!(!apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::AirDropFor {
                    unit,
                    cell: (13, 13),
                    recipient,
                }
            ));
        }
        assert_eq!(sim.entities().values().count(), before);
    }

    fn battlefield_air_support_scene() -> (Simulation, RuleSet, InternedId) {
        let (mut sim, _, [local, _, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[Water]\nFloat=100%\nTrack=0%\nFoot=0%\n\
             [General]\nParadropRadius=1024\n\
             V3RocketType=V3ROCKET\nV3RocketTiltFrames=60\nV3RocketPitchInitial=0.21\n\
             V3RocketPitchFinal=0.5\nV3RocketTurnRate=0.05\nV3RocketAcceleration=0.4\n\
             V3RocketAltitude=768\nV3RocketDamage=200\nV3RocketBodyLength=256\n\
             V3RocketLazyCurve=yes\n\
             DMislType=DMISL\nDMislTiltFrames=60\nDMislAltitude=768\nDMislTurnRate=0.08\n\
             DMislDamage=300\nDMislBodyLength=128\n\
             CMislType=CMISL\nCMislTiltFrames=100\nCMislAltitude=768\nCMislTurnRate=0.10\n\
             CMislDamage=200\nCMislBodyLength=128\n\
             [CombatDamage]\nV3Warhead=ROCKETWH\nDMislWarhead=ROCKETWH\nCMislWarhead=ROCKETWH\n\
             [InfantryTypes]\n0=RIDER\n[RIDER]\nStrength=100\nSpeed=4\n\
             [AircraftTypes]\n0=PDPLANE\n1=BPLN\n2=ORCA\n3=V3ROCKET\n4=SPYP\n5=ASW\n6=DMISL\n7=CMISL\n\
             [PDPLANE]\nStrength=400\nSpeed=15\nAmmo=100\nLandable=no\nSelectable=no\n\
             Primary=ParaDropWeapon\nMoveToShroud=yes\nPitchAngle=0\nROT=2\nSpawned=yes\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\nMovementZone=Fly\n\
             [BPLN]\nStrength=200\nSpeed=16\nAmmo=1\nLandable=no\nSelectable=no\n\
             Fighter=yes\nPrimary=TestMissile\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\nMovementZone=Fly\n\
             [ORCA]\nStrength=150\nSpeed=15\nAmmo=1\nLandable=yes\nAirportBound=yes\n\
             Fighter=yes\nPrimary=TestMissile\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\nMovementZone=Fly\n\
             [V3ROCKET]\nStrength=50\nSpeed=15\nSpawned=yes\nMissileSpawn=yes\nAmmo=1\n\
             Locomotor={B7B49766-E576-11d3-9BD9-00104B972FE8}\nMovementZone=Fly\n\
             [DMISL]\nStrength=50\nSpeed=18\nSpawned=yes\nMissileSpawn=yes\nAmmo=1\n\
             Locomotor={B7B49766-E576-11d3-9BD9-00104B972FE8}\nMovementZone=Fly\n\
             [CMISL]\nStrength=50\nSpeed=20\nSpawned=yes\nMissileSpawn=yes\nAmmo=1\n\
             Locomotor={B7B49766-E576-11d3-9BD9-00104B972FE8}\nMovementZone=Fly\n\
             [SPYP]\nCategory=AirLift\nStrength=200\nSpeed=15\nAmmo=100\nPrimary=TestMissile\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\nMovementZone=Fly\n\
             [ASW]\nStrength=30\nSpeed=12\nAmmo=1\nLandable=yes\nSpawned=yes\nROT=5\n\
             NavalTargeting=2\nLandTargeting=1\nPrimary=ASWBomb\nMovementRestrictedTo=Water\nFlightLevel=1500\n\
             Locomotor={4A582746-9839-11D1-B709-00A024DDAFD1}\nMovementZone=Fly\n\
             [ASWBomb]\nDamage=50\nROF=3\nRange=3\nSpeed=30\nProjectile=DepthCharge\nWarhead=APSPLASH\n\
             [DepthCharge]\nArm=2\nProximity=yes\nRanged=yes\nROT=1\nImage=none\n\
             [ParaDropWeapon]\nDamage=1\nROF=100\nRange=4\nSpeed=30\nProjectile=TestRocket\nWarhead=AP\n\
             [TestMissile]\nDamage=20\nROF=10\nRange=4\nSpeed=70\nProjectile=TestRocket\nWarhead=AP\n\
             [TestRocket]\nAG=yes\nAA=yes\nROT=5\nImage=none\n\
             [Warheads]\n0=AP\n1=ROCKETWH\n2=APSPLASH\n\
             [APSPLASH]\nCellSpread=0.5\nPercentAtMax=0.8\n\
             Verses=25%,25%,25%,75%,100%,100%,65%,65%,60%,25%,100%\n\
             [ROCKETWH]\nCellSpread=1.5\nPercentAtMax=1\n\
             Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [AP]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [VehicleTypes]\n0=TANK\n1=BOAT\n2=SUB\n[TANK]\nStrength=200\nSpeed=6\n\
             Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
             [BOAT]\nStrength=200\nSpeed=6\nNaval=yes\nSpeedType=Float\nMovementZone=Water\n\
             Locomotor={2BEA74E1-7CCA-11D3-BE14-00104B62A16C}\n\
             [SUB]\nStrength=200\nSpeed=4\nNaval=yes\nSpeedType=Float\nMovementZone=Water\nUnderwater=yes\n\
             Locomotor={2BEA74E1-7CCA-11D3-BE14-00104B62A16C}\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        sim.map.overlay_grid = Some(crate::sim::overlay_grid::OverlayGrid::new(32, 32));
        sim.set_playfield_bounds_for_test(Some(
            crate::map::playfield::PlayfieldBounds::from_raw_local_size(16, 16, [2, 2, 12, 12]),
        ));
        sim.set_playfield_size_height_for_test(Some(16));
        (sim, rules, local)
    }

    fn restore_battlefield_air_support_scene(sim: &Simulation, rules: &RuleSet) -> Simulation {
        let terrain = sim.map.resolved_terrain.as_ref().unwrap().clone();
        let saved = GameSnapshot::save(sim, 0, 0, "Battlefield air support", 0);
        let mut restored = GameSnapshot::load(&saved)
            .unwrap()
            .restore_references_for_test()
            .unwrap();
        restored.rebuild_caches_after_load(terrain, Default::default(), rules);
        restored
            .restore_map_authority_after_snapshot_load(rules, rules.overlay_registry(), None)
            .unwrap();
        restored.resolve_type_handles(rules);
        restored
    }

    #[test]
    fn battlefield_transport_carries_a_batch_then_parachutes_it_after_approach() {
        let (mut sim, rules, local) = battlefield_air_support_scene();
        let cell = (16, 16);
        sim.spawn_object("TANK", "Local", 14, 14, 0, &rules)
            .unwrap();
        sim.spawn_object("TANK", "Enemy", 17, 17, 0, &rules)
            .unwrap();
        let unit = rules.all_objects().position(|ty| ty.id == "RIDER").unwrap() as u32;
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::TransportDrop { unit, cell }
        ));
        let plane = sim
            .entities()
            .values()
            .find(|entity| sim.is_battlefield_drop_plane(entity.stable_id()))
            .unwrap();
        let plane_id = plane.stable_id();
        let riders = plane
            .passenger_role()
            .cargo()
            .unwrap()
            .passengers()
            .to_vec();
        assert_eq!(riders.len(), 5);
        assert_ne!((plane.position.rx(), plane.position.ry()), cell);
        assert!(riders.iter().all(|&id| sim.entities().in_limbo(id)));
        for _ in 0..8 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
        }
        assert!(
            sim.entities()
                .get(plane_id)
                .unwrap()
                .navigation
                .nav_com()
                .is_some()
        );
        assert!(riders.iter().all(|&id| sim.entities().in_limbo(id)));
        let mut sim = restore_battlefield_air_support_scene(&sim, &rules);
        assert!(sim.is_battlefield_drop_plane(plane_id));
        for _ in 0..800 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
            if riders.iter().any(|&id| {
                sim.entities()
                    .get(id)
                    .is_some_and(|entity| !sim.substrate.entities.in_limbo(entity.stable_id()))
            }) {
                break;
            }
        }
        let cells: BTreeSet<_> = riders
            .iter()
            .map(|&id| {
                let passenger = sim.entities().get(id).unwrap();
                assert_eq!(passenger.owner(), local);
                assert!(
                    !sim.substrate.entities.in_limbo(passenger.stable_id())
                        && passenger.is_falling_down()
                );
                (passenger.position.rx(), passenger.position.ry())
            })
            .collect();
        assert_eq!(cells.len(), 5);
        assert!(cells.contains(&cell));
    }

    #[test]
    fn battlefield_mig_mark_sends_a_sortie_and_withdraws_it_when_cleared() {
        let (mut sim, rules, local) = battlefield_air_support_scene();
        let target = sim
            .spawn_object("TANK", "Enemy", 16, 16, 0, &rules)
            .unwrap();
        let mark = BattlefieldAssistAction::SetMigTarget {
            id: target,
            marked: true,
        };
        assert!(!apply(&mut sim, &rules, mark));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetMigStrikes(true)
        ));
        assert!(sim.control_projection().assist_selects_foreign());
        assert!(!sim.control_projection().force_orders());
        assert!(apply(&mut sim, &rules, mark));
        let mut sim = restore_battlefield_air_support_scene(&sim, &rules);
        assert!(sim.battlefield_strike_is_target(target));
        sim.tick_battlefield_strikes(&rules, &mut FrameEffects::default());
        let planes: Vec<_> = sim
            .entities()
            .values()
            .filter(|entity| entity.category() == EntityCategory::Aircraft)
            .map(|entity| {
                assert_eq!(entity.owner(), local);
                assert_eq!(
                    sim.substrate.entities.attack_target_of(entity.stable_id()),
                    Some(TargetKind::Entity(target))
                );
                assert_eq!(
                    sim.entities()
                        .mission(entity.stable_id())
                        .unwrap()
                        .current()
                        .known(),
                    Some(MissionType::Attack)
                );
                entity.stable_id()
            })
            .collect();
        assert_eq!(planes.len(), 2);
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetMigTarget {
                id: target,
                marked: false
            }
        ));
        assert!(!sim.battlefield_strike_is_target(target));
        for id in planes {
            let plane = sim.entities().get(id).unwrap();
            assert_eq!(
                sim.entities()
                    .attack_target(plane.stable_id())
                    .unwrap()
                    .target(),
                None
            );
            assert_eq!(
                sim.entities()
                    .mission(plane.stable_id())
                    .unwrap()
                    .current()
                    .known(),
                Some(MissionType::Retreat)
            );
        }
    }

    #[test]
    fn battlefield_migs_keep_attacking_a_marked_target_until_it_dies() {
        let (mut sim, rules, _) = battlefield_air_support_scene();
        let target = sim
            .spawn_object("TANK", "Enemy", 16, 16, 0, &rules)
            .unwrap();
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetMigStrikes(true)
        ));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetMigTarget {
                id: target,
                marked: true
            }
        ));

        let mut sorties = BTreeSet::new();
        for _ in 0..1800 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
            sorties.extend(
                sim.entities()
                    .values()
                    .filter(|entity| entity.category() == EntityCategory::Aircraft)
                    .map(GameEntity::stable_id),
            );
            if !sim.battlefield_strike_is_target(target) {
                break;
            }
        }
        assert!(sorties.len() > 2, "the mark must send a second sortie");
        assert!(!sim.battlefield_strike_is_target(target));
        assert!(
            sim.entities()
                .get(target)
                .is_none_or(|entity| !live_assist_subject(&sim.substrate.entities, entity))
        );
    }

    #[test]
    fn battlefield_air_strikes_switch_to_harriers_and_keep_the_mark_after_loading() {
        use BattlefieldAssistAction::{SetMigStrikes, SetMigTarget, SetStrikeAircraft};
        let (mut sim, rules, _) = battlefield_air_support_scene();
        let choices: Vec<_> = Simulation::battlefield_strike_choices(&rules).collect();
        assert_eq!(
            choices
                .iter()
                .map(|(_, unit)| unit.id.as_str())
                .collect::<Vec<_>>(),
            ["ORCA", "V3ROCKET", "ASW", "DMISL", "CMISL"]
        );
        let harrier = choices[0].0;
        let target = sim
            .spawn_object("TANK", "Enemy", 16, 16, 0, &rules)
            .unwrap();
        assert_eq!(sim.battlefield_strike_aircraft(), None);
        assert!(!apply(&mut sim, &rules, SetStrikeAircraft(Some(u32::MAX))));
        assert!(apply(&mut sim, &rules, SetMigStrikes(true)));
        assert!(apply(
            &mut sim,
            &rules,
            SetMigTarget {
                id: target,
                marked: true
            }
        ));
        sim.tick_battlefield_strikes(&rules, &mut FrameEffects::default());
        let migs: Vec<_> = sim
            .entities()
            .values()
            .filter(|entity| entity.category() == EntityCategory::Aircraft)
            .map(GameEntity::stable_id)
            .collect();
        assert_eq!(migs.len(), 2);
        assert!(apply(&mut sim, &rules, SetStrikeAircraft(Some(harrier))));
        assert!(sim.battlefield_strike_is_target(target));
        for id in migs {
            assert_eq!(
                sim.entities().mission(id).unwrap().current().known(),
                Some(MissionType::Retreat)
            );
        }

        let mut sim = restore_battlefield_air_support_scene(&sim, &rules);
        assert_eq!(sim.battlefield_strike_aircraft(), Some(harrier));
        let mut harrier_seen = false;
        let mut harrier_retreating = false;
        for _ in 0..900 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
            for plane in sim
                .entities()
                .values()
                .filter(|entity| sim.interner.resolve(entity.type_ref()) == "ORCA")
            {
                harrier_seen |= sim
                    .entities()
                    .attack_target(plane.stable_id())
                    .unwrap()
                    .target()
                    == Some(TargetKind::Entity(target));
                harrier_retreating |= sim
                    .entities()
                    .mission(plane.stable_id())
                    .unwrap()
                    .current()
                    .known()
                    == Some(MissionType::Retreat);
            }
            if harrier_retreating
                && sim.entities().get(target).is_none_or(|entity| {
                    sim.entities().health(entity.stable_id()).unwrap().current() < 200
                })
            {
                break;
            }
        }
        assert!(harrier_seen);
        assert!(
            harrier_retreating,
            "the borrowed Harrier leaves without an airfield"
        );
        assert!(sim.entities().get(target).is_none_or(|entity| {
            sim.entities().health(entity.stable_id()).unwrap().current() < 200
        }));
    }

    #[test]
    fn battlefield_osprey_strikes_land_and_naval_targets() {
        for (name, x) in [("TANK", 11), ("BOAT", 14), ("SUB", 16)] {
            assert_battlefield_osprey_strike(name, x, false);
        }
    }

    #[test]
    fn battlefield_osprey_strike_reuses_a_mig_mark() {
        assert_battlefield_osprey_strike("TANK", 11, true);
    }

    fn assert_battlefield_osprey_strike(name: &str, x: u16, switch_from_mig: bool) {
        use BattlefieldAssistAction::{SetMigStrikes, SetMigTarget, SetStrikeAircraft};
        let (mut sim, rules, _) = battlefield_air_support_scene();
        crate::sim::arena_fixture::flood(
            &mut sim,
            &rules,
            32,
            (12..=19).flat_map(|x| (12..=19).map(move |y| (x, y))),
        );
        let osprey = Simulation::battlefield_strike_choices(&rules)
            .find_map(|(index, unit)| (unit.id == "ASW").then_some(index))
            .unwrap();
        let target = sim.spawn_object(name, "Enemy", x, 16, 0, &rules).unwrap();
        assert!(apply(&mut sim, &rules, SetMigStrikes(true)));
        if !switch_from_mig {
            assert!(apply(&mut sim, &rules, SetStrikeAircraft(Some(osprey))));
        }
        let mark = SetMigTarget {
            id: target,
            marked: true,
        };
        assert_eq!(sim.battlefield_strike_actions([target], &rules), [mark]);
        assert!(apply(&mut sim, &rules, mark));
        if switch_from_mig {
            sim.tick_battlefield_strikes(&rules, &mut FrameEffects::default());
            assert!(sim.entities().values().any(|plane| {
                sim.interner.resolve(plane.type_ref()) == "BPLN"
                    && sim
                        .entities()
                        .attack_target(plane.stable_id())
                        .unwrap()
                        .target()
                        == Some(TargetKind::Entity(target))
            }));
            assert!(apply(&mut sim, &rules, SetStrikeAircraft(Some(osprey))));
            assert!(sim.battlefield_strike_is_target(target));
        }

        let mut launched = false;
        for _ in 0..600 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
            launched |= sim.entities().values().any(|plane| {
                sim.interner.resolve(plane.type_ref()) == "ASW"
                    && sim
                        .entities()
                        .attack_target(plane.stable_id())
                        .unwrap()
                        .target()
                        == Some(TargetKind::Entity(target))
            });
            if sim.entities().get(target).is_none_or(|entity| {
                sim.entities().health(entity.stable_id()).unwrap().current() < 200
            }) {
                assert!(launched, "an Osprey must launch for {name}");
                return;
            }
        }
        panic!("an Osprey did not damage {name} (launched: {launched})");
    }

    #[test]
    fn battlefield_strike_rockets_enter_from_the_edge_and_finish_after_unmarking() {
        for (name, edge) in [("V3ROCKET", 0), ("DMISL", 1), ("CMISL", 2), ("V3ROCKET", 3)] {
            assert_battlefield_strike_rocket_flight(name, edge);
        }
    }

    fn assert_battlefield_strike_rocket_flight(name: &str, edge: u8) {
        use BattlefieldAssistAction::{SetMigStrikes, SetMigTarget, SetStrikeAircraft};
        let (mut sim, rules, local) = battlefield_air_support_scene();
        sim.houses
            .get_mut(&local)
            .unwrap()
            .set_waypoint_edge_for_test(edge);
        let rocket = Simulation::battlefield_strike_choices(&rules)
            .find_map(|(index, unit)| (unit.id == name).then_some(index))
            .unwrap();
        let target = sim
            .spawn_object("TANK", "Enemy", 16, 16, 0, &rules)
            .unwrap();
        assert!(apply(&mut sim, &rules, SetStrikeAircraft(Some(rocket))));
        assert!(apply(&mut sim, &rules, SetMigStrikes(true)));
        assert!(apply(
            &mut sim,
            &rules,
            SetMigTarget {
                id: target,
                marked: true
            }
        ));
        sim.tick_battlefield_strikes(&rules, &mut FrameEffects::default());
        let missile = sim
            .entities()
            .values()
            .find(|entity| sim.interner.resolve(entity.type_ref()) == name)
            .unwrap_or_else(|| panic!("{name} could not enter at edge {edge}"));
        let id = missile.stable_id();
        let cell = |missile: &GameEntity| {
            let coord = crate::sim::movement::ground_pose::position_world_coord(&missile.position);
            (
                crate::util::lepton::lepton_to_cell_packed(coord.x) as u16,
                crate::util::lepton::lepton_to_cell_packed(coord.y) as u16,
            )
        };
        assert!(
            !sim.battlefield_airdrop_contains(cell(missile)),
            "{name} starts outside edge {edge}"
        );
        assert_eq!(missile.owner(), local);
        assert!(apply(
            &mut sim,
            &rules,
            SetMigTarget {
                id: target,
                marked: false
            }
        ));
        let mut sim = restore_battlefield_air_support_scene(&sim, &rules);
        let mut entered = false;
        for _ in 0..700 {
            crate::sim::superweapon::chronosphere_tests::step(&mut sim, &rules);
            let Some(missile) = sim.entities().get(id) else {
                break;
            };
            entered |= sim.battlefield_airdrop_contains(cell(missile));
        }
        assert!(
            entered,
            "{name} must enter the playable map from edge {edge}"
        );
        assert!(
            !sim.entities().contains(id),
            "{name} must finish its flight from edge {edge}"
        );
        assert!(sim.entities().get(target).is_none_or(|entity| {
            sim.entities().health(entity.stable_id()).unwrap().current() < 200
        }));
        assert!(!sim.battlefield_strike_is_target(target));
    }

    #[test]
    fn battlefield_unlimited_supers_are_ready_without_grants_and_restore_from_saves() {
        use crate::sim::superweapon::{construct_house_supers, superweapon_views_for_owner};
        use BattlefieldAssistAction::SetUnlimitedSupers;

        let (mut sim, _, [local, opponent, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[SuperWeaponTypes]\n0=REVEAL\n1=STORM\n\
             [REVEAL]\nType=PsychicReveal\nRechargeTime=100\n\
             [STORM]\nType=LightningStorm\nRechargeTime=100\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        for house in [local, opponent] {
            construct_house_supers(
                &mut sim.interner,
                &mut sim.native_unique_ids,
                &mut sim.super_weapons,
                0,
                &rules,
                house,
                false,
            );
        }
        let fire = |sim: &mut Simulation| {
            let reveal = sim.interner.get("REVEAL").unwrap();
            sim.place_super_weapon(
                &rules,
                local,
                reveal,
                None,
                (10, 10),
                None,
                &mut FrameEffects::default(),
            )
        };
        assert!(superweapon_views_for_owner(&sim, &rules, &local).is_empty());
        assert!(!fire(&mut sim));
        assert!(apply(&mut sim, &rules, SetUnlimitedSupers(true)));
        let views = superweapon_views_for_owner(&sim, &rules, &local);
        assert_eq!(views.len(), 2);
        assert!(views.iter().all(|view| view.is_ready && view.can_fire));
        assert!(superweapon_views_for_owner(&sim, &rules, &opponent).is_empty());
        assert!(fire(&mut sim));
        assert!(fire(&mut sim));
        let reveal = sim.interner.get("REVEAL").unwrap();
        assert_eq!(
            sim.sound_events
                .iter()
                .filter(|event| matches!(
                    event,
                    crate::sim::world::SimSoundEvent::SuperWeaponLaunched { owner, sw_type, .. }
                        if *owner == local && *sw_type == reveal
                ))
                .count(),
            2,
        );

        let save = GameSnapshot::save(&sim, 0, 0, "Unlimited superweapons", 0);
        let mut restored = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        assert_eq!(
            restored.battlefield_assist_digest(),
            sim.battlefield_assist_digest()
        );
        assert!(fire(&mut restored));
        assert!(apply(&mut restored, &rules, SetUnlimitedSupers(false)));
        assert!(superweapon_views_for_owner(&restored, &rules, &local).is_empty());
        assert!(!fire(&mut restored));
    }

    fn issue_attack(sim: &mut Simulation, rules: &RuleSet, attacker: u64, target: u64) -> bool {
        issue_order(
            sim,
            rules,
            Command::Attack {
                attacker_id: attacker,
                target_id: target,
            },
        )
    }

    fn issue_order(sim: &mut Simulation, rules: &RuleSet, command: Command) -> bool {
        let local = sim.session.current_house().unwrap();
        let record = sim.encode_megamission_record(local, &command).unwrap();
        sim.apply_command_with_overlays(
            crate::sim::command::CommandSender::Player(Some(record.house_id())),
            "Local",
            &Command::SynchronizedRecord { record },
            rules,
            Some(rules.overlay_registry()),
            &mut FrameEffects::default(),
        )
        .is_ok()
    }

    fn protection_scene() -> (Simulation, RuleSet, InternedId) {
        let (mut sim, _, [local, _, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[VehicleTypes]\n0=FORTRESS\n[FORTRESS]\nStrength=300\nSpeed=6\n\
             Passengers=5\nOpenTopped=yes\nLocomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
             [InfantryTypes]\n0=RIDER\n1=ENGINEER\n2=SPY\n3=SABOTEUR\n\
             [RIDER]\nStrength=100\nSpeed=4\nPrimary=Rifle\n\
             [ENGINEER]\nStrength=100\nSpeed=4\nEngineer=yes\n\
             [SPY]\nStrength=100\nSpeed=4\nAgent=yes\nInfiltrate=yes\n\
             [SABOTEUR]\nStrength=100\nSpeed=4\nC4=yes\n\
             [Rifle]\nDamage=20\nRange=6\nROF=20\nProjectile=TestBullet\nWarhead=SA\nSpeed=20\n\
             [TestBullet]\nImage=none\n\
             [Warheads]\n0=SA\n[SA]\nVerses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [BuildingTypes]\n0=PLANT\n[PLANT]\nStrength=200\nFoundation=1x1\n\
             Capturable=yes\nSpyable=yes\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        (sim, rules, local)
    }

    #[test]
    fn protection_open_topped_shots_retask_the_carrier_once_per_frame() {
        use crate::sim::combat::world_fire::FireVisit;
        use crate::sim::passenger::{BoardingArm, board_passenger};

        for (has_base, berserk) in [(false, false), (true, true), (true, false)] {
            let (mut sim, rules, _) = protection_scene();
            let carrier = sim
                .spawn_object("FORTRESS", "Enemy", 10, 10, 0, &rules)
                .unwrap();
            let victim = sim
                .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
                .unwrap();
            if has_base {
                sim.spawn_object("PLANT", "Enemy", 19, 19, 0, &rules)
                    .unwrap();
            }
            let riders = [10, 11].map(|y| {
                let rider = sim
                    .spawn_object("RIDER", "Enemy", 11, y, 0, &rules)
                    .unwrap();
                assert!(board_passenger(
                    &mut sim,
                    &rules,
                    rider,
                    carrier,
                    BoardingArm::InfantryTransport,
                    None,
                    &mut FrameEffects::default(),
                ));
                rider
            });
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEnabled(true)
            ));
            if berserk {
                assert!(apply(
                    &mut sim,
                    &rules,
                    BattlefieldAssistAction::SetProtectionEffect {
                        effect: ProtectionEffect::Berserk,
                        enabled: true,
                    }
                ));
            }
            let target = TargetKind::Entity(victim);
            let fire = |sim: &mut Simulation, id| {
                sim.commit_fire_visit(
                    FireVisit::Direct {
                        id,
                        target,
                        weapon_index: 0,
                    },
                    &rules,
                    None,
                    &mut FrameEffects::default(),
                );
            };
            let detour = Some(NavTargetRef::cell(8, 8));
            sim.substrate
                .entities
                .get_mut(carrier)
                .unwrap()
                .navigation
                .set_nav_com_for_test(detour);
            for id in riders {
                let rider = sim.entities().get(id).unwrap();
                assert!(sim.substrate.entities.in_limbo(rider.stable_id()));
                assert_eq!(rider.passenger_role().open_transport_id(), Some(carrier));
                sim.substrate
                    .entities
                    .attack_target_mut_for_test(id)
                    .unwrap()
                    .set_for_test(Some(target));
            }
            fire(&mut sim, riders[0]);
            let vehicle = sim.entities().get(carrier).unwrap();
            assert_eq!(vehicle.berserk().is_active(), berserk);
            if has_base {
                assert_eq!(
                    sim.entities()
                        .mission(vehicle.stable_id())
                        .unwrap()
                        .queued()
                        .known(),
                    Some(MissionType::Move)
                );
                let Some(NavTargetRef::Cell { rx, ry }) = vehicle.navigation.nav_com() else {
                    panic!("carrier must move to a retreat cell");
                };
                assert!((1..=5).contains(&rx.abs_diff(19).max(ry.abs_diff(19))));
            } else {
                assert_eq!(vehicle.navigation.nav_com(), None);
            }
            assert!(riders.into_iter().all(|id| {
                let rider = sim.entities().get(id).unwrap();
                sim.entities()
                    .attack_target(rider.stable_id())
                    .unwrap()
                    .target()
                    .is_none()
                    && !rider.berserk().is_active()
                    && rider.passenger_role().open_transport_id() == Some(carrier)
            }));
            // A second FireAt may already have been aimed. Its shot stays
            // blocked, and an unrelated carrier order does not get replaced.
            sim.substrate
                .entities
                .get_mut(carrier)
                .unwrap()
                .navigation
                .set_nav_com_for_test(detour);
            fire(&mut sim, riders[1]);
            assert_eq!(
                sim.entities().get(carrier).unwrap().navigation.nav_com(),
                detour
            );
            assert_eq!(sim.projectiles.len(), 0);
        }
    }

    #[test]
    fn borrowed_unit_protection_recomputes_prepared_infantry_damage() {
        use crate::sim::combat::combat_weapon::resolve_weapon_index;
        use crate::sim::combat::world_fire::{FireVisit, try_prepare_shot};

        let (mut sim, mut rules, local) = protection_scene();
        rules.weapon_mut_for_test("Rifle").unwrap().damage = 25;
        let victim = sim
            .spawn_object("RIDER", "Rival", 13, 10, 0, &rules)
            .unwrap();
        let attacker = sim
            .spawn_object("RIDER", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        for action in [
            SetBorrow(true),
            ToggleUnit {
                id: victim,
                returning: false,
            },
            BattlefieldAssistAction::SetProtectionEnabled(true),
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::Weaken,
                enabled: true,
            },
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::Retreat,
                enabled: false,
            },
        ] {
            assert!(apply(&mut sim, &rules, action));
        }
        assert_eq!(sim.entities().owner_of(victim), Some(local));
        let target = TargetKind::Entity(victim);
        sim.substrate
            .entities
            .attack_target_mut_for_test(attacker)
            .unwrap()
            .set_for_test(Some(target));
        let entities = &sim.substrate.entities;
        let pos = &entities.get(victim).unwrap().position;
        let prepared = try_prepare_shot(
            entities,
            &sim.substrate.voxel_anims,
            &sim.interner,
            &sim.terrain_objects,
            &sim.session,
            &sim.houses,
            sim.map.resolved_terrain.as_ref(),
            &sim.map.shared_cell_dummy,
            &rules,
            entities.slot_of(attacker).unwrap(),
            entities.get(attacker).unwrap(),
            rules.object("RIDER").unwrap(),
            entities.mission(attacker).unwrap(),
            target,
            (pos.rx(), pos.ry(), pos.sub_x(), pos.sub_y()),
            entities.status(victim).unwrap(),
            &resolve_weapon_index(
                &rules,
                entities.get(attacker).unwrap(),
                rules.object("RIDER").unwrap(),
                0,
                entities,
                &sim.interner,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(prepared.base_damage, 25);
        sim.fire_answers.park_prepared(attacker, Box::new(prepared));
        sim.commit_fire_visit(
            FireVisit::Direct {
                id: attacker,
                target,
                weapon_index: 0,
            },
            &rules,
            None,
            &mut FrameEffects::default(),
        );
        assert_eq!(sim.fire_answers.prepared_hits_for_test(), 0);
        let damages: Vec<_> = sim
            .projectiles
            .iter()
            .map(|(_, shot)| shot.payload().base_damage)
            .collect();
        assert_eq!(damages, [22]);
    }

    #[test]
    fn protection_without_retreat_allows_attacks_with_the_selected_effect() {
        use crate::sim::combat::world_fire::FireVisit;
        use crate::sim::passenger::{BoardingArm, board_passenger};
        use ProtectionEffect::{Berserk, Neutralize, Poison, Retreat, Weaken};

        for effect in [Berserk, Neutralize, Poison, Weaken] {
            for (aboard, issue_explicit_order) in [(false, true), (false, false), (true, false)] {
                let (mut sim, rules, _) = protection_scene();
                let victim = sim
                    .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
                    .unwrap();
                let attacker = sim
                    .spawn_object("RIDER", "Enemy", 11, 10, 0, &rules)
                    .unwrap();
                let carrier = aboard.then(|| {
                    let carrier = sim
                        .spawn_object("FORTRESS", "Enemy", 10, 10, 0, &rules)
                        .unwrap();
                    assert!(board_passenger(
                        &mut sim,
                        &rules,
                        attacker,
                        carrier,
                        BoardingArm::InfantryTransport,
                        None,
                        &mut FrameEffects::default(),
                    ));
                    carrier
                });
                assert!(apply(
                    &mut sim,
                    &rules,
                    BattlefieldAssistAction::SetProtectionEnabled(true)
                ));
                for (effect, enabled) in [(effect, true), (Retreat, false)] {
                    assert!(apply(
                        &mut sim,
                        &rules,
                        BattlefieldAssistAction::SetProtectionEffect { effect, enabled }
                    ));
                }

                let target = TargetKind::Entity(victim);
                if issue_explicit_order {
                    assert!(issue_attack(&mut sim, &rules, attacker, victim));
                    assert!(!sim.battlefield_assist_is_neutralized(attacker));
                    assert_eq!(
                        sim.entities().attack_target(attacker).unwrap().target(),
                        Some(target)
                    );
                } else {
                    sim.substrate
                        .entities
                        .attack_target_mut_for_test(attacker)
                        .unwrap()
                        .set_for_test(Some(target));
                }
                sim.commit_fire_visit(
                    FireVisit::Direct {
                        id: attacker,
                        target,
                        weapon_index: 0,
                    },
                    &rules,
                    None,
                    &mut FrameEffects::default(),
                );

                let actor = carrier.unwrap_or(attacker);
                match effect {
                    Berserk => assert!(sim.entities().get(actor).unwrap().berserk().is_active()),
                    Neutralize => assert!(sim.battlefield_assist_is_neutralized(actor)),
                    Poison => assert!(sim.battlefield_assist_debuffs(actor).unwrap().is_poisoned()),
                    Weaken => {
                        assert!(sim.battlefield_assist_debuffs(actor).unwrap().is_weakened());
                        assert!(
                            sim.battlefield_assist_debuffs(attacker)
                                .unwrap()
                                .is_weakened()
                        );
                    }
                    Retreat | ProtectionEffect::SuperweaponImmunity => unreachable!(),
                }
                let damages: Vec<_> = sim
                    .projectiles
                    .iter()
                    .map(|(_, shot)| shot.payload().base_damage)
                    .collect();
                assert_eq!(
                    damages,
                    [if effect == Weaken { 18 } else { 20 }],
                    "effect={effect:?}, aboard={aboard}, explicit order={issue_explicit_order}"
                );
            }
        }
    }

    #[test]
    fn protection_refuses_hostile_capture_and_sabotage_orders_but_allows_repair() {
        let (mut sim, rules, _) = protection_scene();
        let building = sim
            .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
            .unwrap();
        let friendly = sim
            .spawn_object("ENGINEER", "Local", 10, 9, 0, &rules)
            .unwrap();
        sim.substrate
            .entities
            .health_mut_for_test(building)
            .unwrap()
            .set_for_test(100);
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        for (kind, y) in [("ENGINEER", 10), ("SPY", 11), ("SABOTEUR", 12)] {
            let actor = sim.spawn_object(kind, "Enemy", 10, y, 0, &rules).unwrap();
            let command = if kind == "SABOTEUR" {
                Command::PlantC4 {
                    attacker_id: actor,
                    target_building_id: building,
                }
            } else {
                Command::CaptureBuilding {
                    engineer_id: actor,
                    target_building_id: building,
                }
            };
            assert!(!issue_order(&mut sim, &rules, command), "{kind}");
            assert_eq!(
                sim.entities().get(actor).unwrap().navigation.nav_com(),
                None
            );
        }
        assert!(issue_order(
            &mut sim,
            &rules,
            Command::CaptureBuilding {
                engineer_id: friendly,
                target_building_id: building,
            }
        ));
        assert_eq!(
            sim.entities().get(friendly).unwrap().navigation.nav_com(),
            Some(NavTargetRef::object(building))
        );
    }

    #[test]
    fn protection_blocks_preexisting_capture_infiltration_and_c4_on_arrival() {
        use crate::sim::components::DriveCoord;

        for (kind, mission) in [
            ("ENGINEER", MissionType::Capture),
            ("SPY", MissionType::Capture),
            ("SABOTEUR", MissionType::Sabotage),
        ] {
            let (mut sim, rules, local) = protection_scene();
            let building = sim
                .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
                .unwrap();
            let actor = sim.spawn_object(kind, "Enemy", 10, 10, 0, &rules).unwrap();
            sim.substrate
                .mission_assign_exact(actor, MissionId::from_known(mission), 0)
                .unwrap();
            sim.substrate
                .entities
                .get_mut(actor)
                .unwrap()
                .navigation
                .set_nav_com_for_test(Some(NavTargetRef::object(building)));
            sim.foot_set_location_marked(
                actor,
                DriveCoord {
                    x: 13 * 256 + 128,
                    y: 10 * 256 + 128,
                    z: 0,
                },
                &rules,
                None,
            );
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEnabled(true)
            ));
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEffect {
                    effect: ProtectionEffect::Berserk,
                    enabled: true,
                }
            ));
            if mission == MissionType::Sabotage {
                assert!(
                    sim.infantry_per_cell_c4(actor, &rules, None, &mut FrameEffects::default())
                        .unwrap()
                        .returns
                );
            } else {
                assert!(
                    sim.infantry_per_cell_building_entry(
                        actor,
                        &rules,
                        None,
                        &mut FrameEffects::default()
                    )
                    .unwrap()
                    .return_before_foot
                );
            }
            let actor = sim.entities().get(actor).unwrap();
            assert!(actor.berserk().is_active(), "{kind}");
            assert_eq!(actor.navigation.nav_com(), None);
            let building = sim.entities().get(building).unwrap();
            assert_eq!(building.owner(), local);
            assert!(building.building.pending_c4_detonation.pending().is_none());
        }
    }

    #[test]
    fn protection_with_no_effects_keeps_the_master_switch_off() {
        let (mut sim, rules, [local, _, _]) = scenario();
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        assert!(sim.battlefield_assist_protection(local).enabled);
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::Retreat,
                enabled: false,
            }
        ));
        let settings = sim.battlefield_assist_protection(local);
        assert!(settings.effects.is_empty());
        assert!(!settings.enabled);

        let _ = apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true),
        );
        assert!(!sim.battlefield_assist_protection(local).enabled);

        // Older versions allowed a saved master switch with no selected effects.
        sim.session
            .battlefield_assist
            .protection
            .settings
            .get_mut(&local)
            .unwrap()
            .enabled = true;
        let save = GameSnapshot::save(&sim, 0, 0, "Player Protection without effects", 0);
        let restored = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        let restored = restored.battlefield_assist_protection(local);
        assert!(restored.effects.is_empty());
        assert!(!restored.enabled);
    }

    fn enable_superweapon_immunity(sim: &mut Simulation, rules: &RuleSet) {
        for action in [
            BattlefieldAssistAction::SetProtectionEnabled(true),
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::SuperweaponImmunity,
                enabled: true,
            },
        ] {
            assert!(apply(sim, rules, action));
        }
    }

    #[test]
    fn superweapon_immunity_curtains_infantry_and_buildings_before_damage() {
        use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags};
        use crate::sim::superweapon::invulnerability::{InvulnKind, is_invulnerable};
        use crate::sim::world::battlefield_superweapon_immunity::SuperweaponDamage;

        let (mut sim, rules, local) = protection_scene();
        let enemy = sim.interner.get("Enemy").unwrap();
        let infantry = sim
            .spawn_object("RIDER", "Local", 10, 10, 0, &rules)
            .unwrap();
        let building = sim
            .spawn_object("PLANT", "Local", 11, 10, 0, &rules)
            .unwrap();
        let enemy_unit = sim
            .spawn_object("RIDER", "Enemy", 12, 10, 0, &rules)
            .unwrap();
        let wh = sim.intern("");
        let hit = |target, source| {
            EntityDamageEvent::direct_receiver(
                target,
                80,
                0,
                RAD_NO_ATTACKER,
                Some(source),
                wh,
                ReceiverCallFlags {
                    ignore_defenses: true,
                    arg6: false,
                },
            )
            .with_superweapon(Some(SuperweaponDamage::impact(source)))
        };

        sim.commit_direct_damage_receiver(
            &rules,
            None,
            hit(infantry, enemy),
            &mut FrameEffects::default(),
        );
        assert_eq!(sim.entities().health(infantry).unwrap().current(), 20);
        enable_superweapon_immunity(&mut sim, &rules);
        for (target, hp) in [(infantry, 20), (building, 200)] {
            sim.commit_direct_damage_receiver(
                &rules,
                None,
                hit(target, enemy),
                &mut FrameEffects::default(),
            );
            let entity = sim.entities().get(target).unwrap();
            assert_eq!(
                sim.entities().health(entity.stable_id()).unwrap().current(),
                hp
            );
            let state = entity.invulnerability().unwrap();
            assert_eq!(state.kind(), InvulnKind::IronCurtain);
            assert!(is_invulnerable(Some(state), sim.session.binary_frame()));
        }
        sim.commit_direct_damage_receiver(
            &rules,
            None,
            hit(enemy_unit, local),
            &mut FrameEffects::default(),
        );
        assert_eq!(sim.entities().health(enemy_unit).unwrap().current(), 20);
        let expiry = sim.session.binary_frame().wrapping_add(15);
        sim.session.set_binary_frame_for_test(expiry);
        sim.tick_battlefield_superweapon_curtains();
        assert!(!is_invulnerable(
            sim.entities().get(infantry).unwrap().invulnerability(),
            sim.session.binary_frame()
        ));
    }

    #[test]
    fn superweapon_immunity_lasts_until_the_striking_storm_ends() {
        use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags};
        use crate::sim::superweapon::invulnerability::is_invulnerable;
        use crate::sim::superweapon::lightning_storm::{LightningStorm, request_end};
        use crate::sim::world::battlefield_superweapon_immunity::{StormSource, SuperweaponDamage};

        let (mut sim, rules, [_, enemy, _]) = scenario();
        enable_superweapon_immunity(&mut sim, &rules);
        let victim = sim
            .spawn_object("YURI", "Local", 10, 10, 0, &rules)
            .unwrap();
        let cell = (10, 10);
        sim.lightning_storm = LightningStorm::raging_for_test(enemy, cell);
        let warhead = sim.intern("");
        let hit = EntityDamageEvent::direct_receiver(
            victim,
            80,
            0,
            RAD_NO_ATTACKER,
            Some(enemy),
            warhead,
            ReceiverCallFlags {
                ignore_defenses: true,
                arg6: false,
            },
        )
        .with_superweapon(Some(SuperweaponDamage {
            owner: enemy,
            frames: 2,
            storm: Some(StormSource(enemy, -1, cell)),
        }));
        sim.commit_direct_damage_receiver(&rules, None, hit, &mut FrameEffects::default());
        for frame in 1..=30 {
            sim.session.set_binary_frame_for_test(frame);
            sim.tick_battlefield_superweapon_curtains();
            let entity = sim.entities().get(victim).unwrap();
            assert_eq!(
                sim.entities().health(entity.stable_id()).unwrap().current(),
                100
            );
            assert!(is_invulnerable(entity.invulnerability(), frame));
        }
        request_end(&mut sim.lightning_storm);
        for frame in 31..=32 {
            sim.session.set_binary_frame_for_test(frame);
            sim.tick_battlefield_superweapon_curtains();
        }
        assert!(!is_invulnerable(
            sim.entities().get(victim).unwrap().invulnerability(),
            32
        ));
    }

    #[test]
    fn superweapon_immunity_blocks_a_launched_nuke_after_loading_its_flight() {
        use crate::sim::projectile::{
            ProjectileDetonation, ProjectileDetonationReason, cell_ground_coord,
        };
        use crate::sim::superweapon::construct_house_supers;
        use crate::sim::superweapon::invulnerability::is_invulnerable;

        let (mut sim, _, [_, enemy, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[InfantryTypes]\n0=E2\n[E2]\nStrength=100\nSpeed=4\nArmor=none\n\
             [SuperWeaponTypes]\n0=NukeSpecial\n[NukeSpecial]\nType=MultiMissile\n\
             [VehicleTypes]\n0=CARRIER\n[CARRIER]\nStrength=100\nPrimary=NukePayload\n\
             [NukePayload]\nDamage=300\nSpeed=100\nProjectile=DOWN\nWarhead=BLAST\nRadLevel=120\n\
             [DOWN]\nVertical=yes\nArm=2\nAcceleration=1\nDetonationAltitude=30000\n\
             [Warheads]\n0=BLAST\n1=RadSite\n[BLAST]\nCellSpread=3\nPercentAtMax=1\n\
             Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [RadSite]\nRadiation=yes\n\
             Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Radiation]\nRadDurationMultiple=1\nRadApplicationDelay=16\n\
             RadLevelDelay=16\nRadLevelFactor=.2\nRadSiteWarhead=RadSite\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        enable_superweapon_immunity(&mut sim, &rules);
        let cell = (10, 10);
        let infantry = sim
            .spawn_object("E2", "Local", cell.0, cell.1, 0, &rules)
            .unwrap();
        let control = sim
            .spawn_object("E2", "Rival", cell.0 + 1, cell.1, 0, &rules)
            .unwrap();
        construct_house_supers(
            &mut sim.interner,
            &mut sim.native_unique_ids,
            &mut sim.super_weapons,
            0,
            &rules,
            enemy,
            false,
        );
        sim.super_weapons.set_unlimited_house(Some(enemy));
        let nuke = sim.interner.get("NukeSpecial").unwrap();
        assert!(rules.weapon("NukePayload").is_some());
        assert!(sim.place_super_weapon(
            &rules,
            enemy,
            nuke,
            None,
            cell,
            None,
            &mut FrameEffects::default()
        ));
        sim.super_weapons.set_unlimited_house(None);
        assert!(
            sim.projectiles
                .iter()
                .any(|(_, shot)| shot.payload().superweapon_house() == Some(enemy))
        );

        let save = GameSnapshot::save(&sim, 0, 0, "Nuke in flight", 0);
        let mut sim = GameSnapshot::load(&save)
            .unwrap()
            .restore_references_for_test()
            .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        sim.resolve_type_handles(&rules);
        let (&id, shot) = sim.projectiles.iter().next().unwrap();
        assert_eq!(shot.payload().superweapon_house(), Some(enemy));
        // Deliver the impact the projectile AI hands to combat. The fixture
        // exercises launch, save/restore and damage without depending on
        // unrelated flight speed or the optional NUKEBALL animation.
        let impact = ProjectileDetonation {
            projectile_id: id,
            source_id: shot.source_id(),
            target: shot.target(),
            impact: cell_ground_coord(sim.map.resolved_terrain.as_ref(), cell.0, cell.1),
            payload: shot.payload(),
            reason: ProjectileDetonationReason::ReachedTarget,
        };
        sim.commit_logic_projectile_detonations(
            &rules,
            None,
            &[impact],
            &mut FrameEffects::default(),
        );
        assert!(sim.radiation.site_at(cell).is_some());
        let entity = sim.entities().get(infantry).unwrap();
        assert_eq!(
            sim.entities().health(entity.stable_id()).unwrap().current(),
            100
        );
        assert!(is_invulnerable(
            entity.invulnerability(),
            sim.session.binary_frame()
        ));
        assert!(sim.entities().get(control).is_none_or(|entity| {
            sim.entities().health(entity.stable_id()).unwrap().current() < 100
        }));
    }

    #[test]
    fn superweapon_immunity_tracks_nuclear_radiation_through_a_save() {
        use crate::sim::combat::world_receiver::apply_foot_radiation;
        use crate::sim::radiation::RadDetonation;
        use crate::sim::superweapon::invulnerability::is_invulnerable;

        let (mut sim, _, [local, enemy, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[InfantryTypes]\n0=E2\n[E2]\nStrength=100\nSpeed=4\nArmor=none\n\
             [Warheads]\n0=RadSite\n[RadSite]\nRadiation=yes\n\
             Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n\
             [Radiation]\nRadDurationMultiple=1\nRadApplicationDelay=16\n\
             RadLevelDelay=16\nRadLevelFactor=.2\nRadSiteWarhead=RadSite\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        enable_superweapon_immunity(&mut sim, &rules);
        let irradiated = sim.spawn_object("E2", "Local", 10, 10, 0, &rules).unwrap();
        let ordinary = sim.spawn_object("E2", "Local", 15, 15, 0, &rules).unwrap();
        for (cell, source) in [(10, Some(enemy)), (15, None)] {
            sim.radiation.apply_detonation(
                RadDetonation {
                    rx: cell,
                    ry: cell,
                    rad_level: 120,
                    spread: 1,
                    rad_type: None,
                    firing_house: None,
                    invoker: None,
                    superweapon_house: source,
                },
                0,
                sim.session.theater(),
                &rules,
                sim.map.resolved_terrain.as_ref(),
                &mut Vec::new(),
            );
        }
        let save = GameSnapshot::save(&sim, 0, 0, "Nuclear radiation", 0);
        let mut sim = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        assert!(
            sim.battlefield_assist_protection(local)
                .effects
                .contains(ProtectionEffect::SuperweaponImmunity)
        );
        for frame in [16, 32, 48] {
            sim.session.set_binary_frame_for_test(frame);
            assert!(
                apply_foot_radiation(
                    &mut sim,
                    &rules,
                    irradiated,
                    None,
                    &mut FrameEffects::default()
                )
                .is_some()
            );
            let entity = sim.entities().get(irradiated).unwrap();
            assert_eq!(
                sim.entities().health(entity.stable_id()).unwrap().current(),
                100
            );
            assert!(is_invulnerable(entity.invulnerability(), frame));
        }
        assert!(
            apply_foot_radiation(
                &mut sim,
                &rules,
                ordinary,
                None,
                &mut FrameEffects::default()
            )
            .is_some()
        );
        assert!(sim.entities().health(ordinary).unwrap().current() < 100);
        assert!(!is_invulnerable(
            sim.entities().get(irradiated).unwrap().invulnerability(),
            64
        ));
    }

    #[test]
    fn protection_starts_off_and_only_intercepts_attacks_on_the_players_objects() {
        let (mut sim, rules, [local, _, _]) = scenario();
        let attacker = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let ally = sim
            .spawn_object("TANK", "Rival", 13, 10, 0, &rules)
            .unwrap();
        let unit = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        let building = sim
            .spawn_object("PLANT", "Local", 12, 10, 0, &rules)
            .unwrap();

        assert_eq!(
            sim.battlefield_assist_protection(local),
            PlayerProtection::default()
        );
        assert!(issue_attack(&mut sim, &rules, attacker, unit));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        for victim in [unit, building] {
            assert!(!issue_attack(&mut sim, &rules, attacker, victim));
            assert_eq!(
                sim.entities().attack_target(attacker).unwrap().target(),
                None
            );
        }
        assert!(issue_attack(&mut sim, &rules, attacker, ally));
        assert_eq!(
            sim.entities().attack_target(attacker).unwrap().target(),
            Some(TargetKind::Entity(ally)),
        );
    }

    #[test]
    fn protection_berserk_queues_hunt_and_does_not_restart_an_active_timer() {
        let duration = (60 * RA2_LOGIC_FRAMES_PER_SECOND) as i32;
        let (mut sim, rules, _) = scenario();
        let attacker = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let target = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::Berserk,
                enabled: true,
            },
        ));

        assert!(!issue_attack(&mut sim, &rules, attacker, target));
        assert_eq!(
            sim.substrate
                .entities
                .mission(attacker)
                .unwrap()
                .queued()
                .known(),
            Some(MissionType::Hunt)
        );
        let actor = sim.substrate.entities.get_mut(attacker).unwrap();
        assert_eq!(actor.berserk().timer(), duration);
        actor.berserk_mut().count_down();
        assert!(!issue_attack(&mut sim, &rules, attacker, target));
        assert_eq!(
            sim.entities().get(attacker).unwrap().berserk().timer(),
            duration - 1
        );
    }

    #[test]
    fn protection_retreat_issues_a_move_beside_the_attackers_own_building() {
        use crate::sim::components::NavTargetRef;

        let (mut sim, _, _) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[VehicleTypes]\n0=TANK\n[TANK]\nStrength=100\nSpeed=6\n\
             Locomotor={4A582741-9839-11D1-B709-00A024DDAFD1}\n\
             [BuildingTypes]\n0=PLANT\n[PLANT]\nStrength=200\nFoundation=1x1\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        let actor = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let unit = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        sim.spawn_object("PLANT", "Enemy", 19, 19, 0, &rules)
            .unwrap();
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        assert!(!issue_attack(&mut sim, &rules, actor, unit));
        let attacker = sim.entities().get(actor).unwrap();
        assert_eq!(
            sim.entities()
                .attack_target(attacker.stable_id())
                .unwrap()
                .target(),
            None
        );
        assert_eq!(
            sim.entities()
                .mission(attacker.stable_id())
                .unwrap()
                .queued()
                .known(),
            Some(MissionType::Move)
        );
        let Some(NavTargetRef::Cell { rx, ry }) = attacker.navigation.nav_com() else {
            panic!("expected a retreat destination");
        };
        let distance = rx.abs_diff(19).max(ry.abs_diff(19));
        assert!((1..=5).contains(&distance), "retreat cell {:?}", (rx, ry));
    }

    #[test]
    fn protection_retreat_combines_with_the_last_selected_exclusive_effect() {
        use ProtectionEffect::{Berserk, Neutralize};

        for (first, selected) in [(Berserk, Neutralize), (Neutralize, Berserk)] {
            let (mut sim, rules, local) = protection_scene();
            let attacker = sim
                .spawn_object("FORTRESS", "Enemy", 10, 10, 0, &rules)
                .unwrap();
            let target = sim
                .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
                .unwrap();
            sim.spawn_object("PLANT", "Enemy", 19, 19, 0, &rules)
                .unwrap();
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEnabled(true)
            ));
            for effect in [first, selected] {
                assert!(apply(
                    &mut sim,
                    &rules,
                    BattlefieldAssistAction::SetProtectionEffect {
                        effect,
                        enabled: true,
                    }
                ));
            }
            let choices = sim.battlefield_assist_protection(local).effects;
            assert!(choices.contains(selected));
            assert!(!choices.contains(first));
            assert!(choices.contains(ProtectionEffect::Retreat));
            assert!(!issue_attack(&mut sim, &rules, attacker, target));
            assert_eq!(
                sim.battlefield_assist_is_neutralized(attacker),
                selected == Neutralize
            );
            let actor = sim.entities().get(attacker).unwrap();
            assert_eq!(
                sim.substrate.entities.attack_target_of(actor.stable_id()),
                None
            );
            assert_eq!(actor.berserk().is_active(), selected == Berserk);
            assert_eq!(
                sim.substrate
                    .entities
                    .mission(actor.stable_id())
                    .unwrap()
                    .queued()
                    .known(),
                Some(MissionType::Move)
            );
            assert!(matches!(
                actor.navigation.nav_com(),
                Some(NavTargetRef::Cell { .. })
            ));

            if selected == Berserk {
                assert_eq!(actor.berserk().timer(), PROTECTION_EFFECT_FRAMES as i32);
                sim.substrate
                    .entities
                    .get_mut(attacker)
                    .unwrap()
                    .berserk_mut()
                    .set_timer_for_test(1);
                assert!(sim.expire_protection_berserk_retreat(attacker));
                assert!(!sim.expire_protection_berserk_retreat(attacker));
            }
        }
    }

    #[test]
    fn protection_saves_with_both_exclusive_effects_restore_neutral() {
        use ProtectionEffect::{Berserk, Neutralize, Poison};

        let (mut sim, _, [local, _, _]) = scenario();
        let mut effects = ProtectionEffects::default();
        effects.set(Neutralize, true);
        effects.set(Poison, true);
        effects.0 |= 1 << Berserk as u8;
        sim.session.battlefield_assist.protection.settings.insert(
            local,
            PlayerProtection {
                enabled: true,
                effects,
            },
        );

        let save = GameSnapshot::save(&sim, 0, 0, "Old Player Protection choices", 0);
        let restored = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        let settings = restored.battlefield_assist_protection(local);
        assert!(settings.enabled);
        assert!(settings.effects.contains(Neutralize));
        assert!(settings.effects.contains(Poison));
        assert!(settings.effects.contains(ProtectionEffect::Retreat));
        assert!(!settings.effects.contains(Berserk));
    }

    #[test]
    fn protection_neutralized_units_do_not_delay_defeat() {
        use crate::sim::combat::{EntityDamageEvent, RAD_NO_ATTACKER, ReceiverCallFlags};
        use crate::sim::scenario_session::ScenarioGameMode;

        for short_game in [true, false] {
            let (mut sim, rules, [local, enemy, _]) = scenario();
            sim.session.set_game_mode(ScenarioGameMode::Skirmish);
            sim.session.game_options_mut_for_test().short_game = short_game;
            sim.session.set_binary_frame_for_test(1);
            let target = sim
                .spawn_object("PLANT", "Local", 13, 10, 0, &rules)
                .unwrap();
            let last_building = sim
                .spawn_object("PLANT", "Enemy", 19, 19, 0, &rules)
                .unwrap();
            let attacker = sim
                .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
                .unwrap();
            if short_game {
                // An ordinary tank still owned by Enemy does not preserve a short-game house.
                sim.spawn_object("TANK", "Enemy", 10, 11, 0, &rules)
                    .unwrap();
            }
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEnabled(true)
            ));
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEffect {
                    effect: ProtectionEffect::Neutralize,
                    enabled: true,
                }
            ));
            assert!(!issue_attack(&mut sim, &rules, attacker, target));
            let neutral = sim.interner.get("Neutral").unwrap();
            assert_eq!(sim.entities().owner_of(attacker), Some(neutral));
            sim.check_defeat(Some(&rules), None);
            assert!(!sim.houses[&enemy].is_defeated());

            let warhead = sim.intern("");
            let damage = EntityDamageEvent::direct_receiver(
                last_building,
                200,
                0,
                RAD_NO_ATTACKER,
                None,
                warhead,
                ReceiverCallFlags {
                    ignore_defenses: true,
                    arg6: false,
                },
            );
            sim.commit_direct_damage_receiver(&rules, None, damage, &mut FrameEffects::default());
            sim.flush_pending_delete();
            sim.check_defeat(Some(&rules), None);
            assert!(sim.houses[&enemy].is_defeated(), "short_game={short_game}");
            assert!(sim.houses[&local].has_won());
            assert_eq!(sim.entities().owner_of(attacker), Some(neutral));
            assert!(sim.battlefield_assist_is_neutralized(attacker));

            sim.session
                .set_binary_frame_for_test(1 + PROTECTION_EFFECT_FRAMES);
            sim.tick_neutralized_attackers(&rules, None, &mut FrameEffects::default());
            assert_eq!(sim.entities().owner_of(attacker), Some(neutral));
            assert!(!sim.battlefield_assist_is_neutralized(attacker));
        }
    }

    #[test]
    fn protection_neutralizes_and_restores_at_sixty_game_seconds_after_loading() {
        let duration = 60 * RA2_LOGIC_FRAMES_PER_SECOND;
        let (mut sim, rules, [_, enemy, _]) = scenario();
        let attacker = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let target = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        let neutral = sim.intern("Neutral");
        let mut house = HouseState::new(neutral, 3, None, false, 0, 0);
        house.make_multiplay_passive();
        sim.register_house(house);

        assert!(issue_attack(&mut sim, &rules, attacker, target));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEffect {
                effect: ProtectionEffect::Neutralize,
                enabled: true,
            }
        ));
        assert!(!issue_attack(&mut sim, &rules, attacker, target));
        assert_eq!(sim.entities().owner_of(attacker), Some(neutral));
        assert_eq!(
            sim.entities().attack_target(attacker).unwrap().target(),
            None
        );
        assert!(sim.battlefield_assist_is_neutralized(attacker));

        let save = GameSnapshot::save(&sim, 0, 0, "Neutralized attacker", 0);
        let mut sim = GameSnapshot::load(&save)
            .unwrap()
            .restore_references_for_test()
            .unwrap();
        assert!(sim.battlefield_assist_is_neutralized(attacker));
        assert_eq!(sim.entities().owner_of(attacker), Some(neutral));

        sim.session.set_binary_frame_for_test(duration - 1);
        assert!(sim.protect_against_attack(
            attacker,
            Some(TargetKind::Entity(target)),
            &rules,
            None,
            &mut FrameEffects::default(),
        ));
        sim.tick_neutralized_attackers(&rules, None, &mut FrameEffects::default());
        assert_eq!(sim.entities().owner_of(attacker), Some(neutral));

        sim.session.set_binary_frame_for_test(duration);
        sim.advance_tick(&[], Some(&rules), None, Some(rules.overlay_registry()), 33);
        assert_eq!(sim.entities().owner_of(attacker), Some(enemy));
        assert!(!sim.battlefield_assist_is_neutralized(attacker));
    }

    #[test]
    fn protection_poison_and_weakness_keep_their_timers_through_a_save() {
        let (mut sim, rules, [_, enemy, _]) = scenario();
        let attacker = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let target = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        for (effect, enabled) in [
            (ProtectionEffect::Poison, true),
            (ProtectionEffect::Weaken, true),
            (ProtectionEffect::Retreat, false),
        ] {
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEffect { effect, enabled }
            ));
        }
        assert!(issue_attack(&mut sim, &rules, attacker, target));

        let tick = |sim: &mut Simulation, frame| {
            sim.session.set_binary_frame_for_test(frame);
            sim.tick_protection_debuffs(&rules, None, &mut FrameEffects::default());
        };
        let health = |sim: &Simulation| sim.entities().health(attacker).unwrap().current();
        assert_eq!(health(&sim), 100);
        tick(&mut sim, 51);
        assert_eq!(health(&sim), 100);

        let save = GameSnapshot::save(&sim, 0, 0, "Player Protection debuffs", 0);
        let mut sim = GameSnapshot::load(&save)
            .unwrap()
            .restore_references_for_test()
            .unwrap();
        let status = sim.battlefield_assist_debuffs(attacker).unwrap();
        assert!(status.is_poisoned() && status.is_weakened());
        let actor = sim.entities().get(attacker).unwrap();
        let sight_config = crate::sim::vision::VisionConfig::new(&rules, None, false, []);
        assert_eq!(actor.effect_firepower_multiplier(), 0.9);
        assert_eq!(actor.effect_armor_multiplier(1.0), 0.9);
        assert_eq!(actor.effect_speed_multiplier(), 0.9);
        assert_eq!(actor.module_scaled_speed(100), 90);
        assert_eq!(actor.effect_rof_multiplier(), 1.0 / 0.9);
        assert_eq!(
            crate::sim::attach_effect::range_with_attach_effects(actor, "Rifle", 1024, &rules),
            921
        );
        assert_eq!(
            crate::sim::vision::entity_sight_geometry(
                actor,
                sim.entities().on_bridge(attacker),
                enemy,
                &sight_config,
                None,
                false,
                Some(10)
            )
            .radius,
            9
        );

        tick(&mut sim, 52);
        assert_eq!(
            health(&sim),
            99,
            "the fractional damage survives save and load"
        );

        let minute = 60 * RA2_LOGIC_FRAMES_PER_SECOND;
        tick(&mut sim, minute - 1);
        assert_eq!(health(&sim), 83);
        assert!(
            sim.battlefield_assist_debuffs(attacker)
                .unwrap()
                .is_weakened()
        );
        assert!(issue_attack(&mut sim, &rules, attacker, target));
        tick(&mut sim, minute);
        assert_eq!(health(&sim), 83);
        let status = sim.battlefield_assist_debuffs(attacker).unwrap();
        assert!(status.is_poisoned());
        assert!(!status.is_weakened());
        assert_eq!(
            sim.entities()
                .get(attacker)
                .unwrap()
                .effect_firepower_multiplier(),
            1.0
        );

        tick(&mut sim, 2 * minute);
        assert_eq!(health(&sim), 65);
        tick(&mut sim, 4 * minute - 1);
        assert_eq!(health(&sim), 31);
        assert!(
            sim.battlefield_assist_debuffs(attacker)
                .unwrap()
                .is_poisoned()
        );

        // Prevent the pending attack from applying fresh weakness during the full tick.
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(false)
        ));
        sim.session.set_binary_frame_for_test(4 * minute);
        sim.advance_tick(&[], Some(&rules), None, Some(rules.overlay_registry()), 33);
        assert_eq!(health(&sim), 30);
        assert!(sim.battlefield_assist_debuffs(attacker).is_none());
        tick(&mut sim, 5 * minute);
        assert_eq!(health(&sim), 30);
    }

    #[test]
    fn protection_poison_pauses_passive_healing_but_allows_repairs() {
        use crate::sim::combat::{EntityDamageEvent, ReceiverCallFlags};
        use crate::sim::radio::{self, RadioMessage, RadioPayload, RadioResponse};

        let (mut sim, _, [_, enemy, _]) = scenario();
        let rules = RuleSet::from_ini(&crate::sim::arena_fixture::clear_ground_ini(
            "[General]\nRepairRate=.125\nRepairStep=5\n\
             SelfHealInfantryFrames=112\nSelfHealInfantryAmount=5\n\
             SelfHealUnitFrames=112\nSelfHealUnitAmount=3\n\
             [InfantryTypes]\n0=GI\n[GI]\nStrength=100\nSpeed=4\n\
             [VehicleTypes]\n0=TANK\n[TANK]\nStrength=100\nCost=100\nSpeed=6\n\
             EliteAbilities=SELF_HEAL\n\
             [BuildingTypes]\n0=HOSPITAL\n1=SHOP\n2=DEPOT\n\
             [HOSPITAL]\nStrength=200\nInfantryGainSelfHeal=1\n\
             [SHOP]\nStrength=200\nUnitsGainSelfHeal=1\n\
             [DEPOT]\nStrength=200\nUnitRepair=yes\n\
             [Warheads]\n0=Mechanical\n[Mechanical]\n\
             Verses=100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%\n",
        ))
        .unwrap();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        crate::sim::credit_income::add_credits(&mut sim.houses, enemy, 100);
        let depot = sim
            .spawn_object("DEPOT", "Enemy", 16, 10, 0, &rules)
            .unwrap();
        for (kind, x) in [("HOSPITAL", 13), ("SHOP", 14)] {
            sim.spawn_object(kind, "Enemy", x, 10, 0, &rules).unwrap();
        }
        assert_eq!(sim.houses[&enemy].self_heal_infantry(), 1);
        assert_eq!(sim.houses[&enemy].self_heal_units(), 1);

        let mut spawn_wounded = |kind, x, y| {
            let id = sim.spawn_object(kind, "Enemy", x, y, 0, &rules).unwrap();
            sim.substrate
                .entities
                .health_mut_for_test(id)
                .unwrap()
                .set_for_test(80);
            let unit = sim.substrate.entities.get_mut(id).unwrap();
            if kind == "TANK" {
                unit.veterancy.set_elite();
            }
            id
        };
        let tank = spawn_wounded("TANK", 9, 10);
        let infantry = spawn_wounded("GI", 9, 11);
        let friendly_tank = spawn_wounded("TANK", 11, 10);
        let friendly_infantry = spawn_wounded("GI", 11, 11);
        let mut responses = ProtectionEffects::default();
        responses.set(ProtectionEffect::Poison, true);
        responses.set(ProtectionEffect::Retreat, false);
        for id in [tank, infantry] {
            sim.apply_protection_debuffs(id, responses, &rules, &mut FrameEffects::default());
        }

        let tick = |sim: &mut Simulation, frame| {
            sim.session.set_binary_frame_for_test(frame);
            sim.advance_tick(&[], Some(&rules), None, Some(rules.overlay_registry()), 33);
        };
        let health = |sim: &Simulation, id| sim.entities().health(id).unwrap().current();
        tick(&mut sim, 112);
        assert_eq!(health(&sim, friendly_tank), 84);
        assert_eq!(health(&sim, friendly_infantry), 85);
        assert_eq!(health(&sim, tank), 78);
        assert_eq!(health(&sim, infantry), 78);

        // The depot sends RepairTick once the unit has arrived and cleared NavCom.
        sim.substrate
            .entities
            .get_mut(tank)
            .unwrap()
            .navigation
            .set_nav_com_for_test(None);
        assert_eq!(
            radio::transmit(
                &mut sim,
                depot,
                tank,
                RadioMessage::RepairTick,
                RadioPayload::default(),
                &rules,
                &mut FrameEffects::default(),
            ),
            RadioResponse::Roger,
        );
        assert_eq!(health(&sim, tank), 83);
        let warhead = sim.intern("Mechanical");
        let repair_hit = EntityDamageEvent::direct_receiver(
            tank,
            -7,
            0,
            friendly_tank,
            Some(enemy),
            warhead,
            ReceiverCallFlags {
                ignore_defenses: false,
                arg6: false,
            },
        );
        sim.commit_direct_damage_receiver(&rules, None, repair_hit, &mut FrameEffects::default());
        assert_eq!(health(&sim, tank), 90);
        assert!(sim.battlefield_assist_is_poisoned(tank));

        tick(&mut sim, 240 * RA2_LOGIC_FRAMES_PER_SECOND);
        assert_eq!(health(&sim, tank), 22);
        assert_eq!(health(&sim, infantry), 10);
        assert!(!sim.battlefield_assist_is_poisoned(tank));
        tick(&mut sim, 3696); // First 112-frame healing pulse after expiry.
        assert_eq!(health(&sim, tank), 26);
        assert_eq!(health(&sim, infantry), 15);
    }

    #[test]
    fn protection_poison_kills_infantry_with_the_radiation_death_animation() {
        let (mut sim, _, _) = scenario();
        let ini = crate::sim::arena_fixture::clear_ground_ini(
            "[General]\nInfantryNuked=NUKEDIE\n[Animations]\n0=NUKEDIE\n\
             [InfantryTypes]\n0=DESO\n[DESO]\nStrength=100\nSpeed=4\nImmuneToRadiation=yes\n\
             [VehicleTypes]\n0=TANK\n[TANK]\nStrength=100\nSpeed=6\n",
        );
        let art = IniFile::from_str("[NUKEDIE]\nEnd=20\n");
        let mut rules = RuleSet::from_ini_with_fixed_art_for_test(&ini, &art).unwrap();
        let mut registry = crate::rules::art_data::ArtRegistry::from_ini(&art);
        registry.bind_anim_frame_count_for_test("NUKEDIE", 20);
        rules.install_art_data(registry);
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        let target = sim
            .spawn_object("TANK", "Local", 12, 10, 0, &rules)
            .unwrap();
        let infantry = sim
            .spawn_object("DESO", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let vehicle = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();

        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        for (effect, enabled) in [
            (ProtectionEffect::Poison, true),
            (ProtectionEffect::Retreat, false),
        ] {
            assert!(apply(
                &mut sim,
                &rules,
                BattlefieldAssistAction::SetProtectionEffect { effect, enabled }
            ));
        }
        for attacker in [infantry, vehicle] {
            sim.substrate
                .entities
                .health_mut_for_test(attacker)
                .unwrap()
                .set_for_test(2);
            assert!(issue_attack(&mut sim, &rules, attacker, target));
        }

        sim.session.set_binary_frame_for_test(52);
        sim.tick_protection_debuffs(&rules, None, &mut FrameEffects::default());
        for attacker in [infantry, vehicle] {
            assert_eq!(sim.entities().health(attacker).unwrap().current(), 1);
        }
        assert_eq!(sim.anims().count(), 0);

        sim.session.set_binary_frame_for_test(103);
        sim.tick_protection_debuffs(&rules, None, &mut FrameEffects::default());
        for attacker in [infantry, vehicle] {
            assert!(
                sim.entities()
                    .get(attacker)
                    .is_none_or(|actor| !sim.entities().is_alive(actor.stable_id()))
            );
        }
        let animations: Vec<_> = sim
            .anims()
            .map(|(_, anim)| sim.interner.resolve(anim.type_id()))
            .collect();
        assert_eq!(animations, ["NUKEDIE"]);
    }

    #[test]
    fn protection_legacy_poison_gets_a_finite_timer_on_load() {
        let (mut sim, rules, _) = scenario();
        let actor = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let frame = u32::MAX - 10;
        sim.session.set_binary_frame_for_test(frame);
        let mut save = GameSnapshot::save(&sim, 0, 0, "Legacy poison", 0);
        save.extend_from_slice(b"VERA20K Battlefield Debuffs\x01");
        // Legacy wire fields: maximum health, last poison tick, damage remainder.
        let weakened_until = frame.wrapping_add(RA2_LOGIC_FRAMES_PER_SECOND);
        let debuffs = BTreeMap::from([(
            actor,
            (Some((100_i32, frame, 800_u32)), Some(weakened_until)),
        )]);
        save.extend(crate::util::save_codec::serialize(&debuffs).unwrap());

        let mut sim = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        let status = sim.battlefield_assist_debuffs(actor).unwrap();
        assert!(status.is_poisoned() && status.is_weakened());

        sim.session.set_binary_frame_for_test(weakened_until);
        sim.tick_protection_debuffs(&rules, None, &mut FrameEffects::default());
        let status = sim.battlefield_assist_debuffs(actor).unwrap();
        assert!(status.is_poisoned() && !status.is_weakened());

        sim.session
            .set_binary_frame_for_test(frame.wrapping_add(300 * RA2_LOGIC_FRAMES_PER_SECOND));
        sim.tick_protection_debuffs(&rules, None, &mut FrameEffects::default());
        assert_eq!(sim.entities().health(actor).unwrap().current(), 30);
        assert!(sim.battlefield_assist_debuffs(actor).is_none());
    }

    #[test]
    fn protection_retreat_without_a_live_base_stops_and_ignores_stale_base_center() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        crate::sim::arena_fixture::flat_ground(&mut sim, &rules);
        let actor = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let unit = sim
            .spawn_object("TANK", "Local", 11, 10, 0, &rules)
            .unwrap();
        sim.houses
            .get_mut(&enemy)
            .unwrap()
            .set_base_center((20, 20));
        assert!(issue_attack(&mut sim, &rules, actor, unit));
        assert!(apply(
            &mut sim,
            &rules,
            BattlefieldAssistAction::SetProtectionEnabled(true)
        ));
        assert!(!issue_attack(&mut sim, &rules, actor, unit));
        let attacker = sim.entities().get(actor).unwrap();
        assert_eq!(
            sim.entities()
                .attack_target(attacker.stable_id())
                .unwrap()
                .target(),
            None
        );
        assert_ne!(
            sim.entities()
                .mission(attacker.stable_id())
                .unwrap()
                .queued()
                .known(),
            Some(MissionType::Move)
        );

        let save = GameSnapshot::save(&sim, 0, 0, "Player protection", 0);
        let restored = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        assert_eq!(
            restored.battlefield_assist_protection(local),
            PlayerProtection {
                enabled: true,
                effects: ProtectionEffects::default()
            },
        );
    }

    #[test]
    fn borrowing_and_returning_followers_preserves_the_players_unborrowed_unit() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        let lead = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let follower = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        let own = sim
            .spawn_object("TANK", "Local", 20, 20, 0, &rules)
            .unwrap();
        sim.substrate
            .entities
            .get_mut(lead)
            .unwrap()
            .set_unit_follower(Some(follower));
        sim.substrate
            .entities
            .get_mut(follower)
            .unwrap()
            .set_unit_follower(Some(own));
        let borrow = |id| ToggleUnit {
            id,
            returning: false,
        };
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(apply(&mut sim, &rules, borrow(lead)));
        // Only the lead was ordered to transfer. Its follow chain carries
        // the shrouded follower into the same loan.
        assert!(!sim.fog().is_cell_revealed(
            local,
            sim.entities().get(follower).unwrap().position.rx(),
            sim.entities().get(follower).unwrap().position.ry(),
        ));
        assert_eq!(sim.battlefield_assist_loan_count(local), 2);
        assert_eq!(sim.entities().get(follower).unwrap().owner(), local);
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: lead,
                returning: true
            }
        ));
        assert_eq!(sim.battlefield_assist_loan_count(local), 0);
        assert_eq!(sim.entities().get(lead).unwrap().owner(), enemy);
        assert_eq!(sim.entities().get(follower).unwrap().owner(), enemy);
        assert_eq!(sim.entities().get(own).unwrap().owner(), local);
    }

    /// The borrow switch is the opt-in: an object under the shroud is
    /// selectable through the band box, so it must also be borrowable.
    #[test]
    fn a_borrow_reaches_units_and_buildings_under_the_shroud() {
        let (mut sim, rules, [local, _, _]) = scenario();
        let tank = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let plant = sim
            .spawn_object("PLANT", "Enemy", 20, 20, 0, &rules)
            .unwrap();
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: tank,
                returning: false
            }
        ));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleBuilding {
                id: plant,
                returning: false
            }
        ));
        assert_eq!(sim.battlefield_assist_loan_count(local), 2);
        assert_eq!(sim.entities().get(tank).unwrap().owner(), local);
        assert_eq!(sim.entities().get(plant).unwrap().owner(), local);
    }

    #[test]
    fn a_mixed_selection_borrows_only_what_is_not_on_loan() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        let borrowed = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let fresh = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        for x in [10, 11] {
            sim.fog.mark_visible_for_owner(local, x, 10);
        }
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: borrowed,
                returning: false
            }
        ));
        assert_eq!(sim.battlefield_assist_loan_count(local), 1);

        let mixed = sim.battlefield_assist_loan_actions(local, false, [borrowed, fresh]);
        assert_eq!(
            mixed,
            vec![ToggleUnit {
                id: fresh,
                returning: false
            }]
        );
        for action in mixed {
            assert!(apply(&mut sim, &rules, action));
        }
        assert_eq!(sim.battlefield_assist_loan_count(local), 2);
        assert_eq!(sim.entities().get(borrowed).unwrap().owner(), local);
        assert_eq!(sim.entities().get(fresh).unwrap().owner(), local);

        let all_on_loan = sim.battlefield_assist_loan_actions(local, false, [borrowed, fresh]);
        assert_eq!(
            all_on_loan,
            vec![
                ToggleUnit {
                    id: borrowed,
                    returning: true
                },
                ToggleUnit {
                    id: fresh,
                    returning: true
                },
            ]
        );
        for action in all_on_loan {
            assert!(apply(&mut sim, &rules, action));
        }
        assert_eq!(sim.battlefield_assist_loan_count(local), 0);
        assert_eq!(sim.entities().get(borrowed).unwrap().owner(), enemy);
        assert_eq!(sim.entities().get(fresh).unwrap().owner(), enemy);
    }

    /// The House's own units cannot be borrowed, so they neither join a loan
    /// nor hold the selection back from returning one.
    #[test]
    fn a_house_owned_unit_takes_no_part_in_the_loan_direction() {
        let (mut sim, rules, [local, _, _]) = scenario();
        let own = sim
            .spawn_object("TANK", "Local", 12, 12, 0, &rules)
            .unwrap();
        let enemy_tank = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        sim.fog.mark_visible_for_owner(local, 11, 10);
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert_eq!(
            sim.battlefield_assist_loan_actions(local, false, [own, enemy_tank]),
            vec![ToggleUnit {
                id: enemy_tank,
                returning: false
            }]
        );
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: enemy_tank,
                returning: false
            }
        ));
        assert_eq!(
            sim.battlefield_assist_loan_actions(local, false, [own, enemy_tank]),
            vec![ToggleUnit {
                id: enemy_tank,
                returning: true
            }]
        );
    }

    #[test]
    fn active_mind_control_refuses_borrow_without_blocking_other_returns() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        let yuri = sim
            .spawn_object("YURI", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let captive = sim
            .spawn_object("TANK", "Rival", 11, 10, 0, &rules)
            .unwrap();
        let borrowed = sim
            .spawn_object("TANK", "Enemy", 12, 10, 0, &rules)
            .unwrap();
        assert!(sim.capture_unit(yuri, captive, &rules, None, &mut FrameEffects::default()));
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        let borrow = |id| ToggleUnit {
            id,
            returning: false,
        };
        assert!(apply(&mut sim, &rules, borrow(borrowed)));
        assert!(!apply(&mut sim, &rules, borrow(captive)));
        assert!(!apply(&mut sim, &rules, borrow(yuri)));
        assert_eq!(sim.entities().owner_of(captive), Some(enemy));
        assert_eq!(sim.entities().owner_of(yuri), Some(enemy));
        assert_eq!(
            sim.battlefield_assist_loan_actions(local, false, [captive, borrowed, yuri]),
            [ToggleUnit {
                id: borrowed,
                returning: true
            }],
        );
    }

    #[test]
    fn a_follower_does_not_lose_its_mind_controller_when_the_leader_is_borrowed() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        let yuri = sim
            .spawn_object("YURI", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let lead = sim
            .spawn_object("TANK", "Rival", 11, 10, 0, &rules)
            .unwrap();
        let follower = sim
            .spawn_object("TANK", "Rival", 12, 10, 0, &rules)
            .unwrap();
        sim.substrate
            .entities
            .get_mut(lead)
            .unwrap()
            .set_unit_follower(Some(follower));
        assert!(sim.capture_unit(yuri, follower, &rules, None, &mut FrameEffects::default()));
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: lead,
                returning: false
            }
        ));
        assert_eq!(sim.entities().owner_of(lead), Some(local));
        assert_eq!(sim.entities().owner_of(follower), Some(enemy));
        assert_eq!(sim.battlefield_assist_loan_count(local), 1);
    }

    #[test]
    fn a_loaned_controller_returns_after_releasing_its_captive() {
        let (mut sim, rules, [local, enemy, rival]) = scenario();
        let yuri = sim
            .spawn_object("YURI", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let captive = sim
            .spawn_object("TANK", "Rival", 11, 10, 0, &rules)
            .unwrap();
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: yuri,
                returning: false
            }
        ));
        assert!(sim.capture_unit(yuri, captive, &rules, None, &mut FrameEffects::default()));
        assert!(!apply(&mut sim, &rules, ReturnAll));
        assert!(sim.battlefield_assist_is_borrowed(yuri, local));
        assert_eq!(sim.entities().owner_of(yuri), Some(local));
        assert!(sim.free_unit(yuri, captive, &rules, None, &mut FrameEffects::default()));
        assert!(apply(&mut sim, &rules, ReturnAll));
        assert_eq!(sim.entities().owner_of(yuri), Some(enemy));
        assert_eq!(sim.entities().owner_of(captive), Some(rival));
    }

    #[test]
    fn the_manual_attack_mark_round_trips_and_clears_on_retarget() {
        use crate::sim::combat::TargetKind;

        let (mut sim, rules, _) = scenario();
        let actor = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let target = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        let held = sim
            .substrate
            .entities
            .attack_target_mut_for_test(actor)
            .unwrap();
        held.set_for_test(Some(TargetKind::Entity(target)));
        held.mark_force_order(target);
        assert!(apply(&mut sim, &rules, SetBorrow(true)));

        let save = GameSnapshot::save(&sim, 0, 0, "Force attack", 0);
        let mut loaded = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        assert_eq!(
            loaded.battlefield_assist_attack_targets(),
            [(actor, target)]
        );
        assert!(loaded.battlefield_assist_borrow(0));
        let held = &mut loaded
            .substrate
            .entities
            .attack_target_mut_for_test(actor)
            .unwrap();
        held.set_for_test(Some(TargetKind::Cell(10, 11)));
        assert!(loaded.battlefield_assist_attack_targets().is_empty());
    }

    #[test]
    fn building_loan_round_trips_and_return_all_works_with_borrow_switch_off() {
        let (mut sim, rules, [local, enemy, _]) = scenario();
        let plant = sim
            .spawn_object("PLANT", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        sim.fog.mark_visible_for_owner(local, 10, 10);
        let old_save = GameSnapshot::save(&sim, 0, 0, "Loan test", 0);
        let old_world = GameSnapshot::load(&old_save)
            .unwrap()
            .into_simulation_for_test();
        assert!(!old_world.battlefield_assist_has_loans());
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        assert!(!apply(
            &mut sim,
            &rules,
            ToggleUnit {
                id: plant,
                returning: false
            }
        ));
        assert!(apply(
            &mut sim,
            &rules,
            ToggleBuilding {
                id: plant,
                returning: false
            }
        ));
        assert!(apply(&mut sim, &rules, SetBorrow(false)));
        let save = GameSnapshot::save(&sim, 0, 0, "Loan test", 0);
        let mut loaded = GameSnapshot::load(&save)
            .unwrap()
            .into_simulation_for_test();
        assert_eq!(
            loaded.battlefield_assist_digest(),
            sim.battlefield_assist_digest()
        );
        assert!(loaded.battlefield_assist_is_borrowed(plant, local));
        assert_eq!(loaded.entities().get(plant).unwrap().owner(), local);
        assert!(apply(&mut loaded, &rules, ReturnAll));
        assert_eq!(loaded.battlefield_assist_loan_count(local), 0);
        assert_eq!(loaded.entities().get(plant).unwrap().owner(), enemy);
    }

    #[test]
    fn regular_capture_and_object_retirement_end_the_loan() {
        let (mut sim, rules, [local, _, rival]) = scenario();
        let captured = sim
            .spawn_object("TANK", "Enemy", 10, 10, 0, &rules)
            .unwrap();
        let destroyed = sim
            .spawn_object("TANK", "Enemy", 11, 10, 0, &rules)
            .unwrap();
        assert!(apply(&mut sim, &rules, SetBorrow(true)));
        for (id, x) in [(captured, 10), (destroyed, 11)] {
            sim.fog.mark_visible_for_owner(local, x, 10);
            assert!(apply(
                &mut sim,
                &rules,
                ToggleUnit {
                    id,
                    returning: false
                }
            ));
        }
        sim.change_owner_with_rules(captured, rival, &rules, None, &mut FrameEffects::default());
        assert_eq!(sim.battlefield_assist_loan_count(local), 1);
        sim.uninit_with_rules(destroyed, &rules);
        sim.flush_pending_delete();
        assert!(!sim.battlefield_assist_has_loans());
        assert!(!apply(&mut sim, &rules, ReturnAll));
        assert_eq!(sim.entities().get(captured).unwrap().owner(), rival);
    }
}
