//! Area damage dispatch and per-receiver superweapon attribution.

use super::*;

/// `Apply_area_damage @ 0x00489280` outside a damage transaction (an
/// anim's landing at `0x00423EAB`, the Psychic Dominator at `0x0053B16B`, a
/// bomb's fuse at `0x006FA712`):
/// the area's receivers around `impact` committed in order, then area rocking
/// (`0x00489B49`) and bridge damage (`0x00489E87`). `origin` is the source object, the source
/// house and the warhead's id.
/// `affects_tiberium` gates only the per-cell Reduce_Tiberium call at
/// `0x00489648..0x00489665` (original gamemd.exe); all other area effects remain active.
pub(crate) fn apply_area_damage(
    world: &mut Simulation,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    impact: ProjectileCoord,
    damage: i32,
    warhead: &WarheadType,
    affects_tiberium: bool,
    origin: (u64, Option<InternedId>, InternedId),
    effects: &mut FrameEffects<'_>,
) -> AreaDamageApply {
    apply_superweapon_area_damage(
        world,
        rules,
        overlay_registry,
        impact,
        damage,
        warhead,
        affects_tiberium,
        origin,
        None,
        effects,
    )
}

pub(crate) fn apply_superweapon_area_damage(
    world: &mut Simulation,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    impact: ProjectileCoord,
    damage: i32,
    warhead: &WarheadType,
    affects_tiberium: bool,
    origin: (u64, Option<InternedId>, InternedId),
    superweapon: Option<SuperweaponDamage>,
    effects: &mut FrameEffects<'_>,
) -> AreaDamageApply {
    let mut run = ReceiverRun::default().with_effects(effects);
    let mut pings = Vec::new();
    let (death, crit_active, area_result) = apply_area_damage_in_run_with_target(
        world,
        &mut run,
        rules,
        overlay_registry,
        impact,
        damage,
        warhead,
        affects_tiberium,
        origin,
        None,
        superweapon,
        &mut pings,
    );
    let navigation = run.finish();
    let receipt = world.absorb_noncombat_damage_effects(rules, death, pings, navigation, effects);
    AreaDamageApply {
        bridge_state_changed: receipt.bridge_state_changed,
        crit_active,
        area_result,
    }
}

/// What one [`apply_area_damage`] or [`apply_area_damage_in_run`] changed
/// besides its receivers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AreaDamageApply {
    pub(crate) bridge_state_changed: bool,
    /// Phobos `WarheadTypeExt::Crit_Active`: a damage-animation selection that
    /// follows the area damage reads it for the `Crit.AnimList` swap.
    pub(crate) crit_active: bool,
    /// The native `AreaDamage` receipt: the water-unit gate and the Iron
    /// Curtain animation substitution read it.
    pub(crate) area_result: AreaDamageResult,
}

/// [`apply_area_damage`] inside a damage transaction (a TerrainClass death's
/// C4 at `0x0071BABF`, a dying carrier's bomb at `0x0070267F`): the receivers
/// commit in `run`, then area rocking and bridge damage. Their effects go
/// back to the receiver that set the area off, their pings onto `pings` in
/// order.
pub(crate) fn apply_area_damage_in_run(
    world: &mut Simulation,
    run: &mut ReceiverRun,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    impact: ProjectileCoord,
    damage: i32,
    warhead: &WarheadType,
    affects_tiberium: bool,
    origin: (u64, Option<InternedId>, InternedId),
    pings: &mut Vec<UnderAttackEvent>,
) -> (DeathEffects, bool, AreaDamageResult) {
    apply_area_damage_in_run_with_target(
        world,
        run,
        rules,
        overlay_registry,
        impact,
        damage,
        warhead,
        affects_tiberium,
        origin,
        None,
        None,
        pings,
    )
}

