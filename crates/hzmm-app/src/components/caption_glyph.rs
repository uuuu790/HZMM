//! The caption buttons' glyphs, as Electron painted them on its title bar
//! overlay (Chromium's win_caption_button.cc and win_icon_painter.cc): lines
//! that are whole pixels of the display at any scale. Windows' icon font has
//! the same shapes, but as text: at 100% its smoothing leaves a grey column
//! on each side of every upright line.

use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// A glyph's side, in device-independent pixels.
const SIDE: f64 = 10.0;

/// A glyph's measures at a display scale, in the display's pixels.
#[derive(Debug, PartialEq)]
struct Measures {
    side: f64,
    line: f64,
    /// The corners of the squares: Windows 11 rounds them, 10 doesn't.
    corner: f64,
    /// How far the restore glyph's back square stands out behind the front.
    step: f64,
}

impl Measures {
    fn at(scale: f64, rounded: bool) -> Self {
        Self {
            side: (SIDE * scale).round(),
            line: scale.round().max(1.0),
            corner: if rounded { (1.5 * scale).floor() } else { 0.0 },
            step: if rounded { 2.0 * scale } else { (2.0 * scale).floor() },
        }
    }

    /// The minimize line: its top edge (Skia's line through the middle,
    /// without smoothing, takes the odd pixel above it).
    fn minimize_top(&self) -> f64 {
        (self.side / 2.0).floor() - (self.line / 2.0).ceil()
    }

    /// The close cross, row by row: its lines, a hair wider than the others,
    /// come without smoothing, and the page would smooth slanted ones.
    fn cross(&self) -> String {
        let reach = (self.line * 1.05 / 2.0 * std::f64::consts::SQRT_2).floor();
        let mut d = String::new();
        for row in 0..self.side as u32 {
            let y = f64::from(row);
            for middle in [y, self.side - 1.0 - y] {
                let (from, to) = ((middle - reach).max(0.0), (middle + reach + 1.0).min(self.side));
                d.push_str(&format!("M{from} {y}H{to}v1H{from}Z"));
            }
        }
        d
    }

    /// The restore glyph: the side of both its squares (the middle of their
    /// lines), the back one, and what the front one hides of it.
    fn restore(&self) -> (f64, String, String) {
        let half = self.line / 2.0;
        let side = self.side - self.line - self.step;
        let mut corners = [self.corner; 4];
        corners[1] *= 2.0;
        let back = square(half + self.step, half, side, corners);
        // Windows 11's keeps a gap around the front square.
        let grow = if self.corner > 0.0 { self.step - half } else { half };
        let round = if self.corner > 0.0 { self.corner + grow } else { 0.0 };
        (side, back, square(half - grow, half + self.step - grow, side + 2.0 * grow, [round; 4]))
    }
}

/// A square's outline, its corners rounded from the top left clockwise.
fn square(x: f64, y: f64, side: f64, [a, b, c, d]: [f64; 4]) -> String {
    let (right, bottom) = (x + side, y + side);
    format!(
        "M{} {y}H{}A{b} {b} 0 0 1 {right} {}V{}A{c} {c} 0 0 1 {} {bottom}H{}A{d} {d} 0 0 1 {x} {}V{}A{a} {a} 0 0 1 {} {y}Z",
        x + a,
        right - b,
        y + b,
        bottom - c,
        right - c,
        x + d,
        bottom - d,
        y + a,
        x + a,
    )
}

