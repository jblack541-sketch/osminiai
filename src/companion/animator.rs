use super::compositor::{HeadExpr, LayerPose, MiniPose};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionMood {
    Idle,
    Working,
}

#[derive(Clone, Debug)]
pub struct Animator {
    t: f32,
    blink_timer: f32,
    blink_phase: f32,
    double_blink: bool,
    wink_timer: f32,
    hovering: bool,
    mood: CompanionMood,
    rng: u32,
}

impl Default for Animator {
    fn default() -> Self {
        Self::new()
    }
}

impl Animator {
    pub fn new() -> Self {
        Self {
            t: 0.0,
            blink_timer: 2.2,
            blink_phase: 0.0,
            double_blink: false,
            wink_timer: 0.0,
            hovering: false,
            mood: CompanionMood::Idle,
            rng: 0xC0FFEE,
        }
    }

    pub fn set_hovering(&mut self, hovering: bool) {
        if hovering && !self.hovering {
            self.trigger_wink();
        }
        self.hovering = hovering;
    }

    pub fn trigger_wink(&mut self) {
        self.wink_timer = 0.72;
    }

    pub fn set_working(&mut self, working: bool) {
        self.mood = if working {
            CompanionMood::Working
        } else {
            CompanionMood::Idle
        };
    }

    pub fn mood(&self) -> CompanionMood {
        self.mood
    }

    pub fn hovering(&self) -> bool {
        self.hovering
    }

    pub fn tick(&mut self, dt: f32) -> MiniPose {
        let dt = dt.clamp(0.001, 0.05);
        self.t += dt;
        let working = self.mood == CompanionMood::Working;
        let energy = if working { 1.45 } else { 1.0 };

        let breath = (self.t * 1.65).sin() * 0.72
            + (self.t * 0.89 + 0.7).sin() * 0.20
            + (self.t * 3.30 - 0.4).sin() * 0.08;
        let bob = breath * 3.2 * energy;
        let sway = (self.t * 0.78).sin() * 2.4 * energy + (self.t * 0.41 + 1.1).sin() * 0.9;

        let expr = self.advance_expression(dt);
        let hair_sway = (self.t * 1.55).sin() * 1.8 * energy + (self.t * 2.25 + 0.4).sin() * 0.7;
        let cube_bob = if working {
            (self.t * 2.35).sin() * 7.4 + (self.t * 3.6).sin() * 1.8
        } else {
            (self.t * 1.65 - 1.1).sin() * 4.6 + (self.t * 2.75).sin() * 1.1
        };
        let cube_rot = (self.t * 1.25 + 0.6).sin() * if working { 0.10 } else { 0.06 };
        let arm_l = (self.t * 1.12 + 0.9).sin() * 0.045 * energy;
        let arm_r = (self.t * 1.65 - 0.5).sin() * 0.032 * energy;
        let head_tilt = (self.t * 1.08 + 0.4).sin() * 0.028 + (self.t * 0.47).sin() * 0.010;
        let glow = if working {
            0.55 + (self.t * 3.1).sin() * 0.28
        } else {
            0.22 + (self.t * 2.4).sin() * 0.12
        };

        MiniPose {
            hair: LayerPose {
                dx: sway * 0.55 + hair_sway,
                dy: bob * 0.85,
                rot: head_tilt * 0.35,
            },
            legs: LayerPose {
                dx: sway * 0.35,
                dy: bob * 0.25,
                rot: 0.0,
            },
            cube: LayerPose {
                dx: sway * 0.4,
                dy: bob * 0.7 + cube_bob,
                rot: cube_rot,
            },
            arm_right: LayerPose {
                dx: sway * 0.5,
                dy: bob * 0.75,
                rot: arm_r,
            },
            torso: LayerPose {
                dx: sway * 0.5,
                dy: bob * 0.7,
                rot: sway * 0.004,
            },
            arm_left: LayerPose {
                dx: sway * 0.45,
                dy: bob * 0.7,
                rot: arm_l,
            },
            // Head stays a rigid sprite: translation + tiny tilt only.
            head: LayerPose {
                dx: sway * 0.5,
                dy: bob * 0.9,
                rot: head_tilt,
            },
            expr,
            glow: glow.clamp(0.0, 1.2),
            working,
        }
    }

    fn advance_expression(&mut self, dt: f32) -> HeadExpr {
        if self.wink_timer > 0.0 {
            self.wink_timer -= dt;
            return HeadExpr::Wink;
        }
        if self.blink_phase > 0.0 {
            self.blink_phase += dt;
            if self.blink_phase < 0.055 {
                HeadExpr::Open
            } else if self.blink_phase < 0.145 {
                HeadExpr::Blink
            } else if self.blink_phase < 0.205 {
                HeadExpr::Open
            } else {
                self.blink_phase = 0.0;
                if self.double_blink {
                    self.double_blink = false;
                    self.blink_timer = 0.13;
                } else {
                    self.blink_timer = 2.6 + self.next_rand() * 2.8;
                    self.double_blink = self.next_rand() < 0.18;
                }
                HeadExpr::Open
            }
        } else {
            self.blink_timer -= dt;
            if self.blink_timer <= 0.0 {
                self.blink_phase = 0.001;
            }
            HeadExpr::Open
        }
    }

    fn next_rand(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.rng >> 8) as f32 / 16_777_215.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_pose_bobs_and_keeps_head_rigid_params() {
        let mut animator = Animator::new();
        let a = animator.tick(0.033);
        let b = animator.tick(0.033);
        assert_ne!(a.head.dy, b.head.dy);
        assert!(a.head.rot.abs() < 0.08);
        assert_eq!(a.expr, HeadExpr::Open);
    }

    #[test]
    fn wink_overrides_blink_and_working_is_livelier() {
        let mut animator = Animator::new();
        animator.trigger_wink();
        let pose = animator.tick(0.016);
        assert_eq!(pose.expr, HeadExpr::Wink);

        let mut idle = Animator::new();
        let mut working = Animator::new();
        working.set_working(true);
        let mut idle_span: f32 = 0.0;
        let mut work_span: f32 = 0.0;
        let mut idle_prev = idle.tick(0.033).cube.dy;
        let mut work_prev = working.tick(0.033).cube.dy;
        for _ in 0..40 {
            let idle_now = idle.tick(0.033).cube.dy;
            let work_now = working.tick(0.033).cube.dy;
            idle_span += (idle_now - idle_prev).abs();
            work_span += (work_now - work_prev).abs();
            idle_prev = idle_now;
            work_prev = work_now;
        }
        assert!(work_span > idle_span);
        assert_eq!(working.mood(), CompanionMood::Working);
    }

    #[test]
    fn hover_triggers_wink() {
        let mut animator = Animator::new();
        animator.set_hovering(true);
        assert_eq!(animator.tick(0.016).expr, HeadExpr::Wink);
    }
}
