//! Effets d'image du mode film, tous sur le CPU et sans GPU : réduction du
//! suréchantillonnage, look « dessin animé » (encre + aplats), cartons, sous-titres, fondus.
//! Les images sont du RGBA 8 bits, ligne par ligne, sans remplissage.

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};

use super::model::Look;

/// Réduit une image `w*ss × h*ss` en `w × h` par moyenne de blocs (anti-crénelage).
pub fn downscale(src: &[u8], w: usize, h: usize, ss: usize) -> Vec<u8> {
    if ss <= 1 {
        return src.to_vec();
    }
    let sw = w * ss;
    let mut out = vec![0u8; w * h * 4];
    let n = (ss * ss) as u32;
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for dy in 0..ss {
                let row = ((y * ss + dy) * sw + x * ss) * 4;
                for dx in 0..ss {
                    let p = row + dx * 4;
                    for c in 0..4 {
                        acc[c] += src[p + c] as u32;
                    }
                }
            }
            let o = (y * w + x) * 4;
            for c in 0..4 {
                out[o + c] = ((acc[c] + n / 2) / n) as u8;
            }
        }
    }
    out
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Flou de boîte 3×3 (réplique des bords) d'un buffer RGB flottant — base du masque flou.
fn box_blur3(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut tmp = vec![0.0f32; src.len()];
    let mut out = vec![0.0f32; src.len()];
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let at = |xx: usize| src[(y * w + xx) * 3 + c];
                let (l, r) = (x.saturating_sub(1), (x + 1).min(w - 1));
                tmp[(y * w + x) * 3 + c] = (at(l) + at(x) + at(r)) / 3.0;
            }
        }
    }
    for y in 0..h {
        let (u, d) = (y.saturating_sub(1), (y + 1).min(h - 1));
        for x in 0..w {
            for c in 0..3 {
                out[(y * w + x) * 3 + c] = (tmp[(u * w + x) * 3 + c]
                    + tmp[(y * w + x) * 3 + c]
                    + tmp[(d * w + x) * 3 + c])
                    / 3.0;
            }
        }
    }
    out
}

