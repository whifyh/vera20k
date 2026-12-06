//! Match-local Yuri player intelligence and its battlefield controls.
//! House facts come from a committed world. Drawing and input share the same
//! window-pixel layout, independently of the world camera.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::house_ui::{HouseUiSources, country_display_name};
use super::window_ui::{self, WindowPass};
use crate::app::input::{commands::queue_battlefield_assist, dispatch::selected_in_order};
use crate::app::match_runtime::sim_host::SimWrite;
use crate::app::match_runtime::state::MatchState;
use crate::app::persistence::options_profile::RetailOptionsProfile;
use crate::app::renderer_state::RendererState;
use crate::app::strings::Strings;
use crate::app::{AppState, PlatformState};
use crate::render::batch::{InstanceBufferPool, SpriteInstance};
use crate::render::bit_font::{BitFont, TextRaster};
use crate::render::shell_text::{ScissorRect, TextRect};
use crate::rules::object_type::{ObjectCategory, ObjectType};
use crate::rules::ruleset::{RuleSet, SideIdx};
use crate::sim::ai_buildable::CountryBuildMasks;
use crate::sim::intern::InternedId;
use crate::sim::world::{
    BattlefieldAssistAction, PlayerProtection, ProtectionResponse, Simulation,
};
use crate::skirmish_launch::LaunchTeam;
use crate::ui::game_screen::GameScreen;

/// About twice per second at normal speed. The collapsed panel never reads
/// production or formats rows. Marker eligibility follows every committed tick.
const SAMPLE_FRAMES: u64 = 12;
const WIDTH: i32 = 384;
const TITLE: i32 = 32;
const DISPLAY_MENU_HEIGHT: i32 = 96;
const DROP_ROW: i32 = 173;
const MIG_ROW: i32 = 200;
const ACTION_MENU_HEIGHT: i32 = 231;
const DROP_LIST_TOP: i32 = 90;
const DROP_FOOTER: i32 = 205;
const DROP_LIST_ROW: i32 = 23;
const DROP_PAGE_SIZE: usize = 10;
const DROP_FACTION_COLUMNS: usize = 4;
const DROP_FACTION_WIDTH: i32 = 91;
const DROP_CATEGORIES: [(ObjectCategory, &str); 3] = [
    (ObjectCategory::Infantry, "VERA:YuriDropInfantry"),
    (ObjectCategory::Vehicle, "VERA:YuriDropVehicles"),
    (ObjectCategory::Aircraft, "VERA:YuriDropAircraft"),
];
const PROTECTION_ROW: i32 = 119;
const CONTROL_HEIGHT: i32 = 25;
const MODE_X: i32 = 202;
const MODE_WIDTH: i32 = 56;
const PROTECTION_MODES: [(ProtectionResponse, &str); 3] = [
    (ProtectionResponse::Stop, "VERA:YuriProtectionStop"),
    (ProtectionResponse::Berserk, "VERA:YuriProtectionBerserk"),
    (ProtectionResponse::Retreat, "VERA:YuriProtectionRetreat"),
];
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
const CONTROL_FILL: [f32; 3] = [0.09, 0.16, 0.13];

#[derive(Default)]
pub(crate) struct YuriAssistant {
    open: bool,
    shroud_disabled: bool,
    intel_open: bool,
    intel_offset: usize,
    markers_disabled: bool,
    dropdown: Option<Dropdown>,
    dropdown_offset: usize,
    pointer: [Option<Control>; 3],
    drop_picker: Option<DropPicker>,
    drop_faction: usize,
    armed_drop: Option<DropUnit>,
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
    pub(crate) fn markers_active(&self) -> bool {
        !self.markers_disabled && self.enemies.values().any(|enabled| *enabled)
    }

    pub(crate) fn marks(&self, house: InternedId) -> bool {
        !self.markers_disabled && self.enemies.get(&house).copied().unwrap_or(false)
    }

    pub(crate) fn shroud_disabled(&self) -> bool {
        self.shroud_disabled
    }

