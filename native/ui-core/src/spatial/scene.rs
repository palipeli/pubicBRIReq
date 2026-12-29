//! The speaker space: a room seen from behind the listener, with every
//! speaker of the universe, and the decoded objects over it. The room is drawn when the view
//! or the settings change; levels and objects, on a canvas of their own, at the
//! rate of the meters.

use std::collections::VecDeque;
use std::f64::consts::TAU;

use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d as Ctx, HtmlCanvasElement};

use super::model::{DIRECTIONS, LFE, LFE2, SLOTS, SPEAKERS};

type V3 = [f64; 3];

const GREY: &str = "148,163,184";
const BAR_BG: &str = "rgba(148,163,184,0.22)";
const GREY_LABEL: &str = "rgba(148,163,184,0.8)";
const INK: &str = "15,23,42";
/// The selected speaker
const PINK: &str = "236,72,196";
/// Room walls, floor and ceiling; the speakers' ring.
const WALL: f64 = 1.15;
const FLOOR: f64 = -0.55;
const CEILING: f64 = 0.75;
const RING: f64 = 0.85;
const SPEAKER_DISTANCE: f64 = 1.04;
/// Pixels kept free around the head for its label.
const HEAD_CLEAR: f64 = 38.0;
const TRAIL: usize = 12;
const TRAIL_SECONDS: f64 = 0.7;

fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(v: V3) -> V3 {
    let l = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    if l > 0.0 { v.map(|x| x / l) } else { v }
}

fn light() -> V3 {
    unit([-0.4, 0.8, 0.45])
}

/// Where a speaker stands. The subwoofers are on the floor, front right and front left.
fn speaker(slot: usize) -> V3 {
    if slot == LFE {
        return [1.0, 1.0, -0.42];
    }
    if slot == LFE2 {
        return [-1.0, 1.0, -0.42];
    }
    let (az, el) = (DIRECTIONS[slot].0.to_radians(), DIRECTIONS[slot].1.to_radians());
    [az.sin() * el.cos(), az.cos() * el.cos(), el.sin()].map(|v| v * SPEAKER_DISTANCE)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub depth: f64,
}

/// The camera, behind the listener and looking to the front.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub yaw: f64,
    pub pitch: f64,
    pub width: f64,
    pub height: f64,
}

impl View {
    pub const HOME: (f64, f64) = (-0.35, 0.3);

    pub fn turn(&mut self, yaw: f64, pitch: f64) {
        self.yaw = yaw;
        self.pitch = pitch.clamp(-0.5, 0.9);
    }

    fn radius(&self) -> f64 {
        (self.width * 0.33).min(self.height * 0.46).max(70.0)
    }

    /// Right, toward the camera, up.
    fn rotate(&self, [x, y, z]: V3) -> V3 {
        let ((sy, cy), (sp, cp)) = (self.yaw.sin_cos(), self.pitch.sin_cos());
        let toward = x * sy - y * cy;
        [x * cy + y * sy, toward * cp + z * sp, z * cp - toward * sp]
    }

    pub fn project(&self, at: V3) -> Point {
        let r = self.radius();
        let [x, depth, z] = self.rotate(at).map(|v| v * r);
        let scale = 2.6 * r / (2.6 * r - depth).max(0.6 * r);
        Point { x: self.width / 2.0 + x * scale, y: self.height * 0.52 - z * scale, scale, depth }
    }

    /// Centre and scale of a speaker's buttons, below its cabinet but never
    /// over the head, with its depth.
    pub fn label(&self, slot: usize) -> Point {
        let p = self.project(speaker(slot));
        let head = self.project([0.0; 3]);
        let (dx, dy) = (p.x - head.x, p.y + 10.0 + 12.0 * p.scale - head.y);
        let distance = dx.hypot(dy);
        let push = if distance < HEAD_CLEAR { HEAD_CLEAR } else { distance };
        let (ux, uy) = if distance > 4.0 { (dx / distance, dy / distance) } else { (0.0, 1.0) };
        Point { x: head.x + ux * push, y: head.y + uy * push, ..p }
    }
}

/// What a face is made of.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Cabinet,
    /// The side of a cabinet with the drivers.
    Baffle,
    Body,
    EarPlate,
    /// Mouth, ear canal and collar.
    Dark,
}

