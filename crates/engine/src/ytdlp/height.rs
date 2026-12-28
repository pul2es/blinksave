//! The usual names of heights, such as 1080 for "1080p".

const NAMES: [u32; 12] = [
    144, 240, 270, 360, 480, 540, 576, 720, 1080, 1440, 2160, 4320,
];
/// Cinemas count a little wider than televisions: 4096 and 2048 instead of 3840 and 1920.
const CINEMA: [(u32, u32); 2] = [(4096, 2160), (2048, 1080)];

/// A wide film is named by its width: 1920x804 is 1080p. For an upright one the sides change their
/// parts. A size that is near no usual one keeps its own number.
pub(crate) fn usual_height(width: u32, height: u32) -> u32 {
    let (short, long) = (width.min(height), width.max(height));
    if let Some((_, name)) = CINEMA.iter().find(|(wide, _)| *wide == long)
        && short <= *name
    {
        return *name;
    }
    // The height of the 16:9 frame that it fits in.
    let frame = short.max((u64::from(long) * 9).div_ceil(16) as u32);
    let distance = |name: &u32| name.abs_diff(frame);
    let nearest = NAMES.into_iter().min_by_key(distance).unwrap_or(frame);
    // Encoders round sides to even numbers, or cut a few lines off.
    if nearest.abs_diff(frame) * 100 <= nearest * 3 {
        nearest
    } else {
        frame
    }
}

/// The longest and the shortest side that a picture of this name can have.
pub(super) fn room(name: u32) -> (u32, u32) {
    let wide = u64::from(name) * 16 * 103 / 900;
    let cinema = CINEMA.iter().find(|(_, height)| *height == name);
    let wide = u32::try_from(wide).unwrap_or(u32::MAX);
    let long = cinema.map_or(wide, |(cinema, _)| wide.max(*cinema));
    (
        long,
        name.saturating_add(name / 100 * 3 + name % 100 * 3 / 100),
    )
}

#[cfg(test)]
mod tests {
    use super::usual_height;

    #[test]
    fn wide_and_upright_films_have_the_usual_names() {
        for (width, height, name) in [
            (3840, 1600, 2160),
            (4096, 1716, 2160),
            (2560, 1072, 1440),
            (1920, 818, 1080),
            (1080, 1920, 1080),
            (1280, 536, 720),
            (854, 356, 480),
            (640, 268, 360),
            (640, 480, 480),
            (1440, 1080, 1080),
            (426, 240, 240),
            (256, 144, 144),
            (800, 600, 600),
        ] {
            assert_eq!(usual_height(width, height), name, "{width}x{height}");
        }
    }
}
