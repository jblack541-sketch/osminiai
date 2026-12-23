use crate::companion::png_codec::{decode_png, encode_png, RgbaImage};
use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};

const PIXEL_DELTA: u8 = 12;
const BLANK_VARIANCE: f64 = 18.0;
const BLANK_UNIQUE_LIMIT: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlankFrameReport {
    pub is_blank: bool,
    pub reason: String,
    pub width: u32,
    pub height: u32,
    pub mean_luminance: f64,
    pub luminance_variance: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChangeBox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisualDiffReport {
    pub identical: bool,
    pub dimensions_match: bool,
    pub before_width: u32,
    pub before_height: u32,
    pub after_width: u32,
    pub after_height: u32,
    pub changed_pixels: u64,
    pub total_pixels: u64,
    pub changed_percent: f64,
    pub changed_box: Option<ChangeBox>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_png: Option<Vec<u8>>,
}

pub fn blank_frame_check(png_bytes: &[u8]) -> Result<BlankFrameReport> {
    let image = decode_png(png_bytes)?;
    Ok(blank_frame_check_image(&image))
}

pub fn blank_frame_check_image(image: &RgbaImage) -> BlankFrameReport {
    let total = (image.width as u64) * (image.height as u64);
    if total == 0 {
        return BlankFrameReport {
            is_blank: true,
            reason: "This picture has no pixels, so it looks blank.".into(),
            width: image.width,
            height: image.height,
            mean_luminance: 0.0,
            luminance_variance: 0.0,
        };
    }
    let mut sum = 0.0;
    let mut sum_sq = 0.0;
    let mut min_l = 255.0;
    let mut max_l = 0.0;
    let mut first = [0u8; 3];
    let mut same_color = true;
    let mut unique = 0usize;
    let mut seen = [false; 512];
    for (i, chunk) in image.pixels.chunks_exact(4).enumerate() {
        let rgb = [chunk[0], chunk[1], chunk[2]];
        if i == 0 {
            first = rgb;
        } else if rgb != first {
            same_color = false;
        }
        let key = (((rgb[0] as usize) >> 5) << 6) | (((rgb[1] as usize) >> 5) << 3) | ((rgb[2] as usize) >> 5);
        if !seen[key] {
            seen[key] = true;
            unique += 1;
        }
        let lum = luminance(rgb);
        sum += lum;
        sum_sq += lum * lum;
        if lum < min_l {
            min_l = lum;
        }
        if lum > max_l {
            max_l = lum;
        }
    }
    let n = total as f64;
    let mean = sum / n;
    let variance = (sum_sq / n) - (mean * mean);
    let near_flat = variance <= BLANK_VARIANCE || (max_l - min_l) <= 8.0 || unique <= BLANK_UNIQUE_LIMIT;
    let (is_blank, reason) = if same_color && first == [0, 0, 0] {
        (true, "This frame is solid black.".to_string())
    } else if same_color && first == [255, 255, 255] {
        (true, "This frame is solid white.".to_string())
    } else if same_color {
        (
            true,
            format!(
                "This frame is a single flat color (rgb {}, {}, {}).",
                first[0], first[1], first[2]
            ),
        )
    } else if near_flat && mean <= 8.0 {
        (true, "This frame is nearly all black.".to_string())
    } else if near_flat && mean >= 247.0 {
        (true, "This frame is nearly all white.".to_string())
    } else if near_flat {
        (
            true,
            "This frame is almost one flat color, with almost no contrast.".to_string(),
        )
    } else {
        (
            false,
            "This frame has normal variation and does not look blank.".to_string(),
        )
    };
    BlankFrameReport {
        is_blank,
        reason,
        width: image.width,
        height: image.height,
        mean_luminance: mean,
        luminance_variance: variance.max(0.0),
    }
}

pub fn visual_diff(before_png: &[u8], after_png: &[u8], overlay: bool) -> Result<VisualDiffReport> {
    let before = decode_png(before_png)?;
    let after = decode_png(after_png)?;
    visual_diff_images(&before, &after, overlay)
}

pub fn visual_diff_images(
    before: &RgbaImage,
    after: &RgbaImage,
    overlay: bool,
) -> Result<VisualDiffReport> {
    let dimensions_match = before.width == after.width && before.height == after.height;
    if !dimensions_match {
        return Ok(VisualDiffReport {
            identical: false,
            dimensions_match: false,
            before_width: before.width,
            before_height: before.height,
            after_width: after.width,
            after_height: after.height,
            changed_pixels: 0,
            total_pixels: 0,
            changed_percent: 100.0,
            changed_box: None,
            summary: format!(
                "These pictures are different sizes ({}x{} vs {}x{}).",
                before.width, before.height, after.width, after.height
            ),
            overlay_png: None,
        });
    }
    let width = before.width;
    let height = before.height;
    let total = (width as u64) * (height as u64);
    let mut changed = 0u64;
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut overlay_image = if overlay {
        Some(RgbaImage {
            width,
            height,
            pixels: after.pixels.clone(),
        })
    } else {
        None
    };
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            if pixel_changed(&before.pixels[i..i + 4], &after.pixels[i..i + 4]) {
                changed += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                if let Some(img) = overlay_image.as_mut() {
                    img.pixels[i] = 220;
                    img.pixels[i + 1] = 40;
                    img.pixels[i + 2] = 40;
                    img.pixels[i + 3] = 255;
                }
            }
        }
    }
    let percent = if total == 0 {
        0.0
    } else {
        (changed as f64) * 100.0 / (total as f64)
    };
    let changed_box = if changed == 0 {
        None
    } else {
        Some(ChangeBox {
            x: min_x,
            y: min_y,
            width: max_x - min_x + 1,
            height: max_y - min_y + 1,
        })
    };
    let summary = summarize_diff(percent, changed_box.as_ref(), width, height);
    let overlay_png = match overlay_image {
        Some(img) => Some(encode_png(&img)?),
        None => None,
    };
    Ok(VisualDiffReport {
        identical: changed == 0,
        dimensions_match: true,
        before_width: width,
        before_height: height,
        after_width: width,
        after_height: height,
        changed_pixels: changed,
        total_pixels: total,
        changed_percent: percent,
        changed_box,
        summary,
        overlay_png,
    })
}