/// Normal, corners, material.
type Polygon = (V3, Vec<V3>, Part);

/// Whether a convex outline holds a point.
fn holds(outline: &[Point], x: f64, y: f64) -> bool {
    let side = |i: usize| {
        let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
        (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x)
    };
    (0..outline.len()).all(|i| side(i) >= 0.0) || (0..outline.len()).all(|i| side(i) <= 0.0)
}

/// The nearest shown speaker drawn at a point.
pub fn speaker_at(view: &View, x: f64, y: f64, size: f64, shown: &[bool; SLOTS]) -> Option<usize> {
    let hit = |slot: &usize| faces(view, cabinet(*slot, size)).iter().any(|f| holds(&f.points, x, y));
    let depth = |slot: usize| view.project(speaker(slot)).depth;
    (0..SPEAKERS.len()).filter(|s| shown[*s]).filter(hit).max_by(|a, b| depth(*a).total_cmp(&depth(*b)))
}

struct Face {
    depth: f64,
    points: Vec<Point>,
    lambert: f64,
    part: Part,
}

/// The faces turned to the camera, far ones first.
fn faces(view: &View, all: impl IntoIterator<Item = Polygon>) -> Vec<Face> {
    let light = light();
    let mut seen: Vec<Face> = all
        .into_iter()
        .filter_map(|(normal, corners, part)| {
            let n = view.rotate(normal);
            let points: Vec<Point> = corners.into_iter().map(|c| view.project(c)).collect();
            let depth = points.iter().map(|p| p.depth).sum::<f64>() / points.len() as f64;
            let lambert = n.iter().zip(light).map(|(a, b)| a * b).sum::<f64>().max(0.0);
            (n[1] > 0.02).then_some(Face { depth, points, lambert, part })
        })
        .collect();
    seen.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    seen
}

/// A box that faces the listener; the subwoofer is larger and stands square.
fn cabinet(slot: usize, size: f64) -> Vec<Polygon> {
    let centre = speaker(slot);
    let (f, size) = if slot == LFE || slot == LFE2 {
        ([-1.0, 0.0, 0.0], 1.3 * size)
    } else {
        (unit(centre.map(|v| -v)), size)
    };
    let r = unit(cross([0.0, 0.0, 1.0], f));
    let u = unit(cross(f, r));
    let corner = |(sf, sr, su): (f64, f64, f64)| -> V3 {
        std::array::from_fn(|i| {
            centre[i] + size * (f[i] * 0.06 * sf + r[i] * 0.075 * sr + u[i] * 0.1 * su)
        })
    };
    let face = |axis: V3, sign: f64, at: fn(f64, f64, f64) -> (f64, f64, f64)| {
        let around = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        (axis.map(|v| v * sign), around.map(|(a, b)| corner(at(sign, a, b))).to_vec())
    };
    [(f, 0), (r, 1), (u, 2)]
        .into_iter()
        .flat_map(|(axis, k)| {
            let at: fn(f64, f64, f64) -> (f64, f64, f64) = match k {
                0 => |s, a, b| (s, a, b),
                1 => |s, a, b| (a, s, b),
                _ => |s, a, b| (a, b, s),
            };
            [1.0, -1.0].map(|sign| {
                let (normal, corners) = face(axis, sign, at);
                (normal, corners, if k == 0 && sign > 0.0 { Part::Baffle } else { Part::Cabinet })
            })
        })
        .collect()
}

