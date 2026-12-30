use super::animator::Animator;
use super::assets::DISPLAY_HEIGHT;
use super::compositor::{blit_over, scale_rgba, Compositor};
use super::font::{draw_text, text_width};
use super::hub::CompanionStatus;
use super::png_codec::RgbaImage;
use crate::error::Result;

pub const BUBBLE_HEIGHT: u32 = 36;
pub const WINDOW_PAD: u32 = 8;
const BUBBLE_PAD_X: u32 = 16;
const BUBBLE_OUTER_MARGIN: u32 = 8;
const CHAR_ADVANCE_SCALE2: u32 = 12;

pub struct FrameRenderer {
    compositor: Compositor,
    animator: Animator,
    phase: f32,
    pager: Pager,
    hits: Vec<(i32, i32, String)>,
}

impl FrameRenderer {
    pub fn load() -> Result<Self> {
        Ok(Self {
            compositor: Compositor::load()?,
            animator: Animator::new(),
            phase: 0.,
            pager: Pager::default(),
            hits: vec![],
        })
    }

    pub fn picture_at(&self, x: i32, y: i32) -> Option<String> {
        self.hits
            .iter()
            .find(|(left, top, _)| {
                (*left..*left + 96).contains(&x) && (*top..*top + 66).contains(&y)
            })
            .map(|(_, _, id)| id.clone())
    }

    pub fn animator_mut(&mut self) -> &mut Animator {
        &mut self.animator
    }

    pub fn window_size(show_bubble: bool) -> (u32, u32) {
        let mini = DISPLAY_HEIGHT;
        let width = mini.max(264) + WINDOW_PAD * 2;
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
        let opening = if status.talking && status.talking_summary {
            self.phase = (self.phase + dt * 2.2).fract();
            [0, 1, 2, 1][(self.phase * 4.) as usize]
        } else {
            self.phase = 0.;
            0
        };
        let composed = self.compositor.render_speaking(&pose, opening);
        let mini_h = DISPLAY_HEIGHT;
        let mini_w =
            ((composed.width as f32) * (mini_h as f32 / composed.height as f32)).round() as u32;
        let mini = scale_rgba(&composed, mini_w.max(1), mini_h);
        let (win_w, win_h) = Self::window_size(show_bubble);
        let speech = show_bubble && status.talking_summary;
        let agent = if speech {
            status.bubble_agent.as_str()
        } else {
            ""
        };
        self.hits.clear();
        let max_bubble_w = win_w.saturating_sub(BUBBLE_OUTER_MARGIN);
        let max_text_w = max_bubble_w.saturating_sub(BUBBLE_PAD_X * 2);
        let max_chars = ((max_text_w + 2) / CHAR_ADVANCE_SCALE2).max(1) as usize;
        let item = status.announcement.as_ref().filter(|_| speech);
        let mut media = 0;
        let lines = if let Some(item) = item {
            if !item.pictures.is_empty() {
                media += 74;
            }
            if item.more > 0 || item.chip.is_some() {
                media += 16;
            }
            self.pager
                .page_rows(agent, &item.line, max_chars, dt, 8)
        } else if speech || text_width(&status.bubble_text, 2) > max_text_w {
            self.pager
                .page(agent, &status.bubble_text, max_chars, dt)
        } else {
            self.pager = Pager::default();
            std::slice::from_ref(&status.bubble_text)
        };
        let extra = bubble_height(lines, agent) - BUBBLE_HEIGHT + media;
        let mut frame = RgbaImage::new(win_w, win_h + extra);
        let mini_x = ((win_w as i32) - (mini_w as i32)) / 2;
        let mini_y = if show_bubble {
            (extra + BUBBLE_HEIGHT + 6 + WINDOW_PAD) as i32
        } else {
            WINDOW_PAD as i32
        };
        blit_over(&mut frame, &mini, mini_x, mini_y);
        if pose.working {
            draw_status_dot(&mut frame, mini_x + mini_w as i32 - 18, mini_y + 10, true);
        }
        if show_bubble {
            draw_bubble(
                &mut frame,
                lines,
                agent,
                speech,
                highlight || pose.working,
                media,
            );
            if let Some(item) = item {
                let mut y = bubble_height(lines, agent) as i32;
                let left = win_w as i32 / 2 - item.pictures.len() as i32 * 52;
                for (i, (id, pic)) in item.pictures.iter().enumerate() {
                    let x = left + 4 + i as i32 * 104;
                    self.hits.push((x, y, id.clone()));
                    for dy in 0..66 {
                        for dx in 0..96 {
                            super::compositor::blend_pixel_public(
                                &mut frame,
                                (x + dx) as u32,
                                (y + dy) as u32,
                                [36, 58, 78, 255],
                            );
                        }
                    }
                    if let Some(pic) = pic {
                        blit_over(
                            &mut frame,
                            pic,
                            x + (96 - pic.width as i32) / 2,
                            y + (66 - pic.height as i32) / 2,
                        );
                    } else {
                        draw_text(
                            &mut frame,
                            "Picture",
                            x + 6,
                            y + 26,
                            2,
                            [226, 252, 245, 255],
                        );
                    }
                }
                if !item.pictures.is_empty() {
                    y += 74;
                }
                let mut label = String::new();
                if item.more > 0 {
                    label = format!("+{} more  ", item.more);
                }
                if let Some(name) = &item.chip {
                    label.push_str("File: ");
                    label.extend(name.chars().take(22));
                }
                draw_text(&mut frame, &label, 20, y, 1, [148, 199, 192, 255]);
            }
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

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().unwrap();
        if !line.is_empty() {
            if line.chars().count() + 1 + word.chars().count() > width {
                lines.push(String::new());
            } else {
                line.push(' ');
            }
        }
        for c in word.chars() {
            if lines.last().unwrap().chars().count() == width {
                lines.push(String::new());
            }
            lines.last_mut().unwrap().push(c);
        }
    }
    lines
}

#[derive(Default)]
struct Pager {
    agent: String,
    text: String,
    lines: Vec<String>,
    elapsed: f32,
    rows: usize,
}

impl Pager {
    fn page(&mut self, agent: &str, text: &str, width: usize, dt: f32) -> &[String] {
        self.page_rows(agent, text, width, dt, 6)
    }

