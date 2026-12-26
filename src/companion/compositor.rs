use super::assets::{MiniAssets, ASSET_SCALE, DRAW_ORDER, SOURCE_CANVAS};
use super::png_codec::RgbaImage;
use crate::error::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadExpr {
    Open,
    Blink,
    Wink,
}

impl HeadExpr {
    pub fn layer_name(self) -> &'static str {
        match self {
            HeadExpr::Open => "head_open",
            HeadExpr::Blink => "head_blink",
            HeadExpr::Wink => "head_wink",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LayerPose {
    pub dx: f32,
    pub dy: f32,
    pub rot: f32,
}

impl Default for LayerPose {
    fn default() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            rot: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MiniPose {
    pub hair: LayerPose,
    pub legs: LayerPose,
    pub cube: LayerPose,
    pub arm_right: LayerPose,
    pub torso: LayerPose,
    pub arm_left: LayerPose,
    pub head: LayerPose,
    pub expr: HeadExpr,
    pub glow: f32,
    pub working: bool,
}

impl Default for MiniPose {
    fn default() -> Self {
        Self {
            hair: LayerPose::default(),
            legs: LayerPose::default(),
            cube: LayerPose::default(),
            arm_right: LayerPose::default(),
            torso: LayerPose::default(),
            arm_left: LayerPose::default(),
            head: LayerPose::default(),
            expr: HeadExpr::Open,
            glow: 0.0,
            working: false,
        }
    }
}

pub struct Compositor {
    assets: MiniAssets,
    canvas: u32,
}

impl Compositor {
    pub fn load() -> Result<Self> {
        Ok(Self {
            assets: MiniAssets::load()?,
            canvas: (SOURCE_CANVAS * ASSET_SCALE).round() as u32,
        })
    }

    pub fn canvas_size(&self) -> u32 {
        self.canvas
    }

    pub fn assets(&self) -> &MiniAssets {
        &self.assets
    }

    pub fn render(&self, pose: &MiniPose) -> RgbaImage {
        self.render_speaking(pose,0)
    }

    pub(super) fn render_speaking(&self,pose:&MiniPose,opening:i32)->RgbaImage{
        let mut canvas = RgbaImage::new(self.canvas, self.canvas);
        for name in DRAW_ORDER {
            let (meta_name, layer_pose) = match name {
                "head" => (pose.expr.layer_name(), pose.head),
                "hair_back" => ("hair_back", pose.hair),
                "legs" => ("legs", pose.legs),
                "cube" => ("cube", pose.cube),
                "arm_right" => ("arm_right", pose.arm_right),
                "torso" => ("torso", pose.torso),
                "arm_left" => ("arm_left", pose.arm_left),
                _ => continue,
            };
            let Some(meta) = self.assets.meta(meta_name) else {
                continue;
            };
            let Some(image) = self.assets.image(meta_name) else {
                continue;
            };
            // The smile runs from (58,80) to (67,77) in all three head sprites.
            // Paint before the manifest transform so rotation and scaling stay aligned.
            let mut face;
            let image=if name=="head" && opening>0{
                face=image.clone();
                for x in -3i32..=3 {
                    for y in -opening..=opening {
                        if x*x*opening*opening+9*y*y<=9*opening*opening{
                            let color=if opening>=2 && y==opening {[221,117,128,255]}else{[94,44,59,255]};
                            blend_pixel_public(&mut face,(63+x) as u32,(79+y-x/3) as u32,color);
                        }
                    }
                }
                &face
            }else{image};
            blit_rigid(&mut canvas, image, meta, layer_pose, ASSET_SCALE);
            if name == "cube" && pose.glow > 0.01 {
                glow_cube(&mut canvas, meta, layer_pose, pose.glow, pose.working);
            }
        }
        canvas
    }
}

fn blit_rigid(
    canvas: &mut RgbaImage,
    image: &RgbaImage,
    meta: &super::assets::LayerMeta,
    pose: LayerPose,
    scale: f32,
) {
    let dest_x = meta.x * scale + pose.dx;
    let dest_y = meta.y * scale + pose.dy;
    let dest_w = image.width as f32;
    let dest_h = image.height as f32;
    let pivot_x = meta.px * scale + pose.dx;
    let pivot_y = meta.py * scale + pose.dy;
    let cos = pose.rot.cos();
    let sin = pose.rot.sin();

    let corners = [
        rotate_point(dest_x, dest_y, pivot_x, pivot_y, cos, sin),
        rotate_point(dest_x + dest_w, dest_y, pivot_x, pivot_y, cos, sin),
        rotate_point(dest_x, dest_y + dest_h, pivot_x, pivot_y, cos, sin),
        rotate_point(dest_x + dest_w, dest_y + dest_h, pivot_x, pivot_y, cos, sin),
    ];
    let min_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32
        - 1;
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32
        + 1;
    let min_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::INFINITY, f32::min)
        .floor() as i32
        - 1;
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil() as i32
        + 1;

    let inv_cos = pose.rot.cos();
    let inv_sin = -pose.rot.sin();

    for y in min_y.max(0)..max_y.min(canvas.height as i32) {
        for x in min_x.max(0)..max_x.min(canvas.width as i32) {
            let (ux, uy) = rotate_point(x as f32 + 0.5, y as f32 + 0.5, pivot_x, pivot_y, inv_cos, inv_sin);
            let sx = ux - dest_x;
            let sy = uy - dest_y;
            if sx < -0.5 || sy < -0.5 || sx > dest_w + 0.5 || sy > dest_h + 0.5 {
                continue;
            }
            if let Some(sample) = sample_bilinear(image, sx - 0.5, sy - 0.5) {
                blend_pixel(canvas, x as u32, y as u32, sample);
            }
        }
    }
}

fn rotate_point(x: f32, y: f32, px: f32, py: f32, cos: f32, sin: f32) -> (f32, f32) {
    let dx = x - px;
    let dy = y - py;
    (px + dx * cos - dy * sin, py + dx * sin + dy * cos)
}

fn sample_bilinear(image: &RgbaImage, x: f32, y: f32) -> Option<[u8; 4]> {
    if x < -0.5 || y < -0.5 || x > image.width as f32 - 0.5 || y > image.height as f32 - 0.5 {
        return None;
    }
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let p00 = sample_nearest(image, x0, y0);
    let p10 = sample_nearest(image, x0 + 1, y0);
    let p01 = sample_nearest(image, x0, y0 + 1);
    let p11 = sample_nearest(image, x0 + 1, y0 + 1);
    let mut out = [0u8; 4];
    for i in 0..4 {
        let a = p00[i] as f32 * (1.0 - tx) + p10[i] as f32 * tx;
        let b = p01[i] as f32 * (1.0 - tx) + p11[i] as f32 * tx;
        out[i] = (a * (1.0 - ty) + b * ty).round().clamp(0.0, 255.0) as u8;
    }
    if out[3] == 0 {
        None
    } else {
        Some(out)
    }
}

fn sample_nearest(image: &RgbaImage, x: i32, y: i32) -> [u8; 4] {
    if x < 0 || y < 0 || x >= image.width as i32 || y >= image.height as i32 {
        [0, 0, 0, 0]
    } else {
        image.pixel(x as u32, y as u32)
    }
}

pub fn blend_pixel_public(canvas: &mut RgbaImage, x: u32, y: u32, src: [u8; 4]) {
    blend_pixel(canvas, x, y, src);
}

fn blend_pixel(canvas: &mut RgbaImage, x: u32, y: u32, src: [u8; 4]) {
    let i = ((y * canvas.width + x) * 4) as usize;
    let src_a = src[3] as f32 / 255.0;
    if src_a <= 0.0 {
        return;
    }
    let dst_a = canvas.pixels[i + 3] as f32 / 255.0;
    let out_a = src_a + dst_a * (1.0 - src_a);
    if out_a <= 0.0 {
        return;
    }
    for c in 0..3 {
        let src_c = src[c] as f32 / 255.0;
        let dst_c = canvas.pixels[i + c] as f32 / 255.0;
        let out_c = (src_c * src_a + dst_c * dst_a * (1.0 - src_a)) / out_a;
        canvas.pixels[i + c] = (out_c * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    canvas.pixels[i + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn glow_cube(
    canvas: &mut RgbaImage,
    meta: &super::assets::LayerMeta,
    pose: LayerPose,
    glow: f32,
    working: bool,
) {
    let cx = (meta.px * ASSET_SCALE + pose.dx) as i32;
    let cy = (meta.py * ASSET_SCALE + pose.dy) as i32;
    let radius = if working { 18 } else { 12 };
    let (gr, gg, gb) = if working {
        (56.0, 232.0, 198.0)
    } else {
        (16.0, 185.0, 129.0)
    };
    for y in (cy - radius)..=(cy + radius) {
        for x in (cx - radius)..=(cx + radius) {
            if x < 0 || y < 0 || x >= canvas.width as i32 || y >= canvas.height as i32 {
                continue;
            }
            let dx = (x - cx) as f32;
            let dy = (y - cy) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > radius as f32 {
                continue;
            }
            let falloff = (1.0 - dist / radius as f32).powf(1.6) * glow * 0.35;
            if falloff <= 0.01 {
                continue;
            }
            let i = ((y as u32 * canvas.width + x as u32) * 4) as usize;
            let dst_a = canvas.pixels[i + 3] as f32 / 255.0;
            let add = falloff * (1.0 - dst_a * 0.35);
            canvas.pixels[i] = (canvas.pixels[i] as f32 + gr * add).min(255.0) as u8;
            canvas.pixels[i + 1] = (canvas.pixels[i + 1] as f32 + gg * add).min(255.0) as u8;
            canvas.pixels[i + 2] = (canvas.pixels[i + 2] as f32 + gb * add).min(255.0) as u8;
            canvas.pixels[i + 3] = canvas.pixels[i + 3].max((falloff * 90.0) as u8);
        }
    }
}

pub fn scale_rgba(src: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    let mut dst = RgbaImage::new(dst_w, dst_h);
    if src.width == 0 || src.height == 0 || dst_w == 0 || dst_h == 0 {
        return dst;
    }
    let x_ratio = src.width as f32 / dst_w as f32;
    let y_ratio = src.height as f32 / dst_h as f32;
    for y in 0..dst_h {
        for x in 0..dst_w {
            let sx = (x as f32 + 0.5) * x_ratio - 0.5;
            let sy = (y as f32 + 0.5) * y_ratio - 0.5;
            if let Some(sample) = sample_bilinear(src, sx, sy) {
                let i = ((y * dst_w + x) * 4) as usize;
                dst.pixels[i..i + 4].copy_from_slice(&sample);
            }
        }
    }
    dst
}

pub fn blit_over(dst: &mut RgbaImage, src: &RgbaImage, dx: i32, dy: i32) {
    for y in 0..src.height {
        for x in 0..src.width {
            let tx = dx + x as i32;
            let ty = dy + y as i32;
            if tx < 0 || ty < 0 || tx >= dst.width as i32 || ty >= dst.height as i32 {
                continue;
            }
            blend_pixel(dst, tx as u32, ty as u32, src.pixel(x, y));
        }
    }
}

pub fn premultiply_bgra(src: &RgbaImage) -> Vec<u8> {
    let mut out = vec![0u8; src.pixels.len()];
    for i in (0..src.pixels.len()).step_by(4) {
        let r = src.pixels[i] as u16;
        let g = src.pixels[i + 1] as u16;
        let b = src.pixels[i + 2] as u16;
        let a = src.pixels[i + 3] as u16;
        out[i] = ((b * a) / 255) as u8;
        out[i + 1] = ((g * a) / 255) as u8;
        out[i + 2] = ((r * a) / 255) as u8;
        out[i + 3] = a as u8;
    }
    out
}