/// The listener: a measurement head and torso, with a plain face, wedge of a nose, mouth slot and ears on oval plates.
/// In centimetres from the middle between the ears: right, front, up.
fn listener() -> Vec<Polygon> {
    const CM: f64 = 0.0164;
    const N: usize = 24;
    // Height, half width, front, back.
    const HEAD: [[f64; 4]; 14] = [
        [13.0, 0.4, -0.6, -1.4],
        [12.6, 2.9, 2.4, -4.3],
        [11.5, 5.0, 5.2, -7.2],
        [9.6, 6.6, 7.4, -9.2],
        [7.0, 7.4, 8.8, -10.2],
        [4.0, 7.7, 9.3, -10.4],
        [1.0, 7.7, 9.3, -10.0],
        [-2.0, 7.3, 9.1, -9.0],
        [-5.0, 6.7, 9.0, -7.8],
        [-7.5, 6.0, 8.9, -6.9],
        [-9.5, 5.0, 8.4, -6.5],
        [-11.0, 4.6, 6.4, -6.4],
        [-11.6, 4.9, 3.6, -6.4],
        [-13.4, 5.2, 3.4, -6.6],
    ];
    const COLLAR: [[f64; 4]; 3] = [[-13.2, 5.9, 4.0, -7.3], [-14.4, 6.6, 4.6, -7.9], [-15.2, 8.4, 5.6, -8.4]];
    const TORSO: [[f64; 4]; 7] = [
        [-15.0, 7.6, 5.0, -8.0],
        [-16.6, 13.0, 6.6, -9.0],
        [-18.2, 18.0, 8.0, -9.8],
        [-20.4, 21.0, 9.4, -10.4],
        [-24.0, 21.8, 10.6, -10.8],
        [-29.0, 20.6, 11.0, -10.6],
        [-33.4, 19.2, 10.8, -10.2],
    ];
    let mut all: Vec<Polygon> = vec![];
    // Faces look away from `inside`.
    let mut add = |corners: &[V3], inside: V3, part: Part| {
        // From the diagonals, so that a bent face counts the same mirrored.
        let n = corners.len();
        let normal = unit(cross(sub(corners[n / 2], corners[0]), sub(corners[3 * n / 4], corners[n / 4])));
        let outward = sub(corners[0], inside).iter().zip(normal).map(|(a, b)| a * b).sum::<f64>() >= 0.0;
        let corners = corners.iter().map(|c| c.map(|v| v * CM)).collect();
        all.push((if outward { normal } else { normal.map(|v| -v) }, corners, part));
    };
    // An oval through the four extremes, squarer than an ellipse.
    let ring = |[z, half, front, back]: [f64; 4]| -> [V3; N] {
        std::array::from_fn(|i| {
            let (s, c) = (i as f64 / N as f64 * TAU).sin_cos();
            let square = |v: f64| v.signum() * v.abs().powf(0.88);
            [half * square(c), (front + back) / 2.0 + (front - back) / 2.0 * square(s), z]
        })
    };
    for (rings, part) in [(&HEAD[..], Part::Body), (&COLLAR[..], Part::Dark), (&TORSO[..], Part::Body)] {
        for pair in rings.windows(2) {
            let (above, below) = (ring(pair[0]), ring(pair[1]));
            let inside = [0.0, (pair[1][2] + pair[1][3]) / 2.0, pair[1][0].min(pair[0][0]) - 1.0];
            for i in 0..N {
                let next = (i + 1) % N;
                add(&[above[i], below[i], below[next], above[next]], inside, part);
            }
        }
    }
    let (bridge, tip, left, right) = ([0.0, 9.3, 1.2], [0.0, 11.7, -3.6], [-1.7, 8.9, -4.0], [1.7, 8.9, -4.0]);
    let behind = [0.0, 6.0, -2.0];
    for side in [[bridge, tip, left], [bridge, tip, right], [left, tip, right]] {
        add(&side, behind, Part::Body);
    }
    add(&[[-2.3, 9.1, -6.2], [2.3, 9.1, -6.2], [2.3, 9.0, -7.3], [-2.3, 9.0, -7.3]], behind, Part::Dark);
    for side in [-1.0, 1.0] {
        // Ovals of the ear: distance from the middle, centre, half width, half height.
        let oval = |x: f64, y: f64, z: f64, a: f64, b: f64| -> [V3; 16] {
            std::array::from_fn(|i| {
                let (s, c) = (i as f64 / 16.0 * TAU).sin_cos();
                [side * x, y + a * c, z + b * s]
            })
        };
        let inside = [0.0; 3];
        let (root, rim) = (oval(7.9, -0.3, 0.0, 1.7, 2.8), oval(9.5, -1.1, 0.3, 2.2, 3.4));
        add(&oval(7.85, 0.0, 0.0, 3.7, 4.9), inside, Part::EarPlate);
        for i in 0..16 {
            let next = (i + 1) % 16;
            add(&[root[i], rim[i], rim[next], root[next]], [side * 8.7, -0.7, 0.1], Part::Body);
        }
        add(&rim, inside, Part::Body);
        add(&oval(9.55, -0.6, -0.2, 1.1, 1.9), inside, Part::Dark);
    }
    all
}