/// Look « dessin animé » : netteté, étalonnage (contraste, chaleur, saturation), **cel
/// shading** (la luminance est découpée en paliers aux transitions douces, la teinte est
/// conservée — pas de blocs de couleur), vignette, puis traits d'encre là où le contraste
/// local dépasse `edge_threshold` (Sobel sur les trois canaux, épaisseur proportionnelle à
/// la résolution), teintés par la couleur locale pour un trait « fait main ».
pub fn apply_look(rgba: &mut [u8], w: usize, h: usize, look: &Look) {
    let graded = (look.contrast - 1.0).abs() > 1e-3
        || look.warmth.abs() > 1e-4
        || (look.saturation - 1.0).abs() > 1e-3;
    if !(look.outline > 0.0
        || look.levels > 1
        || graded
        || look.vignette > 0.0
        || look.sharpen > 0.0)
        || w < 3
        || h < 3
    {
        return;
    }
    // Les bords se détectent sur l'image d'origine, avant netteté et aplats : sinon la
    // postérisation fabriquerait de faux contours dans les dégradés du ciel.
    let radius = ((h as f32 / 720.0).round() as usize).max(1);
    let edges = if look.outline > 0.0 {
        Some(edge_strength(rgba, w, h, look.edge_threshold, radius))
    } else {
        None
    };
    let src: Vec<f32> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            [
                p[0] as f32 / 255.0,
                p[1] as f32 / 255.0,
                p[2] as f32 / 255.0,
            ]
        })
        .collect();
    let blur = if look.sharpen > 0.0 {
        Some(box_blur3(&src, w, h))
    } else {
        None
    };

    let levels = look.levels.max(1) as f32;
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
    let max_d2 = cx * cx + cy * cy;
    let luma = |c: [f32; 3]| c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114;
    for y in 0..h {
        for x in 0..w {
            let p = y * w + x;
            let mut c = [src[p * 3], src[p * 3 + 1], src[p * 3 + 2]];
            if let Some(b) = &blur {
                for (k, v) in c.iter_mut().enumerate() {
                    *v += look.sharpen * (*v - b[p * 3 + k]);
                }
            }
            // Étalonnage : contraste autour du gris moyen, chaleur, saturation.
            if (look.contrast - 1.0).abs() > 1e-3 {
                for v in c.iter_mut() {
                    *v = (*v - 0.5) * look.contrast + 0.5;
                }
            }
            if look.warmth.abs() > 1e-4 {
                c[0] += look.warmth;
                c[1] += look.warmth * 0.35;
                c[2] -= look.warmth;
            }
            let mut c = c.map(|v| v.clamp(0.0, 1.0));
            if (look.saturation - 1.0).abs() > 1e-3 {
                let l = luma(c);
                for v in c.iter_mut() {
                    *v = (l + (*v - l) * look.saturation).clamp(0.0, 1.0);
                }
            }
            // Cel shading : on quantifie la luminance (transitions adoucies), on remet la teinte.
            if look.levels > 1 && look.flatten > 0.0 {
                let l = luma(c).max(1e-3);
                let x = l * levels;
                let step = smoothstep(0.30, 0.70, x.fract());
                let lq = ((x.floor() + step) / levels).clamp(0.0, 1.0);
                let target = l + (lq - l) * look.flatten;
                let k = (target / l).clamp(0.55, 1.7);
                for v in c.iter_mut() {
                    *v = (*v * k).clamp(0.0, 1.0);
                }
            }
            if look.vignette > 0.0 {
                let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                let k = 1.0 - look.vignette * smoothstep(0.35, 1.0, (dx * dx + dy * dy) / max_d2);
                for v in c.iter_mut() {
                    *v *= k;
                }
            }
            if let Some(e) = &edges {
                let a = (e[p] * look.outline).clamp(0.0, 1.0);
                if a > 0.0 {
                    for (v, base_ink) in c.iter_mut().zip(look.ink) {
                        let ink = base_ink * (1.0 - look.ink_tint) + *v * 0.28 * look.ink_tint;
                        *v += (ink - *v) * a;
                    }
                }
            }
            let i = p * 4;
            for k in 0..3 {
                rgba[i + k] = (c[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
}

/// Force du trait d'encre (0..1) par pixel ; `radius` écarte les échantillons du filtre de
/// Sobel (traits plus épais en haute résolution).
fn edge_strength(rgba: &[u8], w: usize, h: usize, threshold: f32, radius: usize) -> Vec<f32> {
    let at = |x: usize, y: usize, c: usize| rgba[(y * w + x) * 4 + c] as f32 / 255.0;
    let mut out = vec![0.0f32; w * h];
    let r = radius.min((w.min(h) - 1) / 2).max(1);
    let t = threshold.max(0.01);
    for y in r..h - r {
        for x in r..w - r {
            let mut best = 0.0f32;
            for c in 0..3 {
                let gx = (at(x + r, y - r, c) + 2.0 * at(x + r, y, c) + at(x + r, y + r, c))
                    - (at(x - r, y - r, c) + 2.0 * at(x - r, y, c) + at(x - r, y + r, c));
                let gy = (at(x - r, y + r, c) + 2.0 * at(x, y + r, c) + at(x + r, y + r, c))
                    - (at(x - r, y - r, c) + 2.0 * at(x, y - r, c) + at(x + r, y - r, c));
                best = best.max((gx * gx + gy * gy).sqrt() * 0.25);
            }
            out[y * w + x] = smoothstep(t, t * 2.2, best);
        }
    }
    // Épaissit le trait d'un demi-pixel de chaque côté (max sur les 4 voisins, atténué) :
    // un contour de 1 px disparaît à l'œil dès que la vidéo est compressée ou réduite.
    let thin = out.clone();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let n = thin[(y - 1) * w + x]
                .max(thin[(y + 1) * w + x])
                .max(thin[y * w + x - 1])
                .max(thin[y * w + x + 1]);
            out[y * w + x] = thin[y * w + x].max(n * 0.7);
        }
    }
    out
}

/// Fondu vers le noir : `k` = 1 image intacte, 0 noir complet.
pub fn apply_fade(rgba: &mut [u8], k: f32) {
    if k >= 0.999 {
        return;
    }
    let k = k.clamp(0.0, 1.0);
    for px in rgba.as_chunks_mut::<4>().0.iter_mut() {
        for c in &mut px[..3] {
            *c = (*c as f32 * k + 0.5) as u8;
        }
    }
}

// ---------------------------------------------------------------- texte

/// Police des sous-titres : celle demandée, sinon une police arrondie du système (macOS),
/// sinon celle embarquée par egui — il y en a toujours une.
pub fn load_font(path: Option<&str>) -> Result<FontArc, String> {
    if let Some(p) = path {
        let bytes = std::fs::read(p).map_err(|e| format!("police {p} illisible : {e}"))?;
        return FontArc::try_from_vec(bytes).map_err(|e| format!("police {p} invalide : {e}"));
    }
    const SYSTEM: [&str; 4] = [
        "/System/Library/Fonts/Supplemental/Arial Rounded Bold.ttf",
        "/Library/Fonts/Arial Rounded Bold.ttf",
        "/System/Library/Fonts/Supplemental/Trebuchet MS Bold.ttf",
        "/System/Library/Fonts/Supplemental/Verdana Bold.ttf",
    ];
    for p in SYSTEM {
        if let Ok(bytes) = std::fs::read(p)
            && let Ok(f) = FontArc::try_from_vec(bytes)
        {
            return Ok(f);
        }
    }
    let defs = egui::FontDefinitions::default();
    let data = defs
        .font_data
        .get("Ubuntu-Light")
        .or_else(|| defs.font_data.values().next())
        .ok_or("aucune police disponible")?;
    FontArc::try_from_vec(data.font.to_vec())
        .map_err(|e| format!("police embarquée invalide : {e}"))
}

/// Largeur (px) d'une ligne de texte.
pub fn text_width(font: &FontArc, px: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    text.chars()
        .map(|c| scaled.h_advance(font.glyph_id(c)))
        .sum()
}

/// Coupe `text` en lignes de largeur ≤ `max_w` (aux espaces ; un mot trop long reste entier).
pub fn wrap_text(font: &FontArc, px: f32, text: &str, max_w: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if !line.is_empty() && text_width(font, px, &candidate) > max_w {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = candidate;
            }
        }
        lines.push(line);
    }
    lines
}