    fn page_rows(
        &mut self,
        agent: &str,
        text: &str,
        width: usize,
        dt: f32,
        rows: usize,
    ) -> &[String] {
        if self.lines.is_empty() || self.text != text || self.agent != agent || self.rows != rows {
            self.rows = rows;
            self.agent = agent.into();
            self.text = text.into();
            self.lines = wrap(text, width);
            self.elapsed = 0.;
        } else {
            self.elapsed += dt;
        }
        let pages = self.lines.len().div_ceil(rows);
        let start = (self.elapsed / 4.) as usize % pages * rows;
        &self.lines[start..(start + rows).min(self.lines.len())]
    }
}

fn bubble_height(lines: &[String], agent: &str) -> u32 {
    BUBBLE_HEIGHT + 18 * (lines.len() as u32 - 1) + if agent.is_empty() { 0 } else { 14 }
}

#[test]
fn announcement_pages_cover_all_lines() {
    let mut pager = Pager::default();
    let text = "One two three four five. ".repeat(100);
    let lines = wrap(&text, 22);
    for page in lines.chunks(8) {
        assert_eq!(pager.page_rows("", &text, 22, 4., 8), page);
    }
}

#[test]
fn pages_whole_words_and_resets() {
    let mut pager = Pager::default();
    let msg = "one two three four five six seven…";
    let first = ["one", "two", "three", "four", "five", "six"];
    assert_eq!(pager.page("A", msg, 6, 0.), first);
    assert_eq!(pager.page("A", msg, 6, 4.), ["seven…"]);
    assert_eq!(pager.page("B", msg, 6, 1.), first);
    assert_eq!(pager.page("B", msg, 6, 4.), ["seven…"]);
    assert_eq!(pager.page("B", "new", 6, 0.), ["new"]);
}

#[test]
fn wraps_words_and_long_paths() {
    assert_eq!(wrap("one two three", 7), ["one two", "three"]);
    assert_eq!(
        wrap("abcdefghijklmnopqrstuvw", 6),
        ["abcdef", "ghijkl", "mnopqr", "stuvw"]
    );
}

fn draw_bubble(
    frame: &mut RgbaImage,
    lines: &[String],
    agent: &str,
    speech: bool,
    highlight: bool,
    media: u32,
) {
    let scale = 2;
    let pad_x = BUBBLE_PAD_X;
    let text_w = lines
        .iter()
        .map(|s| text_width(s, scale))
        .max()
        .unwrap()
        .max(text_width(agent, 1));
    let bubble_w = if media > 0 {
        frame.width - BUBBLE_OUTER_MARGIN
    } else {
        (text_w + pad_x * 2)
            .min(frame.width.saturating_sub(BUBBLE_OUTER_MARGIN))
            .max(120)
    };
    let bubble_h = bubble_height(lines, agent) + media;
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
    if speech {
        for row in 0..9 {
            let half = 8 - row;
            for x in 0..=2 * half {
                let color = if x == 0 || x == 2 * half {
                    border
                } else {
                    fill
                };
                super::compositor::blend_pixel_public(
                    frame,
                    frame.width / 2 - half + x,
                    bubble_h + 2 + row,
                    color,
                );
            }
        }
    }
    let mut body_y = y0 + 11;
    if !agent.is_empty() {
        let x = x0 + (bubble_w.saturating_sub(text_width(agent, 1)) / 2) as i32;
        draw_text(frame, agent, x, body_y, 1, [148, 199, 192, 255]);
        body_y += 14;
    }
    for (i, text) in lines.iter().enumerate() {
        let text_x = x0 + (bubble_w.saturating_sub(text_width(text, scale)) / 2) as i32;
        draw_text(
            frame,
            text,
            text_x,
            body_y + i as i32 * 18,
            scale,
            [226, 252, 245, 255],
        );
    }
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

#[test]
fn agent_header_preserves_six_body_rows() {
    let mut renderer = FrameRenderer::load().unwrap();
    let mut status = CompanionStatus::idle(7777);
    status.bubble_agent = "Build agent".into();
    status.bubble_text="Checking the latest changes in the desktop app and running the full test suite before reporting the results.".into();
    let frame = renderer.render(0.033, &status, true, false);
    assert_eq!(
        frame.height,
        FrameRenderer::window_size(true).1 + 5 * 18 + 14
    );
}
#[test]
fn mini_bubble() {
    let mut renderer = FrameRenderer::load().unwrap();
    let mut status = CompanionStatus::idle(1234);
    status.talking = true;
    let icon = super::decode_png(super::assets::TRAY_PNG).unwrap();
    status.announcement=Some(std::sync::Arc::new(super::team::voice::Bubble{
        line:"Atlas says: I finished the first pass and checked the results against your examples. The picture below shows the new icon, with a brighter outline and a softer shadow so you can see it against a dark background.".into(),
        pictures:vec![("icon".into(),Some(scale_rgba(&icon,64,64)))],..Default::default()
    }));
    let frame = renderer.render(0.15, &status, true, false);
    let (x, y, _) = renderer.hits[0];
    assert_eq!(renderer.picture_at(x + 5, y + 5).as_deref(), Some("icon"));
    assert!(y > 6 * 18 && y + 66 < frame.height as i32 - DISPLAY_HEIGHT as i32);
    if let Some(dir) = std::env::var_os("OSMINIAI_SHOT_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("mini-bubble.png"),
            super::encode_png(&frame).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn idle_ready_bubble_fits_with_clean_padding_and_no_clipping() {
    let mut renderer = FrameRenderer::load().unwrap();
    let (win_w, win_h) = FrameRenderer::window_size(true);
    let max_text_w = win_w - BUBBLE_OUTER_MARGIN - BUBBLE_PAD_X * 2;
    for sample in ["Ready · :41719", "Ready · :41719 · 1/3"] {
        assert!(
            text_width(sample, 2) <= max_text_w,
            "{sample} ({}px) should fit inside {max_text_w}px without clipping",
            text_width(sample, 2)
        );
    }
    let status = CompanionStatus::idle(41719);
    let frame = renderer.render(0.033, &status, true, false);
    assert_eq!(frame.width, win_w);
    assert_eq!(frame.height, win_h);
    // Verify centered text pixels exist inside the bubble and never touch outer borders.
    let mut text_min_x = frame.width;
    let mut text_max_x = 0u32;
    for y in 12..34 {
        for x in 0..frame.width {
            let idx = ((y * frame.width + x) * 4) as usize;
            let px = &frame.pixels[idx..idx + 4];
            if px[0] >= 200 && px[1] >= 240 && px[2] >= 230 && px[3] == 255 {
                text_min_x = text_min_x.min(x);
                text_max_x = text_max_x.max(x);
            }
        }
    }
    assert!(text_min_x < text_max_x, "expected rendered bubble text pixels");
    assert!(text_min_x >= BUBBLE_PAD_X, "left text clipped at {text_min_x}");
    assert!(
        text_max_x + BUBBLE_PAD_X < frame.width,
        "right text clipped at {text_max_x} (width={})",
        frame.width
    );
}
