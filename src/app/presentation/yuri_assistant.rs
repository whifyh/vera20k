//! Match-local Yuri player intelligence and its battlefield controls.
//! House facts come from a committed world. Drawing and input share the same
//! window-pixel layout, independently of the world camera.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use winit::event::MouseButton;

use super::house_ui::{HouseUiSources, country_display_name};
use super::window_ui::{self, WindowPass};
use crate::app::match_runtime::state::MatchState;
use crate::app::persistence::options_profile::RetailOptionsProfile;
use crate::app::renderer_state::RendererState;
use crate::app::strings::Strings;
use crate::app::{AppState, PlatformState};
use crate::render::batch::{InstanceBufferPool, SpriteInstance};
use crate::render::bit_font::{BitFont, TextRaster};
use crate::render::shell_text::{ScissorRect, TextRect};
use crate::sim::intern::InternedId;
use crate::skirmish_launch::LaunchTeam;
use crate::ui::game_screen::GameScreen;

/// About twice per second at normal speed. The collapsed panel never reads
/// production or formats rows. Marker eligibility follows every committed tick.
const SAMPLE_FRAMES: u64 = 12;
const WIDTH: i32 = 384;
const TITLE: i32 = 32;
const ROW_TOP: i32 = 84;
const ROW: i32 = 43;
const FOOTER: i32 = 27;
const MAX_ROWS: usize = 8;
const PREVIEW_TYPES: usize = 2;
const FILL_KEY: &str = "yuri_panel_fill";
const TEXT_KEY: &str = "yuri_panel_text";
const TEXT: [f32; 3] = [0.91, 0.95, 0.93];
const SUBTLE: [f32; 3] = [0.71, 0.79, 0.75];
const ACCENT: [f32; 3] = [0.81, 0.93, 0.59];

#[derive(Default)]
pub(crate) struct YuriAssistant {
    open: bool,
    shroud_disabled: bool,
    markers_disabled: bool,
    page: usize,
    pointer: [Option<Control>; 3],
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

