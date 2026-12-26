//! Screenshots, and strips of frames for looking at motion.

use anyhow::Result;
use image::{
    DynamicImage, Rgb, RgbImage,
    imageops::{self, FilterType},
};

pub fn decode(bytes: &[u8]) -> Result<RgbImage> {
    Ok(image::load_from_memory(bytes)?.into_rgb8())
}

pub fn to_jpeg(picture: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(picture)?;
    Ok(out)
}

/// Shrinks a picture so that neither side is longer than `most`.
pub fn fit(picture: RgbImage, most: u32) -> RgbImage {
    if picture.width() <= most && picture.height() <= most {
        return picture;
    }
    DynamicImage::ImageRgb8(picture).resize(most, most, FilterType::Triangle).into_rgb8()
}

pub struct Frame {
    /// Milliseconds since the recording began.
    pub at: f64,
    pub picture: RgbImage,
}

/// Where and when the drawn page changed, whatever changed it.
pub struct Changes {
    /// Left, top, right and bottom, as shares of the picture.
    pub region: [f64; 4],
    pub first: f64,
    pub last: f64,
    pub count: usize,
}

/// Compares neighbouring frames, scaled down so that JPEG noise averages out.
pub fn changes(frames: &[Frame]) -> Option<Changes> {
    const WIDTH: u32 = 160;
    let small: Vec<_> = frames
        .iter()
        .map(|f| {
            let height = (f.picture.height() * WIDTH / f.picture.width().max(1)).max(1);
            imageops::grayscale(&imageops::resize(&f.picture, WIDTH, height, FilterType::Triangle))
        })
        .collect();
    let mut found: Option<Changes> = None;
    for (n, pair) in small.windows(2).enumerate() {
        if pair[0].dimensions() != pair[1].dimensions() {
            continue;
        }
        let (w, h) = pair[0].dimensions();
        let mut region = [1.0f64, 1.0, 0.0, 0.0];
        let mut changed = 0;
        for (x, y, p) in pair[0].enumerate_pixels() {
            if p[0].abs_diff(pair[1].get_pixel(x, y)[0]) > 14 {
                changed += 1;
                let (x, y) = (f64::from(x), f64::from(y));
                region[0] = region[0].min(x / f64::from(w));
                region[1] = region[1].min(y / f64::from(h));
                region[2] = region[2].max((x + 1.0) / f64::from(w));
                region[3] = region[3].max((y + 1.0) / f64::from(h));
            }
        }
        if changed < 3 {
            continue;
        }
        let at = frames[n + 1].at;
        match &mut found {
            Some(c) => {
                for i in 0..2 {
                    c.region[i] = c.region[i].min(region[i]);
                    c.region[i + 2] = c.region[i + 2].max(region[i + 2]);
                }
                (c.last, c.count) = (at, c.count + 1);
            }
            None => found = Some(Changes { region, first: at, last: at, count: 1 }),
        }
    }
    found
}

/// Lays out up to `most` frames in a grid, in reading order, each stamped with
/// its time. Frames are cropped to the part of the page that changed.
pub fn strip(
    frames: &[Frame],
    span: (f64, f64),
    region: Option<[f64; 4]>,
    most: usize,
) -> Option<(RgbImage, Vec<f64>)> {
    // Start just before the movement and end just after it.
    let from = frames.iter().rposition(|f| f.at <= span.0).unwrap_or(0);
    let to = frames.iter().position(|f| f.at >= span.1).unwrap_or(frames.len().checked_sub(1)?);
    let (from, to) = (from.min(to), from.max(to));
    let count = most.min(to - from + 1);
    let mut chosen: Vec<usize> = (0..count)
        .map(|n| {
            let t = frames[from].at + (frames[to].at - frames[from].at) * n as f64 / (count.max(2) - 1) as f64;
            (from..=to).min_by(|&a, &b| (frames[a].at - t).abs().total_cmp(&(frames[b].at - t).abs())).unwrap_or(from)
        })
        .collect();
    chosen.dedup();

    let (w, h) = frames[from].picture.dimensions();
    let [x0, y0, x1, y1] = region.map_or([0.0, 0.0, 1.0, 1.0], |r| {
        let pad = 0.06;
        [(r[0] - pad).max(0.0), (r[1] - pad).max(0.0), (r[2] + pad).min(1.0), (r[3] + pad).min(1.0)]
    });
    let (cx, cy) = ((x0 * f64::from(w)) as u32, (y0 * f64::from(h)) as u32);
    let (cw, ch) = ((((x1 - x0) * f64::from(w)) as u32).max(8), (((y1 - y0) * f64::from(h)) as u32).max(8));

    let columns = if chosen.len() <= 3 { chosen.len() } else { chosen.len().div_ceil(2) } as u32;
    let rows = (chosen.len() as u32).div_ceil(columns);
    let tile_w = (1400 / columns).min(cw).clamp(60, 480);
    let tile_h = (ch * tile_w / cw).max(20);
    let (gap, header) = (6, 16);
    let mut sheet =
        RgbImage::from_pixel(columns * (tile_w + gap) + gap, rows * (tile_h + header + gap) + gap, Rgb([30, 30, 30]));
    for (n, &i) in chosen.iter().enumerate() {
        let (column, row) = (n as u32 % columns, n as u32 / columns);
        let (x, y) = (gap + column * (tile_w + gap), gap + row * (tile_h + header + gap));
        let crop = imageops::crop_imm(&frames[i].picture, cx, cy, cw, ch).to_image();
        let tile = imageops::resize(&crop, tile_w, tile_h, FilterType::Triangle);
        imageops::replace(&mut sheet, &tile, i64::from(x), i64::from(y + header));
        stamp(&mut sheet, x + 1, y + 2, &format!("{} {:.0}MS", n + 1, frames[i].at));
    }
    Some((sheet, chosen.iter().map(|&i| frames[i].at).collect()))
}

