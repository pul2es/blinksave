//! The picture of a drag at any size, with round corners.

use std::sync::Arc;

use gpui::RenderImage;

/// GPUI and Windows have them in the same order: blue, green, red, and how
/// opaque.
const CHANNELS: usize = 4;

pub struct Sprite {
    image: Arc<RenderImage>,
    width: usize,
    height: usize,
}

impl Sprite {
    pub fn new(image: Arc<RenderImage>) -> Option<Self> {
        let size = image.size(0);
        let (width, height) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
        let whole = image.as_bytes(0)?.len() == width * height * CHANNELS;
        (whole && width > 0 && height > 0).then_some(Self {
            image,
            width,
            height,
        })
    }

    /// Its middle at this size, cut like the pictures of the rows, for a
    /// layered window: the colours are multiplied by how opaque they are.
    pub fn draw(&self, width: usize, height: usize, corner: f32) -> Vec<u8> {
        let source = self.image.as_bytes(0).unwrap_or_default();
        let scale = (self.width as f32 / width as f32).min(self.height as f32 / height as f32);
        let across = shares(self.width, width, scale);
        let down = shares(self.height, height, scale);

        // First each line of the source at the new width, then the lines.
        let mut lines = vec![0f32; self.height * width * 3];
        for (from, to) in source
            .chunks_exact(self.width * CHANNELS)
            .zip(lines.chunks_exact_mut(width * 3))
        {
            for ((first, shares), pixel) in across.iter().zip(to.as_chunks_mut::<3>().0) {
                for (share, colour) in shares
                    .iter()
                    .zip(from[first * CHANNELS..].as_chunks::<CHANNELS>().0)
                {
                    // What is clear in the picture is black here.
                    let share = share * f32::from(colour[3]) / 255.;
                    for channel in 0..3 {
                        pixel[channel] += share * f32::from(colour[channel]);
                    }
                }
            }
        }
        let mut drawn = Vec::with_capacity(width * height * CHANNELS);
        for (y, (first, shares)) in down.iter().enumerate() {
            for x in 0..width {
                let mut colour = [0f32; 3];
                for (ix, share) in shares.iter().enumerate() {
                    let at = ((first + ix) * width + x) * 3;
                    for channel in 0..3 {
                        colour[channel] += share * lines[at + channel];
                    }
                }
                let shown = coverage(x, y, width, height, corner);
                drawn.extend(colour.map(|colour| (colour * shown).round() as u8));
                drawn.push((255. * shown).round() as u8);
            }
        }
        drawn
    }
}

/// For each of `to` pixels the first pixel of the source that is in it, and how
/// much each from there on counts. `scale` pixels of the source make one.
fn shares(from: usize, to: usize, scale: f32) -> Vec<(usize, Vec<f32>)> {
    let before = (from as f32 - to as f32 * scale) / 2.;
    let reach = scale.max(1.);
    let pixels = (0..to).map(|ix| {
        let middle = before + (ix as f32 + 0.5) * scale;
        let first = ((middle - reach).floor().max(0.) as usize).min(from - 1);
        let last = ((middle + reach).ceil() as usize).clamp(first + 1, from);
        let near = |at| (1. - (at as f32 + 0.5 - middle).abs() / reach).max(0.);
        let mut shares: Vec<f32> = (first..last).map(near).collect();
        let sum: f32 = shares.iter().sum();
        for share in &mut shares {
            *share /= sum.max(f32::EPSILON);
        }
        (first, shares)
    });
    pixels.collect()
}

/// How much of this pixel is inside the round corners.
fn coverage(x: usize, y: usize, width: usize, height: usize, corner: f32) -> f32 {
    let beyond = |at: usize, length: usize| {
        let at = at as f32 + 0.5;
        let near = at.min(length as f32 - at);
        (corner - near).max(0.)
    };
    let away = beyond(x, width).hypot(beyond(y, height));
    (corner - away + 0.5).clamp(0., 1.)
}
