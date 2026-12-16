//! Player markers and object status badges over the tactical draw plan.

use std::ops::Range;

use super::render::draw_plan_lowering::{ObjectTexture, PlannedObjectInstance, PlannedObjects};
use super::world::PresentationMatch as MatchState;
use crate::app::PlatformState;
use crate::app::persistence::options_profile::RetailOptionsProfile;
use crate::app::presentation::display_members::ObjectKind;
use crate::app::presentation::frame::ObjectRecord;
use crate::app::renderer_state::RendererState;
use crate::app::strings::Strings;
use crate::map::entities::EntityCategory;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::{BitFont, TextRaster};
use crate::render::tactical_draw_plan::BuildingPieceKind;
use crate::render::terrain_draw::TerrainPiece;
use crate::sim::intern::InternedId;
use crate::ui::game_screen::GameScreen;
use crate::util::lookup_hash::LookupMap;

pub(crate) const SHAPES: &str = "yuri_marker_shapes";
pub(crate) const TEXT: &str = "yuri_marker_text";

// Work stays bounded even when the entire tactical view is packed with units.
const MAX_MARKERS: usize = 512;
const MAX_NAMES: usize = MAX_MARKERS;
const NAME_WIDTH: u32 = 96;

#[derive(Clone, Copy)]
enum StatusBadge {
    Borrowed,
    Neutralized,
    Poisoned,
    Weakened,
    MigTarget,
}

struct BadgeStyle {
    color: [f32; 3],
    strokes: &'static [[f32; 4]],
}

