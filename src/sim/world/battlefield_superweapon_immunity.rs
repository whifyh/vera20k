//! Offline Player Protection for damage attributed to a superweapon.

use std::collections::{BTreeMap, BTreeSet};

use super::{ProtectionEffect, Simulation};
use crate::sim::game_entity::GameEntity;
use crate::sim::house_diplomacy::HouseAlliances;
use crate::sim::houses::Houses;
use crate::sim::intern::{InternedId, StringInterner};
use crate::sim::radiation::SuperweaponRadiation;
use crate::sim::scenario_session::ScenarioSession;
use crate::sim::superweapon::invulnerability::{InvulnKind, InvulnerabilityState};
use crate::sim::timer::CdTimer;

const IMPACT_CURTAIN_FRAMES: i32 = 15;

pub(crate) use super::battlefield_assist::battlefield_assist_mode as assist_mode;

/// A weather-control storm can keep striking until its last cloud manifests.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub(crate) struct StormSource(pub InternedId, pub i32, pub (i16, i16));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SuperweaponDamage {
    pub(crate) owner: InternedId,
    pub(crate) frames: i32,
    pub(crate) storm: Option<StormSource>,
}

impl SuperweaponDamage {
    pub(crate) fn impact(owner: InternedId) -> Self {
        Self {
            owner,
            frames: IMPACT_CURTAIN_FRAMES,
            storm: None,
        }
    }
}

#[derive(Debug, Clone, Hash, serde::Serialize, serde::Deserialize)]
pub(super) struct SuperweaponCurtain {
    start: i32,
    frames: i32,
    storms: BTreeSet<StormSource>,
}

impl SuperweaponCurtain {
    fn timer(&self) -> CdTimer {
        CdTimer::started(self.start, self.frames)
    }

    fn owns(&self, state: Option<&InvulnerabilityState>) -> bool {
        state.is_some_and(|state| {
            state.kind() == InvulnKind::IronCurtain && state.timer() == self.timer()
        })
    }
}

pub(super) type SuperweaponCurtains = BTreeMap<u64, SuperweaponCurtain>;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedSuperweaponImmunity {
    curtains: SuperweaponCurtains,
    projectiles: BTreeMap<u64, InternedId>,
    radiation: SuperweaponRadiation,
    ion_owners: Vec<Option<InternedId>>,
}

pub(crate) fn superweapon_protected_house(
    session: &ScenarioSession,
    houses: &Houses,
    alliances: &HouseAlliances,
    interner: &StringInterner,
    source: InternedId,
) -> Option<InternedId> {
    let (house, effects) = super::battlefield_assist::active_protection(session, houses)?;
    (effects.contains(ProtectionEffect::SuperweaponImmunity)
        && houses.contains_key(&source)
        && !alliances.is_allied(interner, house, source))
    .then_some(house)
}

/// The damage receiver has admitted the hit and checked the victim's house.
/// Set the timer directly to keep the Infantry cast's lethal receiver and
/// the Building cast's C4 defusing out of this damage path.
pub(crate) fn protect_from_superweapon(
    assist: &mut super::BattlefieldAssist,
    target: &mut GameEntity,
    frame: i32,
    damage: SuperweaponDamage,
) {
    let victim = target.stable_id();
    let frames = damage.frames.max(1);
    let curtains = &mut assist.superweapon_curtains;
    if let Some(entry) = curtains.get_mut(&victim)
        && let Some(state) = target.invulnerability.as_mut()
        && entry.owns(Some(state))
    {
        entry.storms.extend(damage.storm);
        state.extend_assisted_curtain(frame, frames);
        entry.start = state.timer().start_frame();
        entry.frames = state.timer().duration();
    } else if !target
        .invulnerability
        .as_ref()
        .is_some_and(|state| state.is_active(frame))
    {
        let entry = SuperweaponCurtain {
            start: frame,
            frames,
            storms: damage.storm.into_iter().collect(),
        };
        target.invulnerability = Some(InvulnerabilityState::new(
            entry.timer(),
            InvulnKind::IronCurtain,
        ));
        curtains.insert(victim, entry);
    }
}

