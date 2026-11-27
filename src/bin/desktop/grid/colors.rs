fn linear(value: u32) -> f32 {
    let channel = value as f32 / 255.;
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_rgb(rgb: u32) -> [f32; 3] {
    static CHANNELS: std::sync::LazyLock<[f32; 256]> =
        std::sync::LazyLock::new(|| std::array::from_fn(|i| linear(i as u32)));
    let channels = &*CHANNELS;
    [
        channels[(rgb >> 16 & 255) as usize],
        channels[(rgb >> 8 & 255) as usize],
        channels[(rgb & 255) as usize],
    ]
}

fn encode(channel: f32) -> u32 {
    let x = channel.clamp(0., 1.);
    ((if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    }) * 255.)
        .round() as u32
}

fn rgb(channels: [f32; 3]) -> u32 {
    encode(channels[0]) << 16 | encode(channels[1]) << 8 | encode(channels[2])
}

/// Convert Display P3 source values into the sRGB GPUI framebuffer. Both
/// color spaces use D65 white and the same transfer function.
pub(super) fn p3_to_srgb(source: u32) -> u32 {
    let [r, g, b] = linear_rgb(source);
    rgb([
        1.224745 * r - 0.224904 * g,
        -0.042058 * r + 1.042081 * g,
        -0.019642 * r - 0.078655 * g + 1.098537 * b,
    ])
}

pub(super) fn nearest(fg: u32, palette: &[u32; 16]) -> u32 {
    let source = linear_rgb(fg);
    palette
        .iter()
        .copied()
        .min_by_key(|&target| {
            // Squared distances are finite and nonnegative, so their bits sort numerically.
            linear_rgb(target)
                .iter()
                .zip(source)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .to_bits()
        })
        .unwrap_or(fg)
}

pub(super) fn blend(fg: u32, bg: u32, amount: f32) -> u32 {
    let a = linear_rgb(fg);
    let b = linear_rgb(bg);
    rgb(std::array::from_fn(|i| a[i] + amount * (b[i] - a[i])))
}

pub(super) fn contrasting(fg: u32, bg: u32) -> u32 {
    let luminance = |color| {
        let [r, g, b] = linear_rgb(color);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let a = luminance(fg);
    let b = luminance(bg);
    if (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5 {
        return fg;
    }
    let toward_white = 1.05 / (b + 0.05) > (b + 0.05) / 0.05;
    let (target, amount) = if toward_white {
        (0xffffff, ((b + 0.05) * 4.5 - 0.05 - a) / (1. - a))
    } else {
        (0, (a - ((b + 0.05) / 4.5 - 0.05)) / a)
    };
    blend(fg, target, amount.clamp(0., 1.))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_color_spaces_palette_and_low_contrast() {
        assert_eq!(p3_to_srgb(0xffffff), 0xffffff);
        assert_eq!(p3_to_srgb(0x000000), 0x000000);
        assert_ne!(p3_to_srgb(0x805040), 0x805040);
        let mut palette = [0; 16];
        palette[2] = 0xff0000;
        assert_eq!(nearest(0xea1315, &palette), 0xff0000);
        assert_eq!(contrasting(0xffffff, 0), 0xffffff);
        assert_ne!(contrasting(0x303030, 0x333333), 0x303030);
    }
}
