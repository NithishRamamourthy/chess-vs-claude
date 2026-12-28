//! The 3D board: a small software renderer that draws lit pieces with egui meshes.
//! Board units: one square is 1.0; x runs a→h, z runs from Black's side (−) to White's (+), y is up.

use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use shakmaty::{Color, File, Rank, Role, Square};

pub const TILT: f32 = 0.66;
const HALF: f32 = 4.55;
const FOV: f32 = 32.0 * PI / 180.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct V3(pub f32, pub f32, pub f32);

impl V3 {
    fn add(self, o: V3) -> V3 {
        V3(self.0 + o.0, self.1 + o.1, self.2 + o.2)
    }
    fn sub(self, o: V3) -> V3 {
        self.add(o.mul(-1.0))
    }
    fn mul(self, k: f32) -> V3 {
        V3(self.0 * k, self.1 * k, self.2 * k)
    }
    fn dot(self, o: V3) -> f32 {
        self.0 * o.0 + self.1 * o.1 + self.2 * o.2
    }
    fn cross(self, o: V3) -> V3 {
        V3(
            self.1 * o.2 - self.2 * o.1,
            self.2 * o.0 - self.0 * o.2,
            self.0 * o.1 - self.1 * o.0,
        )
    }
    fn unit(self) -> V3 {
        self.mul(1.0 / self.dot(self).sqrt().max(1e-6))
    }
    pub fn lerp(self, o: V3, t: f32) -> V3 {
        self.add(o.sub(self).mul(t))
    }
}

pub fn square_pos(sq: Square, y: f32) -> V3 {
    V3(u32::from(sq.file()) as f32 - 3.5, y, 3.5 - u32::from(sq.rank()) as f32)
}

fn square_at(p: V3) -> Option<Square> {
    let (f, r) = ((p.0 + 4.0).floor(), (4.0 - p.2).floor());
    ((0.0..8.0).contains(&f) && (0.0..8.0).contains(&r))
        .then(|| Square::from_coords(File::new(f as u32), Rank::new(r as u32)))
}

/// Where the board is seen from. `az` 0 = from White's side, π = from Black's.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub az: f32,
    /// 0 = straight above.
    pub tilt: f32,
    pub zoom: f32,
}

impl View {
    pub fn home(bottom: Color) -> f32 {
        if bottom == Color::White { 0.0 } else { PI }
    }

    pub fn turn(&mut self, daz: f32, dtilt: f32) {
        self.az = (self.az + daz).rem_euclid(TAU);
        self.tilt = (self.tilt + dtilt).clamp(0.0, 1.36);
    }

    pub fn camera(&self, rect: Rect) -> Camera {
        let (st, ct, sa, ca) = (self.tilt.sin(), self.tilt.cos(), self.az.sin(), self.az.cos());
        let back = V3(st * sa, ct, st * ca);
        let right = V3(ca, 0.0, -sa);
        let up = back.cross(right);
        let mid = V3(0.0, 0.25 - 0.1 * st, 0.0);
        let k = (FOV / 2.0).tan() * 0.97;
        let mut dist = 0.0f32;
        let corners = || {
            [-HALF, HALF].into_iter().flat_map(|x| {
                [-HALF, HALF]
                    .into_iter()
                    .flat_map(move |z| [-0.4, 0.9].into_iter().map(move |y| V3(x, y, z)))
            })
        };
        // Close enough to fill the frame, far enough that no corner is cut off at this angle.
        for c in corners() {
            let v = c.sub(mid);
            dist = dist.max(v.dot(right).abs().max(v.dot(up).abs()) / k + v.dot(back));
        }
        let mut cam = Camera {
            eye: mid.add(back.mul(dist / self.zoom)),
            right,
            up,
            back,
            scale: rect.width().min(rect.height()) / 2.0 / (FOV / 2.0).tan(),
            center: rect.center(),
        };
        // Perspective makes the near half bigger, so slide the picture back to the middle.
        let ys: Vec<f32> = corners().map(|c| cam.project(c).0.y).collect();
        let lo = ys.iter().copied().fold(f32::MAX, f32::min);
        let hi = ys.iter().copied().fold(f32::MIN, f32::max);
        cam.center.y += rect.center().y - (lo + hi) / 2.0;
        cam
    }
}

