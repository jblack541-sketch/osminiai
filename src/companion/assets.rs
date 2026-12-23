use super::png_codec::{decode_png, RgbaImage};
use crate::error::Result;

pub const SOURCE_CANVAS: f32 = 1024.0;
pub const ASSET_SCALE: f32 = 0.36;
pub const DISPLAY_HEIGHT: u32 = 210;

pub const TRAY_ICO: &[u8] = include_bytes!("../../assets/mini-companion/favicon.ico");
pub const TRAY_PNG: &[u8] = include_bytes!("../../assets/mini-companion/icon-64.png");

#[derive(Clone, Copy, Debug)]
pub struct LayerMeta {
    pub name: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub px: f32,
    pub py: f32,
}

pub const DRAW_ORDER: [&str; 7] = [
    "hair_back",
    "legs",
    "cube",
    "arm_right",
    "torso",
    "arm_left",
    "head",
];

pub const LAYER_META: &[LayerMeta] = &[
    LayerMeta {
        name: "hair_back",
        x: 337.0,
        y: 146.0,
        w: 329.0,
        h: 151.0,
        px: 505.0,
        py: 215.0,
    },
    LayerMeta {
        name: "legs",
        x: 213.0,
        y: 534.0,
        w: 450.0,
        h: 490.0,
        px: 470.0,
        py: 1024.0,
    },
    LayerMeta {
        name: "cube",
        x: 78.0,
        y: 143.0,
        w: 304.0,
        h: 297.0,
        px: 238.0,
        py: 290.0,
    },
    LayerMeta {
        name: "arm_right",
        x: 137.0,
        y: 301.0,
        w: 232.0,
        h: 253.0,
        px: 342.0,
        py: 465.0,
    },
    LayerMeta {
        name: "torso",
        x: 319.0,
        y: 211.0,
        w: 352.0,
        h: 410.0,
        px: 475.0,
        py: 585.0,
    },
    LayerMeta {
        name: "arm_left",
        x: 577.0,
        y: 256.0,
        w: 436.0,
        h: 567.0,
        px: 638.0,
        py: 326.0,
    },
    LayerMeta {
        name: "head_open",
        x: 337.0,
        y: 7.0,
        w: 329.0,
        h: 264.0,
        px: 505.0,
        py: 255.0,
    },
    LayerMeta {
        name: "head_blink",
        x: 337.0,
        y: 7.0,
        w: 329.0,
        h: 264.0,
        px: 505.0,
        py: 255.0,
    },
    LayerMeta {
        name: "head_wink",
        x: 337.0,
        y: 7.0,
        w: 329.0,
        h: 264.0,
        px: 505.0,
        py: 255.0,
    },
];

pub fn layer_bytes(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "hair_back" => include_bytes!("../../assets/mini-companion/hair_back.png"),
        "legs" => include_bytes!("../../assets/mini-companion/legs.png"),
        "torso" => include_bytes!("../../assets/mini-companion/torso.png"),
        "arm_left" => include_bytes!("../../assets/mini-companion/arm_left.png"),
        "arm_right" => include_bytes!("../../assets/mini-companion/arm_right.png"),
        "head_open" => include_bytes!("../../assets/mini-companion/head_open.png"),
        "head_blink" => include_bytes!("../../assets/mini-companion/head_blink.png"),
        "head_wink" => include_bytes!("../../assets/mini-companion/head_wink.png"),
        "cube" => include_bytes!("../../assets/mini-companion/cube.png"),
        _ => return None,
    })
}

pub fn meta(name: &str) -> Option<&'static LayerMeta> {
    LAYER_META.iter().find(|layer| layer.name == name)
}

pub struct MiniAssets {
    pub layers: Vec<(LayerMeta, RgbaImage)>,
}

impl MiniAssets {
    pub fn load() -> Result<Self> {
        let mut layers = Vec::new();
        for meta in LAYER_META {
            let bytes = layer_bytes(meta.name).expect("embedded mini layer");
            let image = decode_png(bytes)?;
            layers.push((*meta, image));
        }
        Ok(Self { layers })
    }

    pub fn image(&self, name: &str) -> Option<&RgbaImage> {
        self.layers
            .iter()
            .find(|(meta, _)| meta.name == name)
            .map(|(_, image)| image)
    }

    pub fn meta(&self, name: &str) -> Option<&LayerMeta> {
        self.layers
            .iter()
            .find(|(meta, _)| meta.name == name)
            .map(|(meta, _)| meta)
    }

    pub fn embedded_png_bytes() -> usize {
        LAYER_META
            .iter()
            .filter_map(|meta| layer_bytes(meta.name))
            .map(|bytes| bytes.len())
            .sum()
    }
}
