//! Battlefield Assist's Force Orders widen click and band selection to
//! objects of any House. TypeSelect is not one of those commands: the T tap
//! gathers the local player's own objects of the selected type, on screen
//! first and then across the whole map, whatever the assist switches say.
//!
//! `ControlProjection::can_select` is the native TypeSelect owner predicate
//! plus the assist widening, so a TypeSelect caller that reads it directly
//! would sweep every House's copy of the type. The tap has to keep the native
//! half (`0x00732580`, `0x00732770`, `0x006DA770`).

use super::*;
use crate::app::types::TypeSelectOutcome;
use crate::rules::ini_parser::IniFile;
use crate::rules::ruleset::RuleSet;
use crate::sim::house_state::HouseState;
use crate::sim::world::Simulation;

/// A campaign world (Battlefield Assist's mode) with one human House and one
/// computer House, both able to field the same tank.
fn world() -> (Simulation, RuleSet) {
    let rules = RuleSet::from_ini_with_fixed_art_for_test(
        &IniFile::from_str(
            "[VehicleTypes]\n0=TANK\n1=SCOUT\n[TANK]\nStrength=100\nSpeed=6\n[SCOUT]\nStrength=100\nSpeed=6\n",
        ),
        &IniFile::from_str(""),
    )
    .expect("rules read");
    let mut sim = Simulation::new();
    let local = sim.intern("Local");
    let enemy = sim.intern("Enemy");
    sim.register_house(HouseState::new(local, 0, None, true, 0, 10));
    sim.register_house(HouseState::new(enemy, 1, None, false, 0, 10));
    sim.session_mut_for_test()
        .set_current_house_for_test(Some(local));
    (sim, rules)
}

/// The tap the T key runs with `across_map` already chosen by the input
/// machine (false on the first press, true once the screen pass found nothing
/// new).
fn tap(
    sim: &Simulation,
    rules: &RuleSet,
    selected: &[u64],
    across_map: bool,
) -> TypeSelectTapResult {
    let order = map_entity_creation_order(sim.entities());
    compute_type_select_tap_with_playfield(
        sim,
        &order,
        &order,
        selected,
        None,
        Some("Local"),
        Some(rules),
        Some(sim.interner()),
        across_map,
        false,
    )
}

#[test]
fn force_orders_keep_the_t_tap_to_the_players_own_objects() {
    let (mut sim, rules) = world();
    let own = sim
        .spawn_object("TANK", "Local", 10, 10, 0, &rules)
        .expect("own tank");
    let second_own = sim
        .spawn_object("TANK", "Local", 12, 10, 0, &rules)
        .expect("second own tank");
    let enemy = sim
        .spawn_object("TANK", "Enemy", 14, 10, 0, &rules)
        .expect("enemy tank");

    sim.set_battlefield_assist_switches_for_test(0, true, false);
    assert!(sim.control_projection().force_orders());
    let enemy_house = sim.interner().get("Enemy").expect("enemy house");
    assert!(
        sim.control_projection().can_select(enemy_house),
        "Force Orders still admits the foreign House for clicks and bands"
    );

    let screen = tap(&sim, &rules, &[own], false);
    assert_eq!(screen.outcome, TypeSelectOutcome::Screen);
    assert!(
        !screen.across_map,
        "the first tap keeps the next one on screen"
    );
    assert_eq!(
        screen.mutation.select,
        vec![own, second_own],
        "the screen pass gathers the player's own tanks, not the enemy's"
    );

    let map = tap(&sim, &rules, &[own], true);
    assert_eq!(map.outcome, TypeSelectOutcome::Map);
    assert!(map.across_map);
    assert_eq!(
        map.mutation.select,
        vec![own, second_own],
        "the map pass gathers the player's own tanks, not every house's"
    );
    assert!(!map.mutation.select.contains(&enemy));
}

#[test]
fn borrow_units_keep_the_t_tap_to_the_players_own_objects() {
    // Borrow Units widens `can_select` the same way Force Orders does; the T
    // tap reads the native half, so the switch must not change its result.
    let (mut sim, rules) = world();
    let own = sim
        .spawn_object("TANK", "Local", 10, 10, 0, &rules)
        .expect("own tank");
    let enemy = sim
        .spawn_object("TANK", "Enemy", 12, 10, 0, &rules)
        .expect("enemy tank");

    sim.set_battlefield_assist_switches_for_test(0, false, true);
    assert!(sim.control_projection().assist_selects_foreign());
    assert!(
        sim.control_projection()
            .can_select(sim.interner().get("Enemy").expect("enemy house"))
    );

    let map = tap(&sim, &rules, &[own], true);
    assert_eq!(map.mutation.select, vec![own]);
    assert!(!map.mutation.select.contains(&enemy));
}

#[test]
fn battlefield_assist_t_drops_foreign_members_before_expanding_a_mixed_selection() {
    let (mut sim, rules) = world();
    let tank = sim
        .spawn_object("TANK", "Local", 10, 10, 0, &rules)
        .unwrap();
    let scout = sim
        .spawn_object("SCOUT", "Local", 12, 10, 0, &rules)
        .unwrap();
    let enemy_scout = sim
        .spawn_object("SCOUT", "Enemy", 14, 10, 0, &rules)
        .unwrap();
    sim.set_battlefield_assist_switches_for_test(0, true, false);

    let result = tap(&sim, &rules, &[tank, enemy_scout], false);
    assert_eq!(result.mutation.deselect, [enemy_scout]);
    assert!(!result.mutation.select.contains(&scout));
    assert_eq!(result.outcome, TypeSelectOutcome::Map);
}

#[test]
fn battlefield_assist_held_shift_t_replaces_a_foreign_selection() {
    let (mut sim, rules) = world();
    let own = sim
        .spawn_object("TANK", "Local", 10, 10, 0, &rules)
        .unwrap();
    let enemy = sim
        .spawn_object("TANK", "Enemy", 12, 10, 0, &rules)
        .unwrap();
    sim.set_battlefield_assist_switches_for_test(0, false, true);

    let mutation = compute_type_select_click_mutation_with_playfield(
        &sim,
        &[own, enemy],
        &[enemy],
        enemy,
        true,
        Some("Local"),
        Some(&rules),
        Some(sim.interner()),
        false,
    );
    assert!(mutation.clear);
    assert_eq!(mutation.select, [own]);
}