pub struct Camera {
    eye: V3,
    right: V3,
    up: V3,
    back: V3,
    scale: f32,
    center: Pos2,
}

impl Camera {
    /// Screen position and distance from the eye.
    pub fn project(&self, p: V3) -> (Pos2, f32) {
        let v = p.sub(self.eye);
        let d = (-v.dot(self.back)).max(0.1);
        let k = self.scale / d;
        (self.center + Vec2::new(v.dot(self.right) * k, -v.dot(self.up) * k), d)
    }

    pub fn at(&self, p: V3) -> Pos2 {
        self.project(p).0
    }

    /// How many points one board unit takes up at `p`.
    pub fn unit(&self, p: V3) -> f32 {
        self.scale / self.project(p).1
    }

    /// Where the pointer meets the top of the board.
    pub fn ground(&self, p: Pos2) -> Option<V3> {
        let d = (p - self.center) / self.scale;
        let dir = self.right.mul(d.x).add(self.up.mul(-d.y)).sub(self.back);
        (dir.1 < -1e-4).then(|| self.eye.add(dir.mul(-self.eye.1 / dir.1)))
    }

    pub fn square(&self, p: Pos2) -> Option<Square> {
        self.ground(p).and_then(square_at)
    }

    /// The pieces under the pointer, nearest first.
    pub fn pieces_at(&self, p: Pos2, pieces: &[(Square, Role)]) -> Vec<Square> {
        let mut hits: Vec<(f32, Square)> = pieces
            .iter()
            .filter_map(|&(sq, role)| {
                let base = square_pos(sq, 0.12);
                let (a, d) = self.project(base);
                let b = self.at(square_pos(sq, height(role) - 0.12));
                let ab = b - a;
                let t = ((p - a).dot(ab) / ab.length_sq().max(1.0)).clamp(0.0, 1.0);
                let r = (0.34 - 0.16 * t) * self.scale / d;
                ((p - (a + ab * t)).length() < r).then_some((d, sq))
            })
            .collect();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        hits.into_iter().map(|h| h.1).collect()
    }

    pub fn quad(&self, mesh: &mut Mesh, q: [V3; 4], color: Color32) {
        let n = mesh.vertices.len() as u32;
        for p in q {
            mesh.colored_vertex(self.at(p), color);
        }
        mesh.add_triangle(n, n + 1, n + 2);
        mesh.add_triangle(n, n + 2, n + 3);
    }

    pub fn square_quad(&self, mesh: &mut Mesh, sq: Square, color: Color32) {
        let V3(x, _, z) = square_pos(sq, 0.0);
        self.quad(mesh, flat(x - 0.5, z - 0.5, x + 0.5, z + 0.5, 0.0), color);
    }

    /// A circle lying on the board.
    pub fn disc(&self, c: V3, r: f32) -> Vec<Pos2> {
        (0..36)
            .map(|i| {
                let a = i as f32 / 36.0 * TAU;
                self.at(c.add(V3(a.cos() * r, 0.0, a.sin() * r)))
            })
            .collect()
    }
}

