//! Match-local Yuri player intelligence and its battlefield controls.
//! House facts come from a committed world. Drawing and input share the same
//! window-pixel layout, independently of the world camera.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::house_ui::{HouseUiSources, country_display_name};
use super::window_ui;
use super::world::{PresentationFrontend, PresentationMatch as MatchState, PresentationMatchMut};
use crate::app::input::dispatch::selected_in_order;
use crate::app::match_runtime::sim_host::SimWrite;
use crate::app::window_ui_surface::WindowPass;
pub struct AppState<'a> {
    pub diag: &'a crate::app::diagnostics::state::DiagnosticsState,
    pub catalog: Option<&'a crate::app::process_assets::ProcessAudioCatalog>,
    pub sfx: &'a mut Option<crate::audio::sfx::SfxPlayer>,
    pub platform: &'a PlatformState,
    pub renderer: &'a RendererState,
    pub settings: &'a RetailOptionsProfile,
    pub frontend: PresentationFrontend<'a>,
    pub match_state: PresentationMatchMut<'a>,
    pub strings: &'a Strings,
    pub shell_rules: &'a crate::app::shell_rules::ShellRules,
}
fn queue_battlefield_assist(
    state: &mut AppState,
    actions: impl IntoIterator<Item = BattlefieldAssistAction>,
) -> bool {
    let result = crate::app::input::commands::queue_battlefield_assist(
        state.match_state.sim_runtime,
        state.match_state.match_diagnostics,
        actions,
    );
    if result == Some(false) {
        let mut ctx = state.match_state.message_ctx(
            state.platform,
            state.renderer,
            state.diag,
            state.frontend,
            state.shell_rules,
            state.settings,
        );
        let mut sounds = crate::app::ui_sound::UiSounds::default();
        crate::app::input::messages::post_command_backpressure(&mut ctx, &mut sounds);
        crate::app::ui_sound::play_ui_sounds(ctx.rules, state.catalog, state.sfx, sounds);
    }
    result.unwrap_or(false)
}
use crate::app::PlatformState;
use crate::app::persistence::options_profile::RetailOptionsProfile;
use crate::app::renderer_state::RendererState;
use crate::app::strings::Strings;
use crate::render::batch::{InstanceBufferPool, SpriteInstance};
use crate::render::bit_font::{BitFont, TextRaster};
use crate::render::shell_text::{ScissorRect, TextRect};
use crate::rules::object_type::{ObjectCategory, ObjectType};
use crate::rules::ruleset::{RuleSet, SideIdx};
use crate::sim::ai_buildable::CountryBuildMasks;
use crate::sim::intern::InternedId;
use crate::sim::world::{BattlefieldAssistAction, PlayerProtection, ProtectionEffect, Simulation};
use crate::skirmish_launch::LaunchTeam;
use crate::ui::game_screen::GameScreen;

/// About twice per second at normal speed. The collapsed panel never reads
/// production or formats rows. Marker eligibility follows every committed tick.
const SAMPLE_FRAMES: u64 = 12;
const WIDTH: i32 = 384;
const COLLAPSED_WIDTH: i32 = 166;
const TITLE: i32 = 32;
const PAD: i32 = 12;
const LEFT: i32 = PAD;
const RIGHT: i32 = 196;
const COLUMN: i32 = 176;
const ROW: i32 = 24;
const CONTROL_HEIGHT: i32 = 22;
const FILTER_WIDTH: i32 = 26;
const DISPLAY_ROW: i32 = 46;
const FILTER_TOP: i32 = 95;
const DISPLAY_HEIGHT: i32 = 102;
const ACTION_ROW: i32 = 113;
const PROTECTION_DIVIDER_SPACE: i32 = 6;
const ACTION_HEIGHT: i32 = 222 + (1 + PROTECTION_ROWS) * ROW + PROTECTION_DIVIDER_SPACE;
const STRIKE_ROW: i32 = 24;
const STRIKE_VISIBLE_ROWS: usize = 6;
const HOUSE_ROW: i32 = 32;
const DROP_OWNER_Y: i32 = 38;
const DROP_FACTION_Y: i32 = 66;
const DROP_CATEGORY_Y: i32 = 92;
const DROP_LIST_TOP: i32 = 120;
const DROP_LIST_ROW: i32 = 20;
const DROP_VISIBLE_ROWS: usize = 10;
const DROP_LIST_WIDTH: i32 = WIDTH - 2 * PAD - 15;
const DROP_FOOTER_Y: i32 = DROP_LIST_TOP + DROP_LIST_ROW * DROP_VISIBLE_ROWS as i32 + 5;
const DROP_HEIGHT: i32 = DROP_FOOTER_Y + CONTROL_HEIGHT + 8;
const DROP_FACTION_COLUMNS: usize = 4;
const DROP_FACTION_WIDTH: i32 = (WIDTH - 2 * PAD) / DROP_FACTION_COLUMNS as i32;
const DROP_CATEGORY_WIDTH: i32 = (WIDTH - 2 * PAD) / 3;
const DROP_CANCEL_WIDTH: i32 = 94;
const DROP_CATEGORIES: [(ObjectCategory, &str); 3] = [
    (ObjectCategory::Infantry, "VERA:YuriDropInfantry"),
    (ObjectCategory::Vehicle, "VERA:YuriDropVehicles"),
    (ObjectCategory::Aircraft, "VERA:YuriDropAircraft"),
];
const PROTECTION_OPTIONS: [(ProtectionEffect, &str); 6] = [
    (ProtectionEffect::Berserk, "VERA:YuriProtectionBerserk"),
    (ProtectionEffect::Retreat, "VERA:YuriProtectionRetreat"),
    (
        ProtectionEffect::Neutralize,
        "VERA:YuriProtectionNeutralize",
    ),
    (ProtectionEffect::Poison, "VERA:YuriProtectionPoison"),
    (ProtectionEffect::Weaken, "VERA:YuriProtectionWeaken"),
    (
        ProtectionEffect::SuperweaponImmunity,
        "VERA:YuriProtectionSuperweaponImmunity",
    ),
];
const PROTECTION_COLUMNS: usize = 3;
const PROTECTION_ROWS: i32 = PROTECTION_OPTIONS.len().div_ceil(PROTECTION_COLUMNS) as i32;
const STRIP_HEIGHT: i32 = 100;
const STRIP_TEXT_SCALE: f32 = 0.75;
const STRIP_PLAYERS: usize = 8;

const FILL_KEY: &str = "yuri_panel_fill";
const TEXT_KEY: &str = "yuri_panel_text";
const TEXT: [f32; 3] = [0.91, 0.95, 0.93];
const SUBTLE: [f32; 3] = [0.71, 0.79, 0.75];
const ACCENT: [f32; 3] = [0.81, 0.93, 0.59];
const LOW_POWER: [f32; 3] = [1.0, 0.25, 0.25];
const CARD_FILL: [f32; 3] = [0.036, 0.071, 0.061];
const PANEL_FILL: [f32; 3] = [0.045, 0.072, 0.075];
const HEADER_FILL: [f32; 3] = [0.081, 0.116, 0.112];
const CONTROL_FILL: [f32; 3] = [0.117, 0.165, 0.157];
const ACTIVE_FILL: [f32; 3] = [0.24, 0.32, 0.22];

#[derive(Default)]
pub(crate) struct YuriAssistant {
    open: bool,
    shroud_disabled: bool,
    intel_open: bool,
    intel_offset: usize,
    markers_disabled: bool,
    dropdown: Option<Dropdown>,
    dropdown_offset: usize,
    strike_choices: Vec<Option<u32>>,
    strike_offset: usize,
    pointer: [Option<Control>; 3],
    drop_picker: Option<DropPicker>,
    drop_faction: usize,
    drop_category: Option<ObjectCategory>,
    last_drop: Option<DropChoice>,
    drop_scroll_grab: Option<i32>,
    drop_pressed: bool,
    /// Eligible House -> marker enabled. Both this map and the player's
    /// exceptions are local display state scoped to the installed scenario.
    enemies: HashMap<InternedId, bool>,
    muted: HashSet<InternedId>,
    next_sample: Option<u64>,
    sample_language: u64,
    rows: Vec<PlayerRow>,
    revision: u64,
    paint: RefCell<PanelPaint>,
    pub(crate) marker_instances: RefCell<super::yuri_markers::MarkerInstances>,
}

impl YuriAssistant {
    pub fn markers_active(&self) -> bool {
        !self.markers_disabled && self.enemies.values().any(|enabled| *enabled)
    }

    pub fn marks(&self, house: InternedId) -> bool {
        !self.markers_disabled && self.enemies.get(&house).copied().unwrap_or(false)
    }

    pub fn shroud_disabled(&self) -> bool {
        self.shroud_disabled
    }

    pub fn set_shroud_disabled(&mut self, value: bool) {
        if self.shroud_disabled != value {
            self.shroud_disabled = value;
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.dropdown = None;
            self.strike_choices.clear();
            self.close_drop_picker();
            self.drop_pressed = false;
        }
        self.next_sample = None;
        self.changed();
    }

    fn drop_picker_entry(&self) -> (usize, ObjectCategory) {
        self.last_drop.as_ref().map_or(
            (
                self.drop_faction,
                self.drop_category.unwrap_or(ObjectCategory::Infantry),
            ),
            |drop| (drop.faction, drop.category),
        )
    }

    fn install_drop_picker(&mut self, faction: usize, mut picker: DropPicker) {
        let last_row = self.last_drop.as_ref().and_then(|last| {
            picker
                .units
                .iter()
                .position(|unit| unit.index == last.index)
        });
        if let Some(previous) = self.drop_picker.as_ref() {
            picker.armed = previous.armed;
            picker.owner = previous.owner;
        } else {
            picker.armed = last_row.is_some();
        }
        if picker.armed
            && let Some(row) = last_row
        {
            picker.unit_scroll = ScrollRows::new(picker.units.len(), row as f32).first as f32;
        }
        self.dropdown = None;
        self.drop_scroll_grab = None;
        self.drop_faction = faction;
        self.drop_category = Some(picker.category);
        self.drop_picker = Some(picker);
        self.changed();
    }

    fn select_drop_unit(&mut self, index: usize) {
        if let Some(picker) = self.drop_picker.as_mut()
            && let Some(unit) = picker.units.get(index)
        {
            self.last_drop = Some(DropChoice {
                index: unit.index,
                name: unit.name.clone(),
                faction: self.drop_faction,
                category: picker.category,
            });
            picker.armed = true;
            self.changed();
        }
    }

    fn armed_drop(&self) -> Option<(&DropChoice, DropOwner)> {
        let picker = self.drop_picker.as_ref().filter(|picker| picker.armed)?;
        Some((self.last_drop.as_ref()?, picker.owner))
    }

    fn cancel_drop_targeting(&mut self) {
        if let Some(picker) = self.drop_picker.as_mut() {
            picker.armed = false;
            self.changed();
        }
    }

    fn close_drop_picker(&mut self) {
        self.drop_picker = None;
        self.drop_scroll_grab = None;
    }

    fn toggle_house(&mut self, house: InternedId) {
        if let Some(enabled) = self.enemies.get_mut(&house) {
            *enabled = !*enabled;
            if *enabled {
                self.muted.remove(&house);
            } else {
                self.muted.insert(house);
            }
            self.changed();
        }
    }

    fn refresh_enemies(
        &mut self,
        sim: &crate::sim::world::Simulation,
        viewer: Option<InternedId>,
    ) -> bool {
        let mut changed = false;
        self.enemies.retain(|&house, _| {
            let retained = sim
                .houses()
                .get(&house)
                .is_some_and(|house| active_house(sim, house));
            changed |= !retained;
            retained
        });
        for house in sim
            .houses()
            .in_order()
            .filter(|house| active_house(sim, house))
        {
            let id = house.name();
            if let std::collections::hash_map::Entry::Vacant(entry) = self.enemies.entry(id) {
                entry.insert(enemy(sim, viewer, id) && !self.muted.contains(&id));
                changed = true;
            }
        }
        if changed {
            self.changed();
        }
        changed
    }
}

#[derive(PartialEq, Eq)]
struct PlayerRow {
    id: InternedId,
    name: String,
    team: Option<u8>,
    affiliation: String,
    color: [u8; 3],
    credits: i32,
    power: i32,
    miners: i32,
    production: String,
}

#[derive(Default)]
struct Production {
    current: Vec<(InternedId, usize)>,
}

impl Production {
    fn add(&mut self, id: InternedId) {
        if let Some((_, count)) = self.current.iter_mut().find(|(ty, _)| *ty == id) {
            *count = count.saturating_add(1);
        } else {
            self.current.push((id, 1));
        }
    }
}

pub fn reset_for_match(matched: &mut PresentationMatchMut) {
    let enabled = assist_player(&matched.as_view()).is_some();
    matched.match_presentation.yuri_assistant = YuriAssistant {
        shroud_disabled: enabled,
        ..YuriAssistant::default()
    };
    matched.sim_runtime.set_enemy_actions(enabled);
}

pub fn capture(state: &mut AppState) {
    if super::yuri_shroud::available(state) {
        capture_match(&mut state.match_state, &state.strings);
    }
}

