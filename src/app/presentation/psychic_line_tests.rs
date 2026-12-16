//! Tactical6D4764..6D478E -> Foot4DC340 through the production line builder.

use super::*;
use crate::app::match_runtime::sim_host::{SimHost, SimWrite};
use crate::app::presentation::frame::PresentationFrame;
use crate::sim::runtime::{SimResources, SimRuntime};
use std::sync::Arc;

fn view() -> TacticalViewport {
    TacticalViewport {
        camera: [-2000, -2000],
        clip: [0, 0, 4000, 4000],
    }
}

fn lines(sim: &Simulation, rules: &RuleSet, planning: bool, time: u32) -> Vec<SurfaceStroke> {
    let frame = PresentationFrame::of_test(sim, rules);
    captured_lines(sim, &frame, rules, planning, time, false)
}

fn captured_lines(
    sim: &Simulation,
    frame: &PresentationFrame,
    rules: &RuleSet,
    planning: bool,
    time: u32,
    show_enemy_actions: bool,
) -> Vec<SurfaceStroke> {
    build_target_line_strokes(
        None,
        &TargetLineState::default(),
        planning,
        Some(sim),
        Some(frame),
        Some(rules),
        None,
        &HouseColorMap::new(),
        time,
        view(),
        show_enemy_actions,
        None,
    )
}

fn host_lines(host: &mut SimHost) -> Vec<SurfaceStroke> {
    let cache = crate::app::presentation::frame_cache::PresentationFrameCache::default();
    let frame = cache.frame(host).unwrap();
    let runtime = host.presentation().unwrap();
    captured_lines(
        &runtime.simulation,
        &frame,
        &runtime.resources.rules,
        false,
        0x200,
        host.enemy_actions_enabled(),
    )
}

/// An enemy tank aiming inside the local player's Psychic Sensor radius
/// draws its line, in planning mode too: two 3x3 owner-colour boxes and the
/// dashed walk, whose stroke carries the A-buffer gate the GPU applies
/// (`StoreGate::ANonzero`). With bit 9 of the clock
/// set the dash keeps the owner colour; otherwise it pulses toward white.
/// An undetected tank draws none, nor one whose owner IsHumanPlayer
/// (50B6F0) admits though the sensor still senses it.
#[test]
fn an_enemy_tank_sensed_by_a_psychic_sensor_draws_its_detection_line() {
    let Some(rules) = crate::rules::retail_ini_fixture::retail_unlayered_rules_with_art() else {
        return;
    };
    let (mut sim, tank, _) = crate::sim::psychic_detection::psychic_sensor_watch_fixture(&rules);
    let lit = lines(&sim, &rules, false, 0x200);
    assert_eq!(lines(&sim, &rules, true, 0x200), lit, "planning");
    // Shroud leaves only the two boxes: they store everywhere, the dashes
    // only where A is nonzero.
    let (boxes, dashes): (Vec<&SurfaceStroke>, Vec<_>) = lit
        .iter()
        .partition(|stroke| stroke.gate() == StoreGate::All);
    assert_eq!(boxes.len(), 2);
    assert!(boxes.iter().all(|stroke| stroke.pixel_count() == 9));
    assert_eq!(dashes.len(), 1);
    assert!(
        dashes
            .iter()
            .all(|stroke| stroke.gate() == StoreGate::ANonzero)
    );
    let word = boxes[0].word();
    assert!(lit.iter().all(|stroke| stroke.word() == word));
    let pulsed = lines(&sim, &rules, false, 0x80);
    assert!(pulsed.iter().any(|stroke| stroke.word() != word));

    // Mode zero: a human-controlled owner other than the local player.
    let russians = sim.interner().get("Russians").unwrap();
    let house = sim.houses_mut_for_test().get_mut(&russians).unwrap();
    house.set_is_human_for_test(true);
    house.set_player_control_for_test(true);
    assert!(!sim.session().game_mode_nonzero() && sim.house_is_human_player(russians));
    assert!(lines(&sim, &rules, false, 0x200).is_empty(), "human owner");
    let house = sim.houses_mut_for_test().get_mut(&russians).unwrap();
    house.set_is_human_for_test(false);
    house.set_player_control_for_test(false);

    sim.entities_mut_for_test()
        .attack_target_mut_for_test(tank)
        .unwrap()
        .set_for_test(Some(crate::sim::combat::TargetKind::Cell(30, 30)));
    assert!(lines(&sim, &rules, false, 0x200).is_empty(), "out of range");
}