fn flat(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> [V3; 4] {
    [V3(x0, y, z0), V3(x1, y, z0), V3(x1, y, z1), V3(x0, y, z1)]
}

/// The wooden board without squares.
pub fn paint_body(painter: &Painter, cam: &Camera) {
    let mut mesh = Mesh::default();
    for (half, top, bottom) in [(4.7, -0.38, -0.5), (HALF, 0.0, -0.4)] {
        for (nx, nz, shade) in [(1.0, 0.0, 0.62), (-1.0, 0.0, 0.8), (0.0, 1.0, 0.72), (0.0, -1.0, 0.55)] {
            let face = V3(nx * half, (top + bottom) / 2.0, nz * half);
            if cam.eye.sub(face).dot(V3(nx, 0.0, nz)) <= 0.0 {
                continue;
            }
            let (a, b) = (V3(-nz * half, 0.0, nx * half), V3(nz * half, 0.0, -nx * half));
            let at = |s: V3, y: f32| V3(face.0 + s.0, y, face.2 + s.2);
            cam.quad(&mut mesh, [at(a, top), at(b, top), at(b, bottom), at(a, bottom)], lit([122, 72, 42], shade));
        }
        cam.quad(&mut mesh, flat(-half, -half, half, half, top), Color32::from_rgb(112, 66, 38));
    }
    cam.quad(&mut mesh, flat(-4.06, -4.06, 4.06, 4.06, 0.0), Color32::from_rgb(200, 158, 100));
    painter.add(Shape::mesh(mesh));
}

fn lit(rgb: [u8; 3], k: f32) -> Color32 {
    let c = |v: u8| (v as f32 * k).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(c(rgb[0]), c(rgb[1]), c(rgb[2]))
}

/// A soft-looking shadow, falling away from the lamp.
pub fn paint_shadow(painter: &Painter, cam: &Camera, at: V3, role: Role) {
    let h = height(role) + at.1;
    let dir = V3(0.42, 0.0, -0.34);
    let foot = V3(at.0 + dir.0 * at.1, 0.0, at.2 + dir.2 * at.1);
    let tip = V3(at.0 + dir.0 * h, 0.0, at.2 + dir.2 * h);
    let a0 = dir.2.atan2(dir.0);
    let points: Vec<Pos2> = (0..=28)
        .map(|i| {
            let a = a0 - PI / 2.0 + i as f32 / 28.0 * TAU;
            let (c, r) = if (a - a0).cos() > 0.0 { (tip, 0.13) } else { (foot, 0.35) };
            cam.at(c.add(V3(a.cos() * r, 0.0, a.sin() * r)))
        })
        .collect();
    painter.add(Shape::convex_polygon(points, Color32::from_black_alpha(58), Stroke::NONE));
}

// ---------------------------------------------------------------------------
// Pieces
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Model {
    verts: Vec<(V3, V3)>, // position, normal
    tris: Vec<[u32; 3]>,
}

pub fn height(role: Role) -> f32 {
    match role {
        Role::Pawn => 0.9,
        Role::Rook => 1.03,
        Role::Knight => 1.26,
        Role::Bishop => 1.31,
        Role::Queen => 1.47,
        Role::King => 1.69,
    }
}

impl Model {
    /// Spin a profile of (radius, height) points round the upright axis.
    fn lathe(&mut self, pts: &[(f32, f32)], at: V3, seg: u32) {
        let first = self.verts.len() as u32;
        for (i, &(r, y)) in pts.iter().enumerate() {
            let (a, b) = (pts[i.saturating_sub(1)], pts[(i + 1).min(pts.len() - 1)]);
            let n = V3(b.1 - a.1, a.0 - b.0, 0.0).unit();
            for s in 0..seg {
                let (sin, cos) = (s as f32 / seg as f32 * TAU).sin_cos();
                self.verts.push((at.add(V3(r * cos, y, r * sin)), V3(n.0 * cos, n.1, n.0 * sin)));
            }
        }
        for i in 0..pts.len() as u32 - 1 {
            for s in 0..seg {
                let t = (s + 1) % seg;
                let (a, b) = (first + i * seg, first + (i + 1) * seg);
                self.tris.push([a + s, b + s, b + t]);
                self.tris.push([a + s, b + t, a + t]);
            }
        }
    }

    fn ball(&mut self, r: f32, at: V3, seg: u32) {
        let n = seg / 2;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|i| {
                let a = i as f32 / n as f32 * PI - PI / 2.0;
                (r * a.cos(), r * a.sin())
            })
            .collect();
        self.lathe(&pts, at, seg);
    }

    /// A box turned by `rot` round the upright axis.
    fn block(&mut self, size: V3, at: V3, rot: f32) {
        let axes = [V3(1.0, 0.0, 0.0), V3(0.0, 1.0, 0.0), V3(0.0, 0.0, 1.0)];
        let half = [size.0 / 2.0, size.1 / 2.0, size.2 / 2.0];
        for i in 0..3 {
            for sign in [-1.0, 1.0] {
                let (n, u, v) = (axes[i].mul(sign), axes[(i + 1) % 3], axes[(i + 2) % 3]);
                let first = self.verts.len() as u32;
                for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let p = n
                        .mul(half[i])
                        .add(u.mul(a * half[(i + 1) % 3]))
                        .add(v.mul(b * half[(i + 2) % 3]));
                    self.verts.push((at.add(spin(p, rot)), spin(n, rot)));
                }
                self.tris.push([first, first + 1, first + 2]);
                self.tris.push([first, first + 2, first + 3]);
            }
        }
    }

    /// The horse's head: an outline given some thickness, with rounded edges.
    fn slab(&mut self, line: &[(f32, f32)]) {
        let n = line.len();
        let normal = |i: usize| {
            let (a, b) = (line[(i + n - 1) % n], line[(i + 1) % n]);
            V3(b.1 - a.1, a.0 - b.0, 0.0).unit()
        };
        let rings = [(-0.17, 0.045, -0.9), (-0.11, 0.0, -0.3), (0.11, 0.0, 0.3), (0.17, 0.045, 0.9)];
        let first = self.verts.len() as u32;
        for (z, inset, lean) in rings {
            for (i, &(x, y)) in line.iter().enumerate() {
                let m = normal(i);
                self.verts.push((V3(x, y, z).sub(m.mul(inset)), V3(m.0, m.1, lean).unit()));
            }
        }
        let n32 = n as u32;
        for r in 0..3 {
            for i in 0..n32 {
                let j = (i + 1) % n32;
                let (a, b) = (first + r * n32, first + (r + 1) * n32);
                self.tris.push([a + i, b + i, b + j]);
                self.tris.push([a + i, b + j, a + j]);
            }
        }
        let faces = triangulate(line);
        for (ring, sign) in [(0, -1.0), (3, 1.0)] {
            let base = self.verts.len() as u32;
            for i in 0..n {
                let p = self.verts[(first + ring * n32) as usize + i].0;
                self.verts.push((p, V3(0.0, 0.0, sign)));
            }
            self.tris.extend(faces.iter().map(|t| t.map(|i| base + i)));
        }
    }

    /// Point every triangle outwards, going by its normals.
    fn wind(mut self) -> Self {
        for t in &mut self.tris {
            let [a, b, c] = t.map(|i| self.verts[i as usize]);
            let face = b.0.sub(a.0).cross(c.0.sub(a.0));
            if face.dot(a.1.add(b.1).add(c.1)) < 0.0 {
                t.swap(1, 2);
            }
        }
        self
    }
}