fn summarize_diff(percent: f64, bbox: Option<&ChangeBox>, width: u32, height: u32) -> String {
    if percent <= 0.0 {
        return "0.0% changed (identical)".into();
    }
    if percent < 1.0 {
        return format!("{percent:.1}% changed (nearly identical)");
    }
    if let Some(bbox) = bbox {
        if percent >= 25.0 {
            return format!(
                "{percent:.1}% changed in {}x{}",
                bbox.width, bbox.height
            );
        }
        return format!(
            "{percent:.1}% changed in a {}x{} region of the {}x{} picture",
            bbox.width, bbox.height, width, height
        );
    }
    format!("{percent:.1}% changed")
}

fn pixel_changed(a: &[u8], b: &[u8]) -> bool {
    a[0].abs_diff(b[0]) > PIXEL_DELTA
        || a[1].abs_diff(b[1]) > PIXEL_DELTA
        || a[2].abs_diff(b[2]) > PIXEL_DELTA
        || a[3].abs_diff(b[3]) > PIXEL_DELTA
}

fn luminance(rgb: [u8; 3]) -> f64 {
    0.2126 * rgb[0] as f64 + 0.7152 * rgb[1] as f64 + 0.0722 * rgb[2] as f64
}

pub fn solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Result<Vec<u8>> {
    let mut image = RgbaImage::new(width, height);
    for chunk in image.pixels.chunks_exact_mut(4) {
        chunk.copy_from_slice(&rgba);
    }
    encode_png(&image)
}

pub fn varied_png(width: u32, height: u32) -> Result<Vec<u8>> {
    let mut image = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            image.pixels[i] = (x * 17 + y * 3) as u8;
            image.pixels[i + 1] = (y * 13 + x) as u8;
            image.pixels[i + 2] = (x * 5 + y * 9) as u8;
            image.pixels[i + 3] = 255;
        }
    }
    encode_png(&image)
}

pub fn paint_rect_png(
    base: &[u8],
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgba: [u8; 4],
) -> Result<Vec<u8>> {
    let mut image = decode_png(base)?;
    for yy in y..(y + h).min(image.height) {
        for xx in x..(x + w).min(image.width) {
            let i = ((yy * image.width + xx) * 4) as usize;
            image.pixels[i..i + 4].copy_from_slice(&rgba);
        }
    }
    encode_png(&image)
}

pub fn read_png_file(path: &std::path::Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| OsMiniError::Other(format!("could not read {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_frame_detects_black_white_and_varied() {
        let black = blank_frame_check(&solid_png(16, 12, [0, 0, 0, 255]).unwrap()).unwrap();
        assert!(black.is_blank);
        assert!(black.reason.to_lowercase().contains("black"));

        let white = blank_frame_check(&solid_png(16, 12, [255, 255, 255, 255]).unwrap()).unwrap();
        assert!(white.is_blank);
        assert!(white.reason.to_lowercase().contains("white"));

        let varied = blank_frame_check(&varied_png(24, 18).unwrap()).unwrap();
        assert!(!varied.is_blank);
        assert!(varied.reason.to_lowercase().contains("normal"));
    }

    #[test]
    fn visual_diff_identical_changed_region_and_size_mismatch() {
        let a = varied_png(32, 24).unwrap();
        let same = visual_diff(&a, &a, false).unwrap();
        assert!(same.identical);
        assert!(same.dimensions_match);
        assert_eq!(same.changed_pixels, 0);
        assert!(same.summary.contains("identical"));

        let b = paint_rect_png(&a, 4, 6, 8, 5, [255, 0, 0, 255]).unwrap();
        let changed = visual_diff(&a, &b, true).unwrap();
        assert!(!changed.identical);
        assert!(changed.changed_pixels >= 40);
        let bbox = changed.changed_box.expect("bbox");
        assert_eq!(bbox.x, 4);
        assert_eq!(bbox.y, 6);
        assert_eq!(bbox.width, 8);
        assert_eq!(bbox.height, 5);
        assert!(changed.overlay_png.is_some());
        assert!(changed.summary.contains("changed"));

        let other = varied_png(16, 16).unwrap();
        let mismatch = visual_diff(&a, &other, false).unwrap();
        assert!(!mismatch.dimensions_match);
        assert!(mismatch.summary.contains("different sizes"));
    }
}
