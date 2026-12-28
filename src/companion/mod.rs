pub mod team;
pub(crate) mod auth;
pub(crate) mod install;
pub mod launch;
mod catalog;
#[path="../cli/watch/parse.rs"]
pub mod parse;
pub mod sessions;
mod upnp;
pub(crate) mod remote;
mod tailnet;
pub mod discovery;
mod feed;
pub mod animator;
pub mod assets;
pub mod compositor;
pub mod font;
pub mod frame;
pub mod hub;
pub mod speech;

#[derive(Debug,PartialEq)]
pub enum TrayAction { ToggleMini, Menu }
pub fn tray_click(left:bool)->TrayAction{
 if left {TrayAction::ToggleMini}else{TrayAction::Menu}
}
pub mod png_codec;

#[cfg(windows)]
pub mod windows;

pub use animator::{Animator, CompanionMood};
pub use compositor::{Compositor, HeadExpr, MiniPose};
pub use frame::FrameRenderer;
pub use hub::{should_launch_desktop, CompanionHub, CompanionPrefs, CompanionStatus};
pub use png_codec::{decode_png, encode_png, RgbaImage};

use crate::kernel::Kernel;

pub struct CompanionRuntime {
    pub hub: CompanionHub,
    #[cfg(windows)]
    host: Option<windows::DesktopHost>,
}

impl CompanionRuntime {
    pub fn start(
        hub: CompanionHub,
        kernel: Kernel,
        launch_desktop: bool,
        updater: crate::updater::UpdateHub,
    ) -> crate::error::Result<Self> {
        #[cfg(windows)]
        {
            let host = if launch_desktop {
                Some(windows::DesktopHost::start(hub.clone(), kernel, updater)?)
            } else {
                None
            };
            return Ok(Self { hub, host });
        }
        #[cfg(not(windows))]
        {
            let _ = (kernel, launch_desktop, updater);
            Ok(Self { hub })
        }
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        if let Some(host) = self.host.as_mut() {
            host.stop();
        }
    }
}

impl Drop for CompanionRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::assets::MiniAssets;
    use crate::companion::compositor::{scale_rgba, MiniPose};
    use crate::companion::png_codec::encode_png;

    #[test]
    fn embedded_layers_decode_and_stay_compact() {
        let assets = MiniAssets::load().expect("decode mini layers");
        assert_eq!(assets.layers.len(), 9);
        for (meta, image) in &assets.layers {
            assert!(image.width > 8 && image.height > 8, "{}", meta.name);
            assert_eq!(
                image.pixels.len(),
                (image.width * image.height * 4) as usize
            );
        }
        let bytes = MiniAssets::embedded_png_bytes();
        assert!(
            (150_000..=320_000).contains(&bytes),
            "embedded mini png bytes were {bytes}"
        );
    }

    #[test]
    fn compositor_renders_opaque_mini_and_expression_swaps() {
        let compositor = Compositor::load().unwrap();
        let open = compositor.render(&MiniPose::default());
        assert!(open.opaque_bounds().is_some());
        let mut blink_pose = MiniPose::default();
        blink_pose.expr = HeadExpr::Blink;
        let blink = compositor.render(&blink_pose);
        let mut wink_pose = MiniPose::default();
        wink_pose.expr = HeadExpr::Wink;
        let wink = compositor.render(&wink_pose);
        assert_ne!(open.pixels, blink.pixels);
        assert_ne!(open.pixels, wink.pixels);

        let display = scale_rgba(&open, 210, 210);
        assert_eq!(display.width, 210);
        let png = encode_png(&display).unwrap();
        assert!(png.starts_with(&[137, 80, 78, 71]));
    }

    #[test]
    fn head_expression_layers_share_the_same_rigid_sprite_size() {
        let compositor = Compositor::load().unwrap();
        let assets = compositor.assets();
        let open = assets.image("head_open").unwrap();
        let blink = assets.image("head_blink").unwrap();
        let wink = assets.image("head_wink").unwrap();
        assert_eq!((open.width, open.height), (blink.width, blink.height));
        assert_eq!((open.width, open.height), (wink.width, wink.height));
        let open_meta = assets.meta("head_open").unwrap();
        let blink_meta = assets.meta("head_blink").unwrap();
        assert_eq!(open_meta.x, blink_meta.x);
        assert_eq!(open_meta.y, blink_meta.y);
        assert_eq!(open_meta.px, blink_meta.px);
        assert_eq!(open_meta.py, blink_meta.py);
    }

    #[test]
    fn frame_renderer_draws_status_bubble() {
        let mut renderer = FrameRenderer::load().unwrap();
        let status = CompanionStatus::idle(7777);
        let frame = renderer.render(0.033, &status, true, true);
        let (w, h) = FrameRenderer::window_size(true);
        assert_eq!(frame.width, w);
        assert_eq!(frame.height, h);
        assert!(frame.opaque_bounds().is_some());
        assert!(status.bubble_text.contains("Ready"));
        assert!(status.bubble_text.contains("7777"));
    }

    #[test]
    fn controls(){
        assert_eq!(tray_click(true),TrayAction::ToggleMini);
        assert_eq!(tray_click(false),TrayAction::Menu);
        let tmp=tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("companion.json"),r#"{"visible":false,"bubble":true}"#).unwrap();
        let hub=CompanionHub::new(tmp.path().into(),false).0;
        assert!(!hub.visible());
        assert_eq!(hub.api_value()["talking_summary"],true);
        assert_eq!(hub.api_value()["speech"],"Ready when you are");
        hub.begin_request();
        assert_eq!(hub.api_value()["talking"],true);
        hub.set_talking_summary(false);
        assert_eq!(hub.api_value()["talking"],false);
        assert!(!CompanionPrefs::load(tmp.path()).talking_summary);
    }

    #[test]
    fn prefs_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let prefs = CompanionPrefs {
            visible: false,
            talking_summary: false,
            bubble: true,
            x: Some(40),
            y: Some(80),
            ..Default::default()
        };
        prefs.save(tmp.path());
        let loaded = CompanionPrefs::load(tmp.path());
        assert!(!loaded.visible);
        assert!(!loaded.talking_summary);
        assert_eq!(loaded.x, Some(40));
        assert_eq!(loaded.y, Some(80));
    }

    #[test]
    fn update_message_overrides_mini_status_bubble() {
        let (hub, _) = CompanionHub::new(std::path::PathBuf::from("."), false);
        hub.set_port(7777);
        hub.set_update_message(Some("Checking for updates...".into()));
        assert_eq!(hub.snapshot_status().bubble_text, "Checking for updates...");
        hub.set_update_message(Some("Update v1.4.1 available!".into()));
        assert_eq!(
            hub.snapshot_status().bubble_text,
            "Update v1.4.1 available!"
        );
        hub.set_update_message(None);
        assert!(hub.snapshot_status().bubble_text.contains("Ready"));
    }

    #[test]
    fn linux_does_not_launch_desktop_companion() {
        if cfg!(windows) {
            assert!(should_launch_desktop(false));
            assert!(!should_launch_desktop(true));
        } else {
            assert!(!should_launch_desktop(false));
        }
    }
}