fn spin(p: V3, rot: f32) -> V3 {
    let (s, c) = rot.sin_cos();
    V3(p.0 * c + p.2 * s, p.1, -p.0 * s + p.2 * c)
}

/// Ear clipping, for an anticlockwise outline.
fn triangulate(line: &[(f32, f32)]) -> Vec<[u32; 3]> {
    let area = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let mut left: Vec<usize> = (0..line.len()).collect();
    let mut out = Vec::new();
    while left.len() > 2 {
        let n = left.len();
        let ear = (0..n).find(|&i| {
            let t = [left[(i + n - 1) % n], left[i], left[(i + 1) % n]];
            let [a, b, c] = t.map(|k| line[k]);
            area(a, b, c) > 0.0
                && !left.iter().any(|k| {
                    let p = line[*k];
                    !t.contains(k) && area(a, b, p) >= 0.0 && area(b, c, p) >= 0.0 && area(c, a, p) >= 0.0
                })
        });
        let i = ear.unwrap_or(0);
        out.push([left[(i + n - 1) % n] as u32, left[i] as u32, left[(i + 1) % n] as u32]);
        left.remove(i);
    }
    out
}

fn horse() -> Vec<(f32, f32)> {
    let mut p = vec![(-0.24, 0.2), (0.24, 0.2)];
    let mut curve = |c: (f32, f32), b: (f32, f32)| {
        let a = *p.last().unwrap();
        let f = |t: f32, a: f32, c: f32, b: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * c + t * t * b;
        p.extend((1..=6).map(|i| i as f32 / 6.0).map(|t| (f(t, a.0, c.0, b.0), f(t, a.1, c.1, b.1))));
    };
    curve((0.27, 0.44), (0.1, 0.62));
    curve((0.15, 0.69), (0.24, 0.66));
    curve((0.3, 0.63), (0.35, 0.62));
    curve((0.44, 0.66), (0.41, 0.78));
    curve((0.26, 0.96), (0.15, 1.08));
    curve((0.13, 1.16), (0.1, 1.24));
    curve((0.06, 1.17), (0.01, 1.11));
    curve((-0.31, 1.02), (-0.3, 0.64));
    curve((-0.29, 0.4), (-0.24, 0.2));
    p.pop();
    p
}

