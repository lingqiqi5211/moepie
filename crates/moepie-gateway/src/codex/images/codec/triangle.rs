//! The separable triangle filter with one float row of scratch space.
use image::{Rgba, RgbaImage};
use std::ops::Range;

struct Axis {
    source: u32,
    ratio: f32,
}

impl Axis {
    fn new(source: u32, target: u32) -> Self {
        Self {
            source,
            ratio: source as f32 / target as f32,
        }
    }

    fn weights(&self, at: u32, weights: &mut Vec<f32>) -> Range<u32> {
        let center = (at as f32 + 0.5) * self.ratio;
        let support = self.ratio.max(1.0);
        let left = ((center - support).floor() as u32).min(self.source - 1);
        let right = ((center + support).ceil() as u32).clamp(left + 1, self.source);
        weights.clear();
        let center = center - 0.5;
        weights
            .extend((left..right).map(|i| (1.0 - ((i as f32 - center) / support).abs()).max(0.0)));
        let sum = weights.iter().sum::<f32>();
        for w in weights {
            *w /= sum;
        }
        left..right
    }
}

pub(super) fn resize(src: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let mut out = RgbaImage::new(width, height);
    let x = Axis::new(src.width(), width);
    let y = Axis::new(src.height(), height);
    let mut row = vec![[0_f32; 4]; src.width() as usize];
    let columns: Vec<_> = (0..width)
        .map(|at| {
            let mut weights = Vec::new();
            let span = x.weights(at, &mut weights);
            (span, weights)
        })
        .collect();
    let mut wy = Vec::new();
    let stride = 4 * src.width() as usize;
    for (at_y, pixels) in out.rows_mut().enumerate() {
        row.fill([0.0; 4]);
        let from = y.weights(at_y as u32, &mut wy);
        for (src_y, weight) in from.zip(&wy) {
            let offset = src_y as usize * stride;
            let (source, _) = src.as_raw()[offset..offset + stride].as_chunks::<4>();
            for (sum, pixel) in row.iter_mut().zip(source) {
                for (sum, channel) in sum.iter_mut().zip(pixel) {
                    *sum += f32::from(*channel) * weight;
                }
            }
        }
        for (pixel, (span, weights)) in pixels.zip(&columns) {
            let mut mixed = [0.0; 4];
            for (col, weight) in span.clone().zip(weights) {
                for (sum, channel) in mixed.iter_mut().zip(row[col as usize]) {
                    *sum += channel * weight;
                }
            }
            *pixel = Rgba(mixed.map(|v| v.round() as u8));
        }
    }
    out
}