pub fn capture_match(matched: &mut PresentationMatchMut, strings: &Strings) {
    let Some(runtime) = matched.sim_runtime.home_runtime() else {
        return;
    };
    let sim = &runtime.simulation;
    let viewer = sim.session().current_house();
    let now = sim.session().tick();
    let houses: Vec<_> = sim
        .houses()
        .in_order()
        .filter(|house| active_house(sim, house))
        .map(|house| (house.name(), enemy(sim, viewer, house.name())))
        .collect();
    let assistant = &mut matched.match_presentation.yuri_assistant;
    let changed = assistant.refresh_enemies(sim, viewer);
    let catalog = crate::i18n::catalog_revision();
    let sample = (assistant.open || assistant.intel_open)
        && (changed
            || assistant.next_sample.is_none_or(|next| now >= next)
            || assistant.sample_language != catalog);
    let rows = sample.then(|| player_rows(matched, strings, sim, &runtime.resources.rules, viewer));
    matched.sim_runtime.sync_enemy_action_houses(&houses);
    let Some(rows) = rows else {
        return;
    };
    let assistant = &mut matched.match_presentation.yuri_assistant;
    assistant.next_sample = Some(now.saturating_add(SAMPLE_FRAMES));
    assistant.sample_language = catalog;
    if assistant.rows != rows {
        assistant.rows = rows;
        assistant.changed();
    }
}

fn active_house(
    sim: &crate::sim::world::Simulation,
    house: &crate::sim::house_state::HouseState,
) -> bool {
    !house.multiplay_passive()
        && !house.is_defeated()
        && !sim.session().is_observer_house(house.name())
}

fn enemy(
    sim: &crate::sim::world::Simulation,
    viewer: Option<InternedId>,
    house: InternedId,
) -> bool {
    viewer.is_none_or(|viewer| {
        !sim.house_alliances()
            .is_allied(sim.interner(), viewer, house)
    })
}

pub(super) fn capture_enemy_action_lines(
    at: &super::frame::Capture<'_>,
    selected: &HashSet<InternedId>,
) -> crate::util::lookup_hash::LookupMap<u64, super::target_lines::SelectedActionLine> {
    let sim = at.sim;
    sim.entities()
        .values()
        .filter(|entity| selected.contains(&entity.owner()))
        .filter_map(|entity| {
            let line =
                super::target_lines::enemy_action_line(entity, sim, at.rules(), at.cells.as_ref())?;
            Some((entity.stable_id(), line))
        })
        .collect()
}