fn model(role: Role) -> &'static Model {
    static MODELS: OnceLock<[Model; 6]> = OnceLock::new();
    let all = MODELS.get_or_init(|| {
        [Role::Pawn, Role::Knight, Role::Bishop, Role::Rook, Role::Queen, Role::King].map(build)
    });
    &all[role as usize - 1]
}

fn build(role: Role) -> Model {
    let k = if role == Role::Pawn { 0.84 } else { 1.0 };
    let mut pts: Vec<(f32, f32)> =
        [(0.36, 0.0), (0.375, 0.04), (0.36, 0.1), (0.3, 0.14), (0.31, 0.18), (0.24, 0.23)]
            .map(|(r, y)| (r * k, y))
            .to_vec();
    let mut m = Model::default();
    let origin = V3(0.0, 0.0, 0.0);
    let round = |n: u32, r: f32| {
        (0..n).map(move |i| {
            let a = i as f32 / n as f32 * TAU;
            (a.cos() * r, a.sin() * r, a)
        })
    };
    let body: &[(f32, f32)] = match role {
        Role::Pawn => &[(0.14, 0.34), (0.1, 0.52), (0.18, 0.55), (0.18, 0.58), (0.08, 0.62)],
        Role::Rook => &[(0.2, 0.34), (0.175, 0.62), (0.19, 0.7), (0.275, 0.75), (0.275, 0.93), (0.18, 0.93), (0.18, 0.87), (0.0, 0.87)],
        Role::Knight => &[(0.2, 0.27), (0.0, 0.27)],
        Role::Bishop => &[(0.15, 0.36), (0.105, 0.7), (0.2, 0.74), (0.2, 0.78), (0.11, 0.82), (0.17, 0.92), (0.175, 1.0), (0.12, 1.13), (0.04, 1.22), (0.0, 1.23)],
        Role::Queen => &[(0.17, 0.36), (0.115, 0.85), (0.22, 0.9), (0.22, 0.94), (0.125, 0.98), (0.15, 1.12), (0.25, 1.32), (0.2, 1.33), (0.14, 1.29), (0.0, 1.36)],
        Role::King => &[(0.18, 0.36), (0.125, 0.9), (0.23, 0.95), (0.23, 1.0), (0.135, 1.04), (0.16, 1.16), (0.235, 1.36), (0.2, 1.42), (0.0, 1.47)],
    };
    pts.extend_from_slice(body);
    m.lathe(&pts, origin, 28);
    match role {
        Role::Pawn => m.ball(0.165, V3(0.0, 0.74, 0.0), 20),
        Role::Rook => round(6, 0.228).for_each(|(x, z, a)| m.block(V3(0.09, 0.11, 0.17), V3(x, 0.975, z), -a)),
        Role::Knight => {
            m.slab(&horse());
            m.ball(0.03, V3(0.19, 0.9, 0.165), 8);
            m.ball(0.03, V3(0.19, 0.9, -0.165), 8);
        }
        Role::Bishop => m.ball(0.05, V3(0.0, 1.265, 0.0), 12),
        Role::Queen => {
            round(9, 0.228).for_each(|(x, z, _)| m.ball(0.04, V3(x, 1.345, z), 8));
            m.ball(0.065, V3(0.0, 1.41, 0.0), 12);
        }
        Role::King => {
            m.block(V3(0.065, 0.25, 0.065), V3(0.0, 1.57, 0.0), 0.0);
            m.block(V3(0.18, 0.065, 0.065), V3(0.0, 1.6, 0.0), 0.0);
        }
    }
    m.wind()
}

