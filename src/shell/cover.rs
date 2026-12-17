//! Media worker only. A fixed-size texture keeps blur cost independent of
//! DPI, refresh rate and the size of the expanded dock.
use super::Picture;
// With three radius-4 passes at 80px the effective sigma was sqrt(20)/80.
// Two radius-3 passes at 320px give sqrt(8)/320, or 15.8% of the original.
pub(super) const SIDE: usize = 320;
// Keep enough vertical content for the taller desktop card. The compact
// player samples a centered, aspect-correct strip from this same bitmap.
const HEIGHT: usize = 212;
const RADIUS: usize = 3;
const PASSES: usize = 2;
type Pixel = [u8; 3];

// A sliding box filter with replicated edges. A transposed output allows
// the vertical pass to read contiguous rows as well.
fn pass(source: &[Pixel], dest: &mut [Pixel]) {
    const WIDTH: i32 = (RADIUS * 2 + 1) as i32;
    for (y, row) in source.as_chunks::<SIDE>().0.iter().enumerate() {
        let mut sum = [0i32; 3];
        for x in 0..(2 * RADIUS + 1) {
            for k in 0..3 {
                sum[k] += i32::from(row[x.saturating_sub(RADIUS)][k]);
            }
        }
        for x in 0..SIDE {
            let drop = row[x.saturating_sub(RADIUS)];
            let next = row[(x + RADIUS + 1).min(SIDE - 1)];
            let dst = &mut dest[x * SIDE + y];
            for k in 0..3 {
                dst[k] = ((sum[k] + WIDTH / 2) / WIDTH) as u8;
                sum[k] += i32::from(next[k]) - i32::from(drop[k]);
            }
        }
    }
}
pub(super) fn blur(art: &Picture) -> Picture {
    let (w, h) = (art.w as usize, art.h as usize);
    if w == 0 || h == 0 || w > 512 || h > 512 || art.data.len() != w * h * 4 {
        return Picture::default();
    }
    // Preserve the middle of the actual picture. Blend transparency onto a
    // dark base before filtering so clear borders never become black seams.
    let side = w.min(h);
    let mut src = vec![[0; 3]; SIDE * SIDE];
    for (i, out) in src.iter_mut().enumerate() {
        let sample = |v: usize| (2 * v + 1) * side / (SIDE * 2);
        let x = (w - side) / 2 + sample(i % SIDE);
        let y = (h - side) / 2 + sample(i / SIDE);
        let p = &art.data[(y * w + x) * 4..][..4];
        for k in 0..3 {
            out[k] = p[k].saturating_add(((255 - u16::from(p[3])) * [50, 33, 23][k] / 255) as u8);
        }
    }
    let mut scratch = vec![[0; 3]; SIDE * SIDE];
    for _ in 0..PASSES {
        pass(&src, &mut scratch);
        pass(&scratch, &mut src);
    }
    let mut data = Vec::with_capacity(SIDE * HEIGHT * 4);
    let start = SIDE * ((SIDE - HEIGHT) / 2);
    for &[b, g, r] in &src[start..start + SIDE * HEIGHT] {
        let (b, g, r) = (b as f32, g as f32, r as f32);
        // Limit the brightest channel while retaining the cover's hue.
        // Subtitles stay legible on white covers and in saturated highlights.
        let gain = 0.85 / (1. + 0.0055 * r.max(g).max(b));
        let lum = 0.213 * r + 0.715 * g + 0.072 * b;
        let channel =
            |c: f32, tint: f32| (tint + gain * (c + 0.16 * (c - lum))).clamp(8., 103.) as u8;
        data.extend([channel(b, 22.), channel(g, 13.), channel(r, 10.), 255]);
    }
    Picture {
        w: SIDE as u32,
        h: HEIGHT as u32,
        data,
    }
}

