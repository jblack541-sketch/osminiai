use crate::error::{OsMiniError, Result};
use std::io::Cursor;

#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    pub fn opaque_bounds(&self) -> Option<(u32, u32, u32, u32)> {
        let mut min_x = self.width;
        let mut min_y = self.height;
        let mut max_x = 0;
        let mut max_y = 0;
        let mut any = false;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.pixel(x, y)[3] > 8 {
                    any = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        any.then_some((min_x, min_y, max_x, max_y))
    }
}

pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| OsMiniError::Other(format!("png decode: {e}")))?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| OsMiniError::Other(format!("png frame: {e}")))?;
    let width = info.width;
    let height = info.height;
    let src = &buf[..info.buffer_size()];
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    match info.color_type {
        png::ColorType::Rgba => pixels.copy_from_slice(src),
        png::ColorType::Rgb => {
            for (i, chunk) in src.chunks_exact(3).enumerate() {
                let o = i * 4;
                pixels[o] = chunk[0];
                pixels[o + 1] = chunk[1];
                pixels[o + 2] = chunk[2];
                pixels[o + 3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (i, value) in src.iter().enumerate() {
                let o = i * 4;
                pixels[o] = *value;
                pixels[o + 1] = *value;
                pixels[o + 2] = *value;
                pixels[o + 3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (i, chunk) in src.chunks_exact(2).enumerate() {
                let o = i * 4;
                pixels[o] = chunk[0];
                pixels[o + 1] = chunk[0];
                pixels[o + 2] = chunk[0];
                pixels[o + 3] = chunk[1];
            }
        }
        other => {
            return Err(OsMiniError::Other(format!(
                "unsupported png color type: {other:?}"
            )));
        }
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| OsMiniError::Other(format!("png encode: {e}")))?;
        writer
            .write_image_data(&image.pixels)
            .map_err(|e| OsMiniError::Other(format!("png encode data: {e}")))?;
    }
    Ok(out)
}