struct Pen<'a>(&'a Ctx);

impl Pen<'_> {
    fn path(&self, points: &[Point]) {
        self.0.begin_path();
        for p in points {
            self.0.line_to(p.x, p.y);
        }
    }

    fn fill(&self, rgb: &str, alpha: f64) {
        self.0.set_fill_style_str(&format!("rgba({rgb},{alpha:.2})"));
        self.0.fill();
    }

    fn stroke(&self, rgb: &str, alpha: f64, width: f64) {
        self.0.set_stroke_style_str(&format!("rgba({rgb},{alpha:.2})"));
        self.0.set_line_width(width);
        self.0.stroke();
    }

    fn line(&self, a: Point, b: Point, alpha: f64) {
        self.path(&[a, b]);
        self.stroke(GREY, alpha, 1.0);
    }

    fn disc(&self, x: f64, y: f64, r: f64, rgb: &str, alpha: f64) {
        self.0.begin_path();
        let _ = self.0.arc(x, y, r, 0.0, TAU);
        self.fill(rgb, alpha);
    }

    fn room(&self, view: &View, shown: &[bool; SLOTS]) {
        let p = |x, y, z| view.project([x, y, z]);
        let square = |z| [p(-WALL, -WALL, z), p(WALL, -WALL, z), p(WALL, WALL, z), p(-WALL, WALL, z)];
        let (floor, ceiling) = (square(FLOOR), square(CEILING));
        self.path(&floor);
        self.fill(GREY, 0.05);
        for i in 1..5 {
            let t = -WALL + 2.0 * WALL * f64::from(i) / 5.0;
            self.line(p(t, -WALL, FLOOR), p(t, WALL, FLOOR), 0.05);
            self.line(p(-WALL, t, FLOOR), p(WALL, t, FLOOR), 0.05);
        }
        for i in 0..4 {
            self.line(floor[i], floor[(i + 1) % 4], 0.30);
            self.line(ceiling[i], ceiling[(i + 1) % 4], 0.10);
            self.line(floor[i], ceiling[i], 0.16);
        }
        let ring: Vec<Point> = (0..=72)
            .map(|i| (f64::from(i) / 72.0 * TAU).sin_cos())
            .map(|(s, c)| p(c * RING, s * RING, FLOOR))
            .collect();
        self.path(&ring);
        self.stroke(GREY, 0.28, 1.0);
        for slot in 0..SPEAKERS.len() {
            if !shown[slot] {
                continue;
            }
            let at = speaker(slot);
            let foot = if slot == LFE { 1.0 } else { RING / SPEAKER_DISTANCE };
            let top = view.project(at);
            self.line(p(at[0] * foot, at[1] * foot, FLOOR), top, 0.16 + 0.18 * top.scale.min(1.0));
        }
    }

    fn cabinet(&self, view: &View, slot: usize, dim: f64, selected: bool, size: f64) {
        let (skin, edge, width) = if selected { (PINK, 0.9, 1.6) } else { (GREY, 0.35 * dim, 0.7) };
        for face in faces(view, cabinet(slot, size)) {
            self.path(&face.points);
            self.0.close_path();
            self.fill(skin, (0.22 + 0.62 * face.lambert) * dim);
            self.stroke(if selected { PINK } else { INK }, edge, width);
            if face.part == Part::Baffle {
                let mean = |f: fn(&Point) -> f64| face.points.iter().map(f).sum::<f64>() / 4.0;
                let (x, y, r) = (mean(|p| p.x), mean(|p| p.y), view.radius() * mean(|p| p.scale));
                self.disc(x, y, 0.05 * r, INK, 0.55 * dim);
                self.disc(x, y, 0.018 * r, GREY, 0.9 * dim);
            }
        }
    }

    fn listener(&self, view: &View) {
        thread_local!(static MESH: Vec<Polygon> = listener());
        MESH.with(|mesh| {
            for face in faces(view, mesh.iter().cloned()) {
                let shade = 0.5 + 0.55 * face.lambert;
                let [r, g, b] = match face.part {
                    Part::EarPlate => [172.0, 176.0, 182.0],
                    Part::Dark => [52.0, 57.0, 62.0],
                    _ => [198.0, 210.0, 204.0],
                }
                .map(|v: f64| (v * shade).min(255.0));
                let rgb = format!("{r:.0},{g:.0},{b:.0}");
                self.path(&face.points);
                self.0.close_path();
                self.fill(&rgb, 1.0);
                // Closes the hairlines between neighbours
                self.stroke(&rgb, 1.0, 0.6);
            }
        });
    }
}