/// `glyph` on a display at `scale` (1.25 for 125%), whatever the page's
/// `zoom`; `rounded` as on Windows 11. In the colour of the text around it.
#[component]
pub fn CaptionGlyph(glyph: Glyph, scale: f64, zoom: f64, rounded: bool) -> Element {
    let m = Measures::at(scale, rounded);
    let side = super::layout::frame_px(m.side / scale, zoom);
    let shapes = match glyph {
        Glyph::Minimize => rsx! {
            path { d: "M0 {m.minimize_top()}H{m.side}v{m.line}H0Z", fill: "currentColor", stroke: "none" }
        },
        Glyph::Maximize => rsx! {
            rect { x: m.line / 2.0, y: m.line / 2.0, width: m.side - m.line, height: m.side - m.line, rx: m.corner }
        },
        Glyph::Restore => {
            let (side, back, hidden) = m.restore();
            rsx! {
                clipPath { id: "caption-behind",
                    path { "clip-rule": "evenodd", d: "M-9 -9H{m.side + 9.0}V{m.side + 9.0}H-9Z{hidden}" }
                }
                rect { x: m.line / 2.0, y: m.line / 2.0 + m.step, width: side, height: side, rx: m.corner }
                path { d: back, "clip-path": "url(#caption-behind)" }
            }
        }
        Glyph::Close => rsx! {
            path { d: m.cross(), fill: "currentColor", stroke: "none" }
        },
    };
    rsx! {
        svg {
            class: "shrink-0",
            style: "width: {side}; height: {side};",
            view_box: "0 0 {m.side} {m.side}",
            fill: "none",
            stroke: "currentColor",
            stroke_width: m.line,
            "aria-hidden": "true",
            {shapes}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_measures_are_whole_pixels_of_the_display() {
        assert_eq!(Measures::at(1.0, true), Measures { side: 10.0, line: 1.0, corner: 1.0, step: 2.0 });
        assert_eq!(Measures::at(1.0, false), Measures { side: 10.0, line: 1.0, corner: 0.0, step: 2.0 });
        assert_eq!(Measures::at(1.25, true), Measures { side: 13.0, line: 1.0, corner: 1.0, step: 2.5 });
        assert_eq!(Measures::at(1.5, true), Measures { side: 15.0, line: 2.0, corner: 2.0, step: 3.0 });
        assert_eq!(Measures::at(2.0, false), Measures { side: 20.0, line: 2.0, corner: 0.0, step: 4.0 });
        // Never thinner than a pixel.
        assert_eq!(Measures::at(0.4, true).line, 1.0);
    }

    #[test]
    fn the_minimize_line_lies_where_skia_puts_it() {
        assert_eq!(Measures::at(1.0, true).minimize_top(), 4.0);
        assert_eq!(Measures::at(1.5, true).minimize_top(), 6.0);
        assert_eq!(Measures::at(2.0, true).minimize_top(), 9.0);
        assert_eq!(Measures::at(3.0, true).minimize_top(), 13.0);
    }

    #[test]
    fn the_close_cross_is_the_pixels_on_both_diagonals() {
        /// The cross at `scale`, a row of pixels a line.
        fn drawn(scale: f64) -> Vec<String> {
            let m = Measures::at(scale, true);
            let mut rows = vec![vec!['.'; m.side as usize]; m.side as usize];
            for span in m.cross().split('Z').filter(|s| !s.is_empty()) {
                let (from, rest) = span[1..].split_once(' ').unwrap();
                let (y, rest) = rest.split_once('H').unwrap();
                let to = rest.split_once('v').unwrap().0;
                rows[y.parse::<usize>().unwrap()][from.parse().unwrap()..to.parse().unwrap()].fill('x');
            }
            rows.into_iter().map(|r| r.into_iter().collect()).collect()
        }
        let small = drawn(1.0);
        assert_eq!(small, ["x........x", ".x......x.", "..x....x..", "...x..x...", "....xx....", "....xx....", "...x..x...", "..x....x..", ".x......x.", "x........x"]);
        let large = drawn(1.5);
        assert_eq!((large[0].as_str(), large[7].as_str()), ("xx...........xx", "......xxx......"));
    }

    #[test]
    fn the_restore_glyph_is_two_squares_one_behind_the_other() {
        let (side, back, hidden) = Measures::at(1.0, true).restore();
        assert_eq!(side, 7.0);
        assert_eq!(back, square(2.5, 0.5, 7.0, [1.0, 2.0, 1.0, 1.0]));
        assert_eq!(hidden, square(-1.0, 1.0, 10.0, [2.5; 4]));
        // Windows 10: square corners, and no gap around the front one.
        let (side, back, hidden) = Measures::at(1.0, false).restore();
        assert_eq!(side, 7.0);
        assert_eq!(back, square(2.5, 0.5, 7.0, [0.0; 4]));
        assert_eq!(hidden, square(0.0, 2.0, 8.0, [0.0; 4]));
    }

    #[test]
    fn a_square_is_drawn_clockwise_from_its_top_left_corner() {
        assert_eq!(
            square(0.5, 0.5, 9.0, [1.0, 2.0, 1.0, 1.0]),
            "M1.5 0.5H7.5A2 2 0 0 1 9.5 2.5V8.5A1 1 0 0 1 8.5 9.5H1.5A1 1 0 0 1 0.5 8.5V1.5A1 1 0 0 1 1.5 0.5Z"
        );
    }
}
