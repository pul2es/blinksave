//! Small quiet landscapes in the place of thumbnails, drawn at run time.

use std::{
    fs,
    path::{Path, PathBuf},
};

const WIDTH: usize = 320;
const HEIGHT: usize = 180;

/// The sky above and below, and the hills from far to near.
type Colours = [u32; 5];

const LOOKS: [Colours; 6] = [
    [0xb9ccd6, 0xe2e6dc, 0xa3b795, 0x86a07c, 0x6b8a66],
    [0x9095ad, 0xc3bcc4, 0x9c9db6, 0x6f7190, 0x50526e],
    [0xa9b7c4, 0xd3d9db, 0x8b9cab, 0x6f8090, 0x5b6b7a],
    [0xd9c9b3, 0xeadfca, 0xc8aa80, 0xa98c67, 0x8a7152],
    [0xc3d1d1, 0xe0e6e3, 0xabbdbc, 0x8ba2a1, 0x6d8685],
    [0x3b4562, 0x7a7f9c, 0x4e5877, 0x39425e, 0x292f46],
];

/// Writes them into `folder` and gives their paths. Without them the window
/// shows its stand-in, so a failure is no matter.
pub fn draw(folder: &Path, count: usize) -> Vec<PathBuf> {
    let _ = fs::create_dir_all(folder);
    let files = LOOKS.iter().cycle().take(count).enumerate();
    let files = files.map(|(ix, look)| {
        let file = folder.join(format!("scene-{ix}.bmp"));
        if !file.exists() {
            let _ = fs::write(&file, bitmap(look, ix as f32));
        }
        file
    });
    files.collect()
}

fn bitmap(look: &Colours, seed: f32) -> Vec<u8> {
    let size = (WIDTH * HEIGHT * 4) as u32;
    let mut file = Vec::with_capacity(54 + size as usize);
    file.extend(b"BM");
    // The size of the file, nothing, and where the pixels begin.
    for number in [54 + size, 0, 54] {
        file.extend(number.to_le_bytes());
    }
    for number in [40, WIDTH as u32, HEIGHT as u32] {
        file.extend(number.to_le_bytes());
    }
    // One plane of 32 bits a pixel, then nothing special.
    file.extend(1u16.to_le_bytes());
    file.extend(32u16.to_le_bytes());
    for number in [0, size, 0, 0, 0, 0] {
        file.extend(number.to_le_bytes());
    }
    // The lowest line comes first.
    for y in (0..HEIGHT).rev() {
        for x in 0..WIDTH {
            let colour = pixel(look, seed, x as f32, y as f32);
            file.extend((colour | 0xff00_0000).to_le_bytes());
        }
    }
    file
}

fn pixel(look: &Colours, seed: f32, x: f32, y: f32) -> u32 {
    let [top, bottom, hills @ ..] = look;
    let mut colour = crate::theme::mix(*bottom, *top, y / HEIGHT as f32);
    for (n, hill) in hills.iter().enumerate() {
        let n = n as f32;
        let wave = |long: f32, shift: f32| (x / long + seed * 1.7 + n * shift).sin();
        let edge = 92. + 28. * n + 13. * wave(58., 2.1) + 6. * wave(27., 1.3);
        // One pixel of the edge is mixed, so that it is smooth.
        colour = crate::theme::mix(*hill, colour, (y - edge).clamp(0., 1.));
    }
    colour
}