/// Draw the pieces, farthest first.
pub fn paint_pieces(painter: &Painter, cam: &Camera, pieces: &[(V3, Role, Color)]) {
    let mut order: Vec<_> = pieces.iter().map(|p| (cam.project(p.0).1, p)).collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0));
    let lamp = V3(-0.42, 0.84, 0.34);
    let mut mesh = Mesh::default();
    for (_, &(at, role, color)) in order {
        let m = model(role);
        // Knights stand three-quarters on, so they read as horses from either side.
        let rot = match (role, color) {
            (Role::Knight, Color::White) => 2.65,
            (Role::Knight, Color::Black) => -0.5,
            _ => 0.0,
        };
        let base = if color == Color::White { [250, 236, 208] } else { [84, 63, 53] };
        let first = mesh.vertices.len() as u32;
        let depth: Vec<f32> = m
            .verts
            .iter()
            .map(|&(p, n)| {
                let p = spin(p, rot).add(at);
                let n = spin(n, rot);
                let eye = cam.eye.sub(p).unit();
                let shine = n.dot(lamp.add(eye).unit()).max(0.0).powi(28);
                let light = 0.5 + 0.12 * n.1 + 0.45 * n.dot(lamp).max(0.0) + 0.12 * n.dot(eye).max(0.0);
                let c = lit(base, light);
                let glint = (shine * 70.0) as u8;
                let c = Color32::from_rgb(
                    c.r().saturating_add(glint),
                    c.g().saturating_add(glint),
                    c.b().saturating_add(glint),
                );
                let (s, d) = cam.project(p);
                mesh.colored_vertex(s, c);
                d
            })
            .collect();
        let screen = |i: u32| mesh.vertices[(first + i) as usize].pos;
        let mut tris: Vec<(f32, [u32; 3])> = m
            .tris
            .iter()
            .filter(|t| {
                let [a, b, c] = t.map(screen);
                let (u, v) = (b - a, c - a);
                u.x * v.y - u.y * v.x < 0.0
            })
            .map(|t| (t.iter().map(|&i| depth[i as usize]).sum::<f32>(), *t))
            .collect();
        tris.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, [a, b, c]) in tris {
            mesh.add_triangle(first + a, first + b, first + c);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Points along an arc standing over the board.
pub fn arc(cam: &Camera, from: Square, to: Square) -> Vec<Pos2> {
    let (a, b) = (square_pos(from, 0.3), square_pos(to, 0.05));
    let mut m = a.lerp(b, 0.5);
    let len = b.sub(a).dot(b.sub(a)).sqrt();
    m.1 = 0.75 + len * 0.34;
    (0..=24)
        .map(|i| i as f32 / 24.0)
        .map(|t| cam.at(a.lerp(m, t).lerp(m.lerp(b, t), t)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::splat(640.0))
    }

    #[test]
    fn pointing_at_a_square_finds_it_from_any_angle() {
        for az in [0.0, 0.7, 2.0, PI, 5.0] {
            for tilt in [0.0, TILT, 1.2] {
                let cam = View { az, tilt, zoom: 1.0 }.camera(rect());
                for i in 0..64 {
                    let sq = Square::new(i);
                    let p = cam.at(square_pos(sq, 0.0));
                    assert!(rect().contains(p));
                    assert_eq!(cam.square(p), Some(sq));
                }
            }
        }
    }

    #[test]
    fn each_side_starts_nearest_its_own_player() {
        for (side, near, left) in [(Color::White, Square::E1, Square::A1), (Color::Black, Square::E8, Square::H8)] {
            let cam = View { az: View::home(side), tilt: TILT, zoom: 1.0 }.camera(rect());
            let far = if side == Color::White { Square::E8 } else { Square::E1 };
            assert!(cam.at(square_pos(near, 0.0)).y > cam.at(square_pos(far, 0.0)).y);
            assert!(cam.at(square_pos(left, 0.0)).x < cam.at(square_pos(near, 0.0)).x);
        }
    }

    #[test]
    fn a_piece_is_found_by_its_head() {
        let cam = View { az: 0.0, tilt: TILT, zoom: 1.0 }.camera(rect());
        let p = cam.at(square_pos(Square::E2, 0.74));
        let hits = cam.pieces_at(p, &[(Square::E2, Role::Pawn), (Square::A8, Role::Rook)]);
        assert_eq!(hits, [Square::E2]);
    }

    #[test]
    fn piece_models_are_sound() {
        for role in Role::ALL {
            let m = model(role);
            let top = m.verts.iter().map(|v| v.0.1).fold(0.0, f32::max);
            assert!((top - height(role)).abs() < 0.03, "{role:?} is {top} high");
            assert!(m.verts.iter().all(|v| v.0.0.abs() < 0.5 && v.0.2.abs() < 0.5));
        }
        assert_eq!(triangulate(&horse()).len(), horse().len() - 2);
    }
}