    pub(crate) fn set_shroud_disabled(&mut self, value: bool) {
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
            self.drop_picker = None;
            self.armed_drop = None;
            self.drop_pressed = false;
        }
        self.next_sample = None;
        self.changed();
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

pub(crate) fn capture(state: &mut AppState) {
    if super::yuri_shroud::available(state) {
        capture_match(&mut state.match_state, &state.strings);
    }
}

pub(crate) fn capture_match(matched: &mut MatchState, strings: &Strings) {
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
    matched: &MatchState,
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
    let names = HouseUiSources::from_state(matched, Some(rules), strings.table(), &computer);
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
                        let letter = crate::app::frontend::skirmish_shell_render::combo_item_label(
                            Some(rules),
                            strings,
                            crate::ui::skirmish_shell::SkirmishComboItem::Team(i32::from(team)),
                        );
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

#[derive(Clone)]
struct DropUnit {
    index: u32,
    id: String,
    name: String,
}

struct DropPicker {
    factions: Vec<DropFaction>,
    category: ObjectCategory,
    units: Vec<DropUnit>,
    page: usize,
}

impl DropPicker {
    fn page_count(&self) -> usize {
        self.units.len().div_ceil(DROP_PAGE_SIZE).max(1)
    }

    fn turn_page(&mut self, forward: bool) {
        self.page = if forward {
            (self.page + 1).min(self.page_count() - 1)
        } else {
            self.page.saturating_sub(1)
        };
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
    ProtectionMode(ProtectionResponse),
    ReturnAll,
    UnlimitedSupers,
    MigStrikes,
    OpenDropPicker,
    CloseDropPicker,
    CancelDrop,
    DropFaction(usize),
    DropFactionPage(bool),
    DropCategory(ObjectCategory),
    DropPage(bool),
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
    mig_strikes: bool,
    borrowed: usize,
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
    drop_tabs: Option<DropTabs>,
    dropdown: Option<Dropdown>,
    dropdown_offset: usize,
    dropdown_count: usize,
}

impl Layout {
    fn new(
        tactical: [u32; 4],
        density: f32,
        open: bool,
        count: usize,
        intel: bool,
        intel_offset: usize,
        actions: Option<ActionState>,
    ) -> Option<Self> {
        let [x, y, w, h] = tactical;
        let available_height = h.saturating_sub(16) as f32;
        let menu_height = match (open, actions.is_some()) {
            (false, _) => TITLE,
            (true, true) => ACTION_MENU_HEIGHT,
            (true, false) => DISPLAY_MENU_HEIGHT,
        };
        let strip_height = if intel { STRIP_HEIGHT } else { 0 };
        let scale = density
            .min(w.saturating_sub(16) as f32 / WIDTH as f32)
            .min(available_height / (strip_height + menu_height + 4) as f32);
        if scale < 0.5 {
            return None;
        }
        Some(Self {
            origin: [x as f32 + 8.0, y as f32 + 8.0 + strip_height as f32 * scale],
            scale,
            open,
            intel,
            intel_offset: intel_offset.min(count.saturating_sub(STRIP_PLAYERS)),
            strip_width: (w.saturating_sub(16) as f32 / scale) as i32,
            strip_height: STRIP_HEIGHT,
            card_heights: [0; STRIP_PLAYERS],
            actions,
            drop_tabs: None,
            dropdown: None,
            dropdown_offset: 0,
            dropdown_count: 0,
        })
    }

    fn menu_height(self) -> i32 {
        if self.actions.is_some() {
            ACTION_MENU_HEIGHT
        } else {
            DISPLAY_MENU_HEIGHT
        }
    }

    fn raster(self) -> TextRaster {
        TextRaster {
            scale: self.scale,
            origin: self.origin,
            camera: [0.0; 2],
        }
    }

    fn hit(self, point: [f32; 2], rows: &[PlayerRow]) -> Option<Control> {
        let [x, y] =
            [0, 1].map(|axis| ((point[axis] - self.origin[axis]) / self.scale).floor() as i32);
        if self.intel && x >= 0 && x < self.strip_width && (-self.strip_height..0).contains(&y) {
            let width = (self.strip_width / STRIP_PLAYERS as i32).max(1);
            let index = (x / width) as usize;
            if index >= STRIP_PLAYERS || y >= -self.strip_height + self.card_heights[index] {
                return None;
            }
            return Some(Control::IntelCard);
        }
        if y < 0 || x < 0 {
            return None;
        }
        if !self.open {
            return (x < 126 && y < TITLE).then_some(Control::Open);
        }
        let menu_height = self.menu_height();
        if let Some(tabs) = self.drop_tabs {
            if x >= WIDTH || y >= menu_height {
                return None;
            }
            return Some(match (x, y) {
                (346..=383, 0..=31) => Control::CloseDropPicker,
                (276..=307, 3..=27) if tabs.next(false).is_some() => {
                    Control::DropFactionPage(false)
                }
                (312..=343, 3..=27) if tabs.next(true).is_some() => Control::DropFactionPage(true),
                (10..=373, 34..=58) => {
                    let index = tabs.start + ((x - 10) / DROP_FACTION_WIDTH) as usize;
                    if index < tabs.count {
                        Control::DropFaction(index)
                    } else {
                        Control::Background
                    }
                }
                (10..=373, 61..=85) => {
                    Control::DropCategory(DROP_CATEGORIES[(x as usize - 10) / 122].0)
                }
                (10..=373, DROP_LIST_TOP..=204) => {
                    let row = ((y - DROP_LIST_TOP) / DROP_LIST_ROW) as usize;
                    Control::DropUnit(row * 2 + usize::from(x >= 192))
                }
                (10..=147, DROP_FOOTER..=224) => Control::DropPage(false),
                (236..=373, DROP_FOOTER..=224) => Control::DropPage(true),
                _ => Control::Background,
            });
        }
        if let Some(dropdown) = self.dropdown
            && (202..374).contains(&x)
            && y >= menu_height
            && y < menu_height + self.dropdown_count as i32 * 36
        {
            let index = self.dropdown_offset + ((y - menu_height) / 36) as usize;
            return rows.get(index).map(|row| Control::House(dropdown, row.id));
        }
        if x >= WIDTH || y >= menu_height {
            return None;
        }
        if self.actions.is_some() && (PROTECTION_ROW..PROTECTION_ROW + CONTROL_HEIGHT).contains(&y)
        {
            if (10..194).contains(&x) {
                return Some(Control::Protection);
            }
            if let Ok(offset) = usize::try_from(x - MODE_X)
                && let Some((mode, _)) = PROTECTION_MODES.get(offset / MODE_WIDTH as usize)
            {
                return Some(Control::ProtectionMode(*mode));
            }
        }
        Some(match (x, y) {
            (346..=383, 0..=31) => Control::Open,
            (10..=193, 38..=62) => Control::Shroud,
            (202..=225, 38..=62) => Control::Switch(Dropdown::Markers),
            (226..=373, 38..=62) => Control::Dropdown(Dropdown::Markers),
            (10..=193, 65..=89) => Control::Intel,
            (202..=225, 65..=89) => Control::Switch(Dropdown::Psychic),
            (226..=373, 65..=89) => Control::Dropdown(Dropdown::Psychic),
            (10..=193, 92..=116) if self.actions.is_some() => Control::ForceOrders,
            (10..=193, DROP_ROW..=197) if self.actions.is_some() => Control::OpenDropPicker,
            (202..=373, DROP_ROW..=197) if self.actions.is_some() => Control::UnlimitedSupers,
            (10..=193, MIG_ROW..=224) if self.actions.is_some() => Control::MigStrikes,
            (202..=373, 92..=116) if self.actions.is_some() => Control::BorrowUnits,
            (202..=373, 146..=170) if self.actions.is_some_and(|actions| actions.borrowed > 0) => {
                Control::ReturnAll
            }
            _ => Control::Background,
        })
    }
}

fn assist_player(matched: &MatchState) -> Option<(&Simulation, i8, InternedId)> {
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
        mig_strikes: sim.battlefield_mig_enabled(),
    })
}

fn layout(state: &AppState) -> Option<(Layout, ScissorRect)> {
    layout_for(
        &state.platform,
        &state.renderer,
        &state.frontend.screen,
        &state.match_state,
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
        || crate::app::input::campaign_input::is_locked(matched)
        || crate::app::input::layout_edit::active(presentation)
        || !super::yuri_shroud::available_for(platform, screen, matched)
    {
        return None;
    }
    let (x, y, w, h) = crate::app::input::camera::tactical_viewport_px(
        platform,
        renderer,
        screen,
        presentation,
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
        assistant.intel_open,
        assistant.intel_offset,
        action_state(matched),
    )
    .map(|mut layout| {
        if layout.intel {
            let font = &renderer.bit_font;
            let width = (layout.strip_width / STRIP_PLAYERS as i32).max(1);
            let max_height =
                ((clip.h as f32 / layout.scale) as i32 - layout.menu_height() - 60).max(40);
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
        layout.drop_tabs = assistant
            .drop_picker
            .as_ref()
            .filter(|_| layout.open && layout.actions.is_some())
            .map(|picker| DropTabs::new(assistant.drop_faction, picker.factions.len()));
        layout.dropdown = assistant
            .dropdown
            .filter(|_| layout.open && layout.drop_tabs.is_none());
        layout.dropdown_count = (((clip.y + clip.h) as f32 - layout.origin[1]) / layout.scale
            - layout.menu_height() as f32)
            .max(0.0) as usize
            / 36;
        layout.dropdown_count = layout.dropdown_count.min(8).min(assistant.rows.len());
        layout.dropdown_offset = assistant
            .dropdown_offset
            .min(assistant.rows.len().saturating_sub(layout.dropdown_count));
        (layout, clip)
    })
}

pub(crate) fn marker_text_scale(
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
        .point([input.cursor_x, input.cursor_y])
}

pub(crate) fn pointer(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    let index = match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        _ => return false,
    };
    let hit = layout(state).and_then(|(layout, _)| {
        layout.hit(
            cursor(state),
            &state.match_state.match_presentation.yuri_assistant.rows,
        )
    });
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    if pressed {
        if button == MouseButton::Right
            && (assistant.armed_drop.is_some() || assistant.drop_picker.is_some())
        {
            assistant.pointer[index] = Some(Control::CancelDrop);
            cancel_drop(state);
            return true;
        }
        assistant.pointer[index] = hit;
        return hit.is_some();
    }
    let Some(down) = assistant.pointer[index].take() else {
        return false;
    };
    if button == MouseButton::Left && hit == Some(down) {
        activate(state, down);
    }
    true
}

pub(crate) fn wheel(state: &mut AppState, lines: f32) -> bool {
    let Some((layout, _)) = layout(state) else {
        return false;
    };
    let position = cursor(state);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    let hit = layout.hit(position, &assistant.rows);
    if layout.drop_tabs.is_some() && hit.is_some_and(|hit| hit != Control::IntelCard) {
        if lines != 0.0 {
            if let Some(picker) = assistant.drop_picker.as_mut() {
                picker.turn_page(lines < 0.0);
            }
            assistant.changed();
            state.platform.window.request_redraw();
        }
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

pub(crate) fn toggle_panel(state: &mut AppState) -> bool {
    if layout(state).is_none() {
        return false;
    }
    activate(state, Control::Open);
    true
}

pub(crate) fn cancel_pointer(matched: &mut MatchState) {
    let assistant = &mut matched.match_presentation.yuri_assistant;
    assistant.pointer = [None; 3];
    assistant.drop_pressed = false;
}

pub(crate) fn assist_key(state: &mut AppState, key: KeyCode, repeat: bool) -> bool {
    let mig = key == KeyCode::KeyJ;
    if !matches!(key, KeyCode::KeyL | KeyCode::KeyK | KeyCode::KeyJ) {
        return false;
    }
    if !assist_player(&state.match_state).is_some_and(|(sim, source, _)| {
        if mig {
            sim.battlefield_mig_enabled()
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
            crate::app::shell_rules::RulesSource::of(
                state.frontend.shell_route,
                &state.frontend.screen,
            ),
            &state.shell_rules,
            &state.match_state.sim_runtime,
        );
        let selected = selected_in_order(&state.match_state, rules);
        if let Some((sim, _, house)) = assist_player(&state.match_state) {
            let actions = if mig {
                sim.battlefield_mig_actions(selected)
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

pub(crate) fn drop_is_armed(matched: &MatchState) -> bool {
    matched
        .match_presentation
        .yuri_assistant
        .armed_drop
        .is_some()
        && assist_player(matched).is_some()
}

pub(crate) fn cancel_drop(state: &mut AppState) -> bool {
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    let picker = assistant.drop_picker.take().is_some();
    let armed = assistant.armed_drop.take().is_some();
    if picker || armed {
        assistant.changed();
        state.platform.window.request_redraw();
    }
    picker || armed
}

pub(crate) fn drop_pointer(
    state: &mut AppState,
    button: MouseButton,
    pressed: bool,
    minimap: bool,
) -> bool {
    if button != MouseButton::Left {
        return false;
    }
    let armed = drop_is_armed(&state.match_state);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    if pressed {
        assistant.drop_pressed = armed;
        return armed;
    }
    if !std::mem::take(&mut assistant.drop_pressed) {
        return false;
    }
    let Some(unit) = assistant
        .armed_drop
        .as_ref()
        .filter(|_| armed)
        .map(|unit| unit.index)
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
    let matched = &state.match_state;
    let Some((sim, _, _)) = assist_player(matched) else {
        return true;
    };
    let cell = if minimap {
        crate::app::presentation::sidebar_render::minimap_input_target(
            &state.platform,
            &state.renderer,
            &state.frontend,
            matched,
            matched
                .sim_runtime
                .runtime()
                .map(|runtime| &runtime.resources.rules),
            &state.settings,
        )
        .map(|target| target.cell)
    } else {
        Some(
            crate::app::match_runtime::sim_tick::screen_point_to_world_cell(
                matched,
                matched.input.cursor_x,
                matched.input.cursor_y,
            ),
        )
    };
    if let Some(cell) = cell.filter(|&cell| sim.battlefield_airdrop_contains(cell)) {
        queue_battlefield_assist(state, [BattlefieldAssistAction::AirDrop { unit, cell }]);
    }
    true
}

fn open_drop_picker(state: &mut AppState, faction_index: usize, category: ObjectCategory) {
    if assist_player(&state.match_state).is_none() {
        return;
    }
    let Some(runtime) = state.match_state.sim_runtime.runtime() else {
        return;
    };
    let rules = &runtime.resources.rules;
    let countries = DropFaction::countries(rules);
    let factions = DropFaction::tabs(rules, &countries);
    let faction_index = faction_index.min(factions.len() - 1);
    let faction = factions[faction_index];
    let mut units: Vec<_> = rules
        .all_objects()
        .enumerate()
        .filter(|(_, ty)| ty.category == category && faction.includes(rules, &countries, ty))
        .map(|(index, ty)| DropUnit {
            index: index as u32,
            id: ty.id.clone(),
            name: ty
                .ui_name
                .as_ref()
                .map_or_else(|| ty.id.clone(), |key| state.strings.label(key, &ty.id)),
        })
        .collect();
    units.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    assistant.dropdown = None;
    assistant.armed_drop = None;
    assistant.drop_faction = faction_index;
    assistant.drop_picker = Some(DropPicker {
        factions,
        category,
        units,
        page: 0,
    });
    assistant.changed();
}

fn activate(state: &mut AppState, control: Control) {
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    match control {
        Control::Background | Control::IntelCard => return,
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
            let faction = assistant.drop_faction;
            open_drop_picker(state, faction, ObjectCategory::Infantry);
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
        Control::CloseDropPicker => {
            assistant.drop_picker = None;
        }
        Control::CancelDrop => {
            cancel_drop(state);
        }
        Control::DropPage(forward) => {
            if let Some(picker) = assistant.drop_picker.as_mut() {
                picker.turn_page(forward);
                assistant.changed();
            }
        }
        Control::DropUnit(index) => {
            if let Some(unit) = assistant
                .drop_picker
                .as_ref()
                .and_then(|picker| picker.units.get(picker.page * DROP_PAGE_SIZE + index))
            {
                assistant.armed_drop = Some(unit.clone());
                assistant.drop_picker = None;
            }
        }
        Control::ForceOrders
        | Control::UnlimitedSupers
        | Control::MigStrikes
        | Control::BorrowUnits
        | Control::ReturnAll
        | Control::Protection
        | Control::ProtectionMode(_) => {
            if let Some(actions) = action_state(&state.match_state) {
                let action = match control {
                    Control::ForceOrders => {
                        BattlefieldAssistAction::SetForce(!actions.force_orders)
                    }
                    Control::BorrowUnits => {
                        BattlefieldAssistAction::SetBorrow(!actions.borrow_units)
                    }
                    Control::MigStrikes => {
                        BattlefieldAssistAction::SetMigStrikes(!actions.mig_strikes)
                    }
                    Control::UnlimitedSupers => {
                        BattlefieldAssistAction::SetUnlimitedSupers(!actions.unlimited_supers)
                    }
                    Control::Protection => {
                        BattlefieldAssistAction::SetProtectionEnabled(!actions.protection.enabled)
                    }
                    Control::ProtectionMode(mode) if mode != actions.protection.response => {
                        BattlefieldAssistAction::SetProtectionResponse(mode)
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

pub(crate) fn visible(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    settings: &RetailOptionsProfile,
) -> bool {
    layout_for(platform, renderer, screen, matched, settings).is_some()
}

pub(crate) fn draw_panel(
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
        .selection_overlay
        .as_ref()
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
    let mut label = |value: &str, x: i32, y: i32, width: u32, tint| {
        text.extend(font.fitted(font.fit_line(value, width), |font| {
            let value = font.truncate_to_width(value, width);
            font.build_text(&value, x as f32, y as f32, 1.0, 0.0, tint, [0.0; 2])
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
        panel_card(&mut rect, 0, 0, 126, TITLE, ACCENT);
        label(&tr("VERA:YuriPanel"), 10, 7, 98, ACCENT);
        label("+", 112, 7, 10, SUBTLE);
    } else if let (Some(picker), Some(tabs), Some(runtime)) = (
        assistant.drop_picker.as_ref(),
        layout.drop_tabs,
        host.runtime(),
    ) {
        panel_card(&mut rect, 0, 0, WIDTH, ACTION_MENU_HEIGHT, ACCENT);
        label(&tr("VERA:YuriAirDrop"), 10, 7, 260, ACCENT);
        label("×", 357, 7, 20, TEXT);
        for (forward, x, glyph) in [(false, 276, "‹"), (true, 312, "›")] {
            if tabs.next(forward).is_some() {
                rect([x, 3, 32, 25], CONTROL_FILL, 0.72);
                label(glyph, x + 12, 7, 18, TEXT);
            }
        }
        for (column, index) in tabs.visible().enumerate() {
            let x = 10 + column as i32 * DROP_FACTION_WIDTH;
            rect([x, 34, DROP_FACTION_WIDTH - 2, 25], CONTROL_FILL, 0.72);
            if assistant.drop_faction == index {
                rect([x, 57, DROP_FACTION_WIDTH - 2, 2], ACCENT, 0.9);
            }
            let name = picker.factions[index].label(&runtime.resources.rules);
            label(&name, x + 6, 38, (DROP_FACTION_WIDTH - 14) as u32, TEXT);
        }
        for (index, (category, key)) in DROP_CATEGORIES.into_iter().enumerate() {
            let x = 10 + index as i32 * 122;
            rect([x, 61, 120, 25], CONTROL_FILL, 0.72);
            if picker.category == category {
                rect([x, 84, 120, 2], ACCENT, 0.9);
            }
            label(&tr(key), x + 6, 65, 108, TEXT);
        }
        for (index, unit) in picker
            .units
            .iter()
            .skip(picker.page * DROP_PAGE_SIZE)
            .take(DROP_PAGE_SIZE)
            .enumerate()
        {
            let x = 10 + (index % 2) as i32 * 182;
            let y = DROP_LIST_TOP + (index / 2) as i32 * DROP_LIST_ROW;
            rect([x, y, 180, DROP_LIST_ROW - 1], CONTROL_FILL, 0.72);
            let name = if unit.name == unit.id {
                unit.id.clone()
            } else {
                format!("{} ({})", unit.name, unit.id)
            };
            label(&name, x + 6, y + 3, 168, TEXT);
        }
        if picker.units.is_empty() {
            label(
                &tr("VERA:YuriDropEmpty"),
                16,
                DROP_LIST_TOP + 3,
                350,
                SUBTLE,
            );
        }
        for (x, key, enabled) in [
            (10, "VERA:YuriDropPrevious", picker.page > 0),
            (
                236,
                "VERA:YuriDropNext",
                picker.page + 1 < picker.page_count(),
            ),
        ] {
            rect([x, DROP_FOOTER, 138, 19], CONTROL_FILL, 0.72);
            label(
                &tr(key),
                x + 6,
                DROP_FOOTER,
                124,
                if enabled { TEXT } else { SUBTLE },
            );
        }
        label(
            &format!("{}/{}", picker.page + 1, picker.page_count()),
            160,
            DROP_FOOTER,
            68,
            SUBTLE,
        );
    } else {
        let menu_height = layout.menu_height();
        panel_card(&mut rect, 0, 0, WIDTH, menu_height, ACCENT);
        label(&tr("VERA:YuriPanel"), 10, 7, 290, ACCENT);
        label("×", 357, 7, 20, TEXT);
        for (x, y, width, active, key) in [
            (10, 38, 184, assistant.shroud_disabled, "VERA:YuriShroud"),
            (10, 65, 184, assistant.intel_open, "VERA:YuriIntel"),
        ] {
            rect([x, y, width, 25], CONTROL_FILL, 0.72);
            checkbox(&mut rect, x + 8, y + 6, active);
            label(&tr(key), x + 27, y + 4, 137, TEXT);
        }
        for (y, active, key) in [
            (38, !assistant.markers_disabled, "VERA:YuriMarkers"),
            (65, host.enemy_actions_on(), "VERA:YuriPsychicDetection"),
        ] {
            rect([202, y, 172, 25], CONTROL_FILL, 0.72);
            checkbox(&mut rect, 210, y + 6, active);
            label(&tr(key), 229, y + 4, 122, TEXT);
            label("v", 355, y + 4, 15, TEXT);
        }
        if let Some(actions) = layout.actions {
            for (x, width, active, text) in [
                (10, 184, actions.force_orders, "VERA:YuriForceOrders"),
                (202, 172, actions.borrow_units, "VERA:YuriBorrowUnits"),
            ] {
                rect([x, 92, width, 25], CONTROL_FILL, 0.72);
                checkbox(&mut rect, x + 8, 98, active);
                label(&tr(text), x + 27, 96, (width - 34) as u32, TEXT);
            }
            rect(
                [10, PROTECTION_ROW, 184, CONTROL_HEIGHT],
                CONTROL_FILL,
                0.72,
            );
            checkbox(
                &mut rect,
                18,
                PROTECTION_ROW + 6,
                actions.protection.enabled,
            );
            label(
                &tr("VERA:YuriProtection"),
                37,
                PROTECTION_ROW + 4,
                150,
                TEXT,
            );
            for (index, (mode, key)) in PROTECTION_MODES.into_iter().enumerate() {
                let x = MODE_X + index as i32 * MODE_WIDTH;
                let selected = mode == actions.protection.response;
                rect(
                    [x, PROTECTION_ROW, MODE_WIDTH - 1, CONTROL_HEIGHT],
                    CONTROL_FILL,
                    0.72,
                );
                if selected {
                    rect(
                        [x, PROTECTION_ROW + CONTROL_HEIGHT - 2, MODE_WIDTH - 1, 2],
                        ACCENT,
                        0.9,
                    );
                }
                label(
                    &tr(key),
                    x + 5,
                    PROTECTION_ROW + 4,
                    (MODE_WIDTH - 10) as u32,
                    if selected { ACCENT } else { SUBTLE },
                );
            }
            rect([10, DROP_ROW, 184, 25], CONTROL_FILL, 0.72);
            let drop_label = assistant.armed_drop.as_ref().map_or_else(
                || tr("VERA:YuriAirDrop"),
                |unit| tr("VERA:YuriDropArmed").replace("{unit}", &unit.name),
            );
            label(&drop_label, 18, DROP_ROW + 4, 168, ACCENT);
            rect([202, DROP_ROW, 172, 25], CONTROL_FILL, 0.72);
            checkbox(&mut rect, 210, DROP_ROW + 6, actions.unlimited_supers);
            label(
                &tr("VERA:YuriUnlimitedSupers"),
                229,
                DROP_ROW + 4,
                137,
                TEXT,
            );
            rect([10, MIG_ROW, 184, 25], CONTROL_FILL, 0.72);
            checkbox(&mut rect, 18, MIG_ROW + 6, actions.mig_strikes);
            label(&tr("VERA:YuriMigStrikes"), 37, MIG_ROW + 4, 150, TEXT);
            let count =
                tr("VERA:YuriBorrowedCount").replace("{count}", &actions.borrowed.to_string());
            label(&count, 18, 150, 170, SUBTLE);
            let can_return = actions.borrowed > 0;
            rect([202, 146, 172, 25], CONTROL_FILL, 0.72);
            label(
                &tr("VERA:YuriReturnAll"),
                212,
                150,
                152,
                if can_return { ACCENT } else { SUBTLE },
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
                let y = menu_height + index as i32 * 36;
                rect([202, y, 172, 36], [0.06, 0.12, 0.10], 0.97);
                let selected = match dropdown {
                    Dropdown::Markers => assistant.enemies.get(&row.id).copied().unwrap_or(false),
                    Dropdown::Psychic => host.shows_enemy_actions(row.id),
                };
                checkbox(&mut rect, 210, y + 5, selected);
                label(
                    &row.name,
                    229,
                    y + 3,
                    140,
                    row.color.map(|v| f32::from(v) / 255.0),
                );
                label(&row.affiliation, 229, y + 18, 137, SUBTLE);
            }
            if assistant.rows.len() > layout.dropdown_count && layout.dropdown_count > 0 {
                let height = layout.dropdown_count as i32 * 36;
                let thumb =
                    (height * layout.dropdown_count as i32 / assistant.rows.len() as i32).max(4);
                let travel = height - thumb;
                let offset = travel * layout.dropdown_offset as i32
                    / (assistant.rows.len() - layout.dropdown_count) as i32;
                rect([370, menu_height, 3, height], SUBTLE, 0.3);
                rect([370, menu_height + offset, 3, thumb], ACCENT, 0.9);
            }
        }
    }
    text.extend(queue_text);
    font.set_raster(restore);
    (fill, text)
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

fn checkbox(rect: &mut impl FnMut([i32; 4], [f32; 3], f32), x: i32, y: i32, on: bool) {
    rect([x, y, 13, 13], if on { ACCENT } else { SUBTLE }, 1.0);
    rect([x + 1, y + 1, 11, 11], [0.04, 0.09, 0.06], 1.0);
    if on {
        rect([x + 3, y + 3, 7, 7], ACCENT, 1.0);
    }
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
        let mut host = crate::app::match_runtime::sim_host::SimHost::default();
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
        let mut layout = Layout::new([100, 60, 880, 540], 1.5, true, 2, true, 0, None).unwrap();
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
    fn drop_picker_keeps_unit_cells_and_paging_inside_the_panel() {
        let actions = ActionState {
            force_orders: false,
            borrow_units: false,
            protection: PlayerProtection::default(),
            unlimited_supers: false,
            mig_strikes: false,
            borrowed: 0,
        };
        let mut layout =
            Layout::new([0, 0, 640, 360], 1.5, true, 0, false, 0, Some(actions)).unwrap();
        let hit = |layout: Layout, x, y| layout.hit(layout.raster().point([x, y]), &[]);
        assert_eq!(hit(layout, 18.0, 185.0), Some(Control::OpenDropPicker));
        assert_eq!(hit(layout, 212.0, 185.0), Some(Control::UnlimitedSupers));

        assert_eq!(hit(layout, 20.0, 211.0), Some(Control::MigStrikes));
        layout.drop_tabs = Some(DropTabs::new(0, 6));
        assert_eq!(hit(layout, 290.0, 40.0), Some(Control::DropFaction(3)));
        assert_eq!(
            hit(layout, 320.0, 12.0),
            Some(Control::DropFactionPage(true))
        );
        assert_eq!(hit(layout, 285.0, 12.0), Some(Control::Background));

        layout.drop_tabs = Some(DropTabs::new(4, 6));
        assert_eq!(hit(layout, 112.0, 40.0), Some(Control::DropFaction(5)));
        assert_eq!(hit(layout, 290.0, 40.0), Some(Control::Background));
        assert_eq!(
            hit(layout, 285.0, 12.0),
            Some(Control::DropFactionPage(false))
        );
        assert_eq!(hit(layout, 320.0, 12.0), Some(Control::Background));
        assert_eq!(
            hit(layout, 280.0, 66.0),
            Some(Control::DropCategory(ObjectCategory::Aircraft))
        );
        assert_eq!(hit(layout, 260.0, 192.0), Some(Control::DropUnit(9)));
        assert_eq!(hit(layout, 260.0, 216.0), Some(Control::DropPage(true)));
    }

    #[test]
    fn dropdown_targets_the_scrolled_player() {
        let players: Vec<_> = (1..=12)
            .map(|id| PlayerRow {
                id: InternedId::from_index(id),
                name: String::new(),
                team: None,
                affiliation: String::new(),
                color: [0; 3],
                credits: 0,
                power: 0,
                miners: 0,
                production: String::new(),
            })
            .collect();
        let actions = Some(ActionState {
            force_orders: false,
            borrow_units: false,
            borrowed: 1,
            protection: PlayerProtection::default(),
            unlimited_supers: false,
            mig_strikes: false,
        });
        let mut layout = Layout::new(
            [100, 60, 880, 540],
            1.5,
            true,
            players.len(),
            true,
            3,
            actions,
        )
        .unwrap();
        layout.dropdown = Some(Dropdown::Markers);
        layout.dropdown_offset = 3;
        layout.dropdown_count = 8;
        layout.card_heights[0] = STRIP_HEIGHT;
        let point = layout
            .raster()
            .point([210.0, (ACTION_MENU_HEIGHT + 4) as f32]);
        assert_eq!(
            layout.hit(point, &players),
            Some(Control::House(Dropdown::Markers, players[3].id))
        );
        assert_eq!(
            layout.hit(layout.raster().point([211.0, 45.0]), &players),
            Some(Control::Switch(Dropdown::Markers))
        );
        assert_eq!(
            layout.hit(layout.raster().point([240.0, 45.0]), &players),
            Some(Control::Dropdown(Dropdown::Markers))
        );
        assert_eq!(
            layout.hit(layout.raster().point([210.0, 104.0]), &players),
            Some(Control::BorrowUnits)
        );
        assert_eq!(
            layout.hit(layout.raster().point([210.0, 157.0]), &players),
            Some(Control::ReturnAll)
        );
        assert_eq!(
            layout.hit(layout.raster().point([18.0, 130.0]), &players),
            Some(Control::Protection)
        );
        for (index, (mode, _)) in PROTECTION_MODES.into_iter().enumerate() {
            let x = MODE_X + MODE_WIDTH * index as i32 + 3;
            assert_eq!(
                layout.hit(layout.raster().point([x as f32, 130.0]), &players),
                Some(Control::ProtectionMode(mode))
            );
        }
        assert_eq!(
            layout.hit(layout.raster().point([5.0, -75.0]), &players),
            Some(Control::IntelCard)
        );
    }
}