#[test]
fn battlefield_assist_extends_psychic_lines_beyond_sensor_range() {
    let Some(rules) = crate::rules::retail_ini_fixture::retail_unlayered_rules_with_art() else {
        return;
    };
    let (mut sim, tank, _) = crate::sim::psychic_detection::psychic_sensor_watch_fixture(&rules);
    let mut host = SimHost::without_drivers_for_test();
    let resources = Arc::new(SimResources::new(rules));
    sim.entities_mut_for_test()
        .attack_target_mut_for_test(tank)
        .unwrap()
        .set_for_test(Some(TargetKind::Cell(29, 30)));
    host.install(Some(SimRuntime {
        simulation: sim,
        resources,
    }));
    assert!(host_lines(&mut host).is_empty());
    let local = host
        .runtime()
        .unwrap()
        .simulation
        .interner()
        .get("Americans")
        .unwrap();
    host.toggle_enemy_actions();
    host.toggle_enemy_actions_for(local);
    assert!(
        host_lines(&mut host).is_empty(),
        "another player's selection must not reveal this tank"
    );
    host.toggle_enemy_actions_for(
        host.runtime()
            .unwrap()
            .simulation
            .interner()
            .get("Russians")
            .unwrap(),
    );
    let extended = host_lines(&mut host);
    assert_eq!(extended.len(), 3);
    assert_eq!(extended[2].gate(), StoreGate::ANonzero);

    let sim = &mut host.write_sim(SimWrite::Debug).unwrap().simulation;
    sim.entities_mut_for_test()
        .attack_target_mut_for_test(tank)
        .unwrap()
        .set_for_test(Some(TargetKind::Cell(18, 18)));
    let assisted_in_range = host_lines(&mut host);
    host.toggle_enemy_actions_for(
        host.runtime()
            .unwrap()
            .simulation
            .interner()
            .get("Russians")
            .unwrap(),
    );
    let stock_in_range = host_lines(&mut host);
    assert_eq!(stock_in_range.len(), 3);
    assert_eq!(assisted_in_range, stock_in_range);
}

#[test]
fn battlefield_assist_shows_attacks_on_live_terrain_objects() {
    let Some(rules) = crate::rules::retail_ini_fixture::retail_unlayered_rules_with_art() else {
        return;
    };
    let mut sim = crate::sim::arena_fixture::rival_arena(&rules, 3);
    let tank = sim
        .spawn_object("HTNK", "Russians", 8, 10, 0, &rules)
        .expect("retail Apocalypse tank");
    assert_eq!(
        crate::sim::terrain_spawn::construct_terrain_objects(
            &mut sim,
            &[crate::map::overlay::TerrainObject {
                rx: 10,
                ry: 10,
                name: "TREE01".into(),
            }],
            &rules,
            false,
        ),
        1,
    );
    let (&tree, terrain) = sim.terrain_objects().objects().first_key_value().unwrap();
    let coord = terrain.world_coord();
    let tree_point = crate::util::lepton::absolute_leptons_to_screen(coord.x, coord.y, coord.z);
    sim.entities_mut_for_test()
        .attack_target_mut_for_test(tank)
        .unwrap()
        .set_for_test(Some(TargetKind::Entity(tree)));
    let mut host = SimHost::without_drivers_for_test();
    let owner = sim.interner().get("Russians").unwrap();
    host.install(Some(SimRuntime {
        simulation: sim,
        resources: Arc::new(SimResources::new(rules)),
    }));
    host.toggle_enemy_actions_for(owner);
    assert!(host_lines(&mut host).is_empty());

    host.toggle_enemy_actions();
    assert_eq!(host_lines(&mut host).len(), 3);
    let line = crate::app::presentation::frame_cache::PresentationFrameCache::default()
        .frame(&host)
        .unwrap()
        .enemy_action_line(tank)
        .unwrap();
    assert_eq!(line.kind, SelectedLineKind::Attack);
    assert_eq!(line.end, ScreenPoint::from(tree_point));
}

#[test]
fn battlefield_assist_shows_a_human_enemys_move_over_its_old_attack_target() {
    use crate::sim::command::Command;
    use crate::sim::mission::MissionType;

    let Some(rules) = crate::rules::retail_ini_fixture::retail_unlayered_rules_with_art() else {
        return;
    };
    let (mut sim, tank, _) = crate::sim::psychic_detection::psychic_sensor_watch_fixture(&rules);
    let russians = sim.interner().get("Russians").unwrap();
    let house = sim.houses_mut_for_test().get_mut(&russians).unwrap();
    house.set_is_human_for_test(true);
    house.set_player_control_for_test(true);
    assert!(sim.house_is_human_player(russians));
    assert!(sim.apply_command(
        "Russians",
        &Command::Move {
            entity_id: tank,
            target_rx: 21,
            target_ry: 21
        },
        Some(&rules),
    ));
    let due = sim.take_due_commands();
    sim.advance_tick(&due, Some(&rules), None, None, 33);
    assert_eq!(
        sim.entities().mission(tank).unwrap().current().known(),
        Some(MissionType::Move)
    );
    sim.entities_mut_for_test()
        .attack_target_mut_for_test(tank)
        .unwrap()
        .set_for_test(Some(TargetKind::Cell(18, 18)));

    let mut host = SimHost::without_drivers_for_test();
    host.install(Some(SimRuntime {
        simulation: sim,
        resources: Arc::new(SimResources::new(rules)),
    }));
    assert!(host_lines(&mut host).is_empty());
    host.toggle_enemy_actions();
    host.toggle_enemy_actions_for(
        host.runtime()
            .unwrap()
            .simulation
            .interner()
            .get("Russians")
            .unwrap(),
    );
    assert_eq!(host_lines(&mut host).len(), 3);
    let frame = crate::app::presentation::frame_cache::PresentationFrameCache::default()
        .frame(&host)
        .unwrap();
    let line = frame.enemy_action_line(tank).unwrap();
    assert_eq!(line.kind, SelectedLineKind::Move);

    let sim = &mut host.write_sim(SimWrite::Debug).unwrap().simulation;
    sim.house_alliances_mut_for_test().insert(
        "AMERICANS".into(),
        ["RUSSIANS".into()].into_iter().collect(),
    );
    assert_eq!(host_lines(&mut host).len(), 3);
}
