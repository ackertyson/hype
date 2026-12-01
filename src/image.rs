//! The image every renderer draws: pixels at the output size, 2×4 to each
//! character cell.

use crate::color::{Pixel, over};

/// An image at its output size.
pub struct Image {
    pub pixels: Vec<Pixel>,
    pub width: usize,
    pub height: usize,
}

impl Image {
    /// Width in character cells.
    pub fn cols(&self) -> usize {
        self.width / 2
    }

    /// Height in character cells.
    pub fn rows(&self) -> usize {
        self.height / 4
    }

    /// The 2×4 subpixels of the cell at (`col`, `row`), indexed `y * 2 + x`:
    /// every renderer samples a cell this way to pick the glyph that best
    /// fits it.
    pub fn cell(&self, col: usize, row: usize) -> [Pixel; 8] {
        std::array::from_fn(|i| self.pixels[(row * 4 + i / 2) * self.width + col * 2 + i % 2])
    }

    /// Composite `layer` over this image, centered, using straight-alpha
    /// "over". The layer must fit inside.
    pub fn overlay(&mut self, layer: &Image) {
        let (x0, y0) = (
            (self.width - layer.width) / 2,
            (self.height - layer.height) / 2,
        );
        for (y, row) in layer.pixels.chunks_exact(layer.width).enumerate() {
            let dst = &mut self.pixels[(y0 + y) * self.width + x0..][..layer.width];
            for (d, s) in dst.iter_mut().zip(row) {
                *d = over(*s, *d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_centers_layer() {
        // A 1x1 red layer lands in the middle of a 3x3 blue canvas.
        let (red, blue) = (
            Pixel {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            },
            Pixel {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            },
        );
        let mut canvas = Image {
            pixels: vec![blue; 9],
            width: 3,
            height: 3,
        };
        let layer = Image {
            pixels: vec![red],
            width: 1,
            height: 1,
        };
        canvas.overlay(&layer);
        let r: Vec<u8> = canvas.pixels.iter().map(|p| p.r).collect();
        assert_eq!(r, [0, 0, 0, 0, 255, 0, 0, 0, 0]);
    }
}