    fn toggle_markers(&mut self) {
        self.markers_disabled = !self.markers_disabled;
        self.changed();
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
                .is_some_and(|house| active_house(sim, house) && enemy(sim, viewer, house.name()));
            changed |= !retained;
            retained
        });
        for house in sim
            .houses()
            .in_order()
            .filter(|house| active_house(sim, house))
        {
            let id = house.name();
            if let std::collections::hash_map::Entry::Vacant(entry) = self.enemies.entry(id)
                && enemy(sim, viewer, id)
            {
                entry.insert(!self.muted.contains(&id));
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
    color: [u8; 3],
    credits: i32,
    power: i32,
    miners: i32,
    production: String,
}

#[derive(Default)]
struct Production {
    current: Vec<InternedId>,
    extra: usize,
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
    let assistant = &mut matched.match_presentation.yuri_assistant;
    let changed = assistant.refresh_enemies(sim, viewer);
    let catalog = crate::i18n::catalog_revision();
    if !assistant.open
        || (!changed
            && assistant.next_sample.is_some_and(|next| now < next)
            && assistant.sample_language == catalog)
    {
        return;
    }
    let rows = player_rows(matched, strings, sim, &runtime.resources.rules, viewer);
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
    // Once for the whole roster. Inspect only each factory's head and FIFO
    // length, so a very long queue adds no work to opening the panel.
    for factory in sim.production().factories().iter_insertion_ordered() {
        let Some(house) = sim
            .houses()
            .get(&factory.owner())
            .filter(|house| active_house(sim, house))
        else {
            continue;
        };
        let entry = production.entry(house.name()).or_default();
        entry.extra = entry.extra.saturating_add(factory.queue().len());
        if let Some(object) = factory.object() {
            if entry.current.len() < PREVIEW_TYPES {
                entry.current.push(object.type_id);
            } else {
                entry.extra = entry.extra.saturating_add(1);
            }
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
                for &ty in &builds.current {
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
                        preview.push_str(" / ");
                    }
                    preview.push_str(&display);
                }
                if builds.extra != 0 {
                    use std::fmt::Write;
                    let _ = write!(preview, " +{}", builds.extra);
                }
            }
            PlayerRow {
                id,
                name,
                team: teams.get(&id).copied(),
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
enum Control {
    Background,
    Open,
    Shroud,
    All,
    House(InternedId),
    Page(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    origin: [f32; 2],
    scale: f32,
    page: usize,
    rows: usize,
    pages: usize,
    open: bool,
}

impl Layout {
    fn new(
        tactical: [u32; 4],
        density: f32,
        open: bool,
        page: usize,
        count: usize,
    ) -> Option<Self> {
        let [x, y, w, h] = tactical;
        let available_height = h.saturating_sub(16) as f32;
        let scale = density
            .min(w.saturating_sub(16) as f32 / WIDTH as f32)
            .min(available_height / (ROW_TOP + ROW + FOOTER) as f32);
        if scale < 0.5 {
            return None;
        }
        let usable_h = (available_height / scale) as i32;
        let rows = ((usable_h - ROW_TOP - FOOTER) / ROW).clamp(1, MAX_ROWS as i32) as usize;
        let pages = count.div_ceil(rows).max(1);
        Some(Self {
            origin: [x as f32 + 8.0, y as f32 + 8.0],
            scale,
            page: page.min(pages - 1),
            rows,
            pages,
            open,
        })
    }

    fn raster(self) -> TextRaster {
        TextRaster {
            scale: self.scale,
            origin: self.origin,
            camera: [0.0; 2],
        }
    }

    fn row_start(self) -> usize {
        self.page * self.rows
    }

    fn page_rows(self, rows: &[PlayerRow]) -> &[PlayerRow] {
        let start = self.row_start().min(rows.len());
        &rows[start..(start + self.rows).min(rows.len())]
    }

    fn hit(self, point: [f32; 2], rows: &[PlayerRow]) -> Option<Control> {
        let [x, y] =
            [0, 1].map(|axis| ((point[axis] - self.origin[axis]) / self.scale).floor() as i32);
        if y < 0 || x < 0 {
            return None;
        }
        if !self.open {
            return (x < 126 && y < TITLE).then_some(Control::Open);
        }
        let shown = self.page_rows(rows);
        let footer = ROW_TOP + shown.len() as i32 * ROW;
        if x >= WIDTH || y >= footer + FOOTER {
            return None;
        }
        Some(match (x, y) {
            (346..=383, 0..=31) => Control::Open,
            (10..=193, 38..=62) => Control::Shroud,
            (202..=373, 38..=62) => Control::All,
            (328..=374, y) if (ROW_TOP..footer).contains(&y) => {
                Control::House(shown[((y - ROW_TOP) / ROW) as usize].id)
            }
            (10..=86, y) if y >= footer && self.page > 0 => Control::Page(self.page - 1),
            (297..=373, y) if y >= footer && self.page + 1 < self.pages => {
                Control::Page(self.page + 1)
            }
            _ => Control::Background,
        })
    }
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
        density.clamp(1.0, 2.0),
        assistant.open,
        assistant.page,
        assistant.rows.len(),
    )
    .map(|layout| (layout, clip))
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
    let Some((layout, _)) = layout(state).filter(|(layout, _)| layout.open) else {
        return false;
    };
    let position = cursor(state);
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    if layout.hit(position, &assistant.rows).is_none() {
        return false;
    }
    let page = if lines > 0.0 {
        layout.page.saturating_sub(1)
    } else if lines < 0.0 {
        (layout.page + 1).min(layout.pages - 1)
    } else {
        layout.page
    };
    if page != layout.page {
        activate(state, Control::Page(page));
    }
    true
}

pub(crate) fn toggle_panel(state: &mut AppState) -> bool {
    if layout(state).is_none() {
        return false;
    }
    activate(state, Control::Open);
    true
}

pub(crate) fn cancel_pointer(matched: &mut MatchState) {
    matched.match_presentation.yuri_assistant.pointer = [None; 3];
}

fn activate(state: &mut AppState, control: Control) {
    let assistant = &mut state.match_state.match_presentation.yuri_assistant;
    match control {
        Control::Background => return,
        Control::Open => {
            assistant.set_open(!assistant.open);
            capture(state);
        }
        Control::Shroud => {
            super::yuri_shroud::toggle(state);
        }
        Control::All => assistant.toggle_markers(),
        Control::House(house) => assistant.toggle_house(house),
        Control::Page(page) => assistant.page = page,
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
        let (fill, text) = panel_instances(font, assistant, layout);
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

fn panel_instances(
    font: &BitFont,
    assistant: &YuriAssistant,
    layout: Layout,
) -> (Vec<SpriteInstance>, Vec<SpriteInstance>) {
    let raster = layout.raster();
    let restore = font.set_raster(raster);
    let mut fill = Vec::new();
    let mut text = Vec::new();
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
    if !layout.open {
        rect([0, 0, 126, TITLE], [0.09, 0.16, 0.13], 0.94);
        rect([0, 0, 2, TITLE], ACCENT, 1.0);
        label(&tr("VERA:YuriPanel"), 10, 7, 106, ACCENT);
    } else {
        let rows = layout.page_rows(&assistant.rows);
        let footer = ROW_TOP + rows.len() as i32 * ROW;
        rect([0, 0, WIDTH, footer + FOOTER], [0.036, 0.071, 0.061], 0.96);
        rect([0, 0, WIDTH, TITLE], [0.09, 0.16, 0.13], 1.0);
        rect([0, TITLE, WIDTH, 1], ACCENT, 0.8);
        label(&tr("VERA:YuriIntel"), 10, 7, 290, ACCENT);
        label("×", 357, 7, 20, TEXT);
        for (at, active, key) in [
            (10, assistant.shroud_disabled, "VERA:YuriShroud"),
            (202, !assistant.markers_disabled, "VERA:YuriMarkers"),
        ] {
            rect(
                [at, 38, if at == 10 { 184 } else { 172 }, 25],
                [0.11, 0.19, 0.16],
                1.0,
            );
            checkbox(&mut rect, at + 8, 44, active);
            label(&tr(key), at + 27, 42, 137, TEXT);
        }
        for (key, x, width) in [
            ("VERA:YuriPlayer", 17, 106),
            ("VERA:YuriTeam", 132, 43),
            ("VERA:YuriCredits", 181, 55),
            ("VERA:YuriPower", 244, 46),
            ("VERA:YuriMiners", 293, 36),
            ("VERA:YuriMark", 334, 38),
        ] {
            label(&tr(key), x, 66, width, SUBTLE);
        }
        let idle = tr("VERA:YuriIdle");
        for (index, row) in rows.iter().enumerate() {
            let y = ROW_TOP + index as i32 * ROW;
            let color = row.color.map(|value| f32::from(value) / 255.0);
            rect(
                [10, y, 364, ROW - 2],
                [0.12, 0.18, 0.15],
                if index % 2 == 0 { 0.8 } else { 0.46 },
            );
            rect([10, y, 3, ROW - 2], color, 1.0);
            label(&row.name, 17, y + 2, 109, color);
            if let Some(team) = row.team {
                let team = super::super_timer_groups::TeamKey::Named(team);
                label(&team.label(0), 135, y + 2, 37, TEXT);
            }
            label(&row.credits.to_string(), 181, y + 2, 57, TEXT);
            label(&row.power.to_string(), 244, y + 2, 43, TEXT);
            label(&row.miners.to_string(), 295, y + 2, 32, TEXT);
            if let Some(marked) = assistant.enemies.get(&row.id) {
                checkbox(&mut rect, 344, y + 5, *marked);
            }
            let production = if row.production.is_empty() {
                &idle
            } else {
                &row.production
            };
            label(production, 17, y + 21, 340, SUBTLE);
        }
        if layout.pages > 1 {
            if layout.page != 0 {
                label(&tr("VERA:YuriPrev"), 15, footer + 3, 75, ACCENT);
            }
            if layout.page + 1 < layout.pages {
                label(&tr("VERA:YuriNext"), 302, footer + 3, 66, ACCENT);
            }
            label(
                &format!("{} / {}", layout.page + 1, layout.pages),
                167,
                footer + 3,
                70,
                SUBTLE,
            );
        }
    }
    font.set_raster(restore);
    (fill, text)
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
        assistant.toggle_house(one);
        assert!(!assistant.refresh_enemies(&sim, Some(local)));
        assistant.toggle_markers();
        assert!(!assistant.marks(two));
        assistant.toggle_markers();
        assert!(!assistant.marks(one));
        assert!(assistant.marks(two));
        assistant.toggle_house(one);
        assert!(assistant.marks(one));
    }

    #[test]
    fn the_player_rows_page_in_the_same_window_coordinates_as_clicks() {
        let players: Vec<_> = (1..=30)
            .map(|id| PlayerRow {
                id: InternedId::from_index(id),
                name: String::new(),
                team: None,
                color: [0; 3],
                credits: 0,
                power: 0,
                miners: 0,
                production: String::new(),
            })
            .collect();
        let layout =
            Layout::new([100, 60, 880, 540], 1.5, true, usize::MAX, players.len()).unwrap();
        let point = layout.raster().point([350.0, ROW_TOP as f32 + 8.0]);
        assert_eq!(
            layout.hit(point, &players),
            Some(Control::House(players[layout.row_start()].id))
        );
        assert_eq!(
            layout.page_rows(&players).last().map(|row| row.id),
            players.last().map(|row| row.id)
        );
        assert!(layout.hit([99.0, 59.0], &players).is_none());
    }
}