/// Writes with a tiny built-in font, enough for "3 240MS".
fn stamp(picture: &mut RgbImage, mut x: u32, y: u32, text: &str) {
    const SCALE: u32 = 2;
    for c in text.chars() {
        // Each row is three pixels, the leftmost in the highest bit.
        let glyph: [u8; 5] = match c {
            '0' => [7, 5, 5, 5, 7],
            '1' => [2, 6, 2, 2, 7],
            '2' => [7, 1, 7, 4, 7],
            '3' => [7, 1, 7, 1, 7],
            '4' => [5, 5, 7, 1, 1],
            '5' => [7, 4, 7, 1, 7],
            '6' => [7, 4, 7, 5, 7],
            '7' => [7, 1, 1, 1, 1],
            '8' => [7, 5, 7, 5, 7],
            '9' => [7, 5, 7, 1, 7],
            'M' => [5, 7, 7, 5, 5],
            'S' => [7, 4, 7, 1, 7],
            '-' => [0, 0, 7, 0, 0],
            _ => [0; 5],
        };
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..3 {
                if bits & (4 >> column) != 0 {
                    for (dx, dy) in (0..SCALE).flat_map(|dx| (0..SCALE).map(move |dy| (dx, dy))) {
                        let (px, py) = (x + column * SCALE + dx, y + row as u32 * SCALE + dy);
                        if let Some(p) = picture.get_pixel_mut_checked(px, py) {
                            *p = Rgb([255, 214, 90]);
                        }
                    }
                }
            }
        }
        x += 4 * SCALE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white square crossing a black picture, one step per frame.
    fn crossing() -> Vec<Frame> {
        (0..10)
            .map(|n| {
                let mut picture = RgbImage::new(320, 200);
                let x = 20 + n * 20;
                for (px, py) in (x..x + 30).flat_map(|px| (80..110).map(move |py| (px, py))) {
                    picture.put_pixel(px, py, Rgb([255; 3]));
                }
                Frame { at: f64::from(n) * 50.0, picture }
            })
            .collect()
    }

    #[test]
    fn changed_region_and_time_are_found() {
        let c = changes(&crossing()).unwrap();
        assert_eq!((c.first, c.last, c.count), (50.0, 450.0, 9));
        assert!(c.region[0] < 0.08 && c.region[2] > 0.68, "{:?}", c.region);
        assert!(c.region[1] > 0.35 && c.region[3] < 0.6, "{:?}", c.region);
        let still: Vec<_> = (0..5).map(|_| crossing().remove(0)).collect();
        assert!(changes(&still).is_none());
    }

    #[test]
    fn strips_cover_the_movement() {
        let frames = crossing();
        let (sheet, times) = strip(&frames, (100.0, 400.0), changes(&frames).map(|c| c.region), 4).unwrap();
        assert_eq!((times[0], times[3], times.len()), (100.0, 400.0, 4));
        assert!(sheet.width() <= 1500);
        assert!(strip(&frames[..1], (0.0, 0.0), None, 8).is_some());
        assert!(strip(&[], (0.0, 0.0), None, 8).is_none());
    }
}
