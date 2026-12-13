//! Lucide icons (lucide.dev, release 1.91.0, ISC licence; see
//! `assets/Lucide-LICENSE.txt`), copied element by element from each icon's
//! SVG on its 24 point grid and stroked by `draw`.
use eframe::egui::{self, Pos2, Stroke, Vec2, pos2};

pub(super) enum Element {
    Path(&'static str),
    Circle(f32, f32, f32),
    /// x, y, width, height, corner radius.
    Rect(f32, f32, f32, f32, f32),
    Line(f32, f32, f32, f32),
}

use Element::{Circle, Line, Path, Rect};

pub(super) const ACTIVITY: &[Element] = &[Path(
    "M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2",
)];
pub(super) const ARROW_LEFT: &[Element] = &[Path("m12 19-7-7 7-7"), Path("M19 12H5")];
pub(super) const ARROW_RIGHT: &[Element] = &[Path("M5 12h14"), Path("m12 5 7 7-7 7")];
pub(super) const ARROW_UP: &[Element] = &[Path("m5 12 7-7 7 7"), Path("M12 19V5")];
pub(super) const CIRCLE_QUESTION_MARK: &[Element] = &[
    Circle(12.0, 12.0, 10.0),
    Path("M9 9.5a3 2.5 0 0 1 6 0c0 2-2 2-3 3.5"),
    Path("M12 17h.01"),
];
pub(super) const CLOUD: &[Element] = &[Path("M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9")];
pub(super) const CONTAINER: &[Element] = &[
    Path(
        "M22 7.7c0-.6-.4-1.2-.8-1.5l-6.3-3.9a1.72 1.72 0 0 0-1.7 0l-10.3 6c-.5.2-.9.8-.9 1.4v6.6c0 .5.4 1.2.8 1.5l6.3 3.9a1.72 1.72 0 0 0 1.7 0l10.3-6c.5-.3.9-1 .9-1.5Z",
    ),
    Path("M10 21.9V14L2.1 9.1"),
    Path("m10 14 11.9-6.9"),
    Path("M14 19.8v-8.1"),
    Path("M18 17.5V9.4"),
];
pub(super) const COPY: &[Element] = &[
    Rect(8.0, 8.0, 14.0, 14.0, 2.0),
    Path("M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"),
];
pub(super) const FILE: &[Element] = &[
    Path(
        "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z",
    ),
    Path("M14 2v5a1 1 0 0 0 1 1h5"),
];
pub(super) const FOLDER: &[Element] = &[Path(
    "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
)];
pub(super) const HAMMER: &[Element] = &[
    Path("m15 12-9.373 9.373a1 1 0 0 1-3.001-3L12 9"),
    Path("m18 15 4-4"),
    Path(
        "m21.5 11.5-1.914-1.914A2 2 0 0 1 19 8.172v-.344a2 2 0 0 0-.586-1.414l-1.657-1.657A6 6 0 0 0 12.516 3H9l1.243 1.243A6 6 0 0 1 12 8.485V10l2 2h1.172a2 2 0 0 1 1.414.586L18.5 14.5",
    ),
];
pub(super) const HARD_DRIVE: &[Element] = &[
    Path("M10 16h.01"),
    Path(
        "M2.212 11.577a2 2 0 0 0-.212.896V18a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-5.527a2 2 0 0 0-.212-.896L18.55 5.11A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z",
    ),
    Path("M21.946 12.013H2.054"),
    Path("M6 16h.01"),
];
pub(super) const HOUSE: &[Element] = &[
    Path("M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"),
    Path(
        "M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
    ),
];
pub(super) const LAYERS: &[Element] = &[
    Path(
        "M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z",
    ),
    Path("M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12"),
    Path("M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"),
];
pub(super) const NETWORK: &[Element] = &[
    Rect(16.0, 16.0, 6.0, 6.0, 1.0),
    Rect(2.0, 16.0, 6.0, 6.0, 1.0),
    Rect(9.0, 2.0, 6.0, 6.0, 1.0),
    Path("M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3"),
    Path("M12 12V8"),
];
pub(super) const REFRESH_CW: &[Element] = &[
    Path("M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"),
    Path("M21 3v5h-5"),
    Path("M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"),
    Path("M8 16H3v5"),
];
pub(super) const SEARCH: &[Element] = &[Path("m21 21-4.34-4.34"), Circle(11.0, 11.0, 8.0)];
pub(super) const SERVER: &[Element] = &[
    Rect(2.0, 2.0, 20.0, 8.0, 2.0),
    Rect(2.0, 14.0, 20.0, 8.0, 2.0),
    Line(6.0, 6.0, 6.01, 6.0),
    Line(6.0, 18.0, 6.01, 18.0),
];
pub(super) const SETTINGS: &[Element] = &[
    Path(
        "M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915",
    ),
    Circle(12.0, 12.0, 3.0),
];
pub(super) const SHIP_WHEEL: &[Element] = &[
    Circle(12.0, 12.0, 8.0),
    Path("M12 2v7.5"),
    Path("m19 5-5.23 5.23"),
    Path("M22 12h-7.5"),
    Path("m19 19-5.23-5.23"),
    Path("M12 14.5V22"),
    Path("M10.23 13.77 5 19"),
    Path("M9.5 12H2"),
    Path("M10.23 10.23 5 5"),
    Circle(12.0, 12.0, 2.5),
];

#[cfg(test)]
const ALL: &[(&str, &[Element])] = &[
    ("activity", ACTIVITY),
    ("arrow-left", ARROW_LEFT),
    ("arrow-right", ARROW_RIGHT),
    ("arrow-up", ARROW_UP),
    ("circle-question-mark", CIRCLE_QUESTION_MARK),
    ("cloud", CLOUD),
    ("container", CONTAINER),
    ("copy", COPY),
    ("file", FILE),
    ("folder", FOLDER),
    ("hammer", HAMMER),
    ("hard-drive", HARD_DRIVE),
    ("house", HOUSE),
    ("layers", LAYERS),
    ("network", NETWORK),
    ("refresh-cw", REFRESH_CW),
    ("search", SEARCH),
    ("server", SERVER),
    ("settings", SETTINGS),
    ("ship-wheel", SHIP_WHEEL),
];

/// Strokes `elements` from Lucide's 24 point grid into `rect`.
pub(super) fn draw(
    painter: &egui::Painter,
    rect: egui::Rect,
    elements: &[Element],
    stroke: Stroke,
) {
    let scale = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - Vec2::splat(12.0 * scale);
    let at = |x: f32, y: f32| origin + Vec2::new(x, y) * scale;
    for element in elements {
        match *element {
            Circle(x, y, r) => {
                painter.circle_stroke(at(x, y), r * scale, stroke);
            }
            Rect(x, y, w, h, r) => {
                painter.rect_stroke(
                    egui::Rect::from_min_max(at(x, y), at(x + w, y + h)),
                    r * scale,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
            Line(x1, y1, x2, y2) => polyline(painter, vec![at(x1, y1), at(x2, y2)], false, stroke),
            Path(data) => {
                for (points, closed) in subpaths(data) {
                    let points = points.into_iter().map(|p| at(p.x, p.y)).collect();
                    polyline(painter, points, closed, stroke);
                }
            }
        }
    }
}

/// SVG draws a zero-length segment with round caps as a dot; egui draws nothing.
fn polyline(painter: &egui::Painter, points: Vec<Pos2>, closed: bool, stroke: Stroke) {
    let span = egui::Rect::from_points(&points);
    if span.width().max(span.height()) < stroke.width {
        painter.circle_filled(span.center(), stroke.width / 2.0, stroke.color);
    } else if closed {
        painter.add(egui::Shape::closed_line(points, stroke));
    } else {
        painter.add(egui::Shape::line(points, stroke));
    }
}

/// Flattens SVG path data into polylines, one per subpath, with whether it closes.
/// Covers the commands Lucide uses: M, L, H, V, C, S, A and Z, absolute and relative.
fn subpaths(data: &str) -> Vec<(Vec<Pos2>, bool)> {
    let mut tokens = Tokens { rest: data };
    let mut paths: Vec<(Vec<Pos2>, bool)> = vec![];
    let (mut current, mut start) = (Pos2::ZERO, Pos2::ZERO);
    let mut last_control: Option<Pos2> = None;
    let mut command = 'M';
    loop {
        if let Some(next) = tokens.command() {
            command = next;
        } else if !tokens.has_number() {
            break;
        } else if command.eq_ignore_ascii_case(&'M') {
            // Coordinate pairs repeated after a move continue as lines.
            command = if command == 'm' { 'l' } else { 'L' };
        }
        let relative = command.is_ascii_lowercase();
        let base = if relative {
            current.to_vec2()
        } else {
            Vec2::ZERO
        };
        let point = |tokens: &mut Tokens| pos2(tokens.number(), tokens.number()) + base;
        let mut control = None;
        match command.to_ascii_uppercase() {
            'M' => {
                current = point(&mut tokens);
                start = current;
                paths.push((vec![current], false));
            }
            'L' => current = point(&mut tokens),
            'H' => current.x = tokens.number() + base.x,
            'V' => current.y = tokens.number() + base.y,
            'C' | 'S' => {
                let first = if command.eq_ignore_ascii_case(&'C') {
                    point(&mut tokens)
                } else {
                    last_control.map_or(current, |c| current + (current - c))
                };
                let second = point(&mut tokens);
                let end = point(&mut tokens);
                let from = current;
                let path = &mut paths.last_mut().unwrap().0;
                path.extend((1..=12).map(|i| {
                    let t = i as f32 / 12.0;
                    let u = 1.0 - t;
                    (from.to_vec2() * u * u * u
                        + first.to_vec2() * 3.0 * u * u * t
                        + second.to_vec2() * 3.0 * u * t * t
                        + end.to_vec2() * t * t * t)
                        .to_pos2()
                }));
                control = Some(second);
                current = end;
            }
            'A' => {
                let (rx, ry, rotation) = (tokens.number(), tokens.number(), tokens.number());
                let (large, sweep) = (tokens.flag(), tokens.flag());
                let end = point(&mut tokens);
                let arc = arc(current, end, rx, ry, rotation, large, sweep);
                paths.last_mut().unwrap().0.extend(arc);
                current = end;
            }
            'Z' => {
                current = start;
                if let Some(path) = paths.last_mut() {
                    path.1 = true;
                }
            }
            other => panic!("unsupported SVG path command {other}"),
        }
        last_control = control;
        if !matches!(
            command,
            'C' | 'c' | 'S' | 's' | 'A' | 'a' | 'Z' | 'z' | 'M' | 'm'
        ) {
            paths.last_mut().unwrap().0.push(current);
        }
    }
    paths
}

/// Points along an SVG elliptical arc, by the endpoint-to-center conversion
/// in the SVG specification's implementation notes (section B.2.4).
fn arc(
    from: Pos2,
    to: Pos2,
    rx: f32,
    ry: f32,
    rotation: f32,
    large: bool,
    sweep: bool,
) -> Vec<Pos2> {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        return vec![to];
    }
    let (sin, cos) = rotation.to_radians().sin_cos();
    let half = (from - to) / 2.0;
    let x1 = cos * half.x + sin * half.y;
    let y1 = -sin * half.x + cos * half.y;
    let scale = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if scale > 1.0 {
        rx *= scale.sqrt();
        ry *= scale.sqrt();
    }
    let numerator = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let mut factor = (numerator / (rx * rx * y1 * y1 + ry * ry * x1 * x1)).sqrt();
    if large == sweep {
        factor = -factor;
    }
    let (cx1, cy1) = (factor * rx * y1 / ry, -factor * ry * x1 / rx);
    let middle = (from.to_vec2() + to.to_vec2()) / 2.0;
    let center = Vec2::new(cos * cx1 - sin * cy1, sin * cx1 + cos * cy1) + middle;
    let angle = |x: f32, y: f32| y.atan2(x);
    let start = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut delta = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry) - start;
    let tau = std::f32::consts::TAU;
    if sweep && delta < 0.0 {
        delta += tau;
    } else if !sweep && delta > 0.0 {
        delta -= tau;
    }
    let steps = ((delta.abs() / tau) * 32.0).ceil().max(2.0) as usize;
    (1..=steps)
        .map(|i| {
            let theta = start + delta * i as f32 / steps as f32;
            let (x, y) = (rx * theta.cos(), ry * theta.sin());
            (center + Vec2::new(cos * x - sin * y, sin * x + cos * y)).to_pos2()
        })
        .collect()
}

struct Tokens<'a> {
    rest: &'a str,
}

