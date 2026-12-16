//! A shot of the window as plain pixels, and what `visible` asks of a
//! node's area in it: that something is painted there. No GPUI and no image
//! crate in here, so the `slate` command and an app judge a shot the same
//! way.

use crate::tree::Frame;

/// How far apart two pixels may be in red, green, blue or alpha, out of
/// 255, and still count as the same colour: `compare`'s default tolerance.
pub const TOLERANCE: u8 = 8;

/// How far around a node's frame, in points, counts as what's just outside
/// it.
const RING: u32 = 2;

/// A shot of the window in points: `width` × `height` pixels, four bytes
/// each (red, green, blue, alpha), row by row from the top left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Pixels {
    /// The shot, or `None` when `rgba` isn't `width` × `height` pixels.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        (rgba.len() as u64 == u64::from(width) * u64::from(height) * 4).then_some(Self { width, height, rgba })
    }

    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2], self.rgba[at + 3]]
    }

    /// Whether something is painted in `frame`: its area isn't one flat
    /// colour the same as what's just outside it. An empty box the colour
    /// of the panel it sits on, or one drawn fully transparent over a flat
    /// panel, isn't painted; a frame with no whole pixel in the shot isn't
    /// either. With nothing around the frame to hold it against (it fills
    /// the shot), a flat area counts as painted.
    pub fn painted(&self, frame: &Frame) -> bool {
        let Some(area) = self.area(frame) else {
            return false;
        };
        let [x0, y0, x1, y1] = area;
        let middle = self.at(x0 + (x1 - x0) / 2, y0 + (y1 - y0) / 2);
        let flat = (y0..y1).all(|y| (x0..x1).all(|x| same(self.at(x, y), middle)));
        if !flat {
            return true;
        }
        let [rx0, ry0] = [x0.saturating_sub(RING), y0.saturating_sub(RING)];
        let [rx1, ry1] = [(x1 + RING).min(self.width), (y1 + RING).min(self.height)];
        let (mut around, mut alike) = (0u64, 0u64);
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                    continue;
                }
                around += 1;
                alike += u64::from(same(self.at(x, y), middle));
            }
        }
        around == 0 || alike * 2 < around
    }

    /// The whole pixels of `frame` inside the shot, as left, top, right and
    /// bottom (the last two past the end), or `None` when there are none.
    fn area(&self, frame: &Frame) -> Option<[u32; 4]> {
        let clamp = |value: f32, most: u32| (value.max(0.) as u32).min(most);
        let x0 = clamp(frame.x.ceil(), self.width);
        let y0 = clamp(frame.y.ceil(), self.height);
        let x1 = clamp((frame.x + frame.width).floor(), self.width);
        let y1 = clamp((frame.y + frame.height).floor(), self.height);
        (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
    }
}

fn same(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= TOLERANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: [u8; 4] = [240, 240, 240, 255];
    const BLUE: [u8; 4] = [20, 90, 200, 255];

    /// A 40 × 30 panel, with `paint` drawn over it.
    fn shot(paint: impl Fn(u32, u32) -> Option<[u8; 4]>) -> Pixels {
        let (width, height) = (40, 30);
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                bytes.extend(paint(x, y).unwrap_or(PANEL));
            }
        }
        Pixels::new(width, height, bytes).unwrap()
    }

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame { x, y, width, height }
    }

    #[test]
    fn an_empty_box_the_panels_colour_isnt_painted() {
        assert!(!shot(|_, _| None).painted(&frame(10., 10., 10., 8.)));
    }

    #[test]
    fn a_fill_unlike_the_panel_is_painted() {
        let button = shot(|x, y| ((10..20).contains(&x) && (10..18).contains(&y)).then_some(BLUE));
        assert!(button.painted(&frame(10., 10., 10., 8.)));
        // The panel beside it isn't.
        assert!(!button.painted(&frame(25., 10., 10., 8.)));
    }

    #[test]
    fn text_on_the_panel_is_painted() {
        let label = shot(|x, y| (y == 14 && (12..17).contains(&x)).then_some([30, 30, 30, 255]));
        assert!(label.painted(&frame(10., 10., 10., 8.)));
    }

    #[test]
    fn a_shade_within_the_tolerance_is_the_same_colour() {
        let faint = shot(|x, y| ((10..20).contains(&x) && (10..18).contains(&y)).then_some([245, 236, 240, 255]));
        assert!(!faint.painted(&frame(10., 10., 10., 8.)));
    }

    #[test]
    fn a_flat_box_on_a_busy_background_is_painted() {
        // A box the colour of a third of what's around it: most of it differs.
        let striped = shot(|x, y| ((10..20).contains(&x) && (10..18).contains(&y) || x % 3 == 0).then_some(BLUE));
        assert!(striped.painted(&frame(10., 10., 10., 8.)));
    }

    #[test]
    fn a_frame_outside_the_shot_or_under_a_pixel_isnt_painted() {
        let blue = shot(|_, _| Some(BLUE));
        assert!(!blue.painted(&frame(50., 10., 10., 8.)));
        assert!(!blue.painted(&frame(10.2, 10.2, 0.6, 0.6)));
        assert!(!blue.painted(&frame(10., 10., 0., 8.)));
    }

    #[test]
    fn a_flat_frame_filling_the_shot_counts_as_painted() {
        assert!(shot(|_, _| None).painted(&frame(0., 0., 40., 30.)));
    }

    #[test]
    fn a_frame_part_out_of_the_shot_uses_what_is_in_it() {
        let corner = shot(|x, y| (x >= 35 && y >= 25).then_some(BLUE));
        assert!(corner.painted(&frame(35., 25., 20., 20.)));
    }

    #[test]
    fn takes_only_a_buffer_of_the_right_size() {
        assert!(Pixels::new(2, 2, vec![0; 16]).is_some());
        assert!(Pixels::new(2, 2, vec![0; 15]).is_none());
    }
}
