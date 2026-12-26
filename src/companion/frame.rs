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
    phase:f32,
}

impl FrameRenderer {
    pub fn load() -> Result<Self> {
        Ok(Self {
            compositor: Compositor::load()?,
            animator: Animator::new(),phase:0.,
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
        let mut pose = self.animator.tick(dt);
        let opening=if status.talking && status.talking_summary {
            self.phase=(self.phase+dt*3.).fract();
            pose.head.dy-=4.*(self.phase*std::f32::consts::PI).sin();
            [0,2,4,2][(self.phase*4.) as usize]
        }else{self.phase=0.;0};
        let composed = self.compositor.render_speaking(&pose,opening);
        let mini_h = DISPLAY_HEIGHT;
        let mini_w = ((composed.width as f32) * (mini_h as f32 / composed.height as f32)).round() as u32;
        let mini = scale_rgba(&composed, mini_w.max(1), mini_h);
        let (win_w, win_h) = Self::window_size(show_bubble);
        let lines=if show_bubble && status.talking_summary{
            wrap(&status.bubble_text,((win_w-32)/12) as usize)
        }else{vec![status.bubble_text.clone()]};
        let extra=(lines.len() as u32-1)*18;
        let mut frame = RgbaImage::new(win_w, win_h+extra);
        let mini_x = ((win_w as i32) - (mini_w as i32)) / 2;
        let mini_y = if show_bubble {
            (extra+BUBBLE_HEIGHT + 6 + WINDOW_PAD) as i32
        } else {
            WINDOW_PAD as i32
        };
        blit_over(&mut frame, &mini, mini_x, mini_y);
        if pose.working {
            draw_status_dot(&mut frame, mini_x + mini_w as i32 - 18, mini_y + 10, true);
        }
        if show_bubble {
            draw_bubble(&mut frame, &lines,status.talking_summary, highlight || pose.working);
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

fn wrap(text:&str,width:usize)->Vec<String>{
    let mut lines=vec![String::new()];
    for word in text.split_whitespace(){
        let line=lines.last_mut().unwrap();
        if !line.is_empty(){
            if line.chars().count()+1+word.chars().count()>width{lines.push(String::new());}
            else{line.push(' ');}
        }
        for c in word.chars(){
            if lines.last().unwrap().chars().count()==width{lines.push(String::new());}
            lines.last_mut().unwrap().push(c);
        }
    }
    if lines.len()>3{
        lines.truncate(3);
        lines[2]=lines[2].chars().take(width-3).collect();
        lines[2].push_str("...");
    }
    lines
}

#[test]
fn wraps_words_and_long_paths(){
 assert_eq!(wrap("one two three",7),["one two","three"]);
 assert_eq!(wrap("abcdefghijklmnopqrstuvw",6),["abcdef","ghijkl","mno..."]);
}

fn draw_bubble(frame: &mut RgbaImage, lines:&[String],speech:bool, highlight: bool) {
    let scale = 2;
    let pad_x = 12u32;
    let text_w = lines.iter().map(|s|text_width(s,scale)).max().unwrap();
    let bubble_w = (text_w + pad_x * 2).min(frame.width.saturating_sub(8)).max(120);
    let bubble_h = BUBBLE_HEIGHT+18*(lines.len() as u32-1);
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
    if speech{
        for row in 0..9{
            let half=8-row;
            for x in 0..=2*half{
                let color=if x==0||x==2*half {border}else{fill};
                super::compositor::blend_pixel_public(frame,frame.width/2-half+x,bubble_h+2+row,color);
            }
        }
    }
    for (i,text) in lines.iter().enumerate(){
        let text_x=x0+(bubble_w.saturating_sub(text_width(text,scale))/2) as i32;
        draw_text(frame,text,text_x,y0+10+i as i32*18,scale,[226,252,245,255]);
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
