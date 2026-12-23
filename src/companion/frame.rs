use super::animator::Animator;
use super::assets::DISPLAY_HEIGHT;
use super::compositor::{blit_over, scale_rgba, Compositor};
use super::font::{draw_text, text_width};
use super::hub::CompanionStatus;
use super::png_codec::RgbaImage;
use crate::error::Result;

pub const BUBBLE_HEIGHT: u32 = 34;
pub const WINDOW_PAD: u32 = 8;

pub struct FrameRenderer {
    compositor: Compositor,
    animator: Animator,
}

impl FrameRenderer {
    pub fn load() -> Result<Self> {
        Ok(Self {
            compositor: Compositor::load()?,
            animator: Animator::new(),
        })
    }

    pub fn animator_mut(&mut self) -> &mut Animator {
        &mut self.animator
    }

    pub fn window_size(show_bubble: bool) -> (u32, u32) {
        let mini = DISPLAY_HEIGHT;
        let width = mini.max(248) + WINDOW_PAD * 2;
        let height = mini + WINDOW_PAD * 2 + if show_bubble { BUBBLE_HEIGHT + 6 } else { 0 };
        (width, height)
    }

    pub fn render(
        &mut self,
        dt: f32,
        status: &CompanionStatus,
        show_bubble: bool,
        highlight: bool,
    ) -> RgbaImage {
        self.animator.set_working(status.working);
        let pose = self.animator.tick(dt);
        let composed = self.compositor.render(&pose);
        let mini_h = DISPLAY_HEIGHT;
        let mini_w = ((composed.width as f32) * (mini_h as f32 / composed.height as f32)).round() as u32;
        let mini = scale_rgba(&composed, mini_w.max(1), mini_h);
        let (win_w, win_h) = Self::window_size(show_bubble);
        let mut frame = RgbaImage::new(win_w, win_h);
        let mini_x = ((win_w as i32) - (mini_w as i32)) / 2;
        let mini_y = if show_bubble {
            (BUBBLE_HEIGHT + 6 + WINDOW_PAD) as i32
        } else {
            WINDOW_PAD as i32
        };
        blit_over(&mut frame, &mini, mini_x, mini_y);
        if pose.working {
            draw_status_dot(&mut frame, mini_x + mini_w as i32 - 18, mini_y + 10, true);
        }
        if show_bubble {
            draw_bubble(&mut frame, &status.bubble_text, highlight || pose.working);
        }
        frame
    }
}

fn draw_status_dot(frame: &mut RgbaImage, x: i32, y: i32, working: bool) {
    let color = if working {
        [56, 232, 198, 230]
    } else {
        [16, 185, 129, 220]
    };
    for oy in -4..=4 {
        for ox in -4..=4 {
            if ox * ox + oy * oy <= 16 {
                let px = x + ox;
                let py = y + oy;
                if px >= 0 && py >= 0 && px < frame.width as i32 && py < frame.height as i32 {
                    super::compositor::blend_pixel_public(frame, px as u32, py as u32, color);
                }
            }
        }
    }
}

fn draw_bubble(frame: &mut RgbaImage, text: &str, highlight: bool) {
    let scale = 2;
    let pad_x = 12u32;
    let text_w = text_width(text, scale);
    let bubble_w = (text_w + pad_x * 2).min(frame.width.saturating_sub(8)).max(120);
    let bubble_h = BUBBLE_HEIGHT;
    let x0 = ((frame.width - bubble_w) / 2) as i32;
    let y0 = 4i32;
    let radius = 12i32;
    let fill = if highlight {
        [11, 18, 32, 245]
    } else {
        [11, 18, 32, 230]
    };
    let border = if highlight {
        [94, 234, 212, 255]
    } else {
        [45, 212, 191, 230]
    };
    for y in 0..bubble_h as i32 {
        for x in 0..bubble_w as i32 {
            if !inside_round_rect(x, y, bubble_w as i32, bubble_h as i32, radius) {
                continue;
            }
            let edge = !inside_round_rect(x, y, bubble_w as i32, bubble_h as i32, radius - 1)
                || x <= 1
                || y <= 1
                || x >= bubble_w as i32 - 2
                || y >= bubble_h as i32 - 2;
            let px = x0 + x;
            let py = y0 + y;
            if px < 0 || py < 0 || px >= frame.width as i32 || py >= frame.height as i32 {
                continue;
            }
            let color = if edge { border } else { fill };
            super::compositor::blend_pixel_public(frame, px as u32, py as u32, color);
        }
    }
    let text_x = x0 + ((bubble_w - text_w) / 2) as i32;
    let text_y = y0 + 10;
    draw_text(frame, text, text_x, text_y, scale, [226, 252, 245, 255]);
}

fn inside_round_rect(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    if x < 0 || y < 0 || x >= w || y >= h {
        return false;
    }
    let r = r.max(1);
    let cx = if x < r {
        r
    } else if x >= w - r {
        w - r - 1
    } else {
        return true;
    };
    let cy = if y < r {
        r
    } else if y >= h - r {
        h - r - 1
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}