struct Layer {
    canvas: HtmlCanvasElement,
    ctx: Ctx,
}

impl Layer {
    fn new(canvas: web_sys::Element) -> Option<Self> {
        let canvas: HtmlCanvasElement = canvas.dyn_into().ok()?;
        let ctx = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        Some(Self { canvas, ctx })
    }

    /// Resizing also clears.
    fn fit(&self, (width, height): (f64, f64), ratio: f64) {
        self.canvas.set_width((width * ratio).round() as u32);
        self.canvas.set_height((height * ratio).round() as u32);
        let _ = self.ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
    }
}

struct Trail {
    object: u32,
    label: String,
    colour: String,
    /// Place and time.
    points: VecDeque<(V3, f64)>,
}

/// One decoded object: number, right/front/up, size.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Dot {
    pub object: u32,
    pub at: V3,
    pub size: f64,
}

pub struct Scene {
    pub view: View,
    room: Layer,
    sound: Layer,
    /// The level bars in Details, one row per speaker.
    bars: Layer,
    bars_size: (f64, f64),
    ratio: f64,
    font_room: String,
    font_sound: String,
    levels: [f64; SLOTS],
    dots: Vec<Dot>,
    trails: Vec<Trail>,
    /// Speakers the layout feeds, and those that are heard.
    active: [bool; SLOTS],
    audible: [bool; SLOTS],
    /// Cabinet size factor: smaller when the layout feeds more speakers.
    size: f64,
    selected: usize,
}

impl Scene {
    pub fn new(room: web_sys::Element, sound: web_sys::Element, bars: web_sys::Element) -> Option<Self> {
        Some(Self {
            view: View { yaw: View::HOME.0, pitch: View::HOME.1, width: 0.0, height: 0.0 },
            room: Layer::new(room)?,
            sound: Layer::new(sound)?,
            bars: Layer::new(bars)?,
            bars_size: (0.0, 0.0),
            ratio: 1.0,
            font_room: "8px monospace".into(),
            font_sound: "9px monospace".into(),
            levels: [0.0; SLOTS],
            dots: vec![],
            trails: vec![],
            active: [true; SLOTS],
            audible: [true; SLOTS],
            size: 1.0,
            selected: 0,
        })
    }

    pub fn resize(&mut self, width: f64, height: f64, ratio: f64, font: String) {
        (self.view.width, self.view.height, self.ratio) = (width, height, ratio);
        self.font_room = format!("8px {font}");
        self.font_sound = format!("9px {font}");
        // Zero while Details is closed
        self.bars_size = (f64::from(self.bars.canvas.client_width()), f64::from(self.bars.canvas.client_height()));
        self.bars.fit(self.bars_size, ratio);
    }

    /// Give the pictures' memory back, up to 15 MB each on a dense screen;
    /// `resize` and `draw` bring them back.
    pub fn release(&mut self) {
        for layer in [&self.room, &self.sound, &self.bars] {
            layer.fit((0.0, 0.0), 1.0);
        }
        (self.view.width, self.view.height) = (0.0, 0.0);
    }

    pub fn shown(&self) -> bool {
        self.view.width >= 40.0 && self.view.height >= 40.0
    }

    pub fn set_speakers(&mut self, active: [bool; SLOTS], audible: [bool; SLOTS], selected: usize) {
        let fed = active.iter().filter(|&&a| a).count();
        self.size = (12.0 / fed.max(1) as f64).sqrt().clamp(0.55, 1.0);
        (self.active, self.audible, self.selected) = (active, audible, selected);
    }