impl Tokens<'_> {
    fn skip_separators(&mut self) {
        self.rest = self
            .rest
            .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }

    fn command(&mut self) -> Option<char> {
        self.skip_separators();
        let c = self.rest.chars().next().filter(char::is_ascii_alphabetic)?;
        self.rest = &self.rest[1..];
        Some(c)
    }

    fn has_number(&mut self) -> bool {
        self.skip_separators();
        self.rest
            .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
    }

    fn flag(&mut self) -> bool {
        self.skip_separators();
        let flag = self.rest.starts_with('1');
        self.rest = &self.rest[1..];
        flag
    }

    fn number(&mut self) -> f32 {
        self.skip_separators();
        let bytes = self.rest.as_bytes();
        let mut end = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
        let mut dot = false;
        while let Some(&b) = bytes.get(end) {
            match b {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                _ => break,
            }
            end += 1;
        }
        let (number, rest) = self.rest.split_at(end);
        self.rest = rest;
        number.parse().expect("SVG path number")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_data_flattens_lines_curves_and_arcs_onto_their_endpoints() {
        let close = |a: Pos2, b: Pos2| (a - b).length() < 1e-3;
        for (data, end, closed) in [
            ("m12 19-7-7 7-7", pos2(12.0, 5.0), false),
            ("M19 12H5", pos2(5.0, 12.0), false),
            ("M12 2v7.5", pos2(12.0, 9.5), false),
            (
                "M9 9.5a3 2.5 0 0 1 6 0c0 2-2 2-3 3.5",
                pos2(12.0, 13.0),
                false,
            ),
            (
                "M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9",
                pos2(17.5, 19.0),
                false,
            ),
            ("M2 2h4v4h-4Z", pos2(2.0, 6.0), true),
            ("M4 4a.25.25 0 0 1-.5 0", pos2(3.5, 4.0), false),
        ] {
            let paths = subpaths(data);
            assert_eq!(paths.len(), 1, "{data}");
            let (points, is_closed) = &paths[0];
            assert!(close(*points.last().unwrap(), end), "{data}: {points:?}");
            assert_eq!(*is_closed, closed, "{data}");
        }
        for (name, elements) in ALL {
            for element in *elements {
                if let Path(data) = element {
                    for point in subpaths(data).iter().flat_map(|(points, _)| points) {
                        assert!(
                            (0.0..=24.0).contains(&point.x) && (0.0..=24.0).contains(&point.y),
                            "{name}: {point:?} leaves the 24 point grid"
                        );
                    }
                }
            }
        }
        // A half ellipse 3 wide and 2.5 tall from (9, 9.5) peaks 2.5 above its chord.
        let (points, _) = &subpaths("M9 9.5a3 2.5 0 0 1 6 0")[0];
        let top = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        assert!((top - 7.0).abs() < 0.05, "{top}");
    }
}
