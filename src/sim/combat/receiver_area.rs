use super::*;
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
    super::receiver_call::resolve_receive_damage(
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