/// Couverture (0..1) d'une ligne de texte rasterisée, avec `pad` px de marge tout autour.
struct Mask {
    w: usize,
    h: usize,
    cov: Vec<f32>,
}

fn rasterize(font: &FontArc, px: f32, text: &str, pad: usize) -> Mask {
    let scale = PxScale::from(px);
    let scaled = font.as_scaled(scale);
    let width = text_width(font, px, text).ceil() as usize + pad * 2 + 2;
    let height = (scaled.ascent() - scaled.descent()).ceil() as usize + pad * 2 + 2;
    let mut cov = vec![0.0f32; width * height];
    let mut caret = pad as f32;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        let glyph = id.with_scale_and_position(scale, point(caret, pad as f32 + scaled.ascent()));
        caret += scaled.h_advance(id);
        if let Some(og) = font.outline_glyph(glyph) {
            let b = og.px_bounds();
            og.draw(|gx, gy, c| {
                let x = b.min.x as i32 + gx as i32;
                let y = b.min.y as i32 + gy as i32;
                if x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height {
                    let p = &mut cov[y as usize * width + x as usize];
                    *p = p.max(c);
                }
            });
        }
    }
    Mask {
        w: width,
        h: height,
        cov,
    }
}

/// Épaissit un masque d'un disque de rayon `r` (contour des sous-titres).
fn dilate(m: &Mask, r: i32) -> Mask {
    let mut out = vec![0.0f32; m.w * m.h];
    let offsets: Vec<(i32, i32)> = (-r..=r)
        .flat_map(|dy| (-r..=r).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| dx * dx + dy * dy <= r * r)
        .collect();
    for y in 0..m.h as i32 {
        for x in 0..m.w as i32 {
            let mut best = 0.0f32;
            for &(dx, dy) in &offsets {
                let (sx, sy) = (x + dx, y + dy);
                if sx >= 0 && sy >= 0 && (sx as usize) < m.w && (sy as usize) < m.h {
                    best = best.max(m.cov[sy as usize * m.w + sx as usize]);
                }
            }
            out[y as usize * m.w + x as usize] = best;
        }
    }
    Mask {
        w: m.w,
        h: m.h,
        cov: out,
    }
}

