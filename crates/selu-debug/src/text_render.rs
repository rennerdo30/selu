//! Draw the simulator's glyph masks at its exact shaped positions.
use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use selu_sim::{RegionSnapshot, text::Content};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
};
pub type GlyphCache = HashMap<u64, egui::TextureHandle>;
pub struct TextPainter<'a> {
    pub ctx: &'a egui::Context,
    pub assets: &'a selu_sim::assets::Resolver,
    pub glyphs: &'a mut GlyphCache,
    pub textures: &'a mut HashMap<String, Result<egui::TextureHandle, String>>,
}

#[derive(Default)]
pub struct TextPaintTiming {
    pub masks: std::time::Duration,
    pub quads: std::time::Duration,
    pub glyph_uploads: usize,
    pub glyph_quads: usize,
}

impl TextPainter<'_> {
    #[cfg(test)]
    pub fn paint(
        &mut self,
        painter: &egui::Painter,
        region: &RegionSnapshot,
        rect: Rect,
        canvas_scale: f32,
    ) {
        self.paint_timed(painter, region, rect, canvas_scale, None);
    }

    pub fn paint_timed(
        &mut self,
        painter: &egui::Painter,
        region: &RegionSnapshot,
        rect: Rect,
        canvas_scale: f32,
        mut timing: Option<&mut TextPaintTiming>,
    ) {
        let Some(layout) = &region.text_layout else {
            return;
        };
        let scale = canvas_scale * (region.visual.size / layout.font_size) as f32;
        let opacity = region.alpha.clamp(0.0, 1.0) as f32 * if region.visible { 1.0 } else { 0.3 };
        let tint = |c: [f32; 4]| {
            Color32::from_rgba_unmultiplied(
                (c[0] * 255.0) as u8,
                (c[1] * 255.0) as u8,
                (c[2] * 255.0) as u8,
                (c[3] * 255.0) as u8,
            )
            .gamma_multiply(opacity)
        };
        let edit_area = |q: [f64; 4]| {
            Rect::from_min_size(
                rect.left_top() + Vec2::new(q[0] as f32, q[1] as f32) * scale,
                Vec2::new(q[2] as f32, q[3] as f32) * scale,
            )
        };
        for q in &region.visual.edit_selection {
            painter.rect_filled(
                edit_area(*q),
                0.0,
                Color32::from_rgba_unmultiplied(70, 110, 210, 140),
            );
        }
        if let Some(q) = region.visual.edit_caret {
            painter.rect_filled(edit_area(q), 0.0, tint(region.visual.color));
        }
        let t_masks = timing.is_some().then(std::time::Instant::now);
        let mut masks = Vec::with_capacity(layout.masks.len());
        for mask in &layout.masks {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            mask.width.hash(&mut hash);
            mask.height.hash(&mut hash);
            mask.alpha.hash(&mut hash);
            let key = hash.finish();
            let texture = self.glyphs.entry(key).or_insert_with(|| {
                if let Some(t) = timing.as_deref_mut() {
                    t.glyph_uploads += 1;
                }
                let pixels = mask
                    .alpha
                    .iter()
                    .map(|a| Color32::from_white_alpha(*a))
                    .collect();
                self.ctx.load_texture(
                    format!("glyph:{key}"),
                    egui::ColorImage::new([mask.width, mask.height], pixels),
                    egui::TextureOptions::LINEAR,
                )
            });
            masks.push((mask.id, texture.id(), mask));
        }
        if let (Some(t), Some(out)) = (t_masks, timing.as_deref_mut()) {
            out.masks += t.elapsed();
        }
        let t_quads = timing.is_some().then(std::time::Instant::now);
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        for p in &layout.placements {
            let origin = rect.left_top() + Vec2::new(p.x, p.y) * scale;
            match &p.content {
                Content::Glyph(id) => {
                    let Ok(pos) = masks.binary_search_by_key(id, |(mid, _, _)| *mid) else {
                        continue;
                    };
                    let (_, texture, mask) = &masks[pos];
                    if let Some(t) = timing.as_deref_mut() {
                        t.glyph_quads += 1;
                    }
                    let area = Rect::from_min_size(
                        origin + Vec2::new(mask.left, mask.top) * scale,
                        Vec2::new(mask.width as f32, mask.height as f32) * scale,
                    );
                    if region.visual.shadow[3] > 0.0 {
                        painter.image(
                            *texture,
                            area.translate(
                                Vec2::new(
                                    region.visual.shadow_offset.0 as f32,
                                    -region.visual.shadow_offset.1 as f32,
                                ) * scale,
                            ),
                            uv,
                            tint(region.visual.shadow),
                        );
                    }
                    if region.visual.flags.contains("OUTLINE") {
                        let d = if region.visual.flags.contains("THICKOUTLINE") {
                            2.0
                        } else {
                            1.0
                        };
                        for offset in [
                            Vec2::new(-d, 0.0),
                            Vec2::new(d, 0.0),
                            Vec2::new(0.0, -d),
                            Vec2::new(0.0, d),
                        ] {
                            painter.image(
                                *texture,
                                area.translate(offset * scale),
                                uv,
                                tint([0.0, 0.0, 0.0, p.color[3]]),
                            );
                        }
                    }
                    painter.image(*texture, area, uv, tint(p.color));
                }
                Content::Texture {
                    path,
                    width,
                    height,
                    uv,
                } => {
                    let area = Rect::from_min_size(origin, Vec2::new(*width, *height) * scale);
                    let texture = self.textures.entry(path.clone()).or_insert_with(|| {
                        crate::textures::load_resolved(self.assets, path).map(|image| {
                            self.ctx
                                .load_texture(path, image, egui::TextureOptions::LINEAR)
                        })
                    });
                    if let Ok(texture) = texture {
                        painter.image(
                            texture.id(),
                            area,
                            Rect::from_min_max(Pos2::new(uv[0], uv[2]), Pos2::new(uv[1], uv[3])),
                            tint(p.color),
                        );
                    } else {
                        painter.rect_filled(area, 0.0, tint([0.3, 0.1, 0.3, 1.0]));
                        painter
                            .with_clip_rect(area.intersect(painter.clip_rect()))
                            .text(
                                area.left_top(),
                                egui::Align2::LEFT_TOP,
                                "Unavailable texture",
                                egui::FontId::proportional(8.0),
                                tint([1.0; 4]),
                            );
                    }
                }
            }
        }
        if let (Some(t), Some(out)) = (t_quads, timing) {
            out.quads += t.elapsed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn painted_glyph_quads_are_the_simulator_positions() {
        let sim = selu_sim::Sim::new().unwrap();
        sim.eval("local t=UIParent:CreateFontString();t:SetFont('fallback',20);t:SetSize(200,20);t:SetScale(2);t:SetText('AVATAR');t:SetPoint('TOPLEFT')").unwrap();
        let snapshot = sim.snapshot().unwrap();
        let region = snapshot.regions.last().unwrap();
        let layout = region.text_layout.as_ref().unwrap();
        assert_eq!(layout.lines, 1, "an equal-height box must paint its line");
        assert!(!layout.placements.is_empty());
        let ctx = egui::Context::default();
        ctx.begin_pass(Default::default());
        let painter = ctx.layer_painter(egui::LayerId::background());
        let mut glyphs = GlyphCache::new();
        let mut textures = HashMap::new();
        let rect = Rect::from_min_size(Pos2::new(30.0, 40.0), Vec2::splat(500.0));
        TextPainter {
            ctx: &ctx,
            assets: &selu_sim::assets::Resolver::default(),
            glyphs: &mut glyphs,
            textures: &mut textures,
        }
        .paint(&painter, region, rect, 0.75);
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        let meshes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Mesh(m) = &s.shape {
                    Some(m)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(meshes.len(), layout.placements.len());
        for (mesh, p) in meshes.iter().zip(&layout.placements) {
            let Content::Glyph(id) = p.content else {
                panic!("glyph")
            };
            let mask = layout.masks.iter().find(|m| m.id == id).unwrap();
            let top_left = rect.left_top() + Vec2::new(p.x + mask.left, p.y + mask.top) * 1.5;
            let bottom_right = top_left + Vec2::new(mask.width as f32, mask.height as f32) * 1.5;
            assert!(mesh.vertices.iter().any(|v| v.pos == top_left));
            assert!(mesh.vertices.iter().any(|v| v.pos == bottom_right));
        }
    }
}