impl StatusBadge {
    fn style(self) -> BadgeStyle {
        match self {
            Self::Poisoned => BadgeStyle {
                color: [0.64, 1.0, 0.35],
                // A drop of poison.
                strokes: &[
                    [4.0, 1.0, 1.0, 1.0],
                    [3.0, 2.0, 3.0, 1.0],
                    [2.0, 3.0, 5.0, 3.0],
                    [3.0, 6.0, 3.0, 1.0],
                ],
            },
            Self::Weakened => BadgeStyle {
                color: [0.55, 0.76, 1.0],
                // Down arrow.
                strokes: &[
                    [4.0, 1.0, 1.0, 6.0],
                    [2.0, 4.0, 1.0, 1.0],
                    [6.0, 4.0, 1.0, 1.0],
                    [3.0, 5.0, 3.0, 1.0],
                ],
            },
            Self::MigTarget => BadgeStyle {
                color: [1.0, 0.69, 0.28],
                strokes: &[
                    [4.0, 1.0, 1.0, 2.0],
                    [4.0, 5.0, 1.0, 2.0],
                    [1.0, 3.0, 2.0, 1.0],
                    [6.0, 3.0, 2.0, 1.0],
                    [4.0, 3.0, 1.0, 1.0],
                ],
            },
            Self::Neutralized => BadgeStyle {
                color: [0.83, 0.76, 1.0],
                // Hourglass: the neutral allegiance expires.
                strokes: &[
                    [2.0, 1.0, 5.0, 1.0],
                    [3.0, 2.0, 3.0, 1.0],
                    [4.0, 3.0, 1.0, 2.0],
                    [3.0, 5.0, 3.0, 1.0],
                    [2.0, 6.0, 5.0, 1.0],
                ],
            },
            Self::Borrowed => BadgeStyle {
                color: [0.47, 0.97, 0.93],
                // Two arrows pointing in opposite directions.
                strokes: &[
                    [2.0, 2.0, 5.0, 1.0],
                    [6.0, 1.0, 1.0, 3.0],
                    [7.0, 2.0, 1.0, 1.0],
                    [2.0, 5.0, 5.0, 1.0],
                    [2.0, 4.0, 1.0, 3.0],
                    [1.0, 5.0, 1.0, 1.0],
                ],
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct MarkerInstances {
    pub(crate) shapes: Vec<SpriteInstance>,
    pub(crate) text: Vec<SpriteInstance>,
    // Glyph quads refer to this frame's atlas only. Keep the allocations,
    // and reuse one layout for every visible instance of the same type.
    glyphs: Vec<SpriteInstance>,
    names: LookupMap<(EntityCategory, InternedId), NameRun>,
    colors: LookupMap<InternedId, [f32; 3]>,
}

struct NameRun {
    width: f32,
    glyphs: Range<usize>,
}

#[derive(Clone, Copy)]
struct MarkerView {
    projection: TextRaster,
    // All four edges in the final frame or window's pixels, before its
    // UI camera translation.
    clip: [f32; 4],
    ui_translation: [f32; 2],
    size: f32,
    text_size: f32,
}

impl MarkerView {
    fn new(
        platform: &PlatformState,
        renderer: &RendererState,
        screen: &GameScreen,
        matched: &MatchState,
        settings: &RetailOptionsProfile,
    ) -> Self {
        let camera = renderer.batch_renderer.camera_uniform().camera_pos;
        let raster = super::window_ui::battlefield_raster(renderer, screen, *matched);
        let origin = raster.map_or([0.0; 2], |raster| raster.origin);
        let scale = raster.map_or(1.0, |raster| raster.scale);
        let (x, y, width, height) = crate::app::input::camera::tactical_viewport_px(
            platform,
            renderer,
            screen,
            matched.match_presentation.sidebar_layout_spec(),
            settings,
        );
        Self {
            projection: TextRaster {
                scale: matched.input.zoom_level() * scale,
                origin,
                camera,
            },
            clip: [
                origin[0] + x as f32 * scale,
                origin[1] + y as f32 * scale,
                origin[0] + (x + width) as f32 * scale,
                origin[1] + (y + height) as f32 * scale,
            ],
            ui_translation: if raster.is_some() { [0.0; 2] } else { camera },
            size: (height as f32 * scale / 720.0).clamp(1.25, 2.5),
            text_size: super::yuri_assistant::marker_text_scale(
                platform, renderer, screen, matched, settings,
            ),
        }
    }

    fn outline(self, bounds: [f32; 4]) -> Option<[f32; 4]> {
        let [x0, y0] = self.projection.point([bounds[0], bounds[1]]);
        let [x1, y1] = self.projection.point([bounds[2], bounds[3]]);
        let [left, top, right, bottom] = self.clip;
        if x0 >= right || x1 <= left || y0 >= bottom || y1 <= top {
            return None;
        }
        Some([
            x0.round() - 2.0,
            y0.round() - 2.0,
            x1.round() + 2.0,
            y1.round() + 2.0,
        ])
    }

    fn solid(self, [x, y, width, height]: [f32; 4], tint: [f32; 3], alpha: f32) -> SpriteInstance {
        SpriteInstance {
            position: [x + self.ui_translation[0], y + self.ui_translation[1]],
            size: [width, height],
            uv_size: [1.0; 2],
            tint,
            alpha,
            ..Default::default()
        }
    }
}

/// Called after the renderer's fog and object culling, before its art plan
/// lowers to GPU batches. The retained Display frame also supplies hidden units.
pub(crate) fn build(
    platform: &PlatformState,
    renderer: &RendererState,
    screen: &GameScreen,
    matched: &MatchState,
    strings: &Strings,
    settings: &RetailOptionsProfile,
    planned: &PlannedObjects,
    full_visibility: bool,
) {
    let presentation = &matched.match_presentation;
    let assistant = &presentation.yuri_assistant;
    let mut out = assistant.marker_instances.borrow_mut();
    out.shapes.clear();
    out.text.clear();
    if !super::yuri_shroud::available_for(platform, screen, matched)
        || presentation
            .effects()
            .chrono_screen()
            .overrides_tactical_draw()
    {
        return;
    }
    let host = &matched.sim_runtime;
    let Some(runtime) = host.presentation() else {
        return;
    };
    let sim = &runtime.simulation;
    let player_markers = assistant.markers_active();
    let borrowed_markers = sim.battlefield_assist_has_loans();
    let neutralized_markers = sim.battlefield_assist_has_neutralized();
    let debuff_markers = sim.battlefield_assist_has_debuffs();
    let mig_markers = sim.battlefield_strikes_have_targets();
    let status_markers = borrowed_markers || neutralized_markers || debuff_markers || mig_markers;
    if !player_markers && !status_markers {
        return;
    }
    let Some(frame) = presentation.frame(host) else {
        return;
    };
    let Some(viewer) = sim.session().current_house() else {
        return;
    };
    let current_sight_only = sim.session().game_options().fog_of_war;
    let sources = super::house_ui::HouseUiSources::new(
        presentation.house_color_map(),
        Some(&runtime.resources.rules),
        strings.table(),
        "",
    );
    let view = MarkerView::new(platform, renderer, screen, matched, settings);
    let font = &renderer.bit_font;
    let old_raster = font.set_raster(TextRaster::NATIVE);
    out.glyphs.clear();
    out.names.clear();
    out.colors.clear();
    let mut drawn = 0;
    let mut named = 0;
    // The draw plan holds only what this frame draws. A marked house's
    // hidden units — fully cloaked, submerged, disguised or `Invisible=` —
    // are not in it, so walk the Display members and give those a body box
    // of their own.
    // A weapon wave plans a second, body-less parent under its unit's id
    // after the object loop; the first parent is the body.
    let mut planned_by_id: LookupMap<u64, &PlannedObjectInstance> = LookupMap::default();
    for parent in planned.iter() {
        planned_by_id.entry(parent.parent.id).or_insert(parent);
    }
    for member in frame.display_members(sim).objects() {
        let ObjectKind::Record { slot, .. } = member.kind else {
            continue;
        };
        let Some(entity) = frame.record_at(slot) else {
            continue;
        };
        let hp = entity.health.current();
        let owner = entity.owner();
        let marks_house = player_markers && drawn < MAX_MARKERS && assistant.marks(owner);
        let borrowed = borrowed_markers && sim.battlefield_assist_is_borrowed(member.id, owner);
        let neutralized = neutralized_markers && sim.battlefield_assist_is_neutralized(member.id);
        let debuffs = if debuff_markers {
            sim.battlefield_assist_debuffs(member.id)
        } else {
            None
        };
        let mig_target = mig_markers && sim.battlefield_strike_is_target(member.id);
        if (!marks_house && !borrowed && !neutralized && debuffs.is_none() && !mig_target)
            || !marker_admits(entity)
        {
            continue;
        }
        // The stock draw plan also contains sprites that the A plane blacks out.
        // Our overlay runs after that plane, so it has to ask the cell gate.
        if !marker_cell_admits(viewer, sim, entity, full_visibility, current_sight_only) {
            continue;
        }
        let bounds = planned_by_id
            .get(&member.id)
            .copied()
            .and_then(|parent| body_bounds(planned, parent))
            .unwrap_or_else(|| hidden_body_bounds(presentation, sim, entity));
        let Some(outline) = view.outline(bounds) else {
            continue;
        };
        out.status_badges(
            view,
            outline,
            [
                borrowed.then_some(StatusBadge::Borrowed),
                neutralized.then_some(StatusBadge::Neutralized),
                debuffs
                    .is_some_and(|status| status.is_poisoned())
                    .then_some(StatusBadge::Poisoned),
                debuffs
                    .is_some_and(|status| status.is_weakened())
                    .then_some(StatusBadge::Weakened),
                mig_target.then_some(StatusBadge::MigTarget),
            ]
            .into_iter()
            .flatten(),
        );
        if !marks_house {
            continue;
        }
        let color = *out.colors.entry(owner).or_insert_with(|| {
            sources
                .text_rgb(sim, owner)
                .map(|c| 0.18 + 0.82 * f32::from(c) / 255.0)
        });
        let type_ref = entity.type_ref();
        let category = entity.category();
        let kind = sim.interner().object_type_in_category(
            type_ref,
            category.into(),
            &runtime.resources.rules,
        );
        out.corners_and_health(
            view,
            outline,
            color,
            hp,
            kind.map_or(hp, |kind| kind.strength),
        );
        if named < MAX_NAMES
            && out.name(font, view, outline, (category, type_ref), || {
                kind.and_then(|kind| kind.ui_name.as_deref())
                    .and_then(|key| strings.table()?.get(key))
                    .unwrap_or_else(|| sim.interner().resolve(type_ref))
            })
        {
            named += 1;
        }
        drawn += 1;
        if drawn == MAX_MARKERS && !status_markers {
            break;
        }
    }
    font.set_raster(old_raster);
}

/// Whether a record gets a marker at all: alive, out of limbo, not riding a
/// transport, not in a tunnel, not crashing or sinking, with positive HP.
/// Cloak, disguise and `Invisible=` are deliberately not asked: a marked
/// house's hidden units are marked too.
fn marker_admits(entity: &ObjectRecord) -> bool {
    entity.health.current() > 0
        && entity.is_object_alive()
        && !entity.in_limbo()
        && !entity.passenger_role.is_inside_transport()
        && !entity.in_tube
        && !entity.crash.is_crashing()
        && !entity.sinking.is_active()
}

/// Whether the local viewer sees the cell the marker would sit on. Fog still
/// hides a marker: the pass marks hidden units only where their cell shows.
fn marker_cell_admits(
    viewer: InternedId,
    sim: &crate::sim::world::Simulation,
    entity: &ObjectRecord,
    full_visibility: bool,
    current_sight_only: bool,
) -> bool {
    full_visibility
        || sim.fog().shows_objects_to(
            viewer,
            entity.position.rx(),
            entity.position.ry(),
            current_sight_only,
            sim.resolved_terrain(),
        )
}

/// A body box for a record the draw plan does not hold. The anchor is the one
/// the draw would use; a building also takes the atlas's type bounds, while
/// the other classes take a category-sized box.
fn hidden_body_bounds(
    presentation: &crate::app::presentation::state::MatchPresentationState,
    sim: &crate::sim::world::Simulation,
    entity: &ObjectRecord,
) -> [f32; 4] {
    let building_bounds = if entity.category() == EntityCategory::Structure {
        presentation
            .atlases()
            .sprite_atlas()
            .and_then(|atlas| atlas.building_type_bounds(sim.interner().resolve(entity.type_ref())))
    } else {
        None
    };
    hidden_body_box(entity, building_bounds)
}

fn hidden_body_box(entity: &ObjectRecord, building_bounds: Option<[i32; 4]>) -> [f32; 4] {
    let [sx, sy] = entity.pose.screen;
    if entity.category() == EntityCategory::Structure {
        let (sx, sy) = crate::render::locomotor_visual::building_art_anchor(sx, sy);
        if let Some([left, top, width, height]) = building_bounds {
            return [
                sx + left as f32,
                sy + top as f32,
                sx + (left + width) as f32,
                sy + (top + height) as f32,
            ];
        }
        return [sx - 24.0, sy - 48.0, sx + 24.0, sy];
    }
    let sy = sy - f32::from(entity.ion_blast_lift_pixels());
    let (half_width, height) = match entity.category() {
        EntityCategory::Infantry => (8.0, 20.0),
        EntityCategory::Aircraft => (15.0, 20.0),
        _ => (12.0, 24.0),
    };
    [sx - half_width, sy - height, sx + half_width, sy]
}

/// The body sprite's actual current position includes building offsets,
/// locomotor draw height, and the current viewer's pose. Shadows and
/// building attachments must not move a marker away from that body.
fn body_bounds(plan: &PlannedObjects, parent: &PlannedObjectInstance) -> Option<[f32; 4]> {
    let ordinary = plan.pieces(parent).iter().filter_map(|piece| {
        let body = matches!(
            piece.target,
            ObjectTexture::ShpPage(_)
                | ObjectTexture::UnitAtlasPage(_)
                | ObjectTexture::UnitPosePage(_)
                | ObjectTexture::TerrainShp(TerrainPiece::Body)
                | ObjectTexture::SpriteAtlasEdit(_, TerrainPiece::Body)
        ) && piece.instance.draw_state.fx_flags & crate::render::draw_state::FX_SHADOW
            == 0;
        body.then_some(&piece.instance)
    });
    let buildings = plan.building_pieces(parent).iter().filter_map(|piece| {
        matches!(
            piece.kind,
            BuildingPieceKind::Body | BuildingPieceKind::BuildupOrSpecial
        )
        .then_some(&piece.instance)
    });
    let mut bounds = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for sprite in ordinary.chain(buildings) {
        let [x, y] = sprite.position;
        let [width, height] = sprite.size;
        if sprite.alpha > 0.0 && width > 0.0 && height > 0.0 {
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(x + width);
            bounds[3] = bounds[3].max(y + height);
        }
    }
    bounds.iter().all(|edge| edge.is_finite()).then_some(bounds)
}

impl MarkerInstances {
    fn status_badges(
        &mut self,
        view: MarkerView,
        [_, top, right, _]: [f32; 4],
        badges: impl IntoIterator<Item = StatusBadge>,
    ) {
        let pixel = view.size.round();
        let width = 9.0 * pixel;
        let height = 8.0 * pixel;
        let [clip_left, clip_top, clip_right, clip_bottom] = view.clip;
        if width > clip_right - clip_left || height > clip_bottom - clip_top {
            return;
        }
        let y = (top + 3.0 * pixel).clamp(clip_top, clip_bottom - height);
        let mut x = (right - width - pixel).clamp(clip_left, clip_right - width);
        for badge in badges {
            if x < clip_left {
                break;
            }
            let style = badge.style();
            self.shapes
                .push(view.solid([x, y, width, height], [0.04, 0.08, 0.07], 0.95));
            self.shapes
                .extend(style.strokes.iter().map(|&[dx, dy, w, h]| {
                    view.solid(
                        [x + dx * pixel, y + dy * pixel, w * pixel, h * pixel],
                        style.color,
                        1.0,
                    )
                }));
            x -= width + pixel;
        }
    }

    fn corners_and_health(
        &mut self,
        view: MarkerView,
        [left, top, right, bottom]: [f32; 4],
        color: [f32; 3],
        hp: i32,
        strength: i32,
    ) {
        let width = right - left;
        let height = bottom - top;
        let arm = (width.min(height) * 0.25)
            .round()
            .clamp(4.0 * view.size, 9.0 * view.size);
        let line = view.size.round();
        for (x, horizontal) in [(left, left), (right - line, right - arm)] {
            for (y, vertical) in [(top, top + line), (bottom - line, bottom - arm)] {
                self.shapes
                    .push(view.solid([horizontal, y, arm, line], color, 1.0));
                self.shapes
                    .push(view.solid([x, vertical, line, arm - line], color, 1.0));
            }
        }
        let bar_width = (right - left).clamp(16.0 * view.size, 40.0 * view.size);
        let x = ((left + right - bar_width) * 0.5).round();
        let ratio = (hp as f32 / strength.max(1) as f32).clamp(0.0, 1.0);
        let fill = if ratio < 0.25 {
            [0.98, 0.34, 0.3]
        } else if ratio < 0.5 {
            [0.98, 0.76, 0.24]
        } else {
            [0.38, 0.88, 0.52]
        };
        self.shapes.extend([
            view.solid(
                [x, top - 5.0 * view.size, bar_width, 4.0 * view.size],
                [0.04, 0.08, 0.07],
                0.92,
            ),
            view.solid(
                [
                    x + view.size,
                    top - 4.0 * view.size,
                    (bar_width - 2.0 * view.size) * ratio,
                    2.0 * view.size,
                ],
                fill,
                1.0,
            ),
        ]);
    }

    fn name<'a>(
        &mut self,
        font: &BitFont,
        view: MarkerView,
        [left, top, right, _]: [f32; 4],
        kind: (EntityCategory, InternedId),
        label: impl FnOnce() -> &'a str,
    ) -> bool {
        let height = (font.cell_height() + 2.0) * view.text_size;
        let preferred_y = top - 6.0 * view.size - height;
        let center = (left + right) * 0.5;
        if center < view.clip[0] || center > view.clip[2] || height > view.clip[3] - view.clip[1] {
            return false;
        }
        if self.names.len() >= MAX_NAMES && !self.names.contains_key(&kind) {
            return false;
        }
        let run = self.names.entry(kind).or_insert_with(|| {
            let text = label();
            let end = text
                .char_indices()
                .nth(48)
                .map_or(text.len(), |(byte, _)| byte);
            let text = font.truncate_to_width(&text[..end], NAME_WIDTH);
            let start = self.glyphs.len();
            self.glyphs.extend(font.build_text(
                &text,
                0.0,
                0.0,
                1.0,
                0.0,
                [0.94, 0.97, 0.93],
                [0.0; 2],
            ));
            NameRun {
                width: font.text_width(&text) as f32 + 6.0,
                glyphs: start..self.glyphs.len(),
            }
        });
        let width = run.width * view.text_size;
        if run.glyphs.is_empty() || width > view.clip[2] - view.clip[0] {
            return false;
        }
        let x = (center - width * 0.5).round();
        let y = preferred_y.round();
        if x >= view.clip[2]
            || x + width <= view.clip[0]
            || y >= view.clip[3]
            || y + height <= view.clip[1]
        {
            return false;
        }
        self.shapes
            .push(view.solid([x, y, width, height], [0.04, 0.08, 0.07], 0.82));
        let offset = [
            x + view.ui_translation[0] + 3.0 * view.text_size,
            y + view.ui_translation[1] + view.text_size,
        ];
        self.text.extend(
            self.glyphs[run.glyphs.clone()]
                .iter()
                .map(|glyph| SpriteInstance {
                    position: [
                        glyph.position[0] * view.text_size + offset[0],
                        glyph.position[1] * view.text_size + offset[1],
                    ],
                    size: [
                        glyph.size[0] * view.text_size,
                        glyph.size[1] * view.text_size,
                    ],
                    ..*glyph
                }),
        );
        true
    }
}

#[cfg(all(test, tests_app_presentation))]
mod tests {
    use super::*;
    use crate::app::presentation::render::draw_plan_lowering::ObjectPieceInstance;
    use crate::render::tactical_draw_plan::{
        BlitPolicy, ObjectDraw, RenderZPolicy, SpriteEncoding, TacticalLayer,
    };

    #[test]
    fn nearby_units_keep_names_at_their_anchors_even_when_overlapping() {
        let font = crate::render::bit_font::tests::make_test_font(&[(b'A' as u16, 7)], 4);
        let view = MarkerView {
            projection: TextRaster::NATIVE,
            clip: [0.0, 0.0, 300.0, 300.0],
            ui_translation: [0.0; 2],
            size: 1.0,
            text_size: 1.0,
        };
        let mut markers = MarkerInstances::default();
        let kind = (EntityCategory::Infantry, InternedId::from_index(1));
        assert!(markers.name(&font, view, [100.0, 150.0, 100.0, 160.0], kind, || "AAA"));
        assert!(markers.name(&font, view, [105.0, 150.0, 105.0, 160.0], kind, || "AAA"));
        assert_eq!(markers.shapes[0].position[1], markers.shapes[1].position[1]);
        assert_eq!(
            markers.shapes[1].position[0] - markers.shapes[0].position[0],
            5.0
        );
    }

    #[test]
    fn health_bar_and_name_follow_the_box_top() {
        let font = crate::render::bit_font::tests::make_test_font(&[(b'A' as u16, 7)], 4);
        let view = MarkerView {
            projection: TextRaster::NATIVE,
            clip: [0.0, 0.0, 300.0, 300.0],
            ui_translation: [0.0; 2],
            size: 1.0,
            text_size: 1.0,
        };
        let mut markers = MarkerInstances::default();
        let kind = (EntityCategory::Structure, InternedId::from_index(1));
        let outline = [90.0, 120.0, 110.0, 160.0];
        markers.corners_and_health(view, outline, [1.0; 3], 50, 100);
        assert_eq!(markers.shapes[8].position[1], 115.0);
        assert!(markers.name(&font, view, outline, kind, || "AAA"));
        let name = markers.shapes.last().unwrap();
        assert_eq!(name.position[1] + name.size[1], 114.0);
    }

    #[test]
    fn aircraft_marker_uses_the_body_and_never_the_displaced_shadow() {
        let mut plan = PlannedObjects::default();
        let piece = |position| ObjectPieceInstance {
            target: ObjectTexture::UnitAtlasPage(0),
            render_z: RenderZPolicy::ReadOnly,
            instance: SpriteInstance {
                position,
                size: [20.0, 18.0],
                alpha: 1.0,
                ..Default::default()
            },
        };
        let body = piece([200.0, 100.0]);
        let mut shadow = piece([206.0, 190.0]);
        shadow.instance.draw_state.fx_flags = crate::render::draw_state::FX_SHADOW;
        let parent = ObjectDraw {
            id: 1,
            layer: TacticalLayer(3),
            display_order: 0,
            policy: BlitPolicy::z_read(SpriteEncoding::Voxel),
        };
        plan.object(parent, [shadow, body]);
        assert_eq!(
            plan.iter()
                .next()
                .and_then(|parent| body_bounds(&plan, parent)),
            Some([200.0, 100.0, 220.0, 118.0])
        );
    }

    #[test]
    fn marker_outline_follows_the_combined_world_and_window_projection() {
        let view = MarkerView {
            projection: TextRaster {
                scale: 3.0,
                camera: [80.0, 90.0],
                origin: [10.0, 20.0],
            },
            clip: [10.0, 20.0, 310.0, 220.0],
            ui_translation: [0.0; 2],
            size: 1.0,
            text_size: 1.0,
        };
        assert_eq!(
            view.outline([100.0, 110.0, 120.0, 125.0]),
            Some([68.0, 78.0, 132.0, 127.0])
        );
        assert!(view.outline([40.0, 110.0, 60.0, 125.0]).is_none());
    }

    /// A fully cloaked enemy is not in the draw plan, but a marked house's
    /// marker still names it: the pass reads Display members and gives it a
    /// body box of its own.
    #[test]
    fn a_fully_cloaked_enemy_gets_a_marker_and_a_body_box() {
        use crate::app::presentation::frame::PresentationFrame;
        use crate::rules::ruleset::RuleSet;
        use crate::sim::cloak_disguise::CloakRuntime;
        use crate::sim::world::Simulation;
        use crate::sim::{combat::Health, game_entity::GameEntity};

        let mut sim = Simulation::new();
        let viewer = sim.intern("Local");
        let enemy = sim.intern("Enemy");
        sim.session_mut_for_test()
            .set_current_house_for_test(Some(viewer));
        let sub = sim.intern("SUB");
        let (mut entity, mut hot) = GameEntity::new_at_frame_zero_for_test(
            7,
            20,
            20,
            0,
            0,
            enemy,
            Health::new(100),
            sub,
            EntityCategory::Unit,
            0,
            5,
            true,
        );
        hot.status_mut_for_test()
            .lifecycle_mut_for_test()
            .set_in_limbo_for_test(false);
        let mut cloak = CloakRuntime::new(0);
        cloak.set_state_for_test(2);
        entity.set_cloak_for_test(Some(Box::new(cloak)));
        sim.entities_mut_for_test()
            .insert_with_hot_for_test(entity, hot);

        let frame = PresentationFrame::of_test(&sim, RuleSet::empty_for_test());
        let record = frame.object(7).expect("the object has a record");
        assert_eq!(
            record.seen.visual_character, 5,
            "fully cloaked and unsensed is not drawn"
        );
        assert!(marker_admits(record), "the marker pass still admits it");
        let [left, top, right, bottom] = hidden_body_box(record, None);
        assert!(left < right && top < bottom);
        assert_eq!((left + right) * 0.5, record.pose.screen[0]);
        assert_eq!(bottom, record.pose.screen[1]);
    }

    /// A disguise that hides the spy from the viewer no longer hides the
    /// marker: the pass marks what the marked house owns, not only what the
    /// disguise lets through.
    #[test]
    fn a_disguised_spy_keeps_its_marker() {
        use crate::app::presentation::frame::PresentationFrame;
        use crate::rules::ruleset::RuleSet;
        use crate::sim::world::Simulation;
        use crate::sim::{combat::Health, game_entity::GameEntity};

        let mut sim = Simulation::new();
        let viewer = sim.intern("Local");
        let enemy = sim.intern("Enemy");
        sim.session_mut_for_test()
            .set_current_house_for_test(Some(viewer));
        let spy = sim.intern("SPY");
        let (mut entity, mut hot) = GameEntity::new_at_frame_zero_for_test(
            9,
            20,
            20,
            0,
            0,
            enemy,
            Health::new(100),
            spy,
            EntityCategory::Infantry,
            0,
            5,
            false,
        );
        hot.status_mut_for_test()
            .lifecycle_mut_for_test()
            .set_in_limbo_for_test(false);
        // Wearing the viewer's own house is the disguise that hides it.
        entity.set_disguise_for_test(Some(spy), viewer);
        sim.entities_mut_for_test()
            .insert_with_hot_for_test(entity, hot);

        let frame = PresentationFrame::of_test(&sim, RuleSet::empty_for_test());
        let record = frame.object(9).expect("the object has a record");
        assert!(
            record.seen.disguised_to_observer,
            "the disguise hides the spy from the viewer"
        );
        assert!(marker_admits(record), "the marker pass marks it anyway");
    }

    /// Marking hidden units does not lift the fog: an unseen cell still gets
    /// no marker until the viewer sees it.
    #[test]
    fn an_unseen_cell_still_hides_the_marker() {
        use crate::app::presentation::frame::PresentationFrame;
        use crate::rules::ruleset::RuleSet;
        use crate::sim::cloak_disguise::CloakRuntime;
        use crate::sim::world::Simulation;
        use crate::sim::{combat::Health, game_entity::GameEntity};

        let mut sim = Simulation::new();
        let viewer = sim.intern("Local");
        let enemy = sim.intern("Enemy");
        sim.session_mut_for_test()
            .set_current_house_for_test(Some(viewer));
        let sub = sim.intern("SUB");
        let (mut entity, mut hot) = GameEntity::new_at_frame_zero_for_test(
            7,
            20,
            20,
            0,
            0,
            enemy,
            Health::new(100),
            sub,
            EntityCategory::Unit,
            0,
            5,
            true,
        );
        hot.status_mut_for_test()
            .lifecycle_mut_for_test()
            .set_in_limbo_for_test(false);
        let mut cloak = CloakRuntime::new(0);
        cloak.set_state_for_test(2);
        entity.set_cloak_for_test(Some(Box::new(cloak)));
        sim.entities_mut_for_test()
            .insert_with_hot_for_test(entity, hot);

        let frame = PresentationFrame::of_test(&sim, RuleSet::empty_for_test());
        let record = frame.object(7).expect("the object has a record");
        assert!(!marker_cell_admits(viewer, &sim, record, false, true));
        sim.fog_mut_for_test()
            .mark_visible_for_owner(viewer, 20, 20);
        assert!(marker_cell_admits(viewer, &sim, record, false, true));
        assert!(marker_cell_admits(viewer, &sim, record, true, true));
    }
}