#[allow(clippy::too_many_arguments)]
fn blit(
    img: &mut [u8],
    iw: usize,
    ih: usize,
    m: &Mask,
    ox: i32,
    oy: i32,
    color: [f32; 3],
    alpha: f32,
) {
    for my in 0..m.h {
        let y = oy + my as i32;
        if y < 0 || y as usize >= ih {
            continue;
        }
        for mx in 0..m.w {
            let c = m.cov[my * m.w + mx] * alpha;
            if c <= 0.0 {
                continue;
            }
            let x = ox + mx as i32;
            if x < 0 || x as usize >= iw {
                continue;
            }
            let i = (y as usize * iw + x as usize) * 4;
            for k in 0..3 {
                let dst = img[i + k] as f32;
                img[i + k] = (dst + (color[k] * 255.0 - dst) * c.min(1.0) + 0.5) as u8;
            }
        }
    }
}

/// Écrit une ligne de texte avec contour. `x` est le bord gauche, `y` le haut de la ligne.
/// Renvoie la hauteur de ligne (px).
#[allow(clippy::too_many_arguments)]
pub fn draw_line(
    img: &mut [u8],
    iw: usize,
    ih: usize,
    font: &FontArc,
    px: f32,
    text: &str,
    x: f32,
    y: f32,
    fill: [f32; 3],
    outline: [f32; 3],
    alpha: f32,
) -> f32 {
    let r = (px * 0.075).round().max(1.0) as i32;
    let pad = r as usize + 1;
    let m = rasterize(font, px, text, pad);
    let halo = dilate(&m, r);
    let (ox, oy) = (x.round() as i32 - pad as i32, y.round() as i32 - pad as i32);
    blit(img, iw, ih, &halo, ox, oy, outline, alpha);
    blit(img, iw, ih, &m, ox, oy, fill, alpha);
    let scaled = font.as_scaled(PxScale::from(px));
    scaled.ascent() - scaled.descent() + scaled.line_gap()
}

/// Sous-titre en bas de l'image : nom du personnage au-dessus, réplique centrée sur 1 à 3 lignes.
#[allow(clippy::too_many_arguments)]
pub fn draw_caption(
    img: &mut [u8],
    iw: usize,
    ih: usize,
    font: &FontArc,
    speaker: &str,
    speaker_color: [f32; 3],
    text: &str,
    alpha: f32,
) {
    let px = ih as f32 * 0.055;
    let lines = wrap_text(font, px, text, iw as f32 * 0.84);
    let line_h = px * 1.18;
    let speaker_px = px * 0.72;
    let block = lines.len() as f32 * line_h;
    let mut y = ih as f32 * 0.935 - block;
    if !speaker.is_empty() {
        y -= speaker_px * 1.25;
        let sw = text_width(font, speaker_px, speaker);
        draw_line(
            img,
            iw,
            ih,
            font,
            speaker_px,
            speaker,
            (iw as f32 - sw) * 0.5,
            y,
            speaker_color,
            [0.05, 0.03, 0.08],
            alpha,
        );
        y += speaker_px * 1.25;
    }
    for line in &lines {
        let lw = text_width(font, px, line);
        draw_line(
            img,
            iw,
            ih,
            font,
            px,
            line,
            (iw as f32 - lw) * 0.5,
            y,
            [1.0, 1.0, 1.0],
            [0.05, 0.03, 0.08],
            alpha,
        );
        y += line_h;
    }
}