impl super::BattlefieldAssist {
    /// The assist's curtain protects its receiver only. The near-centre
    /// AreaDamage isolation rule applies to ordinary Iron Curtain casts.
    pub(crate) fn has_superweapon_curtain(&self, target: &GameEntity) -> bool {
        self.superweapon_curtains
            .get(&target.stable_id())
            .is_some_and(|entry| entry.owns(target.invulnerability.as_ref()))
    }
}

impl Simulation {
    pub(super) fn battlefield_superweapon_curtains(&self) -> &SuperweaponCurtains {
        &self.session.battlefield_assist.superweapon_curtains
    }

    pub(crate) fn tick_battlefield_superweapon_curtains(&mut self) {
        if self.battlefield_superweapon_curtains().is_empty() {
            return;
        }
        let protected = super::battlefield_assist::active_protection(&self.session, &self.houses)
            .and_then(|(house, effects)| {
                effects
                    .contains(ProtectionEffect::SuperweaponImmunity)
                    .then_some(house)
            });
        let frame = self.session.binary_frame() as i32;
        let storms = &self.lightning_storm;
        let entities = &mut self.substrate.entities;
        self.session
            .battlefield_assist
            .superweapon_curtains
            .retain(|id, entry| {
                let Some(entity) = entities.get_mut(*id) else {
                    return false;
                };
                if !entry.owns(entity.invulnerability.as_ref()) {
                    return false;
                }
                if protected != Some(entity.owner()) {
                    entity.invulnerability = None;
                    return false;
                }
                entry
                    .storms
                    .retain(|source| storms.has_pending_damage(*source));
                let state = entity
                    .invulnerability
                    .as_mut()
                    .expect("owned curtain exists");
                if !entry.storms.is_empty() {
                    state.extend_assisted_curtain(frame, 2);
                    entry.start = state.timer().start_frame();
                    entry.frames = state.timer().duration();
                }
                state.is_active(frame)
            });
    }

    pub(crate) fn battlefield_superweapon_immunity_for_save(
        &self,
    ) -> Option<SavedSuperweaponImmunity> {
        if !self.battlefield_assist_mode() {
            return None;
        }
        let curtains = self.battlefield_superweapon_curtains();
        let radiation = self.radiation.superweapon_provenance();
        let ion_owners = self.ion_blasts.superweapon_owners();
        if curtains.is_empty()
            && radiation.is_empty()
            && self.projectiles.is_empty()
            && ion_owners.is_empty()
        {
            return None;
        }
        let projectiles: BTreeMap<_, _> = self
            .projectiles
            .iter()
            .filter_map(|(&id, bullet)| {
                bullet
                    .payload()
                    .superweapon_house()
                    .map(|house| (id, house))
            })
            .collect();
        if curtains.is_empty()
            && radiation.is_empty()
            && projectiles.is_empty()
            && ion_owners.is_empty()
        {
            return None;
        }
        Some(SavedSuperweaponImmunity {
            curtains: curtains.clone(),
            projectiles,
            radiation: radiation.clone(),
            ion_owners,
        })
    }

    pub(crate) fn restore_battlefield_superweapon_immunity(
        &mut self,
        saved: SavedSuperweaponImmunity,
    ) {
        if !self.battlefield_assist_mode() {
            return;
        }
        self.session.battlefield_assist.superweapon_curtains = saved.curtains;
        self.radiation
            .restore_superweapon_provenance(saved.radiation);
        self.ion_blasts.restore_superweapon_owners(saved.ion_owners);
        for (id, house) in saved.projectiles {
            if self.houses.contains_key(&house)
                && let Some(bullet) = self.projectiles.get_mut(id)
            {
                bullet.set_superweapon_house(house);
            }
        }
    }
}