    /// The speaker under a point, at the drawn cabinet size.
    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        speaker_at(&self.view, x, y, self.size, &self.active)
    }

    fn draw_bars(&self) {
        let ((width, height), ctx) = (self.bars_size, &self.bars.ctx);
        if width < 8.0 || height < 24.0 {
            return;
        }
        ctx.clear_rect(0.0, 0.0, width, height);
        let shown = self.active.iter().filter(|&&a| a).count();
        if shown == 0 {
            return;
        }
        let row = height / shown as f64;
        let bar = (row * 0.5).min(10.0);
        for (shown_idx, slot) in self.active.iter().enumerate().filter(|(_, &a)| a).map(|(s, _)| s).enumerate() {
            let level = self.levels[slot];
            let y = (shown_idx as f64 + 0.5) * row - bar / 2.0;
            ctx.set_fill_style_str(BAR_BG);
            ctx.fill_rect(0.0, y, width, bar);
            let share = ((20.0 * level.max(1e-9).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
            if share > 0.0 {
                ctx.set_fill_style_str(match () {
                    () if share > 0.9 => "#fcd34d",
                    () if slot == self.selected => "#ec48c4",
                    () => "#34d399",
                });
                ctx.fill_rect(0.0, y, width * share, bar);
            }
        }
    }

    /// Both layers, after a change of view, size or settings.
    pub fn draw(&mut self) {
        if !self.shown() {
            return;
        }
        let view = &self.view;
        self.room.fit((view.width, view.height), self.ratio);
        self.sound.fit((view.width, view.height), self.ratio);
        let pen = Pen(&self.room.ctx);
        pen.room(view, &self.active);
        let cabinets = |near: bool| {
            // Only the chosen layout's speakers are drawn.
            let slots = (0..SPEAKERS.len()).filter(|s| self.active[*s] && (view.project(speaker(*s)).depth > 0.0) == near);
            slots.for_each(|s| pen.cabinet(view, s, if self.audible[s] { 1.0 } else { 0.4 }, s == self.selected, self.size));
        };
        cabinets(false);
        pen.listener(view);
        cabinets(true);
        let ctx = &self.room.ctx;
        ctx.set_font(&self.font_room);
        ctx.set_fill_style_str(GREY_LABEL);
        ctx.set_text_align("center");
        let front = view.project([0.0, 1.0, FLOOR]);
        let _ = ctx.fill_text("FRONT", front.x, front.y);
        self.draw_sound();
    }

    /// The next moment: its speaker peaks and objects at `seconds`; `draw_sound`
    /// shows it.
    pub fn sound(&mut self, seconds: f64, levels: &[f32], dots: Vec<Dot>) {
        for (shown, level) in self.levels.iter_mut().zip(levels) {
            *shown = f64::from(*level).max(*shown * 0.75);
        }
        for dot in &dots {
            let at = match self.trails.iter().position(|t| t.object == dot.object) {
                Some(at) => at,
                None => {
                    // Golden angle: the hues of any number of objects stay apart.
                    let hue = (f64::from(dot.object) * 137.508) % 360.0;
                    let colour = format!("hsl({hue:.0},85%,62%)");
                    self.trails.push(Trail { object: dot.object, label: dot.object.to_string(), colour, points: VecDeque::new() });
                    self.trails.len() - 1
                }
            };
            let points = &mut self.trails[at].points;
            let moved = |last: &(V3, f64)| sub(dot.at, last.0).iter().map(|d| d * d).sum::<f64>() > 0.02 * 0.02;
            if points.back().is_none_or(moved) {
                points.push_back((dot.at, seconds));
            }
            while points.len() > TRAIL || points.front().is_some_and(|p| seconds - p.1 > TRAIL_SECONDS) {
                points.pop_front();
            }
        }
        self.trails.retain(|t| dots.iter().any(|d| d.object == t.object));
        self.dots = dots;
    }

    /// Silence: after a seek or a stop.
    pub fn clear(&mut self) {
        self.levels = [0.0; SLOTS];
        self.dots.clear();
        self.trails.clear();
        self.draw_sound();
    }

    pub fn draw_sound(&self) {
        self.draw_bars();
        if !self.shown() {
            return;
        }
        let (ctx, view) = (&self.sound.ctx, &self.view);
        ctx.clear_rect(0.0, 0.0, view.width, view.height);
        ctx.set_global_alpha(1.0);
        ctx.set_font(&self.font_sound);
        let disc = |x: f64, y: f64, r: f64, alpha: f64| {
            ctx.set_global_alpha(alpha);
            ctx.begin_path();
            let _ = ctx.arc(x, y, r, 0.0, TAU);
            ctx.fill();
        };
        for dot in &self.dots {
            let Some(trail) = self.trails.iter().find(|t| t.object == dot.object) else { continue };
            ctx.set_fill_style_str(&trail.colour);
            for (k, (at, _)) in trail.points.iter().enumerate() {
                let (p, f) = (view.project(*at), (k + 1) as f64 / trail.points.len() as f64);
                disc(p.x, p.y, 1.0 + 2.2 * f, 0.08 + 0.24 * f);
            }
            let p = view.project(dot.at);
            let scale = p.scale.clamp(0.8, 1.3);
            disc(p.x, p.y, (6.0 + 26.0 * dot.size) * scale, 0.06 + 0.32 * dot.size);
            disc(p.x, p.y, (3.0 + 8.0 * dot.size) * scale, 0.55 + 0.4 * dot.size);
            ctx.set_global_alpha(0.85);
            let _ = ctx.fill_text(&trail.label, p.x + 7.0, p.y + 3.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: View = View { yaw: 0.0, pitch: 0.0, width: 800.0, height: 500.0 };

    #[test]
    fn seen_from_behind() {
        let centre = VIEW.project([0.0; 3]);
        assert_eq!((centre.x, centre.scale), (400.0, 1.0));
        assert!(VIEW.project(speaker(0)).x < 400.0, "front left is on the left");
        let (front, back) = (VIEW.project([0.0, 1.0, 0.0]), VIEW.project([0.0, -1.0, 0.0]));
        assert!(front.scale < 1.0 && back.scale > 1.0, "the front is further away");
        assert!(VIEW.project([0.0, 0.0, 1.0]).y < centre.y);
    }

    #[test]
    fn labels_stay_off_the_head() {
        let mut view = VIEW;
        for step in 0..60 {
            view.turn(f64::from(step) * 0.1, f64::from(step % 14) * 0.1 - 0.5);
            let head = view.project([0.0; 3]);
            for slot in 0..SLOTS {
                let l = view.label(slot);
                assert!((l.x - head.x).hypot(l.y - head.y) > HEAD_CLEAR - 1e-9);
            }
        }
    }

    #[test]
    fn clicks_find_speakers() {
        for slot in 0..SLOTS {
            let p = VIEW.project(speaker(slot));
            assert!(speaker_at(&VIEW, p.x, p.y, 1.0, &[true; SLOTS]).is_some_and(|s| VIEW.project(speaker(s)).depth >= p.depth));
        }
        assert_eq!(speaker_at(&VIEW, 400.0, 470.0, 1.0, &[true; SLOTS]), None);
        // Speakers the layout does not feed are not clickable either.
        assert_eq!(speaker_at(&VIEW, 400.0, 470.0, 1.0, &[false; SLOTS]), None);
    }

    #[test]
    fn boxes_show_their_outside() {
        for slot in 0..SLOTS {
            for (normal, corners, part) in cabinet(slot, 1.0) {
                let centre: V3 = std::array::from_fn(|i| corners.iter().map(|c| c[i]).sum::<f64>() / 4.0);
                let out = sub(centre, speaker(slot)).iter().zip(normal).map(|(a, b)| a * b).sum::<f64>();
                assert!(out > 0.0);
                if part == Part::Baffle && slot != LFE && slot != LFE2 {
                    assert!(centre.iter().zip(normal).map(|(a, b)| a * b).sum::<f64>() < 0.0, "faces the listener");
                }
            }
            let seen = faces(&VIEW, cabinet(slot, 1.0)).len();
            assert!((1..=3).contains(&seen), "{seen} faces");
        }
    }

    #[test]
    fn listener_is_closed_and_symmetric() {
        let all = listener();
        assert!(all.len() < 600, "{} faces", all.len());
        for (normal, corners, _) in &all {
            assert!((normal.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-9);
            assert!(corners.iter().all(|c| c[2] >= FLOOR && c[0].abs() < 0.4), "inside the room, clear of the speakers");
        }
        let sum: f64 = all.iter().map(|(n, ..)| n[0]).sum();
        assert!(sum.abs() < 1e-6);
    }
}