fn player_rows(
    matched: &PresentationMatchMut,
    strings: &Strings,
    sim: &crate::sim::world::Simulation,
    rules: &crate::rules::ruleset::RuleSet,
    viewer: Option<InternedId>,
) -> Vec<PlayerRow> {
    let mut teams = HashMap::new();
    if let Some(launch) = matched
        .session
        .network_setup()
        .or_else(|| matched.startup.offline_launch())
    {
        for slot in crate::sim::scenario_bootstrap::normalized_launch_slots(launch) {
            if let (Some(id), LaunchTeam::Team(team)) =
                (sim.interner().get(&slot.owner_name), slot.team())
            {
                teams.insert(id, team);
            }
        }
    }
    let mut production = HashMap::<InternedId, Production>::new();
    // Collect each factory head and its FIFO in production order.
    for factory in sim.production().factories().iter_insertion_ordered() {
        let Some(house) = sim
            .houses()
            .get(&factory.owner())
            .filter(|house| active_house(sim, house))
        else {
            continue;
        };
        let entry = production.entry(house.name()).or_default();
        if let Some(object) = factory.object() {
            entry.add(object.type_id);
        }
        for item in factory.queue() {
            entry.add(item.type_id);
        }
    }
    let computer = strings.text("TXT_COMPUTER");
    let names = HouseUiSources::new(
        matched.match_presentation.house_color_map(),
        Some(rules),
        strings.table(),
        &computer,
    );
    let mut rows: Vec<_> = sim
        .houses()
        .in_order()
        .filter(|house| active_house(sim, house))
        .map(|house| {
            let id = house.name();
            let owner = sim.interner().resolve(id);
            let mut name = names.ui_name(sim, id, house.country(), |country| {
                country_display_name(Some(rules), strings.table(), sim, country)
            });
            if matches!(
                house.ui_name(),
                crate::sim::house_state::HouseUiName::Computer
            ) && let Some(number) = owner.strip_prefix("Computer")
                && !number.is_empty()
            {
                name.push(' ');
                name.push_str(number);
            }
            let (output, drain) =
                crate::sim::production::power_balance_for_owner(sim, rules, owner);
            let mut preview = String::new();
            if let Some(builds) = production.get(&id) {
                for &(ty, count) in &builds.current {
                    let id = sim.interner().resolve(ty);
                    let display = rules.object(id).map_or_else(
                        || id.to_owned(),
                        |ty| {
                            let display = crate::assets::csf_file::type_ui_name(
                                ty.ui_name.as_deref(),
                                names.csf,
                            );
                            if display.is_empty() {
                                ty.name.clone().unwrap_or_else(|| id.to_owned())
                            } else {
                                display
                            }
                        },
                    );
                    if !preview.is_empty() {
                        preview.push('\n');
                    }
                    preview.push_str(&display);
                    if count > 1 {
                        use std::fmt::Write;
                        let _ = write!(preview, "*{count}");
                    }
                }
            }
            PlayerRow {
                id,
                name,
                team: teams.get(&id).copied(),
                affiliation: {
                    if let Some(&team) = teams.get(&id) {
                        let letter = char::from(b'A'.saturating_add(team as u8)).to_string();
                        let letter = if team < 4 {
                            strings.label(&format!("LETTER_{letter}"), &letter)
                        } else {
                            letter
                        };
                        crate::i18n::tr("VERA:TeamGroup").replace("{letter}", &letter)
                    } else {
                        crate::i18n::tr("VERA:YuriNoTeam")
                    }
                },
                color: names.text_rgb(sim, id),
                credits: crate::sim::production::credits_for_owner(sim, owner),
                power: output.saturating_sub(drain),
                miners: house.tracking().resource_gatherers(),
                production: preview,
            }
        })
        .collect();
    // Own and allied Houses first, followed by the active starting teams.
    rows.sort_by_key(|row| {
        let relation = if Some(row.id) == viewer {
            0
        } else if !enemy(sim, viewer, row.id) {
            1
        } else {
            2
        };
        (relation, row.team.unwrap_or(u8::MAX))
    });
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropFaction {
    Side(SideIdx),
    Neutral,
}

impl DropFaction {
    fn countries(rules: &RuleSet) -> Vec<(SideIdx, CountryBuildMasks)> {
        rules
            .cooperative_country_candidates()
            .filter(|(country, _)| !rules.country_multiplay_passive(country))
            .filter_map(|(country, _)| {
                Some((
                    rules.country_side_index(country)?,
                    CountryBuildMasks::for_country(rules, country),
                ))
            })
            .collect()
    }

    fn tabs(rules: &RuleSet, countries: &[(SideIdx, CountryBuildMasks)]) -> Vec<Self> {
        rules
            .allocated_sides()
            .filter(|(side, _)| {
                countries
                    .iter()
                    .any(|(country_side, _)| country_side == side)
            })
            .map(|(side, _)| Self::Side(side))
            .chain([Self::Neutral])
            .collect()
    }

    fn includes(
        self,
        rules: &RuleSet,
        countries: &[(SideIdx, CountryBuildMasks)],
        unit: &ObjectType,
    ) -> bool {
        // Stock civilians and animals can list playable countries in Owner=.
        if unit.civilian || unit.is_rules_animal() || (unit.insignificant && unit.tech_level < 0) {
            return self == Self::Neutral;
        }

        let mut sides = countries
            .iter()
            .filter(|(_, country)| country.allows_type(unit, rules))
            .map(|(side, _)| *side);
        match self {
            Self::Side(side) => sides.any(|candidate| candidate == side),
            Self::Neutral => sides.next().is_none(),
        }
    }

    fn units(
        self,
        rules: &RuleSet,
        countries: &[(SideIdx, CountryBuildMasks)],
        category: ObjectCategory,
        strings: &Strings,
    ) -> Vec<DropUnit> {
        let mut entries: Vec<_> = rules
            .all_objects()
            .enumerate()
            .filter(|(_, ty)| ty.category == category && self.includes(rules, countries, ty))
            .map(|(index, ty)| {
                let unit = DropUnit {
                    index: index as u32,
                    id: ty.id.clone(),
                    name: ty
                        .ui_name
                        .as_ref()
                        .map_or_else(|| ty.id.clone(), |key| strings.label(key, &ty.id)),
                };
                (ty.tech_level, unit)
            })
            .collect();
        entries.sort_by(|(level_a, a), (level_b, b)| {
            (level_a, &a.name, &a.id).cmp(&(level_b, &b.name, &b.id))
        });
        entries.into_iter().map(|(_, unit)| unit).collect()
    }

    fn label(self, rules: &RuleSet) -> String {
        let Self::Side(side) = self else {
            return crate::i18n::tr("VERA:YuriDropNeutral");
        };
        let name = rules.side_name(side).unwrap_or_default();
        let key = match name.to_ascii_lowercase().as_str() {
            "gdi" | "allied" | "allies" => "VERA:YuriDropAllied",
            "nod" | "soviet" | "soviets" => "VERA:YuriDropSoviet",
            "thirdside" | "yuri" | "yuricountry" => "VERA:YuriDropYuri",
            _ => return name.to_owned(),
        };
        crate::i18n::tr(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DropTabs {
    start: usize,
    count: usize,
}

impl DropTabs {
    fn new(selected: usize, count: usize) -> Self {
        Self {
            start: selected / DROP_FACTION_COLUMNS * DROP_FACTION_COLUMNS,
            count,
        }
    }

    fn visible(self) -> std::ops::Range<usize> {
        self.start..(self.start + DROP_FACTION_COLUMNS).min(self.count)
    }

    fn next(self, forward: bool) -> Option<usize> {
        if forward {
            let next = self.start + DROP_FACTION_COLUMNS;
            (next < self.count).then_some(next)
        } else {
            self.start.checked_sub(DROP_FACTION_COLUMNS)
        }
    }
}

struct DropUnit {
    index: u32,
    id: String,
    name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DropOwner {
    #[default]
    Player,
    Neutral,
    House(InternedId),
}

impl DropOwner {
    fn name(self, rows: &[PlayerRow]) -> String {
        match self {
            Self::Player => crate::i18n::tr("VERA:YuriDropSelf"),
            Self::Neutral => crate::i18n::tr("VERA:YuriDropNeutral"),
            Self::House(house) => rows.iter().find(|row| row.id == house).map_or_else(
                || crate::i18n::tr("VERA:YuriDropOwnerUnavailable"),
                |row| row.name.clone(),
            ),
        }
    }

    fn house(self, sim: &Simulation, rules: &RuleSet, player: InternedId) -> Option<InternedId> {
        let owner = match self {
            Self::Player => player,
            Self::Neutral => sim.battlefield_airdrop_neutral(rules)?,
            Self::House(house) => house,
        };
        sim.battlefield_airdrop_recipient_allowed(owner, rules)
            .then_some(owner)
    }
}

struct DropChoice {
    index: u32,
    name: String,
    faction: usize,
    category: ObjectCategory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DropOwners {
    player: InternedId,
    neutral: bool,
}

impl DropOwners {
    fn choices(self, rows: &[PlayerRow]) -> impl Iterator<Item = DropOwner> + '_ {
        std::iter::once(DropOwner::Player)
            .chain(self.neutral.then_some(DropOwner::Neutral))
            .chain(
                rows.iter()
                    .filter(move |row| row.id != self.player)
                    .map(|row| DropOwner::House(row.id)),
            )
    }
}

struct DropPicker {
    factions: Vec<DropFaction>,
    category: ObjectCategory,
    units: Vec<DropUnit>,
    unit_scroll: f32,
    owner: DropOwner,
    owners: DropOwners,
    owner_scroll: Option<f32>,
    armed: bool,
}

impl DropPicker {
    fn layout(&self, faction: usize, rows: &[PlayerRow]) -> DropList {
        let (owners, scroll) = if let Some(offset) = self.owner_scroll {
            (
                Some(self.owners),
                ScrollRows::new(self.owners.choices(rows).count(), offset),
            )
        } else {
            (None, ScrollRows::new(self.units.len(), self.unit_scroll))
        };
        DropList {
            tabs: DropTabs::new(faction, self.factions.len()),
            owners,
            scroll,
            armed: self.armed,
        }
    }

    fn scroll_offset(&mut self) -> &mut f32 {
        self.owner_scroll.as_mut().unwrap_or(&mut self.unit_scroll)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dropdown {
    Markers,
    Psychic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Background,
    IntelCard,
    Open,
    Shroud,
    Intel,
    ForceOrders,
    BorrowUnits,
    Protection,
    ProtectionOption(ProtectionEffect),
    ReturnAll,
    UnlimitedSupers,
    AirStrikes,
    StrikeMenu,
    StrikeChoice(usize),
    OpenDropPicker,
    CloseDropPicker,
    CancelDrop,
    DropFaction(usize),
    DropFactionPage(bool),
    DropCategory(ObjectCategory),
    DropOwnerMenu,
    DropOwner(DropOwner),
    DropScroll,
    DropUnit(usize),
    Dropdown(Dropdown),
    Switch(Dropdown),
    House(Dropdown, InternedId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActionState {
    force_orders: bool,
    borrow_units: bool,
    protection: PlayerProtection,
    unlimited_supers: bool,
    air_strikes: bool,
    strike_aircraft: Option<u32>,
    borrowed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScrollRows {
    total: usize,
    first: usize,
}

impl ScrollRows {
    fn new(total: usize, offset: f32) -> Self {
        Self {
            total,
            first: (offset.round() as usize).min(total.saturating_sub(DROP_VISIBLE_ROWS)),
        }
    }

    fn max_offset(self) -> usize {
        self.total.saturating_sub(DROP_VISIBLE_ROWS)
    }

    fn visible(self) -> std::ops::Range<usize> {
        self.first..(self.first + DROP_VISIBLE_ROWS).min(self.total)
    }

    fn thumb(self) -> Option<[i32; 4]> {
        let max = self.max_offset();
        if max == 0 {
            return None;
        }
        let [x, y, w, h] = drop_track();
        let height = (h as usize * DROP_VISIBLE_ROWS / self.total).max(14) as i32;
        let offset = (h - height) as usize * self.first / max;
        Some([x + 2, y + offset as i32, w - 4, height])
    }

    fn dragged_offset(self, y: i32, grab: i32) -> Option<f32> {
        let [_, _, _, height] = self.thumb()?;
        let [_, top, _, track_height] = drop_track();
        let travel = track_height - height;
        let relative = (y - top - grab).clamp(0, travel);
        Some(self.max_offset() as f32 * relative as f32 / travel as f32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DropList {
    tabs: DropTabs,
    owners: Option<DropOwners>,
    scroll: ScrollRows,
    armed: bool,
}

#[derive(Clone, Copy)]
enum Submenu {
    PlayerFilter(Dropdown),
    Drop(DropList),
    Strike { total: usize, offset: usize },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    origin: [f32; 2],
    scale: f32,
    open: bool,
    intel: bool,
    intel_offset: usize,
    strip_width: i32,
    strip_height: i32,
    card_heights: [i32; STRIP_PLAYERS],
    actions: Option<ActionState>,
    drop_list: Option<DropList>,
    dropdown: Option<Dropdown>,
    dropdown_offset: usize,
    dropdown_count: usize,
    strike_menu: Option<StrikeRows>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StrikeRows {
    total: usize,
    first: usize,
    count: usize,
}

impl Layout {
    fn new(
        tactical: [u32; 4],
        density: f32,
        open: bool,
        count: usize,
        intel_offset: Option<usize>,
        actions: Option<ActionState>,
        submenu: Option<Submenu>,
    ) -> Option<Self> {
        let dropdown = match submenu {
            Some(Submenu::PlayerFilter(filter)) if open => Some(filter),
            _ => None,
        };
        let drop_list = match submenu {
            Some(Submenu::Drop(list)) if open && actions.is_some() => Some(list),
            _ => None,
        };
        let strike_menu = match submenu {
            Some(Submenu::Strike { total, offset }) if open && actions.is_some() => {
                Some(StrikeRows {
                    total,
                    first: offset,
                    count: 1,
                })
            }
            _ => None,
        };
        let [x, y, w, h] = tactical;
        let available_height = h.saturating_sub(16) as f32;
        let menu_height = match (open, actions) {
            (false, _) => TITLE,
            (true, Some(_)) if drop_list.is_some() => DROP_HEIGHT,
            (true, Some(actions)) => ACTION_HEIGHT + loan_height(actions),
            (true, None) => DISPLAY_HEIGHT,
        };
        let filter_space = if open && dropdown.is_some() && count > 0 {
            HOUSE_ROW
        } else {
            0
        };
        let strip_height = if intel_offset.is_some() {
            STRIP_HEIGHT
        } else {
            0
        };
        let scale = density
            .min(w.saturating_sub(16) as f32 / WIDTH as f32)
            .min(available_height / (strip_height + menu_height + filter_space + 4) as f32);
        if scale < 0.5 {
            return None;
        }
        Some(Self {
            origin: [x as f32 + 8.0, y as f32 + 8.0 + strip_height as f32 * scale],
            scale,
            open,
            intel: intel_offset.is_some(),
            intel_offset: intel_offset
                .unwrap_or(0)
                .min(count.saturating_sub(STRIP_PLAYERS)),
            strip_width: (w.saturating_sub(16) as f32 / scale) as i32,
            strip_height: STRIP_HEIGHT,
            card_heights: [0; STRIP_PLAYERS],
            actions,
            drop_list,
            dropdown,
            dropdown_offset: 0,
            dropdown_count: 0,
            strike_menu,
        })
    }

    fn base_menu_height(self) -> i32 {
        self.actions.map_or(DISPLAY_HEIGHT, |actions| {
            ACTION_HEIGHT + loan_height(actions)
        })
    }

    fn filters_height(self) -> i32 {
        self.dropdown_count as i32 * HOUSE_ROW
    }

    fn fit_house_rows(&mut self, viewport_bottom: u32, rows: usize, offset: usize) {
        if !self.open || self.drop_list.is_some() || self.dropdown.is_none() {
            return;
        }
        let available = ((viewport_bottom as f32 - 8.0 - self.origin[1]) / self.scale) as i32
            - self.base_menu_height();
        self.dropdown_count = ((available.max(0) / HOUSE_ROW) as usize).min(8).min(rows);
        self.dropdown_offset = offset.min(rows.saturating_sub(self.dropdown_count));
    }

    fn fit_strike_rows(&mut self, viewport_bottom: u32) {
        let available = ((viewport_bottom as f32 - 8.0 - self.origin[1]) / self.scale) as i32
            - self.base_menu_height();
        if let Some(menu) = &mut self.strike_menu {
            // The first option takes the place of the drop button while open.
            menu.count = (1 + (available.max(0) / STRIKE_ROW) as usize)
                .min(STRIKE_VISIBLE_ROWS)
                .min(menu.total);
            menu.first = menu.first.min(menu.total.saturating_sub(menu.count));
        }
    }

    fn menu_height(self) -> i32 {
        let strike_height = self
            .strike_menu
            .map_or(0, |menu| menu.count.saturating_sub(1) as i32 * STRIKE_ROW);
        self.base_menu_height() + self.filters_height() + strike_height
    }

    fn actions_y(self) -> i32 {
        ACTION_ROW + self.filters_height()
    }

    fn protection_y(self, actions: ActionState) -> i32 {
        self.actions_y() + ROW + loan_height(actions)
    }

    fn air_strikes_y(self, actions: ActionState) -> i32 {
        self.protection_y(actions) + (1 + PROTECTION_ROWS) * ROW + PROTECTION_DIVIDER_SPACE
    }

    fn strike_selector(self, actions: ActionState) -> [i32; 4] {
        wide_control(self.air_strikes_y(actions) + ROW)
    }

    fn strike_option(self, row: usize) -> [i32; 4] {
        let [x, y, w, _] = self.air_drop();
        [x, y + row as i32 * STRIKE_ROW, w, STRIKE_ROW]
    }

    fn air_drop(self) -> [i32; 4] {
        [
            PAD,
            self.base_menu_height() + self.filters_height() - 33,
            WIDTH - 2 * PAD,
            25,
        ]
    }

    fn raster(self) -> TextRaster {
        TextRaster {
            scale: self.scale,
            origin: self.origin,
            camera: [0.0; 2],
        }
    }

    fn local_point(self, point: [f32; 2]) -> [i32; 2] {
        [0, 1].map(|axis| ((point[axis] - self.origin[axis]) / self.scale).floor() as i32)
    }

    fn hit(self, point: [f32; 2], rows: &[PlayerRow]) -> Option<Control> {
        let [x, y] = self.local_point(point);
        let point = [x, y];
        if self.intel && x >= 0 && x < self.strip_width && (-self.strip_height..0).contains(&y) {
            let width = (self.strip_width / STRIP_PLAYERS as i32).max(1);
            let index = (x / width) as usize;
            if index >= STRIP_PLAYERS || y >= -self.strip_height + self.card_heights[index] {
                return None;
            }
            return Some(Control::IntelCard);
        }
        if !self.open {
            return inside([0, 0, COLLAPSED_WIDTH, TITLE], point).then_some(Control::Open);
        }
        if let Some(drop) = self.drop_list {
            return drop_hit(drop, point, rows);
        }
        if !inside([0, 0, WIDTH, self.menu_height()], point) {
            return None;
        }
        if y < TITLE {
            return Some(Control::Open);
        }
        for (row, left, dropdown) in DISPLAY_CONTROLS {
            if inside(column(LEFT, row), point) {
                return Some(left);
            }
            if inside(column(RIGHT, row), point) {
                return Some(if inside(filter_button(row), point) {
                    Control::Dropdown(dropdown)
                } else {
                    Control::Switch(dropdown)
                });
            }
        }
        if let Some(dropdown) = self.dropdown
            && inside([RIGHT, FILTER_TOP, COLUMN, self.filters_height()], point)
        {
            let index = self.dropdown_offset + ((y - FILTER_TOP) / HOUSE_ROW) as usize;
            return rows.get(index).map(|row| Control::House(dropdown, row.id));
        }
        if let Some(actions) = self.actions {
            let y = self.actions_y();
            let protection_y = self.protection_y(actions);
            let air_strikes_y = self.air_strikes_y(actions);
            for (bounds, control) in [
                (column(LEFT, y), Control::ForceOrders),
                (column(RIGHT, y), Control::BorrowUnits),
                (wide_control(protection_y), Control::Protection),
                (column(LEFT, air_strikes_y), Control::AirStrikes),
                (column(RIGHT, air_strikes_y), Control::UnlimitedSupers),
            ] {
                if inside(bounds, point) {
                    return Some(control);
                }
            }
            if actions.borrowed > 0 && inside(column(RIGHT, y + ROW), point) {
                return Some(Control::ReturnAll);
            }
            for (index, (mode, _)) in PROTECTION_OPTIONS.into_iter().enumerate() {
                if inside(protection_option(protection_y, index), point) {
                    return Some(Control::ProtectionOption(mode));
                }
            }
            if inside(self.strike_selector(actions), point) {
                return Some(Control::StrikeMenu);
            }
            if let Some(menu) = self.strike_menu {
                for row in 0..menu.count {
                    if inside(self.strike_option(row), point) {
                        return Some(Control::StrikeChoice(menu.first + row));
                    }
                }
            } else if inside(self.air_drop(), point) {
                return Some(Control::OpenDropPicker);
            }
        }
        Some(Control::Background)
    }
}

const DISPLAY_CONTROLS: [(i32, Control, Dropdown); 2] = [
    (DISPLAY_ROW, Control::Shroud, Dropdown::Markers),
    (DISPLAY_ROW + ROW, Control::Intel, Dropdown::Psychic),
];

fn inside([x, y, w, h]: [i32; 4], point: [i32; 2]) -> bool {
    (x..x + w).contains(&point[0]) && (y..y + h).contains(&point[1])
}

fn column(x: i32, y: i32) -> [i32; 4] {
    [x, y, COLUMN, CONTROL_HEIGHT]
}

fn wide_control(y: i32) -> [i32; 4] {
    [PAD, y, WIDTH - 2 * PAD, CONTROL_HEIGHT]
}

fn loan_height(actions: ActionState) -> i32 {
    if actions.borrowed > 0 { ROW } else { 0 }
}

fn filter_button(y: i32) -> [i32; 4] {
    [
        RIGHT + COLUMN - FILTER_WIDTH,
        y,
        FILTER_WIDTH,
        CONTROL_HEIGHT,
    ]
}

fn protection_option(y: i32, index: usize) -> [i32; 4] {
    let column = index % PROTECTION_COLUMNS;
    let row = index / PROTECTION_COLUMNS;
    let gap = RIGHT - LEFT - COLUMN;
    let width = 96;
    let x = PAD + column as i32 * (width + gap);
    // The last column has room for the full Superweapon Immunity label.
    let width = if column + 1 == PROTECTION_COLUMNS {
        WIDTH - PAD - x
    } else {
        width
    };
    [x, y + (row as i32 + 1) * ROW, width, CONTROL_HEIGHT]
}

fn drop_tab(y: i32, width: i32, index: usize) -> [i32; 4] {
    [PAD + index as i32 * width, y, width - 2, CONTROL_HEIGHT]
}

fn drop_row(index: usize) -> [i32; 4] {
    let y = DROP_LIST_TOP + index as i32 * DROP_LIST_ROW;
    [PAD, y, DROP_LIST_WIDTH, DROP_LIST_ROW - 1]
}

fn drop_track() -> [i32; 4] {
    [
        PAD + DROP_LIST_WIDTH + 4,
        DROP_LIST_TOP,
        11,
        DROP_VISIBLE_ROWS as i32 * DROP_LIST_ROW - 1,
    ]
}

fn drop_owner_button() -> [i32; 4] {
    [PAD, DROP_OWNER_Y, WIDTH - 2 * PAD, CONTROL_HEIGHT]
}

fn drop_cancel_button() -> [i32; 4] {
    [
        WIDTH - PAD - DROP_CANCEL_WIDTH,
        DROP_FOOTER_Y,
        DROP_CANCEL_WIDTH,
        CONTROL_HEIGHT,
    ]
}

fn faction_page(forward: bool) -> [i32; 4] {
    [WIDTH - PAD - if forward { 24 } else { 52 }, 4, 24, 24]
}

fn drop_hit(drop: DropList, point: [i32; 2], rows: &[PlayerRow]) -> Option<Control> {
    if !inside([0, 0, WIDTH, DROP_HEIGHT], point) {
        return None;
    }
    if inside([0, 0, 36, TITLE], point) {
        return Some(Control::CloseDropPicker);
    }
    if inside(drop_owner_button(), point) {
        return Some(Control::DropOwnerMenu);
    }
    if drop.armed && inside(drop_cancel_button(), point) {
        return Some(Control::CancelDrop);
    }
    for forward in [false, true] {
        if drop.tabs.next(forward).is_some() && inside(faction_page(forward), point) {
            return Some(Control::DropFactionPage(forward));
        }
    }
    for (column, index) in drop.tabs.visible().enumerate() {
        if inside(drop_tab(DROP_FACTION_Y, DROP_FACTION_WIDTH, column), point) {
            return Some(Control::DropFaction(index));
        }
    }
    for (index, (category, _)) in DROP_CATEGORIES.into_iter().enumerate() {
        if inside(drop_tab(DROP_CATEGORY_Y, DROP_CATEGORY_WIDTH, index), point) {
            return Some(Control::DropCategory(category));
        }
    }
    if drop.scroll.max_offset() > 0 && inside(drop_track(), point) {
        return Some(Control::DropScroll);
    }
    for (row, index) in drop.scroll.visible().enumerate() {
        if inside(drop_row(row), point) {
            return if let Some(owners) = drop.owners {
                owners.choices(rows).nth(index).map(Control::DropOwner)
            } else {
                Some(Control::DropUnit(index))
            };
        }
    }
    Some(Control::Background)
}

fn assist_player<'a>(matched: &MatchState<'a>) -> Option<(&'a Simulation, i8, InternedId)> {
    if matched.match_diagnostics.is_replay_playback() {
        return None;
    }
    let sim = &matched.sim_runtime.runtime()?.simulation;
    let (source, house) = sim.local_battlefield_assist_source()?;
    Some((sim, source, house))
}

fn action_state(matched: &MatchState) -> Option<ActionState> {
    let (sim, source, house) = assist_player(matched)?;
    Some(ActionState {
        force_orders: sim.battlefield_assist_force(source),
        borrow_units: sim.battlefield_assist_borrow(source),
        borrowed: sim.battlefield_assist_loan_count(house),
        protection: sim.battlefield_assist_protection(house),
        unlimited_supers: sim.battlefield_unlimited_supers(house),
        air_strikes: sim.battlefield_strikes_enabled(),
        strike_aircraft: sim.battlefield_strike_aircraft(),
    })
}

fn layout(state: &AppState) -> Option<(Layout, ScissorRect)> {
    layout_for(
        &state.platform,
        &state.renderer,
        &state.frontend.screen,
        &state.match_state.as_view(),
        &state.settings,
    )
}

fn layout_for(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    settings: &RetailOptionsProfile,
) -> Option<(Layout, ScissorRect)> {
    let presentation = &matched.match_presentation;
    if matched.paused()
        || matched.is_input_locked()
        || crate::app::input::layout_edit::active(presentation)
        || !super::yuri_shroud::available_for(platform, screen, matched)
    {
        return None;
    }
    let (x, y, w, h) = crate::app::input::camera::tactical_viewport_px(
        platform,
        renderer,
        screen,
        presentation.sidebar_layout_spec(),
        settings,
    );
    let raster =
        window_ui::dialog_raster(renderer, screen, &matched.input).unwrap_or(TextRaster::NATIVE);
    let clip = ScissorRect::of(
        TextRect {
            x: x as i32,
            y: y as i32,
            w,
            h,
        },
        raster,
    );
    let assistant = &presentation.yuri_assistant;
    let density = platform.window.scale_factor() as f32;
    Layout::new(
        [clip.x, clip.y, clip.w, clip.h],
        (density * 0.85).clamp(0.75, 1.7),
        assistant.open,
        assistant.rows.len(),
        assistant.intel_open.then_some(assistant.intel_offset),
        action_state(matched),
        assistant
            .drop_picker
            .as_ref()
            .map(|picker| Submenu::Drop(picker.layout(assistant.drop_faction, &assistant.rows)))
            .or_else(|| assistant.dropdown.map(Submenu::PlayerFilter))
            .or_else(|| {
                (!assistant.strike_choices.is_empty()).then_some(Submenu::Strike {
                    total: assistant.strike_choices.len(),
                    offset: assistant.strike_offset,
                })
            }),
    )
    .map(|mut layout| {
        if layout.intel {
            let font = &renderer.bit_font;
            let width = (layout.strip_width / STRIP_PLAYERS as i32).max(1);
            let max_height = ((clip.h as f32 - 16.0) / layout.scale) as i32
                - if !layout.open {
                    TITLE
                } else if layout.drop_list.is_some() {
                    DROP_HEIGHT
                } else {
                    layout.base_menu_height()
                        + if layout.dropdown.is_some() {
                            HOUSE_ROW
                        } else {
                            0
                        }
                };
            let max_height = max_height.max(40);
            let mut height = 0;
            for (index, row) in assistant
                .rows
                .iter()
                .skip(layout.intel_offset)
                .take(STRIP_PLAYERS)
                .enumerate()
            {
                let card = card_height(font, row, width).min(max_height);
                layout.card_heights[index] = card;
                height = height.max(card);
            }
            layout.strip_height = height.max(1);
            layout.origin[1] += (layout.strip_height - STRIP_HEIGHT) as f32 * layout.scale;
        }
        layout.fit_house_rows(
            clip.y + clip.h,
            assistant.rows.len(),
            assistant.dropdown_offset,
        );
        layout.fit_strike_rows(clip.y + clip.h);
        (layout, clip)
    })
}

pub fn marker_text_scale(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    settings: &RetailOptionsProfile,
) -> f32 {
    layout_for(platform, renderer, screen, matched, settings)
        .map_or(STRIP_TEXT_SCALE, |(layout, _)| {
            layout.scale * STRIP_TEXT_SCALE
        })
}

fn cursor(state: &AppState) -> [f32; 2] {
    let input = &state.match_state.input;
    window_ui::dialog_raster(&state.renderer, &state.frontend.screen, input)
        .unwrap_or(TextRaster::NATIVE)
        .point([input.cursor_x(), input.cursor_y()])
}

pub fn pointer(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    let index = match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        _ => return false,
    };
    let position = cursor(state);
    let layout = layout(state).map(|(layout, _)| layout);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    // The tactical router owns right presses and releases on the map,
    // including its drag anchor while an air drop is armed.
    let hit = layout.and_then(|layout| layout.hit(position, &assistant.rows));
    if pressed {
        assistant.pointer[index] = hit;
        if button == MouseButton::Left
            && hit == Some(Control::DropScroll)
            && let Some(layout) = layout
            && let Some(scroll) = layout.drop_list.map(|list| list.scroll)
            && let Some([_, top, _, height]) = scroll.thumb()
        {
            let y = layout.local_point(position)[1];
            if (top..top + height).contains(&y) {
                assistant.drop_scroll_grab = Some(y - top);
            } else {
                let grab = height / 2;
                assistant.drop_scroll_grab = Some(grab);
                if let Some(offset) = scroll.dragged_offset(y, grab) {
                    set_drop_scroll(state, offset);
                }
            }
        }
        return hit.is_some();
    }
    if button == MouseButton::Left {
        assistant.drop_scroll_grab = None;
    }
    let Some(down) = assistant.pointer[index].take() else {
        return false;
    };
    if button == MouseButton::Left && hit == Some(down) {
        activate(state, down);
    }
    true
}

pub fn pointer_moved(state: &mut AppState) -> bool {
    let Some(grab) = state
        .match_state
        .match_presentation
        .yuri_assistant
        .drop_scroll_grab
    else {
        return false;
    };
    if let Some((layout, _)) = layout(state)
        && let Some(list) = layout.drop_list
        && let Some(offset) = list
            .scroll
            .dragged_offset(layout.local_point(cursor(state))[1], grab)
    {
        set_drop_scroll(state, offset);
        return true;
    }
    state
        .match_state
        .match_presentation
        .yuri_assistant
        .drop_scroll_grab = None;
    false
}

fn set_drop_scroll(state: &mut AppState, offset: f32) {
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    if let Some(picker) = assistant.drop_picker.as_mut() {
        let current = picker.scroll_offset();
        if *current != offset {
            *current = offset;
            state.platform.window.request_redraw();
        }
    }
}

pub fn wheel(state: &mut AppState, lines: f32) -> bool {
    let Some((layout, _)) = layout(state) else {
        return false;
    };
    let position = cursor(state);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    let hit = layout.hit(position, &assistant.rows);
    if let Some(list) = layout.drop_list
        && hit.is_some_and(|hit| hit != Control::IntelCard)
    {
        if lines.is_finite()
            && let Some(picker) = assistant.drop_picker.as_mut()
        {
            let max = list.scroll.max_offset() as f32;
            let offset = (picker.scroll_offset().min(max) - lines).clamp(0.0, max);
            set_drop_scroll(state, offset);
        }
        return true;
    }
    if let Some(menu) = layout.strike_menu
        && matches!(hit, Some(Control::StrikeChoice(_) | Control::StrikeMenu))
    {
        assistant.strike_offset = if lines > 0.0 {
            menu.first.saturating_sub(1)
        } else if lines < 0.0 {
            (menu.first + 1).min(menu.total - menu.count)
        } else {
            menu.first
        };
        state.platform.window.request_redraw();
        return true;
    }
    if matches!(hit, Some(Control::House(..))) {
        let max = assistant.rows.len().saturating_sub(layout.dropdown_count);
        assistant.dropdown_offset = if lines > 0.0 {
            layout.dropdown_offset.saturating_sub(1)
        } else if lines < 0.0 {
            (layout.dropdown_offset + 1).min(max)
        } else {
            layout.dropdown_offset
        };
        assistant.changed();
        state.platform.window.request_redraw();
        return true;
    }
    if hit == Some(Control::IntelCard) {
        let max = assistant.rows.len().saturating_sub(STRIP_PLAYERS);
        let next = if lines > 0.0 {
            assistant.intel_offset.saturating_sub(1)
        } else if lines < 0.0 {
            (assistant.intel_offset + 1).min(max)
        } else {
            assistant.intel_offset
        };
        if next != assistant.intel_offset {
            assistant.intel_offset = next;
            assistant.changed();
            state.platform.window.request_redraw();
        }
        return true;
    }
    false
}

pub fn toggle_panel(state: &mut AppState) -> bool {
    if layout(state).is_none() {
        return false;
    }
    activate(state, Control::Open);
    true
}

pub fn cancel_pointer(matched: &mut PresentationMatchMut) {
    let assistant = &mut matched.match_presentation.yuri_assistant;
    assistant.pointer = [None; 3];
    assistant.drop_pressed = false;
    assistant.drop_scroll_grab = None;
}

pub fn assist_key(state: &mut AppState, key: KeyCode, repeat: bool) -> bool {
    let strike = key == KeyCode::KeyJ;
    if !matches!(key, KeyCode::KeyL | KeyCode::KeyK | KeyCode::KeyJ) {
        return false;
    }
    if !assist_player(&state.match_state.as_view()).is_some_and(|(sim, source, _)| {
        if strike {
            sim.battlefield_strikes_enabled()
        } else {
            sim.battlefield_assist_borrow(source)
        }
    }) {
        return false;
    }
    if !repeat
        && state
            .match_state
            .sim_runtime
            .write_sim(SimWrite::Command)
            .is_some()
    {
        let rules = crate::app::shell_rules::active_rules(
            state.frontend.rules_source,
            state.shell_rules,
            state.match_state.sim_runtime.rules(),
        );
        let selected = selected_in_order(
            state.match_state.input,
            state.match_state.sim_runtime,
            rules,
        );
        if let Some((sim, _, house)) = assist_player(&state.match_state.as_view()) {
            let actions = if strike {
                rules.map_or_else(Vec::new, |rules| {
                    sim.battlefield_strike_actions(selected, rules)
                })
            } else {
                sim.battlefield_assist_loan_actions(house, key == KeyCode::KeyK, selected)
            };
            if !actions.is_empty() {
                queue_battlefield_assist(state, actions);
            }
        }
    }
    true
}

pub fn drop_is_armed(matched: &MatchState) -> bool {
    matched
        .match_presentation
        .yuri_assistant
        .armed_drop()
        .is_some()
        && assist_player(matched).is_some()
}

pub fn drop_pointer(
    state: &mut AppState,
    button: MouseButton,
    pressed: bool,
    minimap: bool,
) -> bool {
    if button != MouseButton::Left {
        return false;
    }
    let armed = drop_is_armed(&state.match_state.as_view());
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    if pressed {
        assistant.drop_pressed = armed;
        return armed;
    }
    if !std::mem::take(&mut assistant.drop_pressed) {
        return false;
    }
    let Some((unit, owner)) = assistant
        .armed_drop()
        .filter(|_| armed)
        .map(|(drop, owner)| (drop.index, owner))
    else {
        return true;
    };
    if layout(state).is_some_and(|(layout, _)| {
        layout
            .hit(
                cursor(state),
                &state.match_state.match_presentation.yuri_assistant.rows,
            )
            .is_some()
    }) {
        return true;
    }
    let matched = &state.match_state.as_view();
    let Some((sim, _, player)) = assist_player(matched) else {
        return true;
    };
    let Some(runtime) = matched.sim_runtime.runtime() else {
        return true;
    };
    let Some(owner) = owner.house(sim, &runtime.resources.rules, player) else {
        return true;
    };
    let cell = if minimap {
        crate::app::presentation::sidebar_render::minimap_input_target(
            &state.platform,
            &state.renderer,
            state.frontend.screen,
            matched.sim_runtime,
            matched.input,
            matched.match_presentation,
            matched
                .sim_runtime
                .runtime()
                .map(|runtime| &runtime.resources.rules),
            &state.settings,
        )
        .map(|target| target.cell)
    } else {
        Some(crate::app::input::camera::screen_point_to_world_cell(
            matched.input,
            matched.sim_runtime,
            matched.input.cursor_x(),
            matched.input.cursor_y(),
        ))
    };
    if let Some(cell) = cell.filter(|&cell| sim.battlefield_airdrop_contains(cell)) {
        let action = if owner == player {
            BattlefieldAssistAction::AirDrop { unit, cell }
        } else if let Some(recipient) = sim
            .houses()
            .index_of(owner)
            .and_then(|index| u32::try_from(index).ok())
        {
            BattlefieldAssistAction::AirDropFor {
                unit,
                cell,
                recipient,
            }
        } else {
            return true;
        };
        queue_battlefield_assist(state, [action]);
    }
    true
}

fn open_drop_picker(state: &mut AppState, faction_index: usize, category: ObjectCategory) {
    let Some((sim, _, player)) = assist_player(&state.match_state.as_view()) else {
        return;
    };
    let Some(runtime) = state.match_state.sim_runtime.runtime() else {
        return;
    };
    let rules = &runtime.resources.rules;
    let owners = DropOwners {
        player,
        neutral: sim.battlefield_airdrop_neutral(rules).is_some(),
    };
    let countries = DropFaction::countries(rules);
    let factions = DropFaction::tabs(rules, &countries);
    let faction_index = faction_index.min(factions.len() - 1);
    let units = factions[faction_index].units(rules, &countries, category, &state.strings);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    assistant.install_drop_picker(
        faction_index,
        DropPicker {
            factions,
            category,
            units,
            unit_scroll: 0.0,
            owner: DropOwner::Player,
            owners,
            owner_scroll: None,
            armed: false,
        },
    );
}

fn activate(state: &mut AppState, control: Control) {
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    match control {
        Control::Background | Control::IntelCard | Control::DropScroll => return,
        Control::Open => {
            assistant.set_open(!assistant.open);
            capture(state);
        }
        Control::Shroud => {
            super::yuri_shroud::toggle(state);
        }
        Control::Intel => {
            assistant.intel_open = !assistant.intel_open;
            assistant.next_sample = None;
            assistant.changed();
            capture(state);
        }
        Control::OpenDropPicker => {
            let (faction, category) = assistant.drop_picker_entry();
            open_drop_picker(state, faction, category);
        }
        Control::DropFaction(faction) => {
            let category = assistant
                .drop_picker
                .as_ref()
                .map_or(ObjectCategory::Infantry, |picker| picker.category);
            open_drop_picker(state, faction, category);
        }
        Control::DropFactionPage(forward) => {
            if let Some(picker) = assistant.drop_picker.as_ref()
                && let Some(faction) =
                    DropTabs::new(assistant.drop_faction, picker.factions.len()).next(forward)
            {
                let category = picker.category;
                open_drop_picker(state, faction, category);
            }
        }
        Control::DropCategory(category) => {
            let faction = assistant.drop_faction;
            open_drop_picker(state, faction, category);
        }
        Control::CloseDropPicker => assistant.close_drop_picker(),
        Control::CancelDrop => assistant.cancel_drop_targeting(),
        Control::DropOwnerMenu => {
            if let Some(picker) = assistant.drop_picker.as_mut() {
                picker.owner_scroll = if picker.owner_scroll.is_some() {
                    None
                } else {
                    Some(0.0)
                };
            }
        }
        Control::DropOwner(owner) => {
            if let Some(picker) = assistant.drop_picker.as_mut() {
                picker.owner = owner;
                picker.owner_scroll = None;
                assistant.changed();
            }
        }
        Control::DropUnit(index) => assistant.select_drop_unit(index),
        Control::StrikeMenu => {
            if assistant.strike_choices.is_empty() {
                let Some(runtime) = state.match_state.sim_runtime.runtime() else {
                    return;
                };
                assistant.dropdown = None;
                assistant.strike_choices = std::iter::once(None)
                    .chain(
                        Simulation::battlefield_strike_choices(&runtime.resources.rules)
                            .map(|(index, _)| Some(index)),
                    )
                    .collect();
                let selected = runtime.simulation.battlefield_strike_aircraft();
                assistant.strike_offset = assistant
                    .strike_choices
                    .iter()
                    .position(|&choice| choice == selected)
                    .unwrap_or(0);
            } else {
                assistant.strike_choices.clear();
            }
        }
        Control::StrikeChoice(row) => {
            let Some(&aircraft) = assistant.strike_choices.get(row) else {
                return;
            };
            assistant.strike_choices.clear();
            queue_battlefield_assist(
                state,
                [BattlefieldAssistAction::SetStrikeAircraft(aircraft)],
            );
        }
        Control::ForceOrders
        | Control::UnlimitedSupers
        | Control::AirStrikes
        | Control::BorrowUnits
        | Control::ReturnAll
        | Control::Protection
        | Control::ProtectionOption(_) => {
            if let Some(actions) = action_state(&state.match_state.as_view()) {
                let action = match control {
                    Control::ForceOrders => {
                        BattlefieldAssistAction::SetForce(!actions.force_orders)
                    }
                    Control::BorrowUnits => {
                        BattlefieldAssistAction::SetBorrow(!actions.borrow_units)
                    }
                    Control::AirStrikes => {
                        BattlefieldAssistAction::SetMigStrikes(!actions.air_strikes)
                    }
                    Control::UnlimitedSupers => {
                        BattlefieldAssistAction::SetUnlimitedSupers(!actions.unlimited_supers)
                    }
                    Control::Protection => {
                        BattlefieldAssistAction::SetProtectionEnabled(!actions.protection.enabled)
                    }
                    Control::ProtectionOption(effect) => {
                        BattlefieldAssistAction::SetProtectionEffect {
                            effect,
                            enabled: !actions.protection.effects.contains(effect),
                        }
                    }
                    Control::ReturnAll if actions.borrowed > 0 => {
                        BattlefieldAssistAction::ReturnAll
                    }
                    _ => return,
                };
                queue_battlefield_assist(state, [action]);
            }
        }
        Control::Dropdown(dropdown) => {
            assistant.strike_choices.clear();
            assistant.dropdown = if assistant.dropdown == Some(dropdown) {
                None
            } else {
                Some(dropdown)
            };
            assistant.dropdown_offset = 0;
            assistant.changed();
        }
        Control::Switch(Dropdown::Markers) => {
            assistant.markers_disabled = !assistant.markers_disabled;
            assistant.changed();
        }
        Control::Switch(Dropdown::Psychic) => {
            state.match_state.sim_runtime.toggle_enemy_actions();
            assistant.changed();
        }
        Control::House(Dropdown::Markers, house) => assistant.toggle_house(house),
        Control::House(Dropdown::Psychic, house) => {
            state
                .match_state
                .sim_runtime
                .toggle_enemy_actions_for(house);
            assistant.changed();
        }
    }
    state.platform.window.request_redraw();
}

#[derive(Default)]
struct PanelPaint {
    pool: InstanceBufferPool,
    atlas: Option<wgpu::BindGroup>,
    language: u64,
    layout: Option<Layout>,
    revision: u64,
}

pub fn visible(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    settings: &RetailOptionsProfile,
) -> bool {
    layout_for(platform, renderer, screen, matched, settings).is_some()
}

pub fn draw_panel(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    settings: &RetailOptionsProfile,
    pass: &mut WindowPass<'_>,
) {
    if let Some((layout, clip)) = layout_for(platform, renderer, screen, matched, settings) {
        draw(renderer, matched, pass, layout, clip);
    }
}

fn draw(
    renderer: &RendererState,
    matched: &MatchState,
    pass: &mut WindowPass<'_>,
    layout: Layout,
    clip: ScissorRect,
) {
    let Some(white) = matched
        .match_presentation
        .atlases()
        .selection_overlay()
        .map(|overlay| overlay.white_texture())
    else {
        return;
    };
    let assistant = &matched.match_presentation.yuri_assistant;
    let mut paint = assistant.paint.borrow_mut();
    let font = &renderer.bit_font;
    let atlas = font.atlas();
    let language = crate::i18n::catalog_revision();
    if paint.layout != Some(layout)
        || paint.revision != assistant.revision
        || paint.atlas.as_ref() != Some(&atlas.bind_group)
        || paint.language != language
    {
        let (fill, text) = panel_instances(font, assistant, layout, &matched.sim_runtime);
        paint.pool.upload(&renderer.gpu, FILL_KEY, &fill);
        paint.pool.upload(&renderer.gpu, TEXT_KEY, &text);
        paint.layout = Some(layout);
        paint.revision = assistant.revision;
        paint.atlas = Some(atlas.bind_group.clone());
        paint.language = language;
    }
    for (key, texture) in [(FILL_KEY, white), (TEXT_KEY, atlas)] {
        if let Some((buffer, count)) = paint.pool.get(key) {
            pass.draw(texture, buffer, count, clip);
        }
    }
}

fn strip_line_height(font: &BitFont) -> i32 {
    (font.cell_height() * STRIP_TEXT_SCALE).ceil() as i32 + 1
}

fn strip_line_width(width: i32) -> u32 {
    (width.max(1) as f32 / STRIP_TEXT_SCALE) as u32
}

fn card_stats(row: &PlayerRow) -> (String, std::ops::Range<usize>) {
    let credits = format!("{} {}  ", crate::i18n::tr("VERA:YuriCredits"), row.credits);
    let power = format!("{} {}", crate::i18n::tr("VERA:YuriPower"), row.power);
    let power_range = credits.len()..credits.len() + power.len();
    let stats = format!(
        "{credits}{power}  {} {}",
        crate::i18n::tr("VERA:YuriMiners"),
        row.miners
    );
    (stats, power_range)
}

fn card_height(font: &BitFont, row: &PlayerRow, width: i32) -> i32 {
    let line_height = strip_line_height(font);
    let stats_lines = font
        .wrap_layout(&card_stats(row).0, strip_line_width(width - 10))
        .lines
        .len() as i32;
    let production = if row.production.is_empty() {
        crate::i18n::tr("VERA:YuriIdle")
    } else {
        row.production.clone()
    };
    let production_lines = font
        .wrap_layout(&production, strip_line_width(width - 10))
        .lines
        .len() as i32;
    (3 + line_height).max(20) + (stats_lines + production_lines) * line_height + 3
}

fn panel_instances(
    font: &BitFont,
    assistant: &YuriAssistant,
    layout: Layout,
    host: &crate::app::match_runtime::sim_host::SimHost,
) -> (Vec<SpriteInstance>, Vec<SpriteInstance>) {
    let raster = layout.raster();
    let restore = font.set_raster(raster);
    let mut fill = Vec::new();
    let mut text = Vec::new();
    let mut queue_text = Vec::new();
    let mut rect = |[x, y, w, h]: [i32; 4], tint: [f32; 3], alpha| {
        fill.push(raster.quad(SpriteInstance {
            position: [x as f32, y as f32],
            size: [w as f32, h as f32],
            uv_size: [1.0, 1.0],
            tint,
            alpha,
            ..Default::default()
        }));
    };
    let mut label = |value: &str, [x, y, w, h]: [i32; 4], tint, center| {
        let scale = (h as f32 / font.cell_height()).min(1.0);
        let width = (w.max(0) as f32 / scale) as u32;
        text.extend(font.fitted(font.fit_line(value, width), |font| {
            let value = font.truncate_to_width(value, width);
            let x = x as f32
                + if center {
                    (w as f32 - font.text_width(&value) as f32 * scale) / 2.0
                } else {
                    0.0
                };
            let y = y as f32 + ((h as f32 - font.cell_height() * scale) / 2.0).floor();
            font.build_text(&value, x, y, scale, 0.0, tint, [0.0; 2])
        }));
    };
    let tr = crate::i18n::tr;
    if layout.intel {
        let width = (layout.strip_width / STRIP_PLAYERS as i32).max(1);
        let top = -layout.strip_height;
        let line_height = strip_line_height(font);
        for (index, row) in assistant
            .rows
            .iter()
            .skip(layout.intel_offset)
            .take(STRIP_PLAYERS)
            .enumerate()
        {
            let x = index as i32 * width;
            let height = layout.card_heights[index];
            let color = row.color.map(|value| f32::from(value) / 255.0);
            panel_card(&mut rect, x, top, width, height, color);
            let (stats, power_range) = card_stats(row);
            let idle = tr("VERA:YuriIdle");
            let production = if row.production.is_empty() {
                &idle
            } else {
                &row.production
            };
            let available = (width - 10).max(0) as f32;
            let team = font.truncate_to_width(&row.affiliation, strip_line_width(width - 10));
            let team_width = font.text_width(&team) as f32 * STRIP_TEXT_SCALE;
            let name_width = (available - team_width - 4.0).max(0.0);
            let name = font.truncate_to_width(&row.name, (name_width / STRIP_TEXT_SCALE) as u32);
            queue_text.extend(font.build_text(
                &name,
                (x + 5) as f32,
                (top + 3) as f32,
                STRIP_TEXT_SCALE,
                0.0,
                color,
                [0.0; 2],
            ));
            queue_text.extend(font.build_text(
                &team,
                (x + width - 5) as f32 - team_width,
                (top + 3) as f32,
                STRIP_TEXT_SCALE,
                0.0,
                SUBTLE,
                [0.0; 2],
            ));
            let mut y = top + 3 + line_height;
            y = y.max(top + 20);
            for span in font.wrap_layout(&stats, strip_line_width(width - 10)).lines {
                if y + line_height > top + height {
                    break;
                }
                let mut start = span.start_byte;
                for end in [power_range.start, power_range.end, span.end_byte] {
                    let end = end.clamp(start, span.end_byte);
                    if end > start {
                        let prefix = &stats[span.start_byte..start];
                        let text_x =
                            (x + 5) as f32 + font.text_width(prefix) as f32 * STRIP_TEXT_SCALE;
                        let tint = if row.power <= 0
                            && start >= power_range.start
                            && start < power_range.end
                        {
                            LOW_POWER
                        } else {
                            TEXT
                        };
                        queue_text.extend(font.build_text(
                            &stats[start..end],
                            text_x,
                            y as f32,
                            STRIP_TEXT_SCALE,
                            0.0,
                            tint,
                            [0.0; 2],
                        ));
                        start = end;
                    }
                }
                y += line_height;
            }
            for span in font
                .wrap_layout(production, strip_line_width(width - 10))
                .lines
            {
                if y + line_height > top + height {
                    break;
                }
                queue_text.extend(font.build_text(
                    &production[span.start_byte..span.end_byte],
                    (x + 5) as f32,
                    y as f32,
                    STRIP_TEXT_SCALE,
                    0.0,
                    SUBTLE,
                    [0.0; 2],
                ));
                y += line_height;
            }
        }
    }
    if !layout.open {
        panel_surface(&mut rect, COLLAPSED_WIDTH, TITLE);
        label(
            &tr("VERA:YuriPanel"),
            [PAD, 0, COLLAPSED_WIDTH - 38, TITLE],
            TEXT,
            false,
        );
        chevron(&mut rect, [COLLAPSED_WIDTH - 15, 15], [0, 1], ACCENT);
    } else if let (Some(picker), Some(drop), Some(runtime)) = (
        assistant.drop_picker.as_ref(),
        layout.drop_list,
        host.runtime(),
    ) {
        panel_surface(&mut rect, WIDTH, DROP_HEIGHT);
        chevron(&mut rect, [18, 15], [-1, 0], ACCENT);
        label(
            &tr("VERA:YuriAirDrop"),
            [36, 0, WIDTH - 110, TITLE],
            TEXT,
            false,
        );
        for forward in [false, true] {
            if drop.tabs.next(forward).is_some() {
                arrow_button(&mut rect, faction_page(forward), forward);
            }
        }
        let bounds = drop_owner_button();
        rect(
            bounds,
            if drop.owners.is_some() {
                ACTIVE_FILL
            } else {
                CONTROL_FILL
            },
            0.95,
        );
        let owner =
            tr("VERA:YuriDropOwner").replace("{owner}", &picker.owner.name(&assistant.rows));
        let [x, y, w, h] = bounds;
        label(&owner, [x + 7, y, w - 32, h], ACCENT, false);
        chevron(
            &mut rect,
            [x + w - 14, y + h / 2],
            [0, if drop.owners.is_some() { -1 } else { 1 }],
            ACCENT,
        );
        for (column, index) in drop.tabs.visible().enumerate() {
            let bounds = drop_tab(DROP_FACTION_Y, DROP_FACTION_WIDTH, column);
            let selected = assistant.drop_faction == index;
            let name = picker.factions[index].label(&runtime.resources.rules);
            segment(&mut rect, bounds, selected);
            label(
                &name,
                inset(bounds, 4),
                if selected { ACCENT } else { TEXT },
                true,
            );
        }
        for (index, (category, key)) in DROP_CATEGORIES.into_iter().enumerate() {
            let bounds = drop_tab(DROP_CATEGORY_Y, DROP_CATEGORY_WIDTH, index);
            let selected = picker.category == category;
            segment(&mut rect, bounds, selected);
            label(
                &tr(key),
                inset(bounds, 4),
                if selected { ACCENT } else { TEXT },
                true,
            );
        }
        let armed = assistant.armed_drop();
        if let Some(owners) = drop.owners {
            for (row, owner) in owners
                .choices(&assistant.rows)
                .skip(drop.scroll.first)
                .take(DROP_VISIBLE_ROWS)
                .enumerate()
            {
                let bounds = drop_row(row);
                let selected = picker.owner == owner;
                rect(
                    bounds,
                    if selected { ACTIVE_FILL } else { CONTROL_FILL },
                    0.9,
                );
                label(
                    &owner.name(&assistant.rows),
                    inset(bounds, 7),
                    if selected { ACCENT } else { TEXT },
                    false,
                );
            }
        } else {
            for (row, index) in drop.scroll.visible().enumerate() {
                let unit = &picker.units[index];
                let selected = armed.is_some_and(|(choice, _)| choice.index == unit.index);
                let bounds = drop_row(row);
                rect(
                    bounds,
                    if selected { ACTIVE_FILL } else { CONTROL_FILL },
                    0.9,
                );
                let tint = if selected { ACCENT } else { TEXT };
                let [x, y, w, h] = inset(bounds, 7);
                if unit.name == unit.id {
                    label(&unit.id, [x, y, w, h], tint, false);
                } else {
                    let id_width = (font.text_width(&unit.id) as i32).min(80);
                    label(&unit.name, [x, y, w - id_width - 9, h], tint, false);
                    label(&unit.id, [x + w - id_width, y, id_width, h], SUBTLE, true);
                }
            }
            if picker.units.is_empty() {
                label(
                    &tr("VERA:YuriDropEmpty"),
                    [
                        PAD,
                        DROP_LIST_TOP,
                        DROP_LIST_WIDTH,
                        DROP_LIST_ROW * DROP_VISIBLE_ROWS as i32,
                    ],
                    SUBTLE,
                    true,
                );
            }
        }
        if let Some(thumb) = drop.scroll.thumb() {
            rect(drop_track(), CONTROL_FILL, 0.95);
            rect(thumb, ACCENT, 0.8);
        }
        if let Some((choice, owner)) = armed {
            let cancel = drop_cancel_button();
            let status = tr("VERA:YuriDropArmed")
                .replace("{owner}", &owner.name(&assistant.rows))
                .replace("{unit}", &choice.name);
            label(
                &status,
                [PAD, DROP_FOOTER_Y, cancel[0] - PAD - 8, CONTROL_HEIGHT],
                ACCENT,
                false,
            );
            rect(cancel, CONTROL_FILL, 1.0);
            label(&tr("VERA:YuriDropCancel"), inset(cancel, 4), TEXT, true);
        } else if drop.owners.is_none() && !picker.units.is_empty() {
            label(
                &tr("VERA:YuriDropChooseUnit"),
                [PAD, DROP_FOOTER_Y, WIDTH - 2 * PAD, CONTROL_HEIGHT],
                SUBTLE,
                false,
            );
        }
    } else {
        panel_surface(&mut rect, WIDTH, layout.menu_height());
        label(
            &tr("VERA:YuriPanel"),
            [PAD, 0, WIDTH - 45, TITLE],
            TEXT,
            false,
        );
        chevron(&mut rect, [WIDTH - 20, 15], [0, -1], ACCENT);
        label(
            &tr("VERA:YuriDisplayGroup"),
            [PAD, TITLE, WIDTH - 2 * PAD, 14],
            SUBTLE,
            false,
        );
        for ((y, _, dropdown), (left_key, left_on, right_key, right_on)) in
            DISPLAY_CONTROLS.into_iter().zip([
                (
                    "VERA:YuriShroud",
                    assistant.shroud_disabled,
                    "VERA:YuriMarkers",
                    !assistant.markers_disabled,
                ),
                (
                    "VERA:YuriIntel",
                    assistant.intel_open,
                    "VERA:YuriPsychicDetection",
                    host.enemy_actions_on(),
                ),
            ])
        {
            label(
                &tr(left_key),
                switch_tile(&mut rect, column(LEFT, y), left_on),
                TEXT,
                false,
            );
            let [x, y, w, h] = column(RIGHT, y);
            label(
                &tr(right_key),
                switch_tile(&mut rect, [x, y, w - FILTER_WIDTH - 1, h], right_on),
                TEXT,
                false,
            );
            let bounds = filter_button(y);
            let selected = layout.dropdown == Some(dropdown);
            rect(
                bounds,
                if selected { ACTIVE_FILL } else { CONTROL_FILL },
                0.9,
            );
            chevron(
                &mut rect,
                [bounds[0] + FILTER_WIDTH / 2, y + h / 2],
                [0, if selected { -1 } else { 1 }],
                if selected { ACCENT } else { TEXT },
            );
        }
        if let Some(dropdown) = layout.dropdown {
            for (index, row) in assistant
                .rows
                .iter()
                .skip(layout.dropdown_offset)
                .take(layout.dropdown_count)
                .enumerate()
            {
                let y = FILTER_TOP + index as i32 * HOUSE_ROW;
                rect([RIGHT, y, COLUMN, HOUSE_ROW - 1], CONTROL_FILL, 0.88);
                let selected = match dropdown {
                    Dropdown::Markers => assistant.enemies.get(&row.id).copied().unwrap_or(false),
                    Dropdown::Psychic => host.shows_enemy_actions(row.id),
                };
                switch_track(&mut rect, RIGHT + 7, y + 11, selected);
                label(
                    &row.name,
                    [RIGHT + 32, y, COLUMN - 41, 17],
                    row.color.map(|v| f32::from(v) / 255.0),
                    false,
                );
                label(
                    &row.affiliation,
                    [RIGHT + 32, y + 16, COLUMN - 41, 15],
                    SUBTLE,
                    false,
                );
            }
            if assistant.rows.len() > layout.dropdown_count && layout.dropdown_count > 0 {
                let height = layout.filters_height();
                let thumb =
                    (height * layout.dropdown_count as i32 / assistant.rows.len() as i32).max(4);
                let travel = height - thumb;
                let offset = travel * layout.dropdown_offset as i32
                    / (assistant.rows.len() - layout.dropdown_count) as i32;
                rect([RIGHT + COLUMN - 3, FILTER_TOP, 2, height], SUBTLE, 0.3);
                rect(
                    [RIGHT + COLUMN - 3, FILTER_TOP + offset, 2, thumb],
                    ACCENT,
                    0.9,
                );
            }
        }
        if let Some(actions) = layout.actions {
            let y = layout.actions_y();
            rect([PAD, y - 18, WIDTH - 2 * PAD, 1], SUBTLE, 0.27);
            label(
                &tr("VERA:YuriActionGroup"),
                [PAD, y - 17, WIDTH - 2 * PAD, 16],
                SUBTLE,
                false,
            );
            let protection_y = layout.protection_y(actions);
            let strikes_y = layout.air_strikes_y(actions);
            rect([PAD, strikes_y - 4, WIDTH - 2 * PAD, 1], SUBTLE, 0.27);
            for (bounds, active, key) in [
                (
                    column(LEFT, y),
                    actions.force_orders,
                    "VERA:YuriForceOrders",
                ),
                (
                    column(RIGHT, y),
                    actions.borrow_units,
                    "VERA:YuriBorrowUnits",
                ),
                (
                    wide_control(protection_y),
                    actions.protection.enabled,
                    "VERA:YuriProtection",
                ),
                (
                    column(LEFT, strikes_y),
                    actions.air_strikes,
                    "VERA:YuriAirStrikes",
                ),
                (
                    column(RIGHT, strikes_y),
                    actions.unlimited_supers,
                    "VERA:YuriUnlimitedSupers",
                ),
            ] {
                label(
                    &tr(key),
                    switch_tile(&mut rect, bounds, active),
                    TEXT,
                    false,
                );
            }
            if actions.borrowed > 0 {
                let count =
                    tr("VERA:YuriBorrowedCount").replace("{count}", &actions.borrowed.to_string());
                label(&count, inset(column(LEFT, y + ROW), 7), SUBTLE, false);
                let bounds = column(RIGHT, y + ROW);
                rect(bounds, CONTROL_FILL, 0.9);
                label(&tr("VERA:YuriReturnAll"), inset(bounds, 7), ACCENT, true);
            }
            for (index, (mode, key)) in PROTECTION_OPTIONS.into_iter().enumerate() {
                let bounds = protection_option(protection_y, index);
                let checked = actions.protection.effects.contains(mode);
                let [x, y, w, h] = bounds;
                rect(bounds, CONTROL_FILL, 0.9);
                let box_y = y + (h - 9) / 2;
                rect(
                    [x + 3, box_y, 9, 9],
                    if checked { ACCENT } else { SUBTLE },
                    1.0,
                );
                if !checked {
                    rect([x + 4, box_y + 1, 7, 7], PANEL_FILL, 1.0);
                }
                label(
                    &tr(key),
                    [x + 14, y, w - 15, h],
                    if checked { ACCENT } else { SUBTLE },
                    false,
                );
            }

            if let Some(runtime) = host.runtime() {
                let rules = &runtime.resources.rules;
                let [x, y, w, h] = layout.strike_selector(actions);
                rect([x, y, w, h], CONTROL_FILL, 1.0);
                let choice = strike_name(rules, actions.strike_aircraft);
                let caption = tr("VERA:YuriStrikeChoice").replace("{unit}", &choice);
                label(&caption, [x + 8, y, w - 36, h], TEXT, false);
                chevron(
                    &mut rect,
                    [x + w - 14, y + h / 2],
                    [0, if layout.strike_menu.is_some() { -1 } else { 1 }],
                    ACCENT,
                );
                if let Some(menu) = layout.strike_menu {
                    for (row, &choice) in assistant
                        .strike_choices
                        .iter()
                        .skip(menu.first)
                        .take(menu.count)
                        .enumerate()
                    {
                        let bounds = layout.strike_option(row);
                        let selected = choice == actions.strike_aircraft;
                        segment(&mut rect, bounds, selected);
                        label(
                            &strike_name(rules, choice),
                            inset(bounds, 8),
                            if selected { ACCENT } else { TEXT },
                            false,
                        );
                    }
                    if menu.count < menu.total {
                        let [x, y, w, _] = layout.strike_option(0);
                        let track = menu.count as i32 * STRIKE_ROW;
                        let thumb = (track * menu.count as i32 / menu.total as i32).max(4);
                        let offset =
                            (track - thumb) * menu.first as i32 / (menu.total - menu.count) as i32;
                        rect([x + w - 4, y, 2, track], SUBTLE, 0.3);
                        rect([x + w - 4, y + offset, 2, thumb], ACCENT, 0.9);
                    }
                }
            }
            if layout.strike_menu.is_none() {
                let [x, y, w, h] = layout.air_drop();
                rect([x, y, w, h], ACTIVE_FILL, 1.0);
                label(
                    &tr("VERA:YuriAirDrop"),
                    [x + 8, y, w - 36, h],
                    ACCENT,
                    false,
                );
                chevron(&mut rect, [x + w - 14, y + h / 2], [1, 0], ACCENT);
            }
        }
    }
    text.extend(queue_text);
    font.set_raster(restore);
    (fill, text)
}

fn strike_name(rules: &RuleSet, index: Option<u32>) -> String {
    let Some(unit) = index.and_then(|index| {
        Simulation::battlefield_strike_choices(rules)
            .find_map(|(choice, unit)| (choice == index).then_some(unit))
    }) else {
        return crate::i18n::tr("VERA:YuriStrikeMiGs");
    };
    let key = match unit.id.to_ascii_uppercase().as_str() {
        "ORCA" => "VERA:YuriStrikeHarrier",
        "BEAG" => "VERA:YuriStrikeBlackEagle",
        "V3ROCKET" => "VERA:YuriStrikeV3",
        "DMISL" => "VERA:YuriStrikeDreadnought",
        "CMISL" => "VERA:YuriStrikeBoomer",
        _ => return unit.name.as_ref().unwrap_or(&unit.id).clone(),
    };
    crate::i18n::tr(key)
}

fn panel_card(
    rect: &mut impl FnMut([i32; 4], [f32; 3], f32),
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    accent: [f32; 3],
) {
    rect([x, y, width, height], CARD_FILL, 0.72);
    rect([x, y, 2, height], accent, 0.9);
}

fn inset([x, y, w, h]: [i32; 4], spacing: i32) -> [i32; 4] {
    [x + spacing, y, w - 2 * spacing, h]
}

fn panel_surface(rect: &mut impl FnMut([i32; 4], [f32; 3], f32), w: i32, h: i32) {
    rect([0, 0, w, h], PANEL_FILL, 0.94);
    rect([0, 0, w, TITLE], HEADER_FILL, 0.96);
    rect([0, TITLE - 1, w, 1], SUBTLE, 0.24);
}

fn chevron(
    rect: &mut impl FnMut([i32; 4], [f32; 3], f32),
    [x, y]: [i32; 2],
    [dx, dy]: [i32; 2],
    tint: [f32; 3],
) {
    for step in -3_i32..=3 {
        let tip = 1 - step.abs();
        rect(
            [x + dx * tip + dy * step, y + dy * tip + dx * step, 2, 2],
            tint,
            1.0,
        );
    }
}

fn arrow_button(
    rect: &mut impl FnMut([i32; 4], [f32; 3], f32),
    [x, y, w, h]: [i32; 4],
    forward: bool,
) {
    rect([x, y, w, h], CONTROL_FILL, 1.0);
    chevron(
        rect,
        [x + w / 2 - 1, y + h / 2 - 1],
        [if forward { 1 } else { -1 }, 0],
        TEXT,
    );
}

fn segment(rect: &mut impl FnMut([i32; 4], [f32; 3], f32), bounds: [i32; 4], selected: bool) {
    let [x, y, w, h] = bounds;
    rect(
        bounds,
        if selected { ACTIVE_FILL } else { CONTROL_FILL },
        0.9,
    );
    if selected {
        rect([x, y + h - 2, w, 2], ACCENT, 0.95);
    }
}

fn switch_tile(
    rect: &mut impl FnMut([i32; 4], [f32; 3], f32),
    [x, y, w, h]: [i32; 4],
    on: bool,
) -> [i32; 4] {
    rect([x, y, w, h], CONTROL_FILL, 0.85);
    switch_track(rect, x + 6, y + (h - 10) / 2, on);
    [x + 31, y, w - 36, h]
}

fn switch_track(rect: &mut impl FnMut([i32; 4], [f32; 3], f32), x: i32, y: i32, on: bool) {
    let color = if on { ACTIVE_FILL } else { PANEL_FILL };
    rect([x + 1, y, 18, 10], color, 1.0);
    rect([x, y + 1, 20, 8], color, 1.0);
    let thumb_x = x + if on { 11 } else { 2 };
    rect(
        [thumb_x, y + 2, 7, 6],
        if on { ACCENT } else { SUBTLE },
        1.0,
    );
}

#[cfg(all(test, tests_app_presentation))]
mod tests {
    use super::*;

    #[test]
    fn a_house_toggle_leaves_other_default_markers_enabled() {
        use crate::sim::house_state::HouseState;
        use crate::sim::world::Simulation;
        let mut sim = Simulation::with_seed(7);
        let [local, ally, one, two, neutral] =
            ["Local", "Ally", "First", "Second", "Neutral"].map(|name| sim.intern(name));
        for id in [local, ally, one, two, neutral] {
            let mut house = HouseState::new(id, 0, None, id == local, 0, 0);
            if id == neutral {
                house.make_multiplay_passive();
            }
            sim.houses_mut_for_test().register(house);
        }
        sim.house_alliances_mut_for_test().insert(
            "LOCAL".to_owned(),
            ["ALLY".to_owned()].into_iter().collect(),
        );
        let mut assistant = YuriAssistant::default();
        assistant.refresh_enemies(&sim, Some(local));
        assert!(assistant.marks(one) && assistant.marks(two));
        assert!(!assistant.marks(local) && !assistant.marks(ally) && !assistant.marks(neutral));
        assistant.toggle_house(local);
        assistant.toggle_house(ally);
        assert!(assistant.marks(local) && assistant.marks(ally));
        assistant.toggle_house(one);
        assert!(!assistant.refresh_enemies(&sim, Some(local)));
        assert!(!assistant.marks(one));
        assert!(assistant.marks(two));
        assistant.toggle_house(one);
        assert!(assistant.marks(one));
    }

    #[test]
    fn psychic_defaults_to_enemies_and_switch_preserves_selection() {
        let mut host = crate::app::match_runtime::sim_host::SimHost::without_drivers_for_test();
        let ally = InternedId::from_index(1);
        let enemy = InternedId::from_index(2);
        host.sync_enemy_action_houses(&[(ally, false), (enemy, true)]);
        assert!(!host.enemy_actions_on());
        assert!(!host.shows_enemy_actions(ally));
        assert!(host.shows_enemy_actions(enemy));
        host.toggle_enemy_actions();
        assert!(host.enemy_actions_enabled());
        host.toggle_enemy_actions_for(enemy);
        host.sync_enemy_action_houses(&[(ally, false), (enemy, true)]);
        assert!(!host.shows_enemy_actions(enemy));
        host.toggle_enemy_actions_for(ally);
        host.toggle_enemy_actions();
        assert!(!host.enemy_actions_enabled());
        assert!(host.shows_enemy_actions(ally));
        host.toggle_enemy_actions();
        assert!(host.enemy_actions_enabled());
    }

    #[test]
    fn production_counts_each_type_in_first_seen_order() {
        let a = InternedId::from_index(1);
        let b = InternedId::from_index(2);
        let mut builds = Production::default();
        for id in [a, b, a, a, a, a] {
            builds.add(id);
        }
        assert_eq!(builds.current, vec![(a, 5), (b, 1)]);
    }

    #[test]
    fn intelligence_cards_leave_empty_battlefield_clickable() {
        let mut layout =
            Layout::new([100, 60, 880, 540], 1.5, true, 2, Some(0), None, None).unwrap();
        layout.card_heights[0] = STRIP_HEIGHT;
        layout.card_heights[1] = 40;
        let width = (layout.strip_width / STRIP_PLAYERS as i32) as f32;
        let raster = layout.raster();
        assert!(
            layout
                .hit(raster.point([width + 1.0, -61.0]), &[])
                .is_some()
        );
        assert_eq!(layout.hit(raster.point([width + 1.0, -60.0]), &[]), None);
        assert_eq!(
            layout.hit(raster.point([2.0 * width + 1.0, -61.0]), &[]),
            None,
        );
    }

    #[test]
    fn drop_factions_follow_rules_and_keep_civilians_and_animals_neutral() {
        let rules = RuleSet::from_ini(&crate::rules::ini_parser::IniFile::from_str(
            "[Countries]\n0=Americans\n1=Russians\n2=YuriCountry\n3=Neutral\n4=Moon\n5=Mars\n\
             [Sides]\nGDI=Americans\nNod=Russians\nThirdSide=YuriCountry\nCivilian=Neutral\n\
             Lunar=Moon\nMartian=Mars\n\
             [Americans]\nMultiplay=yes\n[Russians]\nMultiplay=yes\n[YuriCountry]\nMultiplay=yes\n\
             [Neutral]\nMultiplayPassive=yes\n[Moon]\nMultiplay=yes\n[Mars]\nMultiplay=yes\n\
             [InfantryTypes]\n0=SHARED\n1=CIV1\n2=POLARB\n3=ENGINEER\n4=MOONUNIT\n5=NEUTRALUNIT\n6=UNOWNED\n\
             [SHARED]\nOwner=Americans,Russians\n\
             [CIV1]\nCivilian=yes\nOwner=Americans,Russians,YuriCountry,Moon,Mars\n\
             [POLARB]\nName=Animal Polar Bear\nOwner=Americans,Russians,YuriCountry\n\
             [ENGINEER]\nOwner=Americans,Russians,YuriCountry\nForbiddenHouses=Russians,YuriCountry\n\
             [MOONUNIT]\nOwner=Moon,Mars\nRequiredHouses=Moon\n\
             [NEUTRALUNIT]\nOwner=Neutral\n[UNOWNED]\nStrength=10\n\
             [VehicleTypes]\n0=CAR\n[CAR]\nOwner=Russians\nTechLevel=-1\nInsignificant=yes\n",
        ))
        .unwrap();
        let countries = DropFaction::countries(&rules);
        let tabs = DropFaction::tabs(&rules, &countries);
        let side = |name| DropFaction::Side(rules.side_index(name).unwrap());
        let [allied, soviet, yuri, lunar, martian] =
            ["GDI", "Nod", "ThirdSide", "Lunar", "Martian"].map(side);
        let neutral = DropFaction::Neutral;
        assert_eq!(tabs, [allied, soviet, yuri, lunar, martian, neutral]);
        assert_eq!(lunar.label(&rules), "Lunar");

        let groups = |id| {
            tabs.iter()
                .copied()
                .filter(|faction| faction.includes(&rules, &countries, rules.object(id).unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(groups("SHARED"), [allied, soviet]);
        assert_eq!(groups("ENGINEER"), [allied]);
        assert_eq!(groups("MOONUNIT"), [lunar]);
        for id in ["CIV1", "POLARB", "CAR", "NEUTRALUNIT", "UNOWNED"] {
            assert_eq!(groups(id), [neutral], "{id}");
        }
    }

    #[test]
    fn drop_units_sort_by_tech_level_then_name_and_keep_rules_indices() {
        let rules = RuleSet::from_ini(&crate::rules::ini_parser::IniFile::from_str(
            "[InfantryTypes]\n0=ADVANCED\n1=ZULU\n2=CIVILIAN\n3=ALPHA\n4=UNSPECIFIED\n\
             [ADVANCED]\nTechLevel=8\n[ZULU]\nTechLevel=2\n[CIVILIAN]\nTechLevel=-1\n\
             [ALPHA]\nTechLevel=2\n[UNSPECIFIED]\nStrength=10\n",
        ))
        .unwrap();
        let units = DropFaction::Neutral.units(
            &rules,
            &DropFaction::countries(&rules),
            ObjectCategory::Infantry,
            &Strings::new(None),
        );
        let ids: Vec<_> = units.iter().map(|unit| unit.id.as_str()).collect();
        assert_eq!(
            ids,
            ["CIVILIAN", "ALPHA", "ZULU", "ADVANCED", "UNSPECIFIED"]
        );
        for unit in units {
            assert_eq!(
                rules.all_objects().nth(unit.index as usize).unwrap().id,
                unit.id
            );
        }
    }

    fn player_actions(borrowed: usize) -> ActionState {
        ActionState {
            force_orders: false,
            borrow_units: false,
            protection: PlayerProtection::default(),
            unlimited_supers: false,
            air_strikes: false,
            strike_aircraft: None,
            borrowed,
        }
    }

    fn hit_at(layout: Layout, x: f32, y: f32) -> Option<Control> {
        layout.hit(layout.raster().point([x, y]), &[])
    }

    fn drop_picker_for_test(category: ObjectCategory, units: std::ops::Range<u32>) -> DropPicker {
        DropPicker {
            factions: vec![DropFaction::Neutral; 2],
            category,
            units: units
                .map(|index| DropUnit {
                    index,
                    id: format!("UNIT{index}"),
                    name: format!("Unit {index}"),
                })
                .collect(),
            unit_scroll: 0.0,
            owner: DropOwner::Player,
            owners: DropOwners {
                player: InternedId::from_index(1),
                neutral: true,
            },
            owner_scroll: None,
            armed: false,
        }
    }

    #[test]
    fn drop_selection_stays_in_picker_and_reopens_on_the_last_unit() {
        let mut assistant = YuriAssistant::default();
        assistant.install_drop_picker(1, drop_picker_for_test(ObjectCategory::Vehicle, 100..123));
        assistant.drop_picker.as_mut().unwrap().owner = DropOwner::Neutral;
        assistant.select_drop_unit(15);
        assert_eq!(assistant.armed_drop().unwrap().0.index, 115);
        assert!(assistant.drop_picker.is_some());
        assistant.select_drop_unit(19);
        assert_eq!(assistant.armed_drop().unwrap().0.index, 119);

        // Browsing elsewhere keeps the current unit available for deployment.
        assistant.install_drop_picker(0, drop_picker_for_test(ObjectCategory::Infantry, 10..12));
        let (drop, owner) = assistant.armed_drop().unwrap();
        assert_eq!(drop.index, 119);
        assert_eq!(owner, DropOwner::Neutral);
        assistant.cancel_drop_targeting();
        assert!(assistant.armed_drop().is_none());
        assert!(assistant.drop_picker.is_some());
        assistant.install_drop_picker(1, drop_picker_for_test(ObjectCategory::Vehicle, 100..123));
        assert!(assistant.armed_drop().is_none());

        assistant.close_drop_picker();
        assert!(assistant.armed_drop().is_none());
        let (faction, category) = assistant.drop_picker_entry();
        assert_eq!((faction, category), (1, ObjectCategory::Vehicle));
        assistant.install_drop_picker(faction, drop_picker_for_test(category, 100..123));
        let (drop, owner) = assistant.armed_drop().unwrap();
        assert_eq!(drop.index, 119);
        assert_eq!(owner, DropOwner::Player);
        let layout = assistant.drop_picker.as_ref().unwrap().layout(faction, &[]);
        assert!(layout.scroll.visible().contains(&19));
    }

    #[test]
    fn drop_cancel_button_is_separate_from_returning_to_the_main_panel() {
        let mut assistant = YuriAssistant::default();
        assistant.install_drop_picker(1, drop_picker_for_test(ObjectCategory::Vehicle, 100..123));
        let [x, y, _, _] = drop_cancel_button();
        let layout =
            |assistant: &YuriAssistant| assistant.drop_picker.as_ref().unwrap().layout(1, &[]);
        assert_eq!(
            drop_hit(layout(&assistant), [x + 5, y + 5], &[]),
            Some(Control::Background)
        );
        assistant.select_drop_unit(0);
        assert_eq!(
            drop_hit(layout(&assistant), [x + 5, y + 5], &[]),
            Some(Control::CancelDrop)
        );
        assert_eq!(
            drop_hit(layout(&assistant), [18, 15], &[]),
            Some(Control::CloseDropPicker)
        );
        assert_eq!(
            drop_hit(layout(&assistant), [30, 126], &[]),
            Some(Control::DropUnit(0))
        );
        assert_eq!(drop_hit(layout(&assistant), [WIDTH + 5, 126], &[]), None);
    }

    #[test]
    fn drop_picker_scrolls_ten_rows_and_does_not_hit_hidden_units() {
        let list = |total, offset| DropList {
            tabs: DropTabs::new(0, 6),
            owners: None,
            scroll: ScrollRows::new(total, offset),
            armed: false,
        };
        let mut layout = Layout::new(
            [0, 0, 640, 360],
            1.5,
            true,
            0,
            None,
            Some(player_actions(0)),
            Some(Submenu::Drop(list(23, 0.0))),
        )
        .unwrap();
        assert!(layout.raster().point([0.0, DROP_HEIGHT as f32])[1] < 360.0);
        assert_eq!(hit_at(layout, 18.0, 12.0), Some(Control::CloseDropPicker));
        assert_eq!(hit_at(layout, 288.0, 73.0), Some(Control::DropFaction(3)));
        assert_eq!(
            hit_at(layout, 356.0, 12.0),
            Some(Control::DropFactionPage(true))
        );
        assert_eq!(
            hit_at(layout, 280.0, 99.0),
            Some(Control::DropCategory(ObjectCategory::Aircraft))
        );
        assert_eq!(hit_at(layout, 18.0, 47.0), Some(Control::DropOwnerMenu));
        assert_eq!(hit_at(layout, 230.0, 126.0), Some(Control::DropUnit(0)));
        assert_eq!(hit_at(layout, 230.0, 306.0), Some(Control::DropUnit(9)));
        assert_eq!(hit_at(layout, 230.0, 322.0), Some(Control::Background));
        assert_eq!(hit_at(layout, 366.0, 126.0), Some(Control::DropScroll));

        layout.drop_list = Some(list(23, 1.0));
        assert_eq!(hit_at(layout, 230.0, 126.0), Some(Control::DropUnit(1)));
        assert_eq!(hit_at(layout, 230.0, 306.0), Some(Control::DropUnit(10)));
        let scroll = list(23, 1.0).scroll;
        let height = scroll.thumb().unwrap()[3];
        assert_eq!(scroll.dragged_offset(i32::MIN / 2, height / 2), Some(0.0));
        let bottom = scroll.dragged_offset(400, height / 2).unwrap();
        layout.drop_list = Some(list(23, bottom));
        assert_eq!(hit_at(layout, 230.0, 126.0), Some(Control::DropUnit(13)));
        assert_eq!(hit_at(layout, 230.0, 306.0), Some(Control::DropUnit(22)));

        layout.drop_list = Some(list(10, 50.0));
        assert_eq!(hit_at(layout, 230.0, 126.0), Some(Control::DropUnit(0)));
        assert_eq!(hit_at(layout, 366.0, 126.0), Some(Control::Background));
        layout.drop_list = Some(list(1, 0.0));
        assert_eq!(hit_at(layout, 230.0, 146.0), Some(Control::Background));
    }

    fn player_row(index: u32) -> PlayerRow {
        PlayerRow {
            id: InternedId::from_index(index),
            name: format!("Player {index}"),
            team: None,
            affiliation: String::new(),
            color: [0; 3],
            credits: 0,
            power: 0,
            miners: 0,
            production: String::new(),
        }
    }

    #[test]
    fn drop_owners_list_self_once_and_can_scroll_to_other_players() {
        let players: Vec<_> = (1..=12).map(player_row).collect();
        let owners = DropOwners {
            player: players[2].id,
            neutral: true,
        };
        let choices = owners.choices(&players).collect::<Vec<_>>();
        assert_eq!(
            choices[..3],
            [
                DropOwner::Player,
                DropOwner::Neutral,
                DropOwner::House(players[0].id)
            ]
        );
        assert!(!choices.contains(&DropOwner::House(players[2].id)));

        let list = DropList {
            tabs: DropTabs::new(0, 4),
            owners: Some(owners),
            scroll: ScrollRows::new(choices.len(), 100.0),
            armed: false,
        };
        assert_eq!(
            drop_hit(list, [18, 306], &players),
            Some(Control::DropOwner(DropOwner::House(players[11].id)))
        );
        assert_eq!(
            drop_hit(list, [18, 326], &players),
            Some(Control::Background)
        );
    }

    #[test]
    fn display_only_and_loan_layouts_keep_controls_in_their_rows() {
        let mut layout = Layout::new([0, 0, 640, 360], 1.0, true, 0, None, None, None).unwrap();
        assert_eq!(hit_at(layout, 160.0, 12.0), Some(Control::Open));
        assert_eq!(hit_at(layout, 52.0, 58.0), Some(Control::Shroud));
        assert_eq!(hit_at(layout, 52.0, 80.0), Some(Control::Intel));
        assert_eq!(hit_at(layout, 52.0, 120.0), None);

        layout.actions = Some(player_actions(0));
        assert_eq!(hit_at(layout, 243.0, 123.0), Some(Control::BorrowUnits));
        assert_eq!(hit_at(layout, 56.0, 149.0), Some(Control::Protection));
        assert_eq!(hit_at(layout, 290.0, 149.0), Some(Control::Protection));
        assert_eq!(
            hit_at(layout, 290.0, 197.0),
            Some(Control::ProtectionOption(
                ProtectionEffect::SuperweaponImmunity
            ))
        );
        assert_eq!(hit_at(layout, 56.0, 211.0), Some(Control::Background));
        assert_eq!(hit_at(layout, 56.0, 227.0), Some(Control::AirStrikes));
        assert_eq!(hit_at(layout, 244.0, 227.0), Some(Control::UnlimitedSupers));

        layout.actions = Some(player_actions(1));
        assert_eq!(hit_at(layout, 243.0, 149.0), Some(Control::ReturnAll));
        assert_eq!(hit_at(layout, 56.0, 149.0), Some(Control::Background));
        assert_eq!(hit_at(layout, 56.0, 173.0), Some(Control::Protection));
        for (index, (mode, _)) in PROTECTION_OPTIONS.into_iter().enumerate() {
            let [x, y, _, _] = protection_option(ACTION_ROW + 2 * ROW, index);
            assert_eq!(
                hit_at(layout, (x + 5) as f32, (y + 5) as f32),
                Some(Control::ProtectionOption(mode))
            );
        }
        assert_eq!(hit_at(layout, 56.0, 275.0), Some(Control::StrikeMenu));
        assert_eq!(hit_at(layout, 56.0, 302.0), Some(Control::OpenDropPicker));
        layout.strike_menu = Some(StrikeRows {
            total: 8,
            first: 2,
            count: 3,
        });
        assert_eq!(hit_at(layout, 56.0, 302.0), Some(Control::StrikeChoice(2)));
        assert_eq!(hit_at(layout, 56.0, 326.0), Some(Control::StrikeChoice(3)));
    }

    #[test]
    fn narrow_viewport_reserves_space_for_a_player_filter_row() {
        let mut layout = Layout::new(
            [20, 40, 320, 200],
            1.5,
            true,
            12,
            None,
            Some(player_actions(1)),
            Some(Submenu::PlayerFilter(Dropdown::Markers)),
        )
        .unwrap();
        layout.fit_house_rows(240, 12, 20);
        assert!(layout.dropdown_count > 0);
        assert_eq!(layout.dropdown_offset + layout.dropdown_count, 12);
        let [_, y, _, height] = layout.air_drop();
        assert!(layout.raster().point([0.0, (y + height) as f32])[1] < 240.0);
    }

    #[test]
    fn dropdown_targets_the_scrolled_player() {
        let players: Vec<_> = (1..=12).map(player_row).collect();
        let mut layout = Layout::new(
            [100, 60, 880, 540],
            1.0,
            true,
            players.len(),
            Some(3),
            Some(player_actions(1)),
            Some(Submenu::PlayerFilter(Dropdown::Markers)),
        )
        .unwrap();
        layout.dropdown_offset = 3;
        layout.dropdown_count = 5;
        layout.card_heights[0] = STRIP_HEIGHT;
        let hit = |x, y| layout.hit(layout.raster().point([x, y]), &players);
        assert_eq!(
            hit(220.0, 107.0),
            Some(Control::House(Dropdown::Markers, players[3].id))
        );
        assert_eq!(
            hit(220.0, 141.0),
            Some(Control::House(Dropdown::Markers, players[4].id))
        );
        assert_eq!(hit(300.0, 55.0), Some(Control::Switch(Dropdown::Markers)));
        assert_eq!(hit(360.0, 55.0), Some(Control::Dropdown(Dropdown::Markers)));
        assert_eq!(hit(360.0, 79.0), Some(Control::Dropdown(Dropdown::Psychic)));
        assert_eq!(
            hit(250.0, (layout.actions_y() + 10) as f32),
            Some(Control::BorrowUnits)
        );
        assert_eq!(
            hit(250.0, (layout.actions_y() + ROW + 10) as f32),
            Some(Control::ReturnAll)
        );
        assert_eq!(hit(5.0, -75.0), Some(Control::IntelCard));
    }
}