/// Carton plein cadre : dégradé vertical, titre et sous-titre centrés.
pub fn render_card(w: usize, h: usize, font: &FontArc, card: &super::model::Card) -> Vec<u8> {
    let mut img = vec![255u8; w * h * 4];
    for y in 0..h {
        let t = y as f32 / (h.max(2) - 1) as f32;
        for x in 0..w {
            let i = (y * w + x) * 4;
            for k in 0..3 {
                let v = card.bg[k] + (card.bg2[k] - card.bg[k]) * t;
                img[i + k] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
    }
    let outline = [0.16, 0.07, 0.14];
    let title_px = h as f32 * 0.14;
    let sub_px = h as f32 * 0.052;
    let lines = wrap_text(font, title_px, &card.text, w as f32 * 0.86);
    let title_h = lines.len() as f32 * title_px * 1.15;
    let total = title_h
        + if card.subtitle.is_empty() {
            0.0
        } else {
            sub_px * 2.0
        };
    let mut y = (h as f32 - total) * 0.5;
    for line in &lines {
        let lw = text_width(font, title_px, line);
        draw_line(
            &mut img,
            w,
            h,
            font,
            title_px,
            line,
            (w as f32 - lw) * 0.5,
            y,
            card.color,
            outline,
            1.0,
        );
        y += title_px * 1.15;
    }
    if !card.subtitle.is_empty() {
        y += sub_px * 0.5;
        for line in wrap_text(font, sub_px, &card.subtitle, w as f32 * 0.8) {
            let lw = text_width(font, sub_px, &line);
            draw_line(
                &mut img,
                w,
                h,
                font,
                sub_px,
                &line,
                (w as f32 - lw) * 0.5,
                y,
                card.color,
                outline,
                1.0,
            );
            y += sub_px * 1.2;
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        (0..w * h)
            .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
            .collect()
    }

    #[test]
    fn downscale_averages_blocks() {
        // 2×2 → 1×1 : moyenne de noir, noir, blanc, blanc.
        let src = [
            0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        ];
        let out = downscale(&src, 1, 1, 2);
        assert_eq!(out, vec![128, 128, 128, 255]);
        assert_eq!(downscale(&src, 2, 2, 1), src.to_vec());
    }

    #[test]
    fn look_draws_ink_on_a_hard_edge_and_leaves_flat_areas_alone() {
        let (w, h) = (16, 16);
        let mut img = solid(w, h, [255, 255, 255]);
        for y in 0..h {
            for x in 8..w {
                let i = (y * w + x) * 4;
                img[i..i + 3].copy_from_slice(&[10, 10, 10]);
            }
        }
        let look = Look {
            vignette: 0.0,
            levels: 0,
            saturation: 1.0,
            ..Look::default()
        };
        apply_look(&mut img, w, h, &look);
        let px = |x: usize, y: usize| img[(y * w + x) * 4];
        assert!(px(7, 8) < 120, "trait d'encre sur le bord, vu {}", px(7, 8));
        assert_eq!(px(2, 8), 255, "aplat blanc intact loin du bord");
    }

    #[test]
    fn look_none_is_the_identity() {
        let mut img = solid(8, 8, [90, 120, 200]);
        let before = img.clone();
        apply_look(&mut img, 8, 8, &Look::none());
        assert_eq!(img, before);
    }

    #[test]
    fn fade_scales_toward_black() {
        let mut img = solid(2, 2, [200, 100, 50]);
        apply_fade(&mut img, 0.5);
        assert_eq!(&img[..4], &[100, 50, 25, 255]);
        apply_fade(&mut img, 0.0);
        assert_eq!(&img[..3], &[0, 0, 0]);
    }

    #[test]
    fn text_wraps_and_draws_pixels() {
        let font = load_font(None).expect("une police est toujours disponible");
        let lines = wrap_text(
            &font,
            30.0,
            "un deux trois quatre cinq six sept huit",
            200.0,
        );
        assert!(lines.len() > 1);
        for l in &lines {
            assert!(
                text_width(&font, 30.0, l) <= 200.0 + 30.0,
                "ligne trop large : {l}"
            );
        }
        let (w, h) = (320, 120);
        let mut img = solid(w, h, [0, 0, 255]);
        draw_caption(
            &mut img,
            w,
            h,
            &font,
            "Zoé",
            [1.0, 0.9, 0.2],
            "Bonjour !",
            1.0,
        );
        assert!(
            img.as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200),
            "du texte blanc doit apparaître"
        );
    }

    #[test]
    fn card_fills_the_frame_with_a_gradient() {
        let font = load_font(None).unwrap();
        let card = super::super::model::Card {
            text: "Titre".into(),
            subtitle: "Épisode 1".into(),
            bg: [1.0, 0.0, 0.0],
            bg2: [0.0, 0.0, 1.0],
            color: [1.0, 1.0, 1.0],
        };
        let img = render_card(64, 48, &font, &card);
        assert_eq!(img.len(), 64 * 48 * 4);
        assert!(img[0] > 200 && img[2] < 60, "haut rouge");
        let last = (47 * 64) * 4;
        assert!(
            last + 2 < img.len() && img[last] < 60 && img[last + 2] > 200,
            "bas bleu"
        );
    }
}