/// [`apply_area_damage_in_run`] with Phobos `WarheadTypeExt::DamageAreaWithTarget`'s
/// `DamageAreaTarget` (`WarheadType/Body.cpp:137..146`): the target the
/// per-target pass of a warhead without `CellSpread` visits. Stock never
/// reads it.
pub(crate) fn apply_area_damage_in_run_with_target(
    world: &mut Simulation,
    run: &mut ReceiverRun,
    rules: &RuleSet,
    overlay_registry: Option<&OverlayTypeRegistry>,
    impact: ProjectileCoord,
    damage: i32,
    warhead: &WarheadType,
    affects_tiberium: bool,
    origin: (u64, Option<InternedId>, InternedId),
    area_target: Option<u64>,
    superweapon: Option<SuperweaponDamage>,
    pings: &mut Vec<UnderAttackEvent>,
) -> (DeathEffects, bool, AreaDamageResult) {
    let mut area = collect_area_at(
        world,
        rules,
        overlay_registry,
        impact,
        damage,
        warhead,
        affects_tiberium,
        origin,
        run.effects(),
    );
    tag_superweapon_receivers(&mut area.aoe.receivers, superweapon);
    let mut effects = DeathEffects::default();
    #[cfg(test)]
    append_fixture_tiberium(
        &mut world.receiver_fixture,
        &mut effects.tiberium_reduction_requests,
    );
    #[cfg(any(test, feature = "test-support"))]
    effects.wall_mutations.extend(area.aoe.wall_mutations);
    #[cfg(any(test, feature = "test-support"))]
    effects
        .cell_target_detaches
        .extend(area.aoe.cell_target_detaches);
    // Phobos `MapClass_DamageArea @ 0x489286`: a direct `DamageArea` caller's
    // per-target pass runs before the native area damage, exactly like the
    // bullet path.
    #[cfg(feature = "phobos")]
    let crit_active = super::crit::detonate(
        world,
        run,
        rules,
        overlay_registry,
        warhead,
        origin.2,
        origin.0,
        origin.1,
        impact,
        area_target,
        &area.aoe.receivers,
        &mut effects,
    );
    #[cfg(not(feature = "phobos"))]
    let _ = area_target;
    #[cfg(not(feature = "phobos"))]
    let crit_active = false;
    let (nested, area_result) = commit_area_with_dispatch(
        world,
        run,
        &area.aoe.receivers,
        rules,
        overlay_registry,
        pings,
    );
    effects.append(nested);
    let tail = continue_area_damage(
        world,
        run,
        rules,
        overlay_registry,
        area.continuation,
        area_result,
        pings,
    );
    effects.append(tail);
    (effects, crit_active, area_result)
}

pub(super) fn tag_superweapon_receivers(
    receivers: &mut [combat_aoe::AreaDamageReceiver],
    source: Option<SuperweaponDamage>,
) {
    if source.is_none() {
        return;
    }
    for receiver in receivers {
        if let combat_aoe::AreaDamageReceiver::Entity(event) = receiver {
            event.superweapon = source;
        }
    }
}

pub(super) fn would_take_superweapon_damage(
    entities: &EntityStore,
    interner: &crate::sim::intern::StringInterner,
    houses: &crate::sim::houses::Houses,
    alliances: &crate::sim::house_diplomacy::HouseAlliances,
    terrain: Option<&crate::map::resolved_terrain::ResolvedTerrainGrid>,
    rules: &RuleSet,
    event: &EntityDamageEvent,
    tick: u64,
) -> bool {
    let event =
        super::receiver_call::prepare_infantry_receiver(event, entities, rules, interner, terrain);
    resolve_receive_damage(
        &event, entities, rules, interner, houses, alliances, false, tick, terrain, None,
    )
    .is_some_and(|resolved| {
        resolved.outcome.apply_object_damage
            && (resolved.outcome.hp_delta > 0
                || entities.get(event.target_id).is_some_and(|entity| {
                    entity.category() == EntityCategory::Structure
                        && interner
                            .object_type(entity.type_ref(), rules)
                            .is_some_and(|kind| !kind.can_c4)
                }))
    })
}