// The demo needs hard edges to make changes to the filter visible. This
// original landscape is used only by --demo. Live sessions supply their art.
pub(super) fn sample() -> Picture {
    let mut data = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let u = x as f32 / SIDE as f32;
            let v = y as f32 / SIDE as f32;
            let d = (u - 0.465).hypot(v - 0.448);
            let glow = (-d * 3.8).exp();
            let dusk = (-(v - 0.46).abs() * 7.).exp();
            let mut color = [
                36. + 194. * dusk + 40. * glow,
                19. + 40. * dusk + 84. * glow,
                87. + 25. * dusk + 22. * glow,
            ];
            if d < 0.084 {
                color = [255., 249. - 72. * (v - 0.364) / 0.168, 161.];
            }
            if v < 0.36 && (x * 8027 + y * 3253 + x * y * 7) % 991 == 2 {
                color = [240., 232., 255.];
            }
            let detail = 0.005 * (u * 157.).cos() + 0.003 * (u * 450.).sin();
            let valley = 0.535 - 0.19 * (u - 0.465).abs();
            if v > valley + detail + 0.023 * (u * 37.).cos() + 0.007 * (u * 94.).cos() {
                color = [164., 64., 120.];
            }
            if v > valley + 0.034 + detail + 0.041 * (u * 16.).cos() {
                color = [71., 42., 104.];
            }
            if v > 0.57 - 0.25 * (u - 0.465).abs() + 0.016 * (u * 27.).cos() + detail {
                color = [23., 26., 64.];
            }
            if v > 0.562 {
                let wave = 0.045 * (v * 437.).sin() + 0.017 * (u * 55. + v * 515.).cos();
                let line = (-(u - 0.465 + wave).abs() * 18.).exp() * (-(v - 0.562) * 12.).exp();
                color = [29. + 218. * line, 30. + 106. * line, 85. + 61. * line];
            }
            if v > 0.71 - 0.39 * (u - 0.45).abs() + 0.018 * (u * 28.).cos() + detail {
                color = [10., 15., 37.];
            }
            let [r, g, b] = color;
            data.extend([b as u8, g as u8, r as u8, 255]);
        }
    }
    Picture {
        data,
        w: SIDE as u32,
        h: SIDE as u32,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legible_and_opaque_across_artwork_types() {
        for pixel in [
            [255, 255, 255, 255],
            [0, 0, 0, 0],
            [0, 0, 0, 255],
            [0, 0, 255, 255],
            [30, 52, 9, 100],
        ] {
            let bg = blur(&Picture {
                w: 1,
                h: 1,
                data: pixel.to_vec(),
            });
            assert_eq!(bg.data.len(), SIDE * HEIGHT * 4);
            for p in bg.data.as_chunks::<4>().0 {
                assert_eq!(p[3], 255);
                assert!(p[..3].iter().all(|&n| n <= 103));
                assert_eq!(p.as_slice(), &bg.data[..4]);
            }
        }
        assert!(blur(&Picture::default()).data.is_empty());
        assert!(blur(&Picture {
            w: 512,
            h: 512,
            data: vec![0; 3]
        })
        .data
        .is_empty());
    }
    #[test]
    fn slight_blur_keeps_between_ten_and_twenty_percent_of_the_old_radius() {
        let variance = (PASSES * RADIUS * (RADIUS + 1)) as f32 / 3.;
        let fraction = (variance / 20.).sqrt() * 80. / SIDE as f32;
        assert!((0.10..=0.20).contains(&fraction));
    }
    #[test]
    fn blur_spreads_a_sharp_edge_but_preserves_the_colors() {
        let mut art = Picture {
            w: SIDE as u32,
            h: SIDE as u32,
            data: vec![],
        };
        for i in 0..SIDE * SIDE {
            art.data.extend(if i % SIDE < SIDE / 2 {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            });
        }
        let result = blur(&art);
        let sample = |x: usize| &result.data[x * 4..x * 4 + 3];
        assert!(sample(0)[2] > sample(0)[0]);
        assert!(sample(SIDE - 1)[0] > sample(SIDE - 1)[2]);
        assert!(sample(SIDE / 2)[0] > 40 && sample(SIDE / 2)[2] > 40);
        assert!(sample(SIDE / 2 - 1)[2].abs_diff(sample(SIDE / 2)[2]) < 24);
    }
}
