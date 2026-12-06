//! Rideable grind rails: along the escalator balustrades, the Wii railings' top bars, the inner
//! and outer walls of both spiral ramps, the planter wall at the foot of the parking-lot spiral
//! and the yellow lane-divider strips on the parking-lot road.
//!
//! The rail path and its collision top follow the same curve in world metres. The Wii
//! balustrades and handrails provide their own visible tops. Other rails use a pipe
//! with the radius and texture layout of Toad's Factory, resting on top of walls and
//! ledges or half-buried in the road on parking-lot strips.

use crate::bfres_writer::{self, Donor, Part};
use crate::{brres, kcl, kmp};
use mkwtrack::byml::{self, Byml};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type V3 = [f64; 3];

pub const GYAML: &str = "Work/Gyml/GraphRailDefGParam/RailSlidePath.gear__GraphRailDefGParam.gyml";
/// Longest gap between neighbouring points, in metres; shipped rails reach 65 m.
const MAX_GAP: f64 = 60.0;
/// Changes of slope sharper than this, in degrees, end one straight rail and start the next
/// (`splits_at`).
const CORNER_DEG: f64 = 30.0;
/// Spacing of a curved rail's points, in metres.
const CURVE_STEP: f64 = 12.0;
/// Shortest rail worth riding, in metres.
pub const MIN_LENGTH: f64 = 5.0;
/// Wii units to metres.
const SCALE: f64 = crate::convert::SCALE[0];

/// The Wii railings: flat cutout quads drawing `sh_fence`'s rows 0 to 140 of 512, top bar first.
const RAILING: (&str, f64) = ("fence_m", 140.0);
/// The escalator balustrades.
const BALUSTRADE: &str = "line_m";
/// The spiral ramps' perforated walls, drawn from `sh_fence`'s panel rows below 140.
const SPIRAL_WALL: (&str, f64) = ("fence_m", 140.0);
/// The painted parking-lot lines, and their texture, whose yellow divider bar is the strip.
const STRIP: (&str, &str) = ("z_road_line_m", "sh_road_line");
const ESCALATOR_GOBJS: [u16; 2] = [0x025E, 0x0260];
/// Grassy ledges: grass tops over dirt walls.
pub(crate) const LEDGE: (&str, &str) = ("grass_m", "kabe3_m");
/// How far below a ledge top, in metres, the road beside it lies.
const LEDGE_DROP: (f64, f64) = (0.5, 6.0);
/// How far out from a ledge, in metres, the road beside it may lie.
const LEDGE_REACH: f64 = 40.0;
/// The shortest grassy ledge worth a rail, in metres.
const LEDGE_MIN: f64 = 20.0;

/// The shipped prop the pipe actor copies: a static sign board with no motion.
pub const SHIPPED: &str = "SignBoardWarioStadium000";
pub const PART: &str = "CMallRail000";
/// The material the pipes copy, the course model's own donor, and Toad's Factory's red pipe
/// rail textures it wears.
const DONOR_MATERIAL: &str = "Mt_CmnTex_Stage_WarioStadium_A_WallContainerParts";
const PIPE: &str = "CmnTex_Stage_ToadFactory_PipeRail_00";
/// Toad's Factory's pipe: radius in metres, sides, the albedo's V band its sides wrap, and the
/// length one U repeat covers.
pub const PIPE_RADIUS: f64 = 0.47;
const PIPE_SIDES: usize = 10;
const PIPE_V: f64 = 0.309;
const PIPE_U_LENGTH: f64 = 8.79;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Escalator,
    Handrail,
    SpiralInner,
    SpiralOuter,
    Planter,
    Ledge,
    Strip,
    Curb,
    /// A ring round a fountain's rim, its last point back on its first (`fountain_loops`).
    Fountain,
}

/// One rail along the course model, in Wii units, on the surface it follows.
#[derive(Clone, Debug)]
pub struct Rail {
    pub kind: Kind,
    pub label: String,
    pub points: Vec<V3>,
    /// Written with Bezier handles; straight rails are runs of straight segments.
    pub curved: bool,
    /// The ramps off a brick curb up to a stair railing (`curb_lead`), each from its foot on the
    /// curb top to the railing's low end, in Wii units. The model step draws a metal riser along
    /// each one (`curb_risers`).
    pub riser: Vec<Vec<V3>>,
}

impl Rail {
    /// A loop has no ends: its last point is its first.
    pub fn is_loop(&self) -> bool {
        self.kind == Kind::Fountain
    }

    /// A half-sunk rail along a fountain or planter rim, where karts drive up the rim's slope onto
    /// the pipe.
    pub fn is_rim(&self) -> bool {
        matches!(self.kind, Kind::Fountain | Kind::Planter)
    }

    /// The Wii model supplies both the escalator balustrades and the handrail bars.
    pub fn has_pipe(&self) -> bool {
        !matches!(self.kind, Kind::Handrail | Kind::Escalator | Kind::Curb)
    }

    /// Height of the pipe's centre above the surface it follows, in metres. Parking-lot strips
    /// sit half-sunk in the road, and the rails round the fountains' and the planter's rims sit
    /// half-sunk in the rim's top. Other pipes rest on top of their surface.
    pub fn pipe_center_lift(&self) -> f64 {
        if matches!(self.kind, Kind::Strip | Kind::Fountain | Kind::Planter) { 0.0 } else { PIPE_RADIUS }
    }

    /// Height of the ride path above the surface it follows, in metres.
    pub fn ride_lift(&self) -> f64 {
        if self.has_pipe() { self.pipe_center_lift() + PIPE_RADIUS } else { 0.0 }
    }
}

/// One course model triangle with its material and each corner's albedo texel (column, row).
pub struct Tri {
    pub v: [V3; 3],
    pub material: String,
    pub texel: [[f64; 2]; 3],
}

pub fn triangles(model: &brres::Brres) -> Vec<Tri> {
    let mut out = vec![];
    for m in &model.models {
        for d in &m.draws {
            let mat = &m.materials[d.mat_id as usize];
            let o = &m.objects[d.obj_id as usize];
            let size = mat.textures.iter().find(|t| !t.contains("shadow")).and_then(|t| model.textures.get(t)).map_or([1.0; 2], |t| [t.width as f64, t.height as f64]);
            for t in o.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|k| o.positions[t[k] as usize]);
                let texel = [0, 1, 2].map(|k| o.uvs.get(t[k] as usize).map_or([0.0; 2], |uv| [uv[0] * size[0], uv[1] * size[1]]));
                out.push(Tri { v, material: mat.name.clone(), texel });
            }
        }
    }
    out
}

impl Tri {
    fn row(&self, k: usize) -> f64 {
        self.texel[k][1].rem_euclid(512.0)
    }

    /// Shift the three texel rows together by a multiple of 512 so railing faces whose top row
    /// sits just below 0 (such as -1..127) stay in the railing band instead of wrapping to 511.
    fn railing_rows(&self) -> Option<[f64; 3]> {
        let raw = [0, 1, 2].map(|k| self.texel[k][1]);
        let lo = raw.into_iter().fold(f64::MAX, f64::min);
        let shift = ((lo + 10.0) / 512.0).floor() * 512.0;
        let rows = raw.map(|v| v - shift);
        let rlo = rows.into_iter().fold(f64::MAX, f64::min);
        let rhi = rows.into_iter().fold(f64::MIN, f64::max);
        (rlo >= -5.0 && rhi <= RAILING.1).then_some(rows)
    }

    fn normal(&self) -> V3 {
        unit(cross(sub(self.v[1], self.v[0]), sub(self.v[2], self.v[0])))
    }

    fn centre(&self) -> V3 {
        [0, 1, 2].map(|k| (self.v[0][k] + self.v[1][k] + self.v[2][k]) / 3.0)
    }

    /// Height of the triangle straight above or below (x, z), when that lies inside it in plan.
    fn height_at(&self, x: f64, z: f64) -> Option<f64> {
        let v = &self.v;
        let d = (v[1][0] - v[0][0]) * (v[2][2] - v[0][2]) - (v[2][0] - v[0][0]) * (v[1][2] - v[0][2]);
        if d.abs() < 1e-9 {
            return None;
        }
        let a = ((v[1][0] - x) * (v[2][2] - z) - (v[2][0] - x) * (v[1][2] - z)) / d;
        let b = ((v[2][0] - x) * (v[0][2] - z) - (v[0][0] - x) * (v[2][2] - z)) / d;
        let c = 1.0 - a - b;
        (a >= -1e-6 && b >= -1e-6 && c >= -1e-6).then(|| a * v[0][1] + b * v[1][1] + c * v[2][1])
    }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V3, s: f64) -> V3 {
    a.map(|v| v * s)
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> V3 {
    let l = len(a);
    if l > 0.0 { mul(a, 1.0 / l) } else { a }
}
fn dist(a: V3, b: V3) -> f64 {
    len(sub(a, b))
}
fn plan_dist(a: V3, b: V3) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}
/// Distance in plan from `p` to the segment `a`-`b`.
fn plan_seg_dist(p: V3, a: V3, b: V3) -> f64 {
    let flat = |v: V3| [v[0], 0.0, v[2]];
    seg_dist(flat(p), flat(a), flat(b))
}
/// Length of a polyline in the units of its points.
pub fn length(p: &[V3]) -> f64 {
    p.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Distance from `p` to the segment `a`-`b`.
pub fn seg_dist(p: V3, a: V3, b: V3) -> f64 {
    let ab = sub(b, a);
    let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-12)).clamp(0.0, 1.0);
    dist(p, add(a, mul(ab, t)))
}

/// Chain edges that share ends (within `tol`) into polylines, longest first.
fn chain(edges: &[(V3, V3)], tol: f64) -> Vec<Vec<V3>> {
    let key = |p: V3| [(p[0] / tol).round() as i64, (p[1] / tol).round() as i64, (p[2] / tol).round() as i64];
    let mut seen = std::collections::HashSet::new();
    let edges: Vec<(V3, V3)> = edges.iter().copied().filter(|(a, b)| key(*a) != key(*b) && seen.insert(if key(*a) < key(*b) { (key(*a), key(*b)) } else { (key(*b), key(*a)) })).collect();
    let mut at: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (e, (a, b)) in edges.iter().enumerate() {
        at.entry(key(*a)).or_default().push(e);
        at.entry(key(*b)).or_default().push(e);
    }
    let mut used = vec![false; edges.len()];
    let mut lines = vec![];
    for s in 0..edges.len() {
        if used[s] {
            continue;
        }
        used[s] = true;
        let mut pts = vec![edges[s].0, edges[s].1];
        for forward in [true, false] {
            loop {
                let end = if forward { pts[pts.len() - 1] } else { pts[0] };
                let Some(&e) = at[&key(end)].iter().find(|&&e| !used[e]) else { break };
                used[e] = true;
                let next = if key(edges[e].0) == key(end) { edges[e].1 } else { edges[e].0 };
                if forward { pts.push(next) } else { pts.insert(0, next) }
            }
        }
        lines.push(pts);
    }
    lines.sort_by(|a, b| length(b).total_cmp(&length(a)));
    lines
}

/// Join polylines whose ends lie within `gap` of each other, end to end.
fn join(mut lines: Vec<Vec<V3>>, gap: f64) -> Vec<Vec<V3>> {
    loop {
        let mut best: Option<(usize, usize, bool, bool, f64)> = None;
        for i in 0..lines.len() {
            for j in 0..lines.len() {
                if i == j {
                    continue;
                }
                for (ie, je) in [(true, false), (true, true), (false, false), (false, true)] {
                    let a = if ie { lines[i][lines[i].len() - 1] } else { lines[i][0] };
                    let b = if je { lines[j][lines[j].len() - 1] } else { lines[j][0] };
                    let d = dist(a, b);
                    if d <= gap && best.is_none_or(|x| d < x.4) {
                        best = Some((i, j, ie, je, d));
                    }
                }
            }
        }
        let Some((i, j, ie, je, _)) = best else { return lines };
        let mut b = lines.remove(j);
        let i = if j < i { i - 1 } else { i };
        let a = &mut lines[i];
        if !ie {
            a.reverse();
        }
        if je {
            b.reverse();
        }
        a.extend(b);
    }
}

/// Douglas-Peucker: drop points within `tol` of the line through their neighbours.
fn simplify(p: &[V3], tol: f64) -> Vec<V3> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let (mut worst, mut at) = (0.0, 0);
    for i in 1..p.len() - 1 {
        let d = seg_dist(p[i], p[0], p[p.len() - 1]);
        if d > worst {
            (worst, at) = (d, i);
        }
    }
    if worst <= tol {
        return vec![p[0], p[p.len() - 1]];
    }
    let mut left = simplify(&p[..=at], tol);
    left.pop();
    left.extend(simplify(&p[at..], tol));
    left
}

/// Circle through points in plan, least squares (Kasa): centre and mean radius.
fn fit_circle(points: &[V3]) -> ([f64; 2], f64) {
    let (mut s, mut r) = ([[0.0f64; 3]; 3], [0.0f64; 3]);
    for p in points {
        let v = [2.0 * p[0], 2.0 * p[2], 1.0];
        let w = p[0] * p[0] + p[2] * p[2];
        for i in 0..3 {
            for j in 0..3 {
                s[i][j] += v[i] * v[j];
            }
            r[i] += v[i] * w;
        }
    }
    let det = |m: [[f64; 3]; 3]| m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let d = det(s);
    let solve = |c: usize| {
        let mut m = s;
        for i in 0..3 {
            m[i][c] = r[i];
        }
        det(m) / d
    };
    let centre = [solve(0), solve(1)];
    let radius = points.iter().map(|p| (p[0] - centre[0]).hypot(p[2] - centre[1])).sum::<f64>() / points.len().max(1) as f64;
    (centre, radius)
}

// ---------------------------------------------------------------------------------------------
// Escalators

/// Height of the escalator tread above its GOBJ at local z (+Z runs down to the foot). The Wii
/// belt climbs from y -200 at z 600 to y 1,500 at z -4,500, and `convert` adds two more steps
/// of 130 per 300 to meet the upper floor.
pub fn tread_y(z: f64) -> f64 {
    if z >= 600.0 {
        -200.0
    } else if z >= -4500.0 {
        -200.0 + (600.0 - z) / 3.0
    } else {
        1500.0 + (-4500.0 - z.max(-5100.0)) * 130.0 / 300.0
    }
}

/// An escalator GOBJ's frame.
pub struct Frame {
    pos: V3,
    c: f64,
    s: f64,
    scale: V3,
}

impl Frame {
    pub fn of(row: &kmp::Row) -> Frame {
        let yaw = kmp::vec3(row, "rot")[1].to_radians();
        Frame { pos: kmp::vec3(row, "pos"), c: yaw.cos(), s: yaw.sin(), scale: kmp::vec3(row, "scale") }
    }

    pub fn world(&self, p: V3) -> V3 {
        let [x, y, z] = [p[0] * self.scale[0], p[1] * self.scale[1], p[2] * self.scale[2]];
        [self.pos[0] + self.c * x + self.s * z, self.pos[1] + y, self.pos[2] - self.s * x + self.c * z]
    }

    pub fn local(&self, p: V3) -> V3 {
        let (dx, dz) = (p[0] - self.pos[0], p[2] - self.pos[2]);
        [(self.c * dx - self.s * dz) / self.scale[0], (p[1] - self.pos[1]) / self.scale[1], (self.s * dx + self.c * dz) / self.scale[2]]
    }
}

/// The escalator GOBJs, in KMP order.
pub fn escalator_rows(k: &kmp::Kmp) -> Vec<&kmp::Row> {
    k.rows("GOBJ").iter().filter(|r| ESCALATOR_GOBJS.contains(&(r["id"][0] as u16))).collect()
}

/// Steepest step in a balustrade's top, in Wii units between samples 10 units apart, that still
/// counts as the same top. A taller wall beside a balustrade stands 170 units above it.
const RIDGE_STEP: f64 = 20.0;

/// The flat top of a ridge across the belt at `z`, as its left and right edges in local x: from
/// `x` out to where the top drops away or steps more than `RIDGE_STEP` from `y`, each edge found
/// to within a quarter unit.
fn flat_span(top: &dyn Fn(f64, f64) -> Option<f64>, x: f64, y: f64, z: f64) -> [f64; 2] {
    let on = |x: f64| top(x, z).is_some_and(|t| (t - y).abs() <= RIDGE_STEP);
    [-1.0, 1.0].map(|dir| {
        let mut inside = x;
        while on(inside + dir * 2.0) && (inside - x).abs() < 2000.0 {
            inside += dir * 2.0;
        }
        let mut outside = inside + dir * 2.0;
        while (outside - inside).abs() > 0.25 {
            let m = (inside + outside) / 2.0;
            if on(m) { inside = m } else { outside = m }
        }
        inside
    })
}

/// The top of each balustrade beside an escalator belt: the `line_m` ridges that stand 150 to
/// 800 units above the tread at three stations up the belt, split where the top steps up or
/// down, then followed from mid-slope to where the ridge ends or drops away. At every step the
/// rail moves to the middle of the ridge's flat top, while the top keeps the width it has at
/// mid-slope.
pub fn escalators(tris: &[Tri], k: &kmp::Kmp) -> Vec<Rail> {
    let ridge: Vec<&Tri> = tris.iter().filter(|t| t.material == BALUSTRADE).collect();
    let mut out = vec![];
    for (gi, row) in escalator_rows(k).into_iter().enumerate() {
        let f = Frame::of(row);
        let top = |x: f64, z: f64| -> Option<f64> {
            let w = f.world([x, 0.0, z]);
            let tread = tread_y(z);
            ridge
                .iter()
                .filter_map(|t| t.height_at(w[0], w[2]))
                .map(|y| (y - f.pos[1]) / f.scale[1])
                .filter(|y| *y > tread + 100.0 && *y < tread + 1250.0)
                .max_by(f64::total_cmp)
        };
        let stations = [-1000.0, -2000.0, -3000.0];
        let xs: Vec<f64> = (-300..=300).map(|i| i as f64 * 10.0).collect();
        let tops: Vec<Vec<Option<f64>>> = xs.iter().map(|&x| stations.iter().map(|&z| top(x, z)).collect()).collect();
        let on: Vec<bool> = tops.iter().map(|t| t.iter().zip(stations).all(|(y, z)| y.is_some_and(|y| (150.0..800.0).contains(&(y - tread_y(z)))))).collect();
        let same = |a: usize, b: usize| tops[a].iter().zip(&tops[b]).all(|(p, q)| matches!((p, q), (Some(p), Some(q)) if (p - q).abs() <= RIDGE_STEP));
        // Each run of samples on a ridge, cut where its top steps. A taller wall can stand right
        // beside a balustrade, between the belts of a pair, so of the steps the lowest one, next
        // to the belt, is the balustrade.
        let mut runs = vec![];
        let mut i = 0;
        while i < xs.len() {
            if !on[i] {
                i += 1;
                continue;
            }
            let mut pieces = vec![(i, i + 1)];
            i += 1;
            while i < xs.len() && on[i] {
                if !same(i - 1, i) {
                    pieces.push((i, i));
                }
                pieces.last_mut().unwrap().1 = i + 1;
                i += 1;
            }
            let lowest = pieces.into_iter().filter(|(a, b)| b - a >= 2).min_by(|p, q| tops[p.0][1].unwrap().total_cmp(&tops[q.0][1].unwrap()));
            if let Some((a, b)) = lowest {
                runs.push(xs[(a + b - 1) / 2]);
            }
        }
        let mid = -2000.0;
        for x0 in runs {
            let Some(y0) = top(x0, mid) else { continue };
            let [l, r] = flat_span(&top, x0, y0, mid);
            let (width, xc) = (r - l, (l + r) / 2.0);
            let Some(y0) = top(xc, mid) else { continue };
            // Walk from mid-slope both ways while the ridge continues without a step.
            let step = 25.0;
            let mut pts = vec![[xc, y0, mid]];
            for dir in [1.0, -1.0] {
                let (mut x, mut prev, mut z) = (xc, y0, mid);
                loop {
                    z += dir * step;
                    if !(-6500.0..=1500.0).contains(&z) {
                        break;
                    }
                    let Some(y) = top(x, z).filter(|y| (y - prev).abs() <= 40.0) else { break };
                    let [l, r] = flat_span(&top, x, y, z);
                    if ((r - l) - width).abs() <= 0.25 * width {
                        x = (l + r) / 2.0;
                    }
                    let Some(y) = top(x, z) else { break };
                    prev = y;
                    if dir > 0.0 { pts.push([x, y, z]) } else { pts.insert(0, [x, y, z]) }
                }
            }
            let world: Vec<V3> = simplify(&pts, 1.5).into_iter().map(|p| f.world(p)).collect();
            if length(&world) * SCALE >= MIN_LENGTH {
                out.push(Rail { kind: Kind::Escalator, label: format!("escalator {gi} x {xc:.0}"), points: world, curved: false, riser: vec![] });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Railings

/// How far, in metres, a railing ramps up to a spiral's pipe, how close in plan its end has to
/// be to the spiral wall, and how far below the wall top it has to sit.
const LIFT_RUN: f64 = 20.0;
const LIFT_REACH: f64 = 0.5;
const LIFT_MIN: f64 = 0.3;
/// Spacing of the ramp points a lifted grind rail takes, in metres.
const LIFT_RAIL_STEP: f64 = 2.5;
/// The `sh_fence` rows the spirals' perforated walls sample.
const SPIRAL_ROWS: [f64; 2] = [190.0, 312.0];

/// A railing end that meets a spiral wall's higher end. The railing top ramps up over its last
/// `run` to `end` by `rise`, to the top of the spiral's pipe, where karts ride the spiral.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailingLift {
    pub end: V3,
    /// Unit plan direction from `end` into the railing.
    pub dir: V3,
    pub rise: f64,
    pub run: f64,
    pub reach: f64,
}

impl RailingLift {
    /// How far the railing top at `p` rises: all of `rise` at `end`, easing to none `run` along
    /// the railing, and none off the railing.
    pub fn at(&self, p: V3) -> f64 {
        let d = sub(p, self.end);
        let along = d[0] * self.dir[0] + d[2] * self.dir[2];
        let across = (d[0] * self.dir[2] - d[2] * self.dir[0]).abs();
        if along < -self.reach || along > self.run || across > self.reach || d[1] < -self.reach || d[1] > self.rise + self.reach {
            return 0.0;
        }
        let s = 1.0 - along.max(0.0) / self.run;
        self.rise * s * s * (3.0 - 2.0 * s)
    }

    /// The same lift in another space: `place` moves points, `turn` turns directions and
    /// `scale` sizes lengths.
    pub fn moved(&self, place: impl Fn(V3) -> V3, turn: impl Fn(V3) -> V3, scale: f64) -> Self {
        Self { end: place(self.end), dir: turn(self.dir), rise: self.rise * scale, run: self.run * scale, reach: self.reach * scale }
    }
}

/// Where a lifted polyline samples `points`, as (segment, fraction) pairs: each segment's start,
/// a point every `step` or less across each ramp, and the last point.
pub fn lift_samples(points: &[V3], lifts: &[RailingLift], step: f64) -> Vec<(usize, f64)> {
    let mut out = vec![];
    for (i, w) in points.windows(2).enumerate() {
        let mut ts = vec![0.0];
        let len = dist(w[0], w[1]);
        for l in lifts {
            let along = |p: V3| (p[0] - l.end[0]) * l.dir[0] + (p[2] - l.end[2]) * l.dir[2];
            let (a0, a1) = (along(w[0]), along(w[1]));
            if (a1 - a0).abs() < 1e-9 {
                continue;
            }
            let (t0, t1) = ((-a0 / (a1 - a0)).clamp(0.0, 1.0), ((l.run - a0) / (a1 - a0)).clamp(0.0, 1.0));
            let (lo, hi) = (t0.min(t1), t0.max(t1));
            let mid = add(w[0], mul(sub(w[1], w[0]), 0.5 * (lo + hi)));
            if hi - lo < 1e-9 || l.at(mid) <= 0.0 {
                continue;
            }
            let n = ((hi - lo) * len / step).ceil().max(1.0) as usize;
            ts.extend((0..=n).map(|k| lo + (hi - lo) * k as f64 / n as f64));
        }
        ts.retain(|t| *t < 1.0 - 1e-9);
        ts.sort_by(f64::total_cmp);
        ts.dedup_by(|a, b| (*a - *b) * len < 1e-6);
        out.extend(ts.into_iter().map(|t| (i, t)));
    }
    if points.len() >= 2 {
        out.push((points.len() - 2, 1.0));
    }
    out
}

/// `points` with every ramp's points added and raised by the lifts.
pub fn lifted(points: &[V3], lifts: &[RailingLift], step: f64) -> Vec<V3> {
    lift_samples(points, lifts, step)
        .into_iter()
        .map(|(i, t)| {
            let p = add(points[i], mul(sub(points[i + 1], points[i]), t));
            [p[0], p[1] + lifts.iter().map(|l| l.at(p)).sum::<f64>(), p[2]]
        })
        .collect()
}

/// The ends of railings that meet a spiral wall's higher end, in Wii units. Each ramps up its
/// last `LIFT_RUN` metres, or its first segment if that is shorter, to the top of the spiral's
/// pipe, so the railing's bar and grind rail meet the spiral's rail.
pub fn railing_lifts(tris: &[Tri]) -> Vec<RailingLift> {
    lifts_for(&railing_tops(tris), tris)
}

fn lifts_for(tops: &[Vec<V3>], tris: &[Tri]) -> Vec<RailingLift> {
    let walls: Vec<V3> = tris.iter().filter(|t| t.material == SPIRAL_WALL.0 && (0..3).all(|k| (SPIRAL_ROWS[0]..=SPIRAL_ROWS[1]).contains(&t.row(k)))).flat_map(|t| t.v).collect();
    let reach = LIFT_REACH / SCALE;
    let mut out = vec![];
    for top in tops {
        let n = top.len();
        if n < 2 || dist(top[0], top[n - 1]) < 2.0 {
            continue;
        }
        for (end, next) in [(top[0], top[1]), (top[n - 1], top[n - 2])] {
            let Some(wall) = walls.iter().filter(|w| plan_dist(**w, end) <= reach).map(|w| w[1]).max_by(f64::total_cmp) else { continue };
            if wall - end[1] < LIFT_MIN / SCALE {
                continue;
            }
            let rise = wall + 2.0 * PIPE_RADIUS / SCALE - end[1];
            let run = (LIFT_RUN / SCALE).min(plan_dist(end, next));
            out.push(RailingLift { end, dir: unit([next[0] - end[0], 0.0, next[2] - end[2]]), rise, run, reach });
        }
    }
    out
}

/// Each railing's grind rail along the top of its bar, with the ramps up to the spirals.
pub fn handrails(tris: &[Tri]) -> Vec<Rail> {
    let tops = railing_tops(tris);
    let lifts = lifts_for(&tops, tris);
    tops.into_iter()
        .enumerate()
        .map(|(i, top)| Rail { kind: Kind::Handrail, label: format!("railing {i}"), points: lifted(&chamfered(&top, SCALE), &lifts, LIFT_RAIL_STEP / SCALE), curved: false, riser: vec![] })
        .collect()
}

/// The top edge of every railing quad, chained along the railings: the edge whose corners
/// sample the albedo's top row, above the face's third corner.
fn railing_tops(tris: &[Tri]) -> Vec<Vec<V3>> {
    let mut edges = vec![];
    for t in tris.iter().filter(|t| t.material == RAILING.0) {
        let Some(rows) = t.railing_rows() else { continue };
        let lo = rows.into_iter().fold(f64::MAX, f64::min);
        if lo > 6.0 {
            continue;
        }
        for k in 0..3 {
            let (i, j, o) = (k, (k + 1) % 3, (k + 2) % 3);
            if rows[i] < lo + 2.0 && rows[j] < lo + 2.0 && t.v[i][1] > t.v[o][1] && t.v[j][1] > t.v[o][1] {
                edges.push((t.v[i], t.v[j]));
            }
        }
    }
    chain(&edges, 2.0).into_iter().filter(|l| length(l) * SCALE >= MIN_LENGTH).collect()
}

// ---------------------------------------------------------------------------------------------
// Chamfers

/// Plan corners of at least this many degrees are cut (`chamfered`).
const CHAMFER_FROM: f64 = 30.0;
/// The most a chamfered rail turns at one point, in degrees: a 90 degree corner takes one 45
/// degree cut, and a sharper one more.
pub const CHAMFER_TURN: f64 = 45.0;
/// How far a cut runs along each leg of a corner, in metres, at most. Coconut Mall's display
/// cases stand 3.04 m back from the boardwalk railing that turns into them, and its sharp
/// corners between two long legs take the same cut. The shortest leg two such corners share
/// is 8.27 m, so 3 m leaves a straight between their cuts.
const CHAMFER_LEG: f64 = 3.0;
/// How far past `CHAMFER_TURN` a turn may go, in degrees, before it takes another cut. A square
/// corner in the course model may turn 90.01 degrees.
const SLACK: f64 = 0.5;
/// A rail whose ends lie closer than this, in metres, is a loop.
const LOOP_GAP: f64 = 0.05;
/// Points closer than this, in metres, merge before the cut. The curbs' edges jog back and
/// forth by 0.22 m, which reads as a 180 degree corner.
const JOG: f64 = 0.5;

/// How far the plan direction turns at `b`, from `a` to `c`, in degrees. A vertical segment has
/// no plan direction and turns nothing.
fn plan_turn(a: V3, b: V3, c: V3) -> f64 {
    let (u, v) = (plan(sub(b, a)), plan(sub(c, b)));
    if len(u) < 1e-9 || len(v) < 1e-9 {
        return 0.0;
    }
    dot(unit(u), unit(v)).clamp(-1.0, 1.0).acos().to_degrees()
}

/// `points` with each run of points closer than `jog` to the one before merged into one. The
/// first and last points stay where they are. A run between them keeps the point it shares with
/// the longer of the two segments either side, so the long straights stay where they were.
fn merge_jogs(points: &[V3], jog: f64) -> Vec<V3> {
    let n = points.len();
    let mut runs: Vec<(usize, usize)> = vec![];
    for i in 0..n {
        match runs.last_mut() {
            Some(r) if dist(points[r.1], points[i]) < jog => r.1 = i,
            _ => runs.push((i, i)),
        }
    }
    let mut out = vec![];
    for (a, b) in runs {
        if a == 0 {
            out.push(points[0]);
        }
        if b == n - 1 {
            if n > 1 {
                out.push(points[n - 1]);
            }
        } else if a > 0 {
            out.push(if dist(points[a - 1], points[a]) >= dist(points[b], points[b + 1]) { points[a] } else { points[b] });
        }
    }
    out
}

/// `points`, in units of `metres` metres, with every plan corner of `CHAMFER_FROM` degrees or
/// more cut into equal turns of at most `CHAMFER_TURN`, once jogs under `JOG` have merged. Each
/// cut runs the same distance `d` in plan back along the rail and on along it, past any gentler
/// bends. That is `CHAMFER_LEG`, or less where it would take more than half the way to the next
/// cut, or more than all the way to an end. An end leg shorter than twice `CHAMFER_LEG`, such as
/// a railing's return into a wall, goes whole: the cut then ends where the rail did, on the
/// wall's face, and the cut's other end lies as far back along the long leg as the wall stands
/// from it. Heights follow the rail, and between a cut's ends they change evenly. The first and
/// last points stay where they are, but a loop's, which move halfway along its longest side so
/// that every corner takes its cut.
pub fn chamfered(points: &[V3], metres: f64) -> Vec<V3> {
    let n = points.len();
    if n < 4 || dist(points[0], points[n - 1]) >= LOOP_GAP / metres {
        return cut_corners(points, metres, true);
    }
    // A loop starts again halfway along its longest side, where it has no corner, and has no ends.
    let ring = &points[..n - 1];
    let m = ring.len();
    let side = |i: usize| dist(ring[i], ring[(i + 1) % m]);
    let i = (0..m).max_by(|a, b| side(*a).total_cmp(&side(*b))).unwrap();
    let mid = mul(add(ring[i], ring[(i + 1) % m]), 0.5);
    let open: Vec<V3> = [mid].into_iter().chain((1..=m).map(|k| ring[(i + k) % m])).chain([mid]).collect();
    cut_corners(&open, metres, false)
}

/// `chamfered` for a polyline that runs from one end to the other, or round a loop from a point
/// on a side to the same point when not `ends`.
fn cut_corners(points: &[V3], metres: f64, ends: bool) -> Vec<V3> {
    let p = merge_jogs(points, JOG / metres);
    let n = p.len();
    if n < 3 {
        return p;
    }
    let mut s = vec![0.0; n];
    for i in 1..n {
        s[i] = s[i - 1] + plan_dist(p[i - 1], p[i]);
    }
    // The point `x` along the rail in plan, and the direction of the segment it lies on: the one
    // it leaves by when `leaving`, else the one it arrives by.
    let at = |x: f64, leaving: bool| -> (V3, V3) {
        let j = (1..n).find(|&j| if leaving { s[j] > x } else { s[j] >= x }).unwrap_or(n - 1);
        let l = s[j] - s[j - 1];
        let t = if l < 1e-12 { 1.0 } else { ((x - s[j - 1]) / l).clamp(0.0, 1.0) };
        (add(p[j - 1], mul(sub(p[j], p[j - 1]), t)), unit(plan(sub(p[j], p[j - 1]))))
    };
    let corners: Vec<usize> = (1..n - 1).filter(|&i| plan_turn(p[i - 1], p[i], p[i + 1]) >= CHAMFER_FROM).collect();
    let short = 2.0 * CHAMFER_LEG / metres;
    let mut out = vec![p[0]];
    let push = |out: &mut Vec<V3>, q: V3| {
        if dist(q, *out.last().unwrap()) > 1e-9 {
            out.push(q);
        }
    };
    let mut next = 1;
    for (c, &i) in corners.iter().enumerate() {
        let lo = if c > 0 { s[corners[c - 1]] } else { 0.0 };
        let hi = corners.get(c + 1).map_or(s[n - 1], |&j| s[j]);
        let (into, from) = (s[i] - lo, hi - s[i]);
        // Room each way: half the way to the next cut, or all the way to an end.
        let room_in = if c > 0 { into / 2.0 } else { into };
        let room_out = if c + 1 < corners.len() { from / 2.0 } else { from };
        let end_in = (ends && c == 0 && into < short).then_some(into);
        let end_out = (ends && c + 1 == corners.len() && from < short).then_some(from);
        let d = match (end_in, end_out) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a.min(room_out),
            (None, Some(b)) => b.min(room_in),
            (None, None) => (CHAMFER_LEG / metres).min(room_in).min(room_out),
        };
        let ((a, u), (b, v)) = (at(s[i] - d, false), at(s[i] + d, true));
        let theta = dot(u, v).clamp(-1.0, 1.0).acos();
        if d < 1e-9 || theta.to_degrees() > 179.0 {
            continue;
        }
        while next < n && s[next] < s[i] - d {
            push(&mut out, p[next]);
            next += 1;
        }
        let k = (((theta.to_degrees() - SLACK) / CHAMFER_TURN).ceil() as usize).max(2) - 1;
        let phi = theta / (k + 1) as f64;
        // Turn the way `u` turns into `v`.
        let sign = if u[2] * v[0] - u[0] * v[2] > 0.0 { -1.0 } else { 1.0 };
        let rot = |a: f64| {
            let (c, s) = ((sign * a).cos(), (sign * a).sin());
            [u[0] * c - u[2] * s, 0.0, u[0] * s + u[2] * c]
        };
        let steps: Vec<V3> = (1..=k).map(|j| rot(j as f64 * phi)).collect();
        let step = plan_dist(a, b) / len(steps.iter().fold([0.0; 3], |s, &x| add(s, x))).max(1e-12);
        let mut ring = vec![a];
        for s in &steps[..k - 1] {
            let q = add(*ring.last().unwrap(), mul(*s, step));
            ring.push(q);
        }
        ring.push(b);
        for (j, q) in ring.iter_mut().enumerate() {
            q[1] = a[1] + (b[1] - a[1]) * j as f64 / k as f64;
        }
        for q in ring {
            push(&mut out, q);
        }
        while next < n && s[next] <= s[i] + d {
            next += 1;
        }
    }
    for &q in &p[next..] {
        push(&mut out, q);
    }
    out
}

/// Whether a straight rail ends at `b` and the next one starts there: where it bends more than
/// `CORNER_DEG` and either its slope changes by that much, as where a strip's pipe dives under
/// the road, or it turns in plan by more than `CHAMFER_TURN`. Rails turn no more than that once
/// their corners are chamfered (`chamfered`), so they ride round them. A pipe that dives near
/// straight down turns every way in plan, so the bend alone tells whether it turns.
fn splits_at(a: V3, b: V3, c: V3) -> bool {
    let pitch = |d: V3| d[1].atan2(d[0].hypot(d[2])).to_degrees();
    let bend = dot(unit(sub(b, a)), unit(sub(c, b))).clamp(-1.0, 1.0).acos().to_degrees();
    bend > CORNER_DEG && ((pitch(sub(b, a)) - pitch(sub(c, b))).abs() > CORNER_DEG || plan_turn(a, b, c) > CHAMFER_TURN + SLACK)
}

// ---------------------------------------------------------------------------------------------
// Spirals

/// One spiral ramp: its axis in plan and the top edges of its walls on
/// the side karts drive on.
#[derive(Clone, Debug)]
pub struct Spiral {
    pub axis: [f64; 2],
    pub inner: Vec<V3>,
    /// The top of the outer wall, the halfpipe's lip, from its high end down.
    pub outer: Vec<V3>,
    /// The outer wall's top past its highest point on the side `outer` leaves out, from that point
    /// to its end: on the outdoor spiral, the edge that steps down beyond the halfpipe's top. Empty
    /// where the top starts at its highest point.
    pub tail: Vec<V3>,
    /// The top of the tall wall behind the outer one, where the longest top edge outside the
    /// ramp isn't the outer wall's: the beams over the spirals rest on it.
    pub tall: Vec<V3>,
    /// The enemy route along the ramp, in race order, and its radius around `axis`.
    pub route: Vec<V3>,
    pub route_r: f64,
}

/// Runs of the enemy route that climb or drop at least 1,000 units while turning at least 120°
/// one way, step by step, with no step longer than 6,000 units.
pub fn spiral_routes(k: &kmp::Kmp) -> Vec<Vec<V3>> {
    let e: Vec<V3> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
    let heading = |a: V3, b: V3| (b[2] - a[2]).atan2(b[0] - a[0]);
    let turn = |a: f64, b: f64| {
        let mut d = b - a;
        while d > std::f64::consts::PI {
            d -= std::f64::consts::TAU;
        }
        while d < -std::f64::consts::PI {
            d += std::f64::consts::TAU;
        }
        d
    };
    let mut found: Vec<(usize, usize, f64)> = vec![];
    for i in 0..e.len().saturating_sub(2) {
        let up = e[i + 1][1] > e[i][1];
        let mut j = i;
        while j + 1 < e.len() && plan_dist(e[j], e[j + 1]) < 6000.0 && (e[j + 1][1] - e[j][1]).abs() > 20.0 && (e[j + 1][1] > e[j][1]) == up {
            j += 1;
        }
        if j < i + 2 || (e[j][1] - e[i][1]).abs() < 1000.0 {
            continue;
        }
        let total: f64 = (i..j - 1).map(|a| turn(heading(e[a], e[a + 1]), heading(e[a + 1], e[a + 2]))).sum();
        if total.abs().to_degrees() >= 120.0 {
            found.push((i, j, total.abs()));
        }
    }
    found.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut kept: Vec<(usize, usize, f64)> = vec![];
    for f in found {
        if kept.iter().all(|k| f.1 < k.0 || f.0 > k.1) {
            kept.push(f);
        }
    }
    kept.sort_by_key(|k| k.0);
    kept.into_iter().map(|(i, j, _)| e[i..=j].to_vec()).collect()
}

/// The route's height under `p`, from the route segment closest to it in plan.
fn route_y(route: &[V3], p: V3) -> f64 {
    route
        .windows(2)
        .map(|w| {
            let (t, d) = plan_closest(p, w[0], w[1]);
            (d, w[0][1] + t * (w[1][1] - w[0][1]))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(p[1], |(_, y)| y)
}

/// The top edge of a spiral wall: `inner` picks the walls that face away from the axis inside
/// the route, otherwise those that face the axis outside it. Of the wall faces, the edges
/// whose corners have no wall corner up the wall from them (`WALL_LEAN`), chained and joined
/// across seams under 30 units. Of
/// the chains at least half as long as the longest, the one lowest over the route: outside each
/// spiral a tall wall stands behind the perforated wall at the ramp's
/// edge, and its top is the longer chain. Also the longest chain, where it isn't that one.
fn wall_top(tris: &[Tri], axis: [f64; 2], route: &[V3], route_r: f64, ys: [f64; 2], inner: bool) -> (Vec<V3>, Vec<V3>) {
    let faces: Vec<&Tri> = tris
        .iter()
        .filter(|t| t.material == SPIRAL_WALL.0 && (0..3).all(|k| t.row(k) >= SPIRAL_WALL.1))
        .filter(|t| {
            let (n, c) = (t.normal(), t.centre());
            let r = (c[0] - axis[0]).hypot(c[2] - axis[1]);
            let nr = (n[0] * (c[0] - axis[0]) + n[2] * (c[2] - axis[1])) / r.max(1e-9);
            let (y_lo, y_hi) = if inner { (ys[0] - 400.0, ys[1] + 800.0) } else { (ys[0] - 400.0, ys[1] + 2500.0) };
            c[1] >= y_lo && c[1] <= y_hi && if inner { n[1].abs() < 0.2 && nr > 0.7 && r < route_r } else { n[1].abs() < 0.5 && nr < -0.7 && r > route_r * 0.9 && r < route_r * 2.5 }
        })
        .collect();
    let corners: Vec<V3> = faces.iter().flat_map(|t| t.v).collect();
    let polar = |p: V3| ((p[2] - axis[1]).atan2(p[0] - axis[0]), (p[0] - axis[0]).hypot(p[2] - axis[1]));
    // The outer walls curve back as they rise, so the corners up the wall from a seam on its face
    // lie metres out from it in plan, at the same angle around the axis.
    let is_top = |p: V3| {
        let (a, r) = polar(p);
        !corners.iter().any(|q| {
            let (b, s) = polar(*q);
            let turn = (b - a + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
            q[1] > p[1] + 8.0 && turn.abs() * r < 8.0 && (s - r).abs() <= WALL_LEAN * (q[1] - p[1])
        })
    };
    let mut edges = vec![];
    for t in &faces {
        for k in 0..3 {
            let (a, b) = (t.v[k], t.v[(k + 1) % 3]);
            if plan_dist(a, b) > 10.0 && is_top(a) && is_top(b) {
                edges.push((a, b));
            }
        }
    }
    let chains = join(chain(&edges, 2.0), 30.0);
    let longest = chains.iter().map(|c| length(c)).fold(0.0, f64::max);
    let over = |c: &Vec<V3>| c.iter().map(|&p| p[1] - route_y(route, p)).sum::<f64>() / c.len() as f64;
    let low = chains.iter().filter(|c| length(c) >= 0.5 * longest).min_by(|a, b| over(a).total_cmp(&over(b))).cloned().unwrap_or_default();
    let tall = chains.into_iter().next().filter(|c| *c != low).unwrap_or_default();
    (low, tall)
}

/// How far a spiral wall leans across per unit of rise at most, in plan: its faces stand within
/// 30 degrees of upright.
const WALL_LEAN: f64 = 0.58;

/// Each spiral ramp on the route, with its axis fitted to its inner wall.
pub fn spirals(tris: &[Tri], k: &kmp::Kmp) -> Vec<Spiral> {
    let mut out = vec![];
    for route in spiral_routes(k) {
        let (mut axis, route_r) = fit_circle(&route);
        let ys = [route.iter().map(|p| p[1]).fold(f64::MAX, f64::min), route.iter().map(|p| p[1]).fold(f64::MIN, f64::max)];
        let mut inner = vec![];
        for _ in 0..3 {
            inner = wall_top(tris, axis, &route, route_r, ys, true).0;
            if inner.len() < 3 {
                break;
            }
            axis = fit_circle(&inner).0;
        }
        let (mut outer, mut tall) = wall_top(tris, axis, &route, route_r, ys, false);
        if outer.len() > 1 && outer[0][1] < outer[outer.len() - 1][1] {
            outer.reverse();
        }
        let whole = outer.clone();
        // Each runs from its high end down, over the longest stretch that never climbs (the outer
        // wall by no more than `WALL_RISE`), which leaves out a step where the wall rises at
        // either end.
        for (w, rise) in [(&mut inner, 1.0), (&mut outer, WALL_RISE / SCALE), (&mut tall, 1.0)] {
            if w.len() > 1 && w[0][1] < w[w.len() - 1][1] {
                w.reverse();
            }
            *w = descending(w, rise);
        }
        // Faces beside spiral walls in `shop2_m` are flower cutouts, which the `model` step drops.
        let faces: Vec<&Tri> = tris.iter().filter(|t| standing(t) && t.material != "shop2_m").collect();
        let joins: Vec<V3> = railing_lifts(tris).iter().map(|l| l.end).collect();
        inner = clear_ends(inner, &faces, &joins);
        let tail = clear_ends(wall_tail(&whole, &outer), &faces, &joins);
        out.push(Spiral { axis, inner, outer, tail, tall, route, route_r });
    }
    out
}

/// The part of the outer wall's top `whole` past its highest point, on the side the lip `lip`
/// (a stretch of `whole` that runs on from its high end) leaves out: from that point to the end
/// of `whole`.
fn wall_tail(whole: &[V3], lip: &[V3]) -> Vec<V3> {
    let Some(start) = lip.first().and_then(|s| whole.iter().position(|p| p == s)) else { return vec![] };
    let Some(peak) = (0..whole.len()).max_by(|&a, &b| whole[a][1].total_cmp(&whole[b][1])) else { return vec![] };
    if start == 0 || peak < start {
        return vec![];
    }
    whole[..=peak].iter().rev().copied().collect()
}

impl Spiral {
    /// Whether the race drives down this spiral, so it leaves the ramp at the foot.
    pub fn leaves_at_foot(&self) -> bool {
        self.route.len() > 1 && self.route[0][1] > self.route[self.route.len() - 1][1]
    }

    /// The point on the lip (`outer`) at the bearing of `p` around the axis, when the lip reaches
    /// round that far.
    fn lip_at(&self, p: V3) -> Option<V3> {
        let bearing = |q: V3| (q[2] - self.axis[1]).atan2(q[0] - self.axis[0]);
        let wrap = |a: f64| (a + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        let b = bearing(p);
        self.outer.windows(2).find_map(|w| {
            let (a0, span) = (bearing(w[0]), wrap(bearing(w[1]) - bearing(w[0])));
            let t = wrap(b - a0) / span;
            (span.abs() > 1e-9 && (0.0..=1.0).contains(&t)).then(|| add(w[0], mul(sub(w[1], w[0]), t)))
        })
    }

    /// Whether `p` lies on the halfpipe: the outer wall's face, from the road beside it up to the lip
    /// (`HALFPIPE_REACH` past it), within the lip's turn round the axis.
    pub fn on_halfpipe(&self, p: V3) -> bool {
        let Some(lip) = self.lip_at(p) else { return false };
        let r = |q: V3| (q[0] - self.axis[0]).hypot(q[2] - self.axis[1]);
        let reach = HALFPIPE_REACH / SCALE;
        r(p) >= self.route_r && r(p) <= r(lip) + reach && p[1] <= lip[1] + reach && p[1] >= route_y(&self.route, p) - reach
    }

    /// The pickups over the halfpipe, every `PICKUP_STEP` along the lip in race order, starting
    /// with an item box and then a short line of coins, by turns: `PICKUP_ARC` over the lip and
    /// `PICKUP_IN` in from it towards the axis, where a kart that rides up the wall flies. Each coin
    /// line runs along the lip, its coins `COIN_GAP` apart.
    pub fn pickups(&self) -> Vec<(Pickup, Vec<V3>)> {
        let mut chain = self.outer.clone();
        if !self.leaves_at_foot() {
            chain.reverse();
        }
        let total = length(&chain);
        if chain.len() < 2 || total * SCALE < 2.0 * PICKUP_STEP {
            return vec![];
        }
        let over = |s: f64| {
            let (lip, next) = point_along(&chain, s);
            let d = sub(chain[next.min(chain.len() - 1)], chain[next - 1]);
            let inward = unit([self.axis[0] - lip[0], 0.0, self.axis[1] - lip[2]]);
            (add(lip, add(mul(inward, PICKUP_IN / SCALE), [0.0, PICKUP_ARC / SCALE, 0.0])), unit([d[0], 0.0, d[2]]))
        };
        let n = ((total * SCALE - PICKUP_STEP) / PICKUP_STEP).floor() as usize;
        (1..=n)
            .map(|i| {
                let (at, along) = over(i as f64 * PICKUP_STEP / SCALE);
                if i % 2 == 1 {
                    (Pickup::ItemBox, vec![at])
                } else {
                    (Pickup::Coins, (0..COINS).map(|c| add(at, mul(along, (c as f64 - (COINS - 1) as f64 / 2.0) * COIN_GAP / SCALE))).collect())
                }
            })
            .collect()
    }
}

/// How far past the lip, out and up, and below the road, in metres, the halfpipe reaches.
const HALFPIPE_REACH: f64 = 0.5;

/// What hangs over a halfpipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pickup {
    ItemBox,
    Coins,
}

impl Pickup {
    /// The shipped actor each one places.
    pub fn actor(self) -> &'static str {
        match self {
            Pickup::ItemBox => "CmnObj_ItemBox000_A_00",
            Pickup::Coins => "CmnObj_Coin000_A_00",
        }
    }
}

/// Spacing of the pickups along a halfpipe's lip, in metres.
pub const PICKUP_STEP: f64 = 25.0;
/// How high over the lip, and how far in from it, in metres, the pickups hang: in the arc of a
/// kart's jump off the halfpipe.
pub const PICKUP_ARC: f64 = 4.0;
pub const PICKUP_IN: f64 = 1.0;
/// How many coins a line has, and how far apart they are, in metres.
const COINS: usize = 3;
const COIN_GAP: f64 = 2.0;

/// How high the coin actor stands over the floor or ride path it marks, in metres: the shipped
/// coin's `BancTransOffset`, which a placement written straight to `Translate` doesn't get.
pub const COIN_LIFT: f64 = 1.2;
/// The most coins the course carries, halfpipe lines and route lines together. Shipped race
/// files carry 12 to 79, all but a few under 50; Donkey Kong carries 64.
pub const MAX_COURSE_COINS: usize = 64;
/// How long, in metres, a side path must run to get a coin line, and how near the racing line in
/// plan and in height a path runs as one of its lanes rather than a way of its own.
const SIDE_PATH_MIN: f64 = 20.0;
const LANE_GAP: f64 = 4.0;
const LANE_RISE: f64 = 3.0;
/// How near a wall or other upright face a coin may hang, in metres.
const COIN_ROOM: f64 = 0.6;

/// One line of coins off the racing line, with what it rewards.
#[derive(Clone, Debug)]
pub struct CoinLine {
    pub label: String,
    /// The coins in world space, each at its actor's position.
    pub coins: Vec<V3>,
}

/// The coin lines that pull karts off the racing line, with `halfpipe` coins already placed:
/// first a line on the middle of each escalator's, fountain loop's, inner spiral's and grassy
/// ledge's ride line (one escalator rail each), `COIN_LIFT` over the ride path; then one in the
/// middle of each side path the enemy route takes, longest first, `COIN_LIFT` over its floor.
/// A side path is an enemy route group off the shortest lap (`racing_line`) that runs
/// `SIDE_PATH_MIN` or more and isn't one of the racing line's lanes. Its line takes the first
/// spot along it, from the middle out, where every coin hangs over solid floor that is track
/// (`off_track`) with nothing upright within `COIN_ROOM`. Lines stop at `MAX_COURSE_COINS`.
pub fn route_coins(k: &kmp::Kmp, kcl_tris: &[kcl::Triangle], rails: &[Rail], place: &Place, halfpipe: usize) -> Vec<CoinLine> {
    let mut out: Vec<CoinLine> = vec![];
    let mut escalators: Vec<&str> = vec![];
    for r in rails {
        if !matches!(r.kind, Kind::Escalator | Kind::Fountain | Kind::SpiralInner | Kind::Ledge) {
            continue;
        }
        if r.kind == Kind::Escalator {
            let name = r.label.split(" x ").next().unwrap_or(&r.label);
            if escalators.contains(&name) {
                continue;
            }
            escalators.push(name);
        }
        let lines = ride_lines(std::slice::from_ref(r), place);
        let Some(ride) = lines.iter().max_by_key(|l| l.len()).filter(|l| l.len() > 2 * COINS) else { continue };
        // Along the ride path itself, so the line follows a curved rail.
        let path: Vec<V3> = ride.iter().map(|&(p, _)| p).collect();
        let half = length(&path) / 2.0;
        let coins = (0..COINS).map(|c| add(point_along(&path, half + (c as f64 - (COINS - 1) as f64 / 2.0) * COIN_GAP).0, [0.0, COIN_LIFT, 0.0])).collect();
        out.push(CoinLine { label: r.label.clone(), coins });
    }

    let off = off_track(k, kcl_tris);
    let lift = COIN_LIFT / SCALE;
    let upright: Vec<&kcl::Triangle> = kcl_tris.iter().filter(|t| kcl::classify(t.flag).is_some() && up_share(&t.v) < 0.7).collect();
    let spot = |at: V3, along: V3| -> Option<Vec<V3>> {
        let coins: Vec<V3> = (0..COINS).map(|c| add(at, mul(along, (c as f64 - (COINS - 1) as f64 / 2.0) * COIN_GAP / SCALE))).collect();
        coins
            .iter()
            .map(|&p| {
                let y = kcl::floor_at(kcl_tris, p[0], p[2], p[1], LANE_RISE / SCALE)?;
                let (floor, coin) = ([p[0], y, p[2]], [p[0], y + lift, p[2]]);
                (!off(floor) && !upright.iter().any(|t| point_tri_dist(coin, &t.v) * SCALE < COIN_ROOM)).then_some(coin)
            })
            .collect()
    };
    let pts: Vec<V3> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
    let groups = k.rows("ENPH");
    let poly = |g: usize| -> Vec<V3> {
        let (s, n) = (groups[g]["start"][0] as usize, groups[g]["length"][0] as usize);
        pts[s..(s + n).min(pts.len())].to_vec()
    };
    let main = racing_line(k);
    let main_pts: Vec<V3> = main.iter().flat_map(|&g| poly(g)).collect();
    let near_main = |p: V3| main_pts.windows(2).any(|w| {
        let (t, d) = plan_closest(p, w[0], w[1]);
        d * SCALE <= LANE_GAP && (p[1] - (w[0][1] + t * (w[1][1] - w[0][1]))).abs() * SCALE <= LANE_RISE
    });
    let mut sides: Vec<(f64, usize)> = (0..groups.len())
        .filter(|g| !main.contains(g))
        .map(|g| (length(&poly(g)) * SCALE, g))
        .filter(|&(len, g)| len >= SIDE_PATH_MIN && !poly(g).iter().all(|&p| near_main(p)))
        .collect();
    sides.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (len, g) in sides {
        let p = poly(g);
        let found = [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8].iter().find_map(|f| {
            let (at, next) = point_along(&p, f * len / SCALE);
            let along = unit([p[next.min(p.len() - 1)][0] - p[next - 1][0], 0.0, p[next.min(p.len() - 1)][2] - p[next - 1][2]]);
            spot(at, along)
        });
        if let Some(coins) = found {
            out.push(CoinLine { label: format!("enemy route group {g}"), coins: coins.into_iter().map(|c| place.world(c)).collect() });
        }
    }
    let room = MAX_COURSE_COINS.saturating_sub(halfpipe) / COINS;
    out.truncate(room);
    out
}

/// The enemy route groups of the shortest lap, from group 0 round to it again: the racing line.
pub fn racing_line(k: &kmp::Kmp) -> Vec<usize> {
    let pts: Vec<V3> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
    let groups = k.rows("ENPH");
    let next = |g: usize| -> Vec<usize> { groups[g]["next"].iter().map(|&x| x as usize).filter(|&x| x < groups.len()).collect() };
    let first = |g: usize| pts[groups[g]["start"][0] as usize];
    let last = |g: usize| pts[(groups[g]["start"][0] + groups[g]["length"][0]) as usize - 1];
    let cost = |g: usize, h: usize| {
        let (s, n) = (groups[g]["start"][0] as usize, groups[g]["length"][0] as usize);
        length(&pts[s..s + n]) + dist(last(g), first(h))
    };
    // Dijkstra from the start of group 0 to the start of group 0 round the lap.
    let mut best = vec![f64::MAX; groups.len() + 1];
    let mut from = vec![usize::MAX; groups.len() + 1];
    let mut done = vec![false; groups.len() + 1];
    best[0] = 0.0;
    loop {
        let Some(g) = (0..groups.len()).filter(|&g| !done[g] && best[g] < f64::MAX).min_by(|&a, &b| best[a].total_cmp(&best[b])) else { break };
        done[g] = true;
        for h in next(g) {
            let (slot, c) = (if h == 0 { groups.len() } else { h }, best[g] + cost(g, h));
            if c < best[slot] {
                best[slot] = c;
                from[slot] = g;
            }
        }
    }
    let mut line = vec![];
    let mut at = groups.len();
    while from[at] != usize::MAX {
        at = from[at];
        line.push(at);
        if at == 0 {
            break;
        }
    }
    line.reverse();
    line
}

/// The share of a face's normal that points up or down.
fn up_share(v: &[V3; 3]) -> f64 {
    let n = cross(sub(v[1], v[0]), sub(v[2], v[0]));
    n[1].abs() / dot(n, n).sqrt().max(1e-12)
}

/// How far point `p` lies from triangle `v`.
pub fn point_tri_dist(p: V3, v: &[V3; 3]) -> f64 {
    let [a, b, c] = *v;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    let closest = if d1 <= 0.0 && d2 <= 0.0 {
        a
    } else {
        let bp = sub(p, b);
        let (d3, d4) = (dot(ab, bp), dot(ac, bp));
        let cp = sub(p, c);
        let (d5, d6) = (dot(ab, cp), dot(ac, cp));
        let (vc, vb, va) = (d1 * d4 - d3 * d2, d5 * d2 - d1 * d6, d3 * d6 - d5 * d4);
        if d3 >= 0.0 && d4 <= d3 {
            b
        } else if d6 >= 0.0 && d5 <= d6 {
            c
        } else if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            add(a, mul(ab, d1 / (d1 - d3)))
        } else if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            add(a, mul(ac, d2 / (d2 - d6)))
        } else if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
            add(b, mul(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))))
        } else {
            let den = 1.0 / (va + vb + vc);
            add(a, add(mul(ab, vb * den), mul(ac, vc * den)))
        }
    };
    dist(p, closest)
}

/// The rim of the grass planter inside a spiral's loop, at its foot: the flat `line_m` ring
/// around the lowest grass there, as a loop along the middle of the ring's top, open by 1 m.
/// The grass must lie inside the inner wall's circle and below its lowest point.
pub fn planter_rim(tris: &[Tri], s: &Spiral) -> Option<Vec<V3>> {
    if s.inner.len() < 2 {
        return None;
    }
    let ax = [s.axis[0], 0.0, s.axis[1]];
    let r_in = s.inner.iter().map(|p| plan_dist(*p, ax)).sum::<f64>() / s.inner.len() as f64;
    let low = s.inner.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
    // The grass patches below the wall's foot, joined where faces share a corner; the planter is
    // the one that reaches inside the wall's circle.
    let all: Vec<&Tri> = tris.iter().filter(|t| t.material == LEDGE.0 && t.normal()[1] > 0.9 && t.centre()[1] < low).collect();
    let key = |p: V3| p.map(|v| v.round() as i64);
    let mut group: Vec<usize> = (0..all.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    let mut owner: HashMap<[i64; 3], usize> = HashMap::new();
    for (i, t) in all.iter().enumerate() {
        for v in t.v {
            match owner.get(&key(v)) {
                Some(&j) => {
                    let (a, b) = (root(&mut group, i), root(&mut group, j));
                    group[a] = b;
                }
                None => {
                    owner.insert(key(v), i);
                }
            }
        }
    }
    let seed = (0..all.len()).find(|&i| plan_dist(all[i].centre(), ax) < r_in)?;
    let seed = root(&mut group, seed);
    let grass: Vec<&Tri> = (0..all.len()).filter(|&i| root(&mut group, i) == seed).map(|i| all[i]).collect();
    let c = mul(grass.iter().fold([0.0; 3], |a, t| add(a, t.centre())), 1.0 / grass.len() as f64);
    let floor = grass.iter().flat_map(|t| t.v).map(|v| v[1]).fold(f64::MAX, f64::min);
    let reach = grass.iter().flat_map(|t| t.v).map(|v| plan_dist(v, c)).fold(0.0, f64::max) * 1.5;
    let ring: Vec<&Tri> = tris.iter().filter(|t| t.material == BALUSTRADE && t.normal()[1] > 0.99 && (t.centre()[1] - floor).abs() < 30.0 && plan_dist(t.centre(), c) < reach).collect();
    // The ring's boundary: edges no other ring face shares, outer ones farther from the centre.
    let mut count: HashMap<([i64; 3], [i64; 3]), usize> = HashMap::new();
    for t in &ring {
        for k in 0..3 {
            let (a, b) = (key(t.v[k]), key(t.v[(k + 1) % 3]));
            *count.entry(if a < b { (a, b) } else { (b, a) }).or_default() += 1;
        }
    }
    let (mut outer, mut inner) = (vec![], vec![]);
    for t in &ring {
        for k in 0..3 {
            let (a, b) = (t.v[k], t.v[(k + 1) % 3]);
            let (ka, kb) = (key(a), key(b));
            if count[&if ka < kb { (ka, kb) } else { (kb, ka) }] != 1 {
                continue;
            }
            if plan_dist(mul(add(a, b), 0.5), c) > plan_dist(t.centre(), c) { outer.push((a, b)) } else { inner.push((a, b)) }
        }
    }
    let outer_loop = chain(&outer, 2.0).into_iter().next()?;
    let inner_edges: Vec<(V3, V3)> = inner;
    // Along the middle of the ring's top.
    let mut mid: Vec<V3> = outer_loop
        .iter()
        .map(|&p| {
            let width = inner_edges.iter().map(|(a, b)| seg_dist(p, *a, *b)).fold(f64::MAX, f64::min);
            let inward = unit(sub([c[0], p[1], c[2]], p));
            add(p, mul(inward, width / 2.0))
        })
        .collect();
    if mid.len() < 4 || dist(mid[0], mid[mid.len() - 1]) > 5.0 {
        return None;
    }
    // Open the loop by 1 m.
    let n = mid.len();
    let back = unit(sub(mid[n - 2], mid[n - 1]));
    mid[n - 1] = add(mid[n - 1], mul(back, 1.0 / SCALE));
    Some(mid)
}

/// How far an outer spiral wall's top may rise over its lowest point so far, from its high end,
/// and still carry one rail: the outdoor spiral's outer wall rises 0.7 m at its top.
pub const WALL_RISE: f64 = 1.0;

/// The longest stretch of `p` that never rises more than `rise` over its lowest point so far.
fn descending(p: &[V3], rise: f64) -> Vec<V3> {
    let (mut best, mut start, mut low) = ((0, 0), 0, f64::MAX);
    for i in 0..=p.len() {
        if i == p.len() || p[i][1] > low + rise {
            if length(&p[start..i]) > length(&p[best.0..best.1]) {
                best = (start, i);
            }
            start = i;
            low = f64::MAX;
        }
        if i < p.len() {
            low = low.min(p[i][1]);
        }
    }
    p[best.0..best.1].to_vec()
}

/// Whether `t` can stand in a rail's way: a steep face, not a light shaft, the backdrop or an effect.
fn standing(t: &Tri) -> bool {
    t.normal()[1].abs() < 0.5 && !matches!(t.material.as_str(), "spot_m" | "keshiki_m") && !t.material.starts_with("ef_")
}

/// The plan distance from `p` to the triangle `v`.
fn plan_gap(p: V3, v: &[V3; 3]) -> f64 {
    let (q, flat) = ([p[0], 0.0, p[2]], v.map(|c| [c[0], 0.0, c[2]]));
    let edges = || (0..3).map(|k| seg_dist(q, flat[k], flat[(k + 1) % 3])).fold(f64::MAX, f64::min);
    let side = |a: V3, b: V3, c: V3| (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0]);
    if side(flat[0], flat[1], flat[2]).abs() < 1e-6 {
        return edges();
    }
    let s = [side(flat[0], flat[1], q), side(flat[1], flat[2], q), side(flat[2], flat[0], q)];
    if s.iter().all(|&x| x >= 0.0) || s.iter().all(|&x| x <= 0.0) { 0.0 } else { edges() }
}

/// How close in plan, in units, any of `faces` comes to the pipe on a wall's top at `p`, where
/// the rail climbs at `grade`: of each face, the part from 0.1 m over the rail, plus what the rail
/// climbs over `PIPE_RADIUS`, up to 0.1 m over the pipe's top.
pub fn pipe_gap<'a>(faces: impl IntoIterator<Item = &'a Tri>, p: V3, grade: f64) -> f64 {
    let (low, high) = ((0.1 + grade * PIPE_RADIUS) / SCALE, (2.0 * PIPE_RADIUS + 0.1) / SCALE);
    faces
        .into_iter()
        .filter(|t| t.v.iter().any(|v| v[1] > p[1] + low) && t.v.iter().any(|v| v[1] < p[1] + high))
        .filter_map(|t| {
            let (mut above, mut band) = (vec![], vec![]);
            cut_box(p, &[([0.0, 1.0, 0.0], low)], t.v, &mut above);
            for v in above {
                cut_box(p, &[([0.0, -1.0, 0.0], -high)], v, &mut band);
            }
            band.iter().map(|v| plan_gap(p, v)).reduce(f64::min)
        })
        .fold(f64::MAX, f64::min)
}

/// The point `at` units along `p`, and the index of the point after it.
fn point_along(p: &[V3], at: f64) -> (V3, usize) {
    let mut gone = 0.0;
    for (i, w) in p.windows(2).enumerate() {
        let d = dist(w[0], w[1]);
        if gone + d >= at {
            return (add(w[0], mul(sub(w[1], w[0]), (at - gone) / d.max(1e-9))), i + 1);
        }
        gone += d;
    }
    (p[p.len() - 1], p.len())
}

/// How far from either end of a spiral wall's top, in metres, `clear_ends` looks for anything
/// in the pipe's way.
const WALL_END_CLEAR: f64 = 10.0;

/// `wall` cut back at each end past anything within `WALL_END_CLEAR` of it that reaches into the
/// pipe (`pipe_gap`), such as the next storey's wall at the top of the mall spiral, checked every
/// 0.5 m. An end within a metre of a railing lift's end (`joins`) stays, since the railing ramps
/// up to meet the pipe there.
fn clear_ends(mut wall: Vec<V3>, faces: &[&Tri], joins: &[V3]) -> Vec<V3> {
    let step = 0.5 / SCALE;
    for _ in 0..2 {
        let total = length(&wall);
        let joined = wall.last().is_some_and(|e| joins.iter().any(|j| plan_dist(*j, *e) < 1.0 / SCALE));
        if !joined && wall.len() > 1 && total > 2.0 * WALL_END_CLEAR / SCALE {
            let at = |s: f64| point_along(&wall, s.clamp(0.0, total)).0;
            let blocked = |s: f64| {
                let (a, b) = (at(s - step), at(s + step));
                pipe_gap(faces.iter().copied(), at(s), (a[1] - b[1]).abs() / plan_dist(a, b).max(1e-9)) < PIPE_RADIUS / SCALE
            };
            let from = total - WALL_END_CLEAR / SCALE;
            if let Some(k) = (0..).map(|k| from + k as f64 * step).take_while(|&s| s <= total).find(|&s| blocked(s)) {
                let (end, next) = point_along(&wall, k - step);
                wall.truncate(next);
                wall.push(end);
            }
        }
        wall.reverse();
    }
    wall
}

/// How many times a polyline winds around `axis`.
#[cfg(test)]
pub fn turns(p: &[V3], axis: [f64; 2]) -> f64 {
    let ang = |q: V3| (q[2] - axis[1]).atan2(q[0] - axis[0]);
    p.windows(2)
        .map(|w| {
            let mut d = ang(w[1]) - ang(w[0]);
            while d > std::f64::consts::PI {
                d -= std::f64::consts::TAU;
            }
            while d < -std::f64::consts::PI {
                d += std::f64::consts::TAU;
            }
            d
        })
        .sum::<f64>()
        .abs()
        / std::f64::consts::TAU
}

// ---------------------------------------------------------------------------------------------
// Yellow divider strips

/// The yellow bar in `sh_road_line`, as texel columns and rows [u0, u1, v0, v1]: its yellow and
/// orange texels between rows 120 and 300, the triangle and arrow left out.
pub fn strip_bar(model: &brres::Brres) -> Option<[f64; 4]> {
    let t = model.textures.get(STRIP.1)?;
    let (w, h) = (t.width as usize, t.height as usize);
    let yellow = |x: usize, y: usize| {
        let p = &t.rgba[(y * w + x) * 4..][..4];
        p[3] > 128 && p[0] > 180 && p[2] < 120 && p[1] > 100
    };
    // The bar is the band of rows around the most yellow one that are at least half as yellow.
    let count = |y: usize| (0..w).filter(|&x| yellow(x, y)).count();
    let rows = 120.min(h)..300.min(h);
    let peak = rows.clone().max_by_key(|&y| count(y))?;
    let full = count(peak);
    if full == 0 {
        return None;
    }
    let (mut y0, mut y1) = (peak, peak);
    while y0 > rows.start && count(y0 - 1) * 2 >= full {
        y0 -= 1;
    }
    while y1 + 1 < rows.end && count(y1 + 1) * 2 >= full {
        y1 += 1;
    }
    let xs: Vec<usize> = (y0..=y1).flat_map(|y| (0..w).filter(move |&x| yellow(x, y))).collect();
    Some([*xs.iter().min()? as f64, *xs.iter().max()? as f64 + 1.0, y0 as f64, y1 as f64 + 1.0])
}

/// One painted strip: its corners, its centre line along its long side and the way the bar's
/// texture runs along the floor, in Wii units.
#[derive(Clone, Debug)]
pub struct Strip {
    #[cfg_attr(not(test), allow(dead_code))]
    pub corners: Vec<V3>,
    pub ends: [V3; 2],
    #[cfg_attr(not(test), allow(dead_code))]
    pub u_dir: V3,
}

/// The centre line of a flat patch's long side: through its centre, along the main axis of its
/// corners in plan, from the first corner to the last along it.
fn long_axis(corners: &[V3]) -> [V3; 2] {
    let n = corners.len() as f64;
    let c = mul(corners.iter().fold([0.0; 3], |a, &p| add(a, p)), 1.0 / n);
    let (mut sxx, mut sxz, mut szz) = (0.0, 0.0, 0.0);
    for p in corners {
        let (x, z) = (p[0] - c[0], p[2] - c[2]);
        sxx += x * x;
        sxz += x * z;
        szz += z * z;
    }
    let a = 0.5 * (2.0 * sxz).atan2(sxx - szz);
    let e = [a.cos(), 0.0, a.sin()];
    let proj: Vec<f64> = corners.iter().map(|p| dot(sub(*p, c), e)).collect();
    let (lo, hi) = (proj.iter().cloned().fold(f64::MAX, f64::min), proj.iter().cloned().fold(f64::MIN, f64::max));
    [add(c, mul(e, lo)), add(c, mul(e, hi))]
}

/// Two strips belong to one row when their axes lie within this many degrees of each other.
/// Some painted strips are skewed by up to 4 degrees.
const STRIP_PAIR_DEG: f64 = 10.0;
/// A row that bends by more than this many degrees becomes separate straight rows.
const STRIP_BEND_DEG: f64 = 5.0;
/// Bend radius of the elbow where a strip pipe dives under the road, at the pipe's centre, in
/// metres. Three metres turns the pipe down by 32 degrees over 1.6 m before it disappears.
const DIVE_BEND: f64 = 3.0;
/// How far under the road the top of the pipe is where it ends, in metres.
const DIVE_DEPTH: f64 = 0.05;

/// One straight row of painted strips, in Wii units: a line in plan, the road height along it,
/// and where along the line each strip starts and ends, in order.
struct StripRow {
    start: V3,
    dir: V3,
    /// Road height at `start`, and its rise for each unit along `dir`.
    height: (f64, f64),
    spans: Vec<[f64; 2]>,
}

impl StripRow {
    /// The point `t` along the row, `lift` above the road.
    fn at(&self, t: f64, lift: f64) -> V3 {
        let p = add(self.start, mul(self.dir, t));
        [p[0], self.height.0 + self.height.1 * t + lift, p[2]]
    }
}

fn plan(v: V3) -> V3 {
    [v[0], 0.0, v[2]]
}

/// The straight rows the strips are painted in. Strips join a row when they are parallel within
/// `STRIP_PAIR_DEG`, the line between their centres runs within that angle of their mean axis, and
/// less than 4 m separates them. A row that bends by more than `STRIP_BEND_DEG` splits.
fn strip_rows(strips: &[Strip]) -> Vec<StripRow> {
    let axis = |s: &Strip| unit(plan(sub(s.ends[1], s.ends[0])));
    let mid = |s: &Strip| mul(add(s.ends[0], s.ends[1]), 0.5);
    let mut group: Vec<usize> = (0..strips.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..strips.len() {
        for j in i + 1..strips.len() {
            let (a, b) = (&strips[i], &strips[j]);
            let c = dot(axis(a), axis(b));
            if c.abs() < STRIP_PAIR_DEG.to_radians().cos() {
                continue;
            }
            let e = unit(add(axis(a), mul(axis(b), c.signum())));
            let d = plan(sub(mid(b), mid(a)));
            let span = |s: &Strip| {
                let (p, q) = (dot(plan(sub(s.ends[0], mid(a))), e), dot(plan(sub(s.ends[1], mid(a))), e));
                (p.min(q), p.max(q))
            };
            let (ia, ib) = (span(a), span(b));
            let gap = (ib.0 - ia.1).max(ia.0 - ib.1);
            if len(sub(d, mul(e, dot(d, e)))) <= len(d) * STRIP_PAIR_DEG.to_radians().sin() && gap * SCALE < 4.0 {
                let (ra, rb) = (root(&mut group, i), root(&mut group, j));
                group[ra] = rb;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..strips.len() {
        let r = root(&mut group, i);
        groups.entry(r).or_default().push(i);
    }
    let mut rows = vec![];
    for mut members in groups.into_values() {
        if members.len() > 1 {
            let centres: Vec<V3> = members.iter().map(|&i| mid(&strips[i])).collect();
            let ax = long_axis(&centres);
            let e = unit(sub(ax[1], ax[0]));
            members.sort_by(|&i, &j| dot(mid(&strips[i]), e).total_cmp(&dot(mid(&strips[j]), e)));
        }
        let centres: Vec<V3> = members.iter().map(|&i| mid(&strips[i])).collect();
        let mut pieces = vec![];
        straight_pieces(&centres, 0..members.len(), &mut pieces);
        for piece in pieces {
            let own: Vec<&Strip> = members[piece.clone()].iter().map(|&i| &strips[i]).collect();
            let ax = if own.len() > 1 { long_axis(&centres[piece]) } else { own[0].ends };
            let (start, dir) = (plan(ax[0]), unit(plan(sub(ax[1], ax[0]))));
            let mut spans: Vec<[f64; 2]> = own
                .iter()
                .map(|s| {
                    let (p, q) = (dot(sub(plan(s.ends[0]), start), dir), dot(sub(plan(s.ends[1]), start), dir));
                    [p.min(q), p.max(q)]
                })
                .collect();
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            // Road height along the row, least squares through the strips' ends.
            let ends: Vec<(f64, f64)> = own.iter().flat_map(|s| s.ends).map(|p| (dot(sub(plan(p), start), dir), p[1])).collect();
            let n = ends.len() as f64;
            let (mt, my) = (ends.iter().map(|e| e.0).sum::<f64>() / n, ends.iter().map(|e| e.1).sum::<f64>() / n);
            let var: f64 = ends.iter().map(|e| (e.0 - mt).powi(2)).sum();
            let rise = if var > 1e-6 { ends.iter().map(|e| (e.0 - mt) * (e.1 - my)).sum::<f64>() / var } else { 0.0 };
            rows.push(StripRow { start, dir, height: (my - rise * mt, rise), spans });
        }
    }
    rows
}

/// Split ordered points along a row where it bends: at the point where lines through the two
/// sides fit best, while those lines turn by more than `STRIP_BEND_DEG`.
fn straight_pieces(c: &[V3], range: std::ops::Range<usize>, out: &mut Vec<std::ops::Range<usize>>) {
    let pts = &c[range.clone()];
    if pts.len() < 6 {
        out.push(range);
        return;
    }
    let line = |p: &[V3]| {
        let a = long_axis(p);
        (a[0], unit(sub(a[1], a[0])))
    };
    let misfit = |p: &[V3]| {
        let (o, e) = line(p);
        p.iter().map(|&q| {
            let d = plan(sub(q, o));
            dot(d, d) - dot(d, e).powi(2)
        }).sum::<f64>()
    };
    let k = (3..=pts.len() - 3).min_by(|&i, &j| (misfit(&pts[..i]) + misfit(&pts[i..])).total_cmp(&(misfit(&pts[..j]) + misfit(&pts[j..])))).unwrap();
    if dot(line(&pts[..k]).1, line(&pts[k..]).1).abs().min(1.0).acos().to_degrees() <= STRIP_BEND_DEG {
        out.push(range);
        return;
    }
    straight_pieces(c, range.start..range.start + k, out);
    straight_pieces(c, range.start + k..range.end, out);
}

/// The half-sunk run of pipe along a row, as its centre line in Wii units, unbroken from the first
/// strip to the last so the ride stays smooth. It lies in the road at the pipe's centre and curves
/// down at either end on a `DIVE_BEND` elbow until its top is `DIVE_DEPTH` under the road.
fn strip_runs(row: &StripRow) -> Vec<Vec<V3>> {
    let n = row.spans.len();
    let (bend, radius, depth) = (DIVE_BEND / SCALE, PIPE_RADIUS / SCALE, DIVE_DEPTH / SCALE);
    // Where the top of the tilted pipe, `radius` out from its centre, sits `depth` under the road.
    let end = ((bend - depth) / (bend + radius)).acos();
    let steps = (end.to_degrees() / 4.0).ceil() as usize;
    let reach = bend * end.sin();
    [(row.spans[0][0], row.spans[n - 1][1])]
        .into_iter()
        .map(|(t0, t1)| {
            let elbow = |k: usize| end * k as f64 / steps as f64;
            let rise = (0..=steps).rev().map(|k| row.at(t0 + reach - bend * elbow(k).sin(), -bend * (1.0 - elbow(k).cos())));
            let fall = (0..=steps).map(|k| row.at(t1 - reach + bend * elbow(k).sin(), -bend * (1.0 - elbow(k).cos())));
            rise.chain(fall).collect()
        })
        .collect()
}

/// Clip a convex polygon to the half-plane `a*u + b*v <= c`.
fn clip(poly: &[[f64; 2]], a: f64, b: f64, c: f64) -> Vec<[f64; 2]> {
    let inside = |p: [f64; 2]| a * p[0] + b * p[1] <= c + 1e-9;
    let mut out = vec![];
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        if inside(p) {
            out.push(p);
        }
        if inside(p) != inside(q) {
            let (fp, fq) = (a * p[0] + b * p[1] - c, a * q[0] + b * q[1] - c);
            let t = fp / (fp - fq);
            out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
        }
    }
    out
}

/// Every repeat of the yellow bar that the painted lines draw: each face's texels clipped to
/// each repeat of `bar`, mapped back onto the face, gathered per connected line and repeat.
pub fn strips(tris: &[Tri], bar: [f64; 4], tex_size: [f64; 2]) -> Vec<Strip> {
    let faces: Vec<&Tri> = tris.iter().filter(|t| t.material == STRIP.0 && t.normal()[1] > 0.9).collect();
    // Connected lines, by shared corners.
    let key = |p: V3| p.map(|v| v.round() as i64);
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while p[r] != r {
            r = p[r];
        }
        p[x] = r;
        r
    }
    let mut owner: HashMap<[i64; 3], usize> = HashMap::new();
    for (f, t) in faces.iter().enumerate() {
        for v in t.v {
            match owner.get(&key(v)) {
                Some(&g) => {
                    let (a, b) = (find(&mut parent, f), find(&mut parent, g));
                    parent[a] = b;
                }
                None => {
                    owner.insert(key(v), f);
                }
            }
        }
    }
    // Per (line, repeat in U, repeat in V): world points and the face's map from texels.
    let mut cells: BTreeMap<(usize, i64, i64), (Vec<V3>, Vec<[f64; 2]>, usize)> = BTreeMap::new();
    for (f, t) in faces.iter().enumerate() {
        let uv = t.texel;
        let (u_lo, u_hi) = (uv.iter().map(|p| p[0]).fold(f64::MAX, f64::min), uv.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
        let (v_lo, v_hi) = (uv.iter().map(|p| p[1]).fold(f64::MAX, f64::min), uv.iter().map(|p| p[1]).fold(f64::MIN, f64::max));
        let d = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1]);
        if d.abs() < 1e-9 {
            continue;
        }
        let line = find(&mut parent, f);
        for ku in ((u_lo - bar[1]) / tex_size[0]).floor() as i64..=((u_hi - bar[0]) / tex_size[0]).ceil() as i64 {
            for kv in ((v_lo - bar[3]) / tex_size[1]).floor() as i64..=((v_hi - bar[2]) / tex_size[1]).ceil() as i64 {
                let (u0, u1) = (bar[0] + ku as f64 * tex_size[0], bar[1] + ku as f64 * tex_size[0]);
                let (v0, v1) = (bar[2] + kv as f64 * tex_size[1], bar[3] + kv as f64 * tex_size[1]);
                let mut poly = uv.to_vec();
                for (a, b, c) in [(-1.0, 0.0, -u0), (1.0, 0.0, u1), (0.0, -1.0, -v0), (0.0, 1.0, v1)] {
                    poly = clip(&poly, a, b, c);
                    if poly.len() < 3 {
                        break;
                    }
                }
                if poly.len() < 3 {
                    continue;
                }
                let world: Vec<V3> = poly.iter().map(|p| texel_to_world(t, *p, d)).collect();
                let e = cells.entry((line, ku, kv)).or_insert((vec![], vec![], f));
                e.0.extend(world);
                e.1.extend(poly);
            }
        }
    }
    let mut out = vec![];
    for ((_, ku, kv), (world, texels, f)) in cells {
        let t = faces[f];
        let d = (t.texel[1][0] - t.texel[0][0]) * (t.texel[2][1] - t.texel[0][1]) - (t.texel[2][0] - t.texel[0][0]) * (t.texel[1][1] - t.texel[0][1]);
        let v_mid = (bar[2] + bar[3]) / 2.0 + kv as f64 * tex_size[1];
        let u = bar[0] + ku as f64 * tex_size[0];
        let u_dir = unit(sub(texel_to_world(t, [u + 100.0, v_mid], d), texel_to_world(t, [u, v_mid], d)));
        let _ = texels;
        let ends = long_axis(&world);
        if dist(ends[0], ends[1]) * SCALE >= 1.0 {
            out.push(Strip { corners: world, ends, u_dir });
        }
    }
    out
}

/// The point of face `t` its texel coordinates `p` land on (extended past its edges), given
/// twice the signed area `d` of its texels.
fn texel_to_world(t: &Tri, p: [f64; 2], d: f64) -> V3 {
    let uv = t.texel;
    let a = ((uv[1][0] - p[0]) * (uv[2][1] - p[1]) - (uv[2][0] - p[0]) * (uv[1][1] - p[1])) / d;
    let b = ((uv[2][0] - p[0]) * (uv[0][1] - p[1]) - (uv[0][0] - p[0]) * (uv[2][1] - p[1])) / d;
    let c = 1.0 - a - b;
    [0, 1, 2].map(|k| a * t.v[0][k] + b * t.v[1][k] + c * t.v[2][k])
}

// ---------------------------------------------------------------------------------------------
// Grassy ledges

/// Points along a polyline, every `step` units.
fn samples_of(p: &[V3], step: f64) -> Vec<V3> {
    let mut out = vec![p[0]];
    for seg in p.windows(2) {
        let n = (dist(seg[0], seg[1]) / step).ceil().max(1.0) as usize;
        out.extend((1..=n).map(|k| add(seg[0], mul(sub(seg[1], seg[0]), k as f64 / n as f64))));
    }
    out
}

/// Points every 2 m along the enemy route, each step within one group or to a group it leads to.
fn route_points(k: &kmp::Kmp) -> Vec<V3> {
    let pts: Vec<V3> = k.rows("ENPT").iter().map(|r| kmp::vec3(r, "pos")).collect();
    let mut segs = vec![];
    for g in k.rows("ENPH") {
        let (s, n) = (g["start"][0] as usize, g["length"][0] as usize);
        for i in s..(s + n).min(pts.len()).saturating_sub(1) {
            segs.push((pts[i], pts[i + 1]));
        }
        let Some(&last) = (s + n).checked_sub(1).and_then(|i| pts.get(i)) else { continue };
        for &nx in &g["next"] {
            if let Some(&first) = k.rows("ENPH").get(nx as usize).and_then(|h| pts.get(h["start"][0] as usize)) {
                segs.push((last, first));
            }
        }
    }
    let mut out = vec![];
    for (a, b) in segs {
        let n = (dist(a, b) * SCALE / 2.0).ceil().max(1.0) as usize;
        out.extend((0..=n).map(|k| add(a, mul(sub(b, a), k as f64 / n as f64))));
    }
    out
}

/// The road-facing top edge of every grassy ledge beside the route: each edge a grass top shares
/// with the top of a dirt wall below it, where the route runs within `LEDGE_REACH` of the wall's
/// open side and `LEDGE_DROP` below the edge, set in from the edge by the pipe's radius so the
/// pipe rests on the grass.
pub fn ledges(tris: &[Tri], k: &kmp::Kmp) -> Vec<Rail> {
    let route = route_points(k);
    let tops: Vec<&Tri> = tris.iter().filter(|t| t.material == LEDGE.0 && t.normal()[1] > 0.8).collect();
    let walls: Vec<&Tri> = tris.iter().filter(|t| t.material == LEDGE.1 && t.normal()[1].abs() < 0.1).collect();
    let near = |p: V3, q: V3| dist(p, q) < 5.0;
    let mut edges = vec![];
    for t in &tops {
        for e in 0..3 {
            let (a, b) = (t.v[e], t.v[(e + 1) % 3]);
            if plan_dist(a, b) < 10.0 {
                continue;
            }
            for w in &walls {
                // The wall's top edge is this one, with the wall hanging below it.
                let Some(k) = (0..3).find(|&k| (near(w.v[k], a) && near(w.v[(k + 1) % 3], b)) || (near(w.v[k], b) && near(w.v[(k + 1) % 3], a))) else { continue };
                let o = w.v[(k + 2) % 3];
                if o[1] > a[1].min(b[1]) - 10.0 {
                    continue;
                }
                // The wall's open side faces away from the grass.
                let mut n = w.normal();
                n[1] = 0.0;
                let n = unit(n);
                let inward = sub(t.centre(), mul(add(a, b), 0.5));
                let n = if dot(n, inward) > 0.0 { mul(n, -1.0) } else { n };
                let mid = mul(add(a, b), 0.5);
                let faces_road = route.iter().any(|r| {
                    let d = sub(*r, mid);
                    let out = dot([d[0], 0.0, d[2]], n);
                    let drop = (mid[1] - r[1]) * SCALE;
                    out > 0.0 && out * SCALE <= LEDGE_REACH && (LEDGE_DROP.0..=LEDGE_DROP.1).contains(&drop) && len(sub([d[0], 0.0, d[2]], mul(n, out))) < plan_dist(a, b) / 2.0 + 500.0
                });
                if faces_road {
                    let inset = mul(n, -PIPE_RADIUS / SCALE);
                    edges.push((add(a, inset), add(b, inset)));
                }
                break;
            }
        }
    }
    let mut lines: Vec<Vec<V3>> = join(chain(&edges, 2.0), 50.0).into_iter().filter(|l| length(l) * SCALE >= LEDGE_MIN).map(|l| simplify(&l, 1.0)).collect();
    // Where a ledge steps down twice, its two edges run side by side: keep the longer.
    lines.sort_by(|a, b| length(b).total_cmp(&length(a)));
    let mut kept: Vec<Vec<V3>> = vec![];
    for l in lines {
        let beside = |k: &Vec<V3>| samples_of(&l, 200.0).iter().filter(|p| k.windows(2).any(|w| seg_dist(**p, w[0], w[1]) * SCALE < 3.0)).count() * 2 > samples_of(&l, 200.0).len();
        if !kept.iter().any(beside) {
            kept.push(l);
        }
    }
    kept.into_iter()
        .enumerate()
        .map(|(i, mut points)| {
            if points[0][1] > points[points.len() - 1][1] {
                points.reverse();
            }
            Rail { kind: Kind::Ledge, label: format!("grassy ledge {i}"), points, curved: false, riser: vec![] }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Ground ends

/// The steepest a ground run drops, in degrees: T12's limit for a railing's ramp up to a spiral.
pub const GROUND_SLOPE: f64 = 10.0;
/// How far below the floor surface a ground run's ride path ends, in metres.
pub const GROUND_DEPTH: f64 = 0.3;
/// How high a hop lifts a kart, in metres. Liam's screenshot of a hop on the lawn road puts it at
/// 0.45 to 0.9 m, scaled by the 1.08 m curb beside the same kart on the ground in another.
pub const HOP_REACH: f64 = 0.7;
/// How high a charge jump lifts a kart, in metres. Nobody has measured it yet: this is twice a hop
/// (`HOP_REACH`), rounded up, so every rail the course tests reach this way stays in reach if the
/// real jump goes higher.
#[cfg_attr(not(test), allow(dead_code))]
pub const CHARGE_REACH: f64 = 1.5;
/// How high a rail end's ride path may hang over the floor under it for a ground run, in
/// metres. Lower, a kart hops onto it (`HOP_REACH`); higher, the run gets longer than
/// `GROUND_RUN_MAX`.
const GROUND_GAP: (f64, f64) = (HOP_REACH, 6.0);
/// How much higher than its own ride lift a rail end's path may sit over the floor, in metres,
/// and still rest on that floor, the way shipped pipes rest on theirs, with no need of a run.
const GROUND_REST: f64 = 0.1;
/// The longest ground run, in metres.
const GROUND_RUN_MAX: f64 = 40.0;
/// Spacing of a ground run's points, in metres.
const GROUND_STEP: f64 = 1.0;
/// How far a ground run takes to turn the rail's own grade into `GROUND_SLOPE`, in metres.
const GROUND_EASE: f64 = 6.0;
/// The biggest step in the floor a ground run may cross, in metres.
pub const GROUND_FLOOR_STEP: f64 = 0.5;
/// How close another rail, or the far part of the same rail, may come to an end before the end
/// counts as meeting track, in metres.
const GROUND_MEET: f64 = 2.0;
/// How far above a ground run's ride path no wall may stand, in metres: a kart's height.
const GROUND_HEADROOM: f64 = 2.0;
/// How far from the end, in metres, a wall across a ground run is the end of the wall the rail
/// rides, which `open_rail_walls` cuts above the run, and not a wall in its way.
const GROUND_CAP: f64 = 2.0;

/// The Wii collision a ground run lands in: its drivable floors facing up, and its solid walls
/// other than invisible ones (type 0x0d), which `collision` opens beside every rail.
pub struct Ground {
    floors: Vec<kcl::Triangle>,
    walls: Vec<kcl::Triangle>,
    /// The drawn walls and pillars the Wii gives no collision but `collision` does
    /// (`with_stage`), which only the rail end checks look at.
    stage: Vec<[V3; 3]>,
}

impl Ground {
    pub fn new(tris: &[kcl::Triangle]) -> Ground {
        let up = |t: &kcl::Triangle| unit(cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0])))[1] > 0.5;
        let floors = tris.iter().filter(|t| matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost)) && up(t)).copied().collect();
        let walls = tris.iter().filter(|t| kcl::classify(t.flag) == Some(kcl::Surface::Wall) && t.flag & 0x1f != 0x0d).copied().collect();
        Ground { floors, walls, stage: vec![] }
    }

    /// Heights of the floors straight under or over `p`.
    fn floors_at(&self, p: V3) -> impl Iterator<Item = f64> + '_ {
        self.floors.iter().filter_map(move |t| {
            let [a, b, c] = t.v;
            let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
            if d.abs() < 1e-9 {
                return None;
            }
            let w0 = ((b[2] - c[2]) * (p[0] - c[0]) + (c[0] - b[0]) * (p[2] - c[2])) / d;
            let w1 = ((c[2] - a[2]) * (p[0] - c[0]) + (a[0] - c[0]) * (p[2] - c[2])) / d;
            let w2 = 1.0 - w0 - w1;
            (w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6).then(|| w0 * a[1] + w1 * b[1] + w2 * c[1])
        })
    }

    /// The highest floor under `p` no higher than `top`, in Wii units.
    pub fn floor_below(&self, p: V3, top: f64) -> Option<f64> {
        self.floors_at(p).filter(|&y| y <= top).max_by(f64::total_cmp)
    }

    /// The floor under `p` closest to `y`, within `reach` of it, in Wii units.
    pub fn floor_near(&self, p: V3, y: f64, reach: f64) -> Option<f64> {
        self.floors_at(p).filter(|f| (f - y).abs() <= reach).min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
    }

    /// Whether a wall crosses a-b in plan anywhere from `lo` to `hi`.
    fn walled(&self, a: V3, b: V3, lo: f64, hi: f64) -> bool {
        self.walls.iter().any(|w| {
            let (wlo, whi) = (w.v.iter().map(|v| v[1]).fold(f64::MAX, f64::min), w.v.iter().map(|v| v[1]).fold(f64::MIN, f64::max));
            whi >= lo && wlo <= hi && plan_tri_seg(&w.v, a, b) < 1e-6
        })
    }
}

/// A run on from a rail end at `end` down into the floor: straight on along the plan direction
/// `dir`, its grade easing from `grade` (a drop per unit of plan run) to `GROUND_SLOPE` over
/// `GROUND_EASE`, until the ride path `lift` above it lies `GROUND_DEPTH` under the floor. The new
/// points only, in Wii units. None when the floor under it ends or steps by more than
/// `GROUND_FLOOR_STEP`, a wall stands in its way past `GROUND_CAP`, or it would run past
/// `GROUND_RUN_MAX`.
pub fn sloped_end(ground: &Ground, end: V3, dir: V3, grade: f64, lift: f64) -> Option<Vec<V3>> {
    let (step, ease, steep, depth) = (GROUND_STEP / SCALE, GROUND_EASE / SCALE, GROUND_SLOPE.to_radians().tan(), GROUND_DEPTH / SCALE);
    let grade = grade.clamp(0.0, steep);
    let grade_at = |s: f64| grade + (steep - grade) * (s / ease).min(1.0);
    let dir = unit([dir[0], 0.0, dir[2]]);
    let (mut p, mut s) = (end, 0.0);
    let mut floor = ground.floor_below(end, end[1] + lift + GROUND_FLOOR_STEP / SCALE)?;
    let mut out = vec![];
    while s < GROUND_RUN_MAX / SCALE {
        let q = [p[0] + dir[0] * step, p[1] - step * (grade_at(s) + grade_at(s + step)) / 2.0, p[2] + dir[2] * step];
        let next = ground.floor_near(q, floor, GROUND_FLOOR_STEP / SCALE)?;
        if s >= GROUND_CAP / SCALE && ground.walled(p, q, q[1] + lift - 0.2 / SCALE, p[1] + lift + GROUND_HEADROOM / SCALE) {
            return None;
        }
        let (over_p, over_q) = (p[1] + lift - floor, q[1] + lift - next);
        if over_q <= -depth {
            // Stop where the ride path is exactly `GROUND_DEPTH` under the floor.
            let t = (over_p + depth) / (over_p - over_q);
            out.push(add(p, mul(sub(q, p), t)));
            return Some(out);
        }
        out.push(q);
        (p, floor, s) = (q, next, s + step);
    }
    None
}

/// The run off the end of `points` (the last point) into the floor under it, when that end
/// hangs `GROUND_GAP` over the floor rather than resting on it (`GROUND_REST`), is the rail's low
/// end, and meets no track: neither a segment of `others` nor the rest of its own rail within
/// `GROUND_MEET`.
fn ground_run(points: &[V3], lift: f64, ground: &Ground, others: &[(V3, V3)]) -> Option<Vec<V3>> {
    let e = *points.last()?;
    // An end more than 1 m above the rail's other end is its top.
    if e[1] > points[0][1] + 1.0 / SCALE {
        return None;
    }
    let back = points.iter().rev().copied().find(|p| plan_dist(*p, e) * SCALE >= 3.0)?;
    let meet = GROUND_MEET / SCALE;
    if others.iter().any(|&(a, b)| seg_dist(e, a, b) <= meet) {
        return None;
    }
    // The rest of this rail, from 2 * `GROUND_MEET` along it back from the end.
    let mut along = 0.0;
    for w in points.windows(2).rev() {
        if along > 2.0 * meet && seg_dist(e, w[0], w[1]) <= meet {
            return None;
        }
        along += dist(w[0], w[1]);
    }
    let ride = e[1] + lift;
    let gap = (ride - ground.floor_below(e, ride + GROUND_FLOOR_STEP / SCALE)?) * SCALE;
    if gap < GROUND_GAP.0 || gap > GROUND_GAP.1 || gap <= lift * SCALE + GROUND_REST {
        return None;
    }
    let plan = plan_dist(back, e);
    sloped_end(ground, e, sub(e, back), (back[1] - e[1]) / plan, lift)
}

/// Runs every rail at `which` down into the floor at each low end that hangs over it, where
/// the way is clear (`ground_run`). The rails' other segments count as track the ends may meet.
pub fn ground_ends(rails: &mut [Rail], ground: &Ground, which: impl Fn(usize, &Rail) -> bool) {
    let before = rails.to_vec();
    for i in 0..rails.len() {
        if !which(i, &rails[i]) {
            continue;
        }
        let others: Vec<(V3, V3)> = before.iter().enumerate().filter(|(j, _)| *j != i).flat_map(|(_, r)| r.points.windows(2).map(|w| (w[0], w[1]))).collect();
        let lift = rails[i].ride_lift() / SCALE;
        // Both ends are judged on the rail as it was, before either run lowers one of them.
        let points = &rails[i].points;
        let back: Vec<V3> = points.iter().rev().copied().collect();
        let tail = ground_run(points, lift, ground, &others).unwrap_or_default();
        let head = ground_run(&back, lift, ground, &others).unwrap_or_default();
        rails[i].points = [head.into_iter().rev().collect(), points.clone(), tail].concat();
    }
}

/// The rails along spiral `s`, number `i`, each at least `MIN_LENGTH` long: the inner wall's top
/// and the outer wall's top past the halfpipe (`Spiral::tail`). With the Wii collision in
/// `ground`, the inner rail runs on from the end the race enters by, so karts on the road hop on
/// there. At the top of a spiral the race drives down, it turns off the wall's top down to a hop
/// over the floor (`turn_off`). At the foot of a spiral the race climbs, it snakes round the
/// planter there (`snake`).
pub fn spiral_rails(i: usize, s: &Spiral, tris: &[Tri], ground: Option<&Ground>) -> Vec<Rail> {
    let mut inner = Rail { kind: Kind::SpiralInner, label: format!("spiral {i} SpiralInner"), points: s.inner.clone(), curved: true, riser: vec![] };
    if let Some(g) = ground {
        let lift = inner.ride_lift() / SCALE;
        if s.leaves_at_foot() {
            let back: Vec<V3> = s.inner.iter().rev().copied().collect();
            if let Some(points) = turn_off(&back, tris, lift, g) {
                inner.points = points.into_iter().rev().collect();
            }
        } else if let Some(points) = planter_rim(tris, s).and_then(|rim| snake(&s.inner, &rim, tris, lift, g)) {
            inner.points = points;
        }
    }
    let tail = Rail { kind: Kind::SpiralOuter, label: format!("spiral {i} SpiralOuter"), points: s.tail.clone(), curved: true, riser: vec![] };
    [inner, tail].into_iter().filter(|r| length(&r.points) * SCALE >= MIN_LENGTH).collect()
}

/// How high over the floor, in metres, the ride path ends where karts hop onto a spiral's inner
/// rail from the road: within `HOP_REACH`.
const FOOT_HOP: f64 = 0.6;

/// How far, in metres, `turn_off` takes to turn away from the wall's top, and the most it turns
/// by, in degrees.
const TURN_LEN: f64 = 10.0;
const TURN_ANGLE: f64 = 45.0;
/// How many of a wall top's points from its end `turn_off` may leave before it turns.
const TURN_BACK: usize = 3;

/// The faces of `tris` a pipe has to clear within `r` of `at` in plan: the walls, pillars and
/// railings the course draws, but not the wall the rail rides along `wall`, whose top edge runs
/// through its points. Faces in `shop2_m` by a spiral rail are flower cutouts, which the `model`
/// step drops along it.
fn pipe_faces<'a>(tris: &'a [Tri], at: V3, r: f64, wall: &[V3]) -> Vec<&'a Tri> {
    let on_wall = |t: &Tri| t.v.iter().any(|v| wall.iter().any(|p| dist(*v, *p) < 0.01 / SCALE));
    tris.iter().filter(|t| standing(t) && t.material != "shop2_m" && t.v.iter().any(|v| plan_dist(*v, at) < r) && !on_wall(t)).collect()
}

/// The rail along a wall's top, `points` towards the end it leaves by and ridden `lift` above
/// them, run on from that end to a hop over the floor. It leaves the wall's top at most
/// `TURN_BACK` points from its end and turns away to one side by up to `TURN_ANGLE` over
/// `TURN_LEN`, as a wall's end often meets a building, easing from its grade down to
/// `GROUND_SLOPE` over `GROUND_EASE`. It ends where its ride path is `FOOT_HOP` over the floor,
/// with no drawn face within the pipe's radius on the way. The whole rail, the wall's top up to the
/// turn and the run after it, or None where every way off ends or meets a face first.
fn turn_off(points: &[V3], tris: &[Tri], lift: f64, ground: &Ground) -> Option<Vec<V3>> {
    let (step, steep, ease) = (SNAKE_STEP / SCALE, GROUND_SLOPE.to_radians().tan(), GROUND_EASE / SCALE);
    let end = *points.last()?;
    let faces = pipe_faces(tris, end, (TURN_LEN + 30.0) / SCALE, points);
    let clear = |p: V3| pipe_gap(faces.iter().copied(), p, steep) >= PIPE_RADIUS / SCALE;
    let run_from = |j: usize, way: f64| -> Option<Vec<V3>> {
        let (a, b) = (points[j - 1], points[j]);
        let heading = (b[2] - a[2]).atan2(b[0] - a[0]);
        let grade = ((a[1] - b[1]) / plan_dist(a, b)).clamp(0.0, steep);
        let mut out: Vec<V3> = points[..=j].to_vec();
        let (mut p, mut ride, mut n) = (b, b[1] + lift, 0.0);
        while n < SNAKE_MAX / SCALE {
            n += step;
            let w = (n / (TURN_LEN / SCALE)).min(1.0);
            let th = heading + way * TURN_ANGLE.to_radians() * w * w * (3.0 - 2.0 * w);
            ride -= step * (grade + (steep - grade) * (n / ease).min(1.0));
            let q = [p[0] + step * th.cos(), 0.0, p[2] + step * th.sin()];
            let hop = ground.floor_below([q[0], ride, q[2]], ride)? + FOOT_HOP / SCALE;
            let at = [q[0], ride.max(hop) - lift, q[2]];
            if !clear(at) {
                return None;
            }
            out.push(at);
            if ride <= hop {
                return Some(out);
            }
            p = at;
        }
        None
    };
    (points.len().saturating_sub(TURN_BACK).max(1)..points.len()).rev().find_map(|j| [1.0, -1.0].into_iter().find_map(|way| run_from(j, way)))
}

/// How far out past the planter's skirt, in metres, the snake runs, so its pipe clears the skirt
/// where it meets the road.
const SNAKE_OUT: f64 = PIPE_RADIUS;
/// How far, in metres, the snake takes to turn off the inner wall's top onto its way round the
/// planter.
const SNAKE_TURN: f64 = 8.0;
/// Spacing of the snake's points, and its greatest length past the wall's top, in metres.
const SNAKE_STEP: f64 = 1.0;
const SNAKE_MAX: f64 = 60.0;

/// Liam's snake at the foot of a spiral the race climbs. The inner wall's top, `points` from its
/// high end, ridden `lift` above them, crosses out over the planter's sloped `line_m` skirt round
/// `rim` (`planter_rim`) near its foot. The snake leaves it at the circle `SNAKE_OUT` past the
/// skirt and turns onto that circle over `SNAKE_TURN`, the way the wall's top was heading. On
/// Coconut Mall's outdoor spiral that runs it between the planter and the row of striped pillars
/// beside it. It eases down at `GROUND_SLOPE` and ends where its ride path is `FOOT_HOP` over
/// the floor, so karts on the road hop on there. The whole rail, the wall's top up to the turn and
/// the snake after it, or None where the wall's top never crosses the circle, a wall (with the ones
/// `with_stage` adds in `ground`) crosses the way, the floor under it ends, or it is still over a
/// hop at `SNAKE_MAX`.
fn snake(points: &[V3], rim: &[V3], tris: &[Tri], lift: f64, ground: &Ground) -> Option<Vec<V3>> {
    let ring = &rim[..rim.len() - 1];
    let c = mul(ring.iter().fold([0.0; 3], |a, p| add(a, *p)), 1.0 / ring.len() as f64);
    let (rim_r, rim_y) = (ring.iter().map(|p| plan_dist(*p, c)).fold(0.0, f64::max), ring[0][1]);
    let skirt = tris
        .iter()
        .filter(|t| t.material == BALUSTRADE && t.normal()[1] > 0.5 && t.v.iter().all(|v| plan_dist(*v, c) < rim_r + 8.0 / SCALE && (v[1] - rim_y).abs() < 3.0 / SCALE))
        .flat_map(|t| t.v)
        .map(|v| plan_dist(v, c))
        .fold(rim_r, f64::max);
    let r = skirt + SNAKE_OUT / SCALE;
    // Where the wall's top last crosses out over the circle.
    let k = (1..points.len()).rev().find(|&k| plan_dist(points[k - 1], c) < r && plan_dist(points[k], c) >= r)?;
    let (a, b) = (points[k - 1], points[k]);
    let t = (r - plan_dist(a, c)) / (plan_dist(b, c) - plan_dist(a, c));
    let start = add(a, mul(sub(b, a), t));
    let d = unit([b[0] - a[0], 0.0, b[2] - a[2]]);
    let angle = |p: V3| (p[2] - c[2]).atan2(p[0] - c[0]);
    let a0 = angle(start);
    // Round the circle the way the wall's top heads as it crosses.
    let way = if dot([-(start[2] - c[2]), 0.0, start[0] - c[0]], d) >= 0.0 { 1.0 } else { -1.0 };
    let on_circle = |s: f64| {
        let th = a0 + way * s / r;
        [c[0] + r * th.cos(), 0.0, c[2] + r * th.sin()]
    };
    let (step, steep) = (SNAKE_STEP / SCALE, GROUND_SLOPE.to_radians().tan());
    let faces = pipe_faces(tris, c, r + (SNAKE_MAX + 5.0) / SCALE, points);
    let ride0 = start[1] + lift;
    let mut out: Vec<V3> = points[..k].to_vec();
    out.push(start);
    let (mut p, mut along, mut n) = ([start[0], 0.0, start[2]], 0.0, 0.0);
    while n < SNAKE_MAX / SCALE {
        n += step;
        let w = (n / (SNAKE_TURN / SCALE)).min(1.0);
        let w = w * w * (3.0 - 2.0 * w);
        let line = add([start[0], 0.0, start[2]], mul(d, n));
        let q = add(mul(line, 1.0 - w), mul(on_circle(n), w));
        along += plan_dist(p, q);
        let ride = ride0 - along * steep;
        let hop = ground.floor_below([q[0], ride, q[2]], ride)? + FOOT_HOP / SCALE;
        let at = [q[0], ride.max(hop) - lift, q[2]];
        if pipe_gap(faces.iter().copied(), at, steep) < PIPE_RADIUS / SCALE {
            return None;
        }
        out.push(at);
        if ride <= hop {
            return Some(out);
        }
        p = q;
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Curbs

/// The brick curbs' material, on their flat tops and on the sides they drop to the road by.
const CURB: &str = BALUSTRADE;
/// How far a curb's side drops from its top to the floor in front of it, in metres.
const CURB_DROP: (f64, f64) = (0.5, 2.0);
/// How wide a curb's flat top is, in metres.
const CURB_WIDTH: (f64, f64) = (0.5, 3.0);
/// How far the route may run below a curb's top, and above it, where the curb counts as beside
/// the route, in metres.
const CURB_ROUTE: (f64, f64) = (-4.0, 4.0);
/// Spacing of the points tested along a curb, in metres.
const CURB_STEP: f64 = 2.0;
/// The shortest curb rail, in metres.
const CURB_MIN: f64 = 20.0;
/// How close in plan another rail over a curb comes, in metres, before the curb under it gets no
/// rail of its own.
const CURB_COVER: f64 = 1.0;
/// How far along the curb from a curb rail's end a railing's low end may sit to count as the one
/// it leads to, in metres.
const CURB_LINK: f64 = 4.0;

/// The midline of each curb top's edge over a drop to the floor: (start, end, the unit plan
/// direction its open side faces), in Wii units.
fn curb_edges(tris: &[Tri]) -> Vec<(V3, V3, V3)> {
    let tops: Vec<&Tri> = tris.iter().filter(|t| t.material == CURB && t.normal()[1] > 0.99).collect();
    let sides: Vec<&Tri> = tris.iter().filter(|t| t.material == CURB && t.normal()[1].abs() < 0.1).collect();
    let near = |p: V3, q: V3| dist(p, q) < 5.0;
    let mut out = vec![];
    for t in &tops {
        for e in 0..3 {
            let (a, b) = (t.v[e], t.v[(e + 1) % 3]);
            if plan_dist(a, b) * SCALE < CURB_STEP {
                continue;
            }
            let o = t.v[(e + 2) % 3];
            let along = unit([b[0] - a[0], 0.0, b[2] - a[2]]);
            let off = [o[0] - a[0], 0.0, o[2] - a[2]];
            let across = sub(off, mul(along, dot(off, along)));
            if !(CURB_WIDTH.0..=CURB_WIDTH.1).contains(&(len(across) * SCALE)) {
                continue;
            }
            // A side hangs from this edge down to the floor.
            let drops = sides.iter().any(|w| {
                (0..3).any(|k| {
                    let (p, q, foot) = (w.v[k], w.v[(k + 1) % 3], w.v[(k + 2) % 3]);
                    ((near(p, a) && near(q, b)) || (near(p, b) && near(q, a))) && (CURB_DROP.0..=CURB_DROP.1).contains(&((a[1].min(b[1]) - foot[1]) * SCALE))
                })
            });
            if drops {
                let half = mul(across, 0.5);
                out.push((add(a, half), add(b, half), mul(unit(across), -1.0)));
            }
        }
    }
    out
}

/// The ramp at a curb rail's end (the last of `points`) up to the low end of a railing it leads
/// to: one within `CURB_LINK` of the end along the curb, over the curb within `CURB_COVER`, and
/// higher than it by no more than `GROUND_GAP`'s top. The rail leaves the curb top and rises on a
/// cubic that ends on the railing's low end at the railing's own grade, so the ride runs on up
/// the railing with no step or bend, no steeper than `GROUND_SLOPE`. Returns the ramp, from its
/// foot on the curb top to the railing's low end.
fn curb_lead(points: &mut Vec<V3>, railings: &[&Rail]) -> Option<Vec<V3>> {
    let n = points.len();
    let (e, back) = (points[n - 1], points[n - 2]);
    let dir = unit([e[0] - back[0], 0.0, e[2] - back[2]]);
    // How far along the curb past its end `p` lies, and how far to one side, in plan.
    let place = |p: V3| {
        let d = [p[0] - e[0], 0.0, p[2] - e[2]];
        let t = dot(d, dir);
        (t, len(sub(d, mul(dir, t))))
    };
    // Each railing's low end and the point after it, up the railing.
    let low_ends = railings.iter().filter(|r| r.points.len() >= 2).map(|r| {
        let m = r.points.len();
        if r.points[0][1] <= r.points[m - 1][1] { (r.points[0], r.points[1]) } else { (r.points[m - 1], r.points[m - 2]) }
    });
    let (low, up, t) = low_ends
        .filter_map(|(l, up)| {
            let (t, side) = place(l);
            let rise = (l[1] - e[1]) * SCALE;
            (t.abs() * SCALE <= CURB_LINK && side * SCALE <= CURB_COVER && rise > 0.0 && rise <= GROUND_GAP.1).then_some((l, up, t))
        })
        .min_by(|a, b| a.2.abs().total_cmp(&b.2.abs()))?;
    let rise = low[1] - e[1];
    // With no grade at either end, a cubic's steepest grade is 1.5 times its average.
    let foot_t = t - 1.5 * rise / GROUND_SLOPE.to_radians().tan();
    if place(points[0]).0 >= foot_t {
        return None;
    }
    while place(points[points.len() - 1]).0 >= foot_t {
        points.pop();
    }
    let foot = [e[0] + dir[0] * foot_t, e[1], e[2] + dir[2] * foot_t];
    let span = plan_dist(foot, low);
    let grade = (up[1] - low[1]) / plan_dist(up, low);
    let steps = (span * SCALE / GROUND_STEP).ceil().max(1.0) as usize;
    let mut ramp: Vec<V3> = (0..steps)
        .map(|k| {
            let u = k as f64 / steps as f64;
            let p = add(foot, mul(sub(low, foot), u));
            [p[0], foot[1] + rise * u * u * (3.0 - 2.0 * u) + grade * span * u * u * (u - 1.0), p[2]]
        })
        .collect();
    ramp.push(low);
    points.extend_from_slice(&ramp);
    Some(ramp)
}

/// Each curb rail whose ramp ends on a railing's low end (`curb_lead`) carries on up that railing
/// as one rail, so the ride has no end at the join for a kart to fall off or a wrench to stand at.
fn join_railings(rails: &mut Vec<Rail>) {
    let tops: Vec<(usize, V3)> = rails.iter().enumerate().filter(|(_, r)| r.kind == Kind::Curb).flat_map(|(i, r)| r.riser.iter().map(move |s| (i, s[s.len() - 1]))).collect();
    let mut joined = vec![];
    for (i, top) in tops {
        let ends = |h: &Rail| [h.points[0], h.points[h.points.len() - 1]];
        let Some(j) = (0..rails.len()).find(|&j| rails[j].kind == Kind::Handrail && !joined.contains(&j) && ends(&rails[j]).contains(&top)) else { continue };
        let mut up = rails[j].points.clone();
        if up[0] != top {
            up.reverse();
        }
        let c = &mut rails[i].points;
        if c[c.len() - 1] == top {
            c.extend_from_slice(&up[1..]);
        } else {
            *c = up[1..].iter().rev().chain(c.iter()).copied().collect();
        }
        joined.push(j);
    }
    let mut j = 0;
    rails.retain(|_| {
        j += 1;
        !joined.contains(&(j - 1))
    });
}

/// Every curb ramp up to a stair railing, from its foot on the curb top, in Wii units.
pub fn curb_risers(rails: &[Rail]) -> Vec<Vec<V3>> {
    rails.iter().flat_map(|r| r.riser.iter().cloned()).collect()
}

/// A grind rail along the middle of every brick curb's top beside the route: wherever a curb
/// drops `CURB_DROP` to the floor, with the route within `LEDGE_REACH` of its open side and
/// `CURB_ROUTE` of its height, and no rail of `rails` over it. Each end that runs on under a
/// railing leads up to the railing's low end (`curb_lead`).
pub fn curbs(tris: &[Tri], k: &kmp::Kmp, rails: &[Rail]) -> Vec<Rail> {
    let route = route_points(k);
    let beside = |s: V3, open: V3| {
        route.iter().any(|r| {
            let d = [r[0] - s[0], 0.0, r[2] - s[2]];
            dot(d, open) > 0.0 && len(d) * SCALE <= LEDGE_REACH && (CURB_ROUTE.0..=CURB_ROUTE.1).contains(&((r[1] - s[1]) * SCALE))
        })
    };
    let covered = |s: V3| {
        rails.iter().flat_map(|r| r.points.windows(2)).any(|w| {
            let (t, d) = plan_closest(s, w[0], w[1]);
            d * SCALE <= CURB_COVER && w[0][1] + (w[1][1] - w[0][1]) * t > s[1] - 0.1 / SCALE
        })
    };
    let mut segs = vec![];
    for (a, b, open) in curb_edges(tris) {
        let pts = samples_of(&[a, b], CURB_STEP / SCALE);
        let keep: Vec<bool> = pts.iter().map(|&s| beside(s, open) && !covered(s)).collect();
        segs.extend(pts.windows(2).zip(keep.windows(2)).filter(|(_, k)| k[0] && k[1]).map(|(w, _)| (w[0], w[1])));
    }
    let mut lines: Vec<Vec<V3>> = join(chain(&segs, 2.0), 50.0).into_iter().filter(|l| length(l) * SCALE >= CURB_MIN).map(|l| simplify(&l, 1.0)).collect();
    // A curb with a drop on both sides gives the same midline twice: keep one.
    lines.sort_by(|a, b| length(b).total_cmp(&length(a)));
    let mut kept: Vec<Vec<V3>> = vec![];
    for l in lines {
        let beside = |k: &Vec<V3>| samples_of(&l, 200.0).iter().filter(|p| k.windows(2).any(|w| seg_dist(**p, w[0], w[1]) * SCALE < CURB_COVER)).count() * 2 > samples_of(&l, 200.0).len();
        if !kept.iter().any(beside) {
            kept.push(l);
        }
    }
    let railings: Vec<&Rail> = rails.iter().filter(|r| r.kind == Kind::Handrail).collect();
    kept.into_iter()
        .enumerate()
        .map(|(i, points)| {
            let mut points = chamfered(&points, SCALE);
            let mut riser = vec![];
            riser.extend(curb_lead(&mut points, &railings));
            points.reverse();
            riser.extend(curb_lead(&mut points, &railings));
            points.reverse();
            Rail { kind: Kind::Curb, label: format!("curb {i}"), points, curved: false, riser }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// All rails

/// Every rail the flags ask for. `escalator` adds the balustrades and the yellow strips;
/// `wii` the railings, the inner wall of each spiral and the outer wall's top past the halfpipe
/// (`Spiral::tail`), the planter wall, a loop round each fountain and the brick curbs. With the
/// Wii collision in `ground`, every pipe rail but the strips, the loops and the spirals' runs on
/// from each low end that hangs over the floor down into it (`ground_ends`), and each spiral's
/// inner rail runs on from the end the race enters by down to a hop over the road
/// (`spiral_rails`).
pub fn all(model: &brres::Brres, tris: &[Tri], k: &kmp::Kmp, ground: Option<&Ground>, escalator: bool, wii: bool) -> Vec<Rail> {
    let mut out = vec![];
    if escalator {
        out.extend(escalators(tris, k));
        out.extend(ledges(tris, k));
        if let (Some(bar), Some(t)) = (strip_bar(model), model.textures.get(STRIP.1)) {
            let strips = strips(tris, bar, [t.width as f64, t.height as f64]);
            for (i, row) in strip_rows(&strips).iter().enumerate() {
                for (k, points) in strip_runs(row).into_iter().enumerate() {
                    out.push(Rail { kind: Kind::Strip, label: format!("strip line {i} run {k}"), points, curved: false, riser: vec![] });
                }
            }
        }
    }
    if wii {
        out.extend(handrails(tris));
        for (i, s) in spirals(tris, k).into_iter().enumerate() {
            if let Some(rim) = planter_rim(tris, &s) {
                out.push(Rail { kind: Kind::Planter, label: format!("spiral {i} planter rim"), points: rim, curved: true, riser: vec![] });
            }
            out.extend(spiral_rails(i, &s, tris, ground));
        }
        out.extend(fountain_loops(tris, k).into_iter().map(|(rail, _)| rail));
        let curbs = curbs(tris, k, &out);
        out.extend(curbs);
        join_railings(&mut out);
    }
    // Railings take their cuts in `handrails`, where their bars do, and curbs in `curbs`.
    for r in out.iter_mut().filter(|r| r.kind == Kind::Ledge) {
        r.points = chamfered(&r.points, SCALE);
    }
    let railings: Vec<Rail> = out.iter().filter(|r| r.kind == Kind::Handrail).cloned().collect();
    out.retain(|r| r.kind == Kind::Handrail || !along_railing(r, &railings));
    if let Some(g) = ground {
        ground_ends(&mut out, g, |_, r| r.has_pipe() && !matches!(r.kind, Kind::Strip | Kind::SpiralInner | Kind::SpiralOuter) && !r.is_loop());
    }
    out
}

/// How near a railing in plan, in metres, a rail's points lie when it runs along the railing, and
/// the share of its length that must lie that near. A kart grinds the railing there, so a rail
/// beside it, such as the red rim of the planter boxes under the boardwalk fences, adds nothing.
const RAILING_BESIDE: (f64, f64) = (3.0, 0.5);

/// Whether `r` runs along one of `railings` (`RAILING_BESIDE`).
fn along_railing(r: &Rail, railings: &[Rail]) -> bool {
    let points = samples_of(&r.points, 1.0 / SCALE);
    let near = |p: &V3| railings.iter().any(|h| h.points.windows(2).any(|w| plan_seg_dist(*p, w[0], w[1]) * SCALE <= RAILING_BESIDE.0));
    points.iter().filter(|p| near(p)).count() as f64 > RAILING_BESIDE.1 * points.len() as f64
}

/// The rails the flags ask for, from the Wii course model at `model_path`, with the ground ends
/// the Wii collision beside it (`course.kcl`) gives them.
pub fn course_rails(model_path: &Path, k: &kmp::Kmp, escalator: bool, wii: bool) -> Result<Vec<Rail>> {
    let model = brres::load(&std::fs::read(model_path)?)?;
    let tris = triangles(&model);
    let ground = Ground::new(&kcl::parse(&std::fs::read(model_path.with_file_name("course.kcl"))?)?);
    Ok(all(&model, &tris, k, Some(&ground), escalator, wii))
}

// ---------------------------------------------------------------------------------------------
// Fountain loops and wrenches

/// The KMP object that marks each fountain, on top of its central basin.
pub const FOUNTAIN_GOBJ: u16 = 11;
/// How far out from a fountain's centre in plan, in metres, its rim may lie.
const RIM_REACH: (f64, f64) = (7.0, 18.0);
/// The steepest slope, in degrees, across a rim's flat top. A loop runs along the middle of it.
const RIM_FLAT: f64 = 10.0;
/// Bearings a rim is measured on, and the step out along each one, in metres.
const RIM_BEARINGS: usize = 360;
const RIM_STEP: f64 = 0.02;
/// How far either side along a loop, in metres, its way round at a point is measured over.
const LOOP_TANGENT: f64 = 2.0;
/// Spacing of a fountain loop's written points, in metres: the rims have four lobes, about 20 m
/// apart round them, which `CURVE_STEP` would cut across.
const LOOP_STEP: f64 = 4.0;
/// How far out past a fountain's rim, in metres, the route point lies that its wrench aims at.
const LOOP_AIM: f64 = 12.0;
/// How far above and below a fountain's rim, in metres, the route that passes it runs.
const LOOP_ROUTE_RISE: f64 = 6.0;

/// The shipped rail-slide peeler (`レールスライドはがし(直線)`), a solid wrench on a short rail
/// of its own. A kart grinding into it is carried up its rail and thrown off the end.
pub const WRENCH: &str = "CmnObj_RailSideOFF000_A_00";
/// The wrench's own rail as DK Pass and the battle courses ship it: 3 m long, climbing 25
/// degrees.
pub const WRENCH_RAIL: (f64, f64) = (3.0, 25.0);
/// Where the shipped wrenches stand from their rail's first point, in metres: along the rail,
/// and square below it.
const WRENCH_ACTOR: (f64, f64) = (0.25, 0.25);
/// The shipped wrench rails' `RectOffset` and `RectSize`.
const WRENCH_RECT: ([f32; 2], [f32; 2]) = ([0.0, 0.0], [0.5, 0.5]);

/// How far ahead of a rail end, in metres, a wall or a missing floor makes it a dead end.
const END_LOOK: f64 = 6.0;
/// The deepest drop off a rail end, in metres, that still lands on floor.
const END_DROP: f64 = 12.0;
/// The deepest drop, in metres, to the route a dead end's wrench aims at. Upper balconies
/// sit up to 29 m over the track below.
const END_AIM_DROP: f64 = 30.0;
/// How far from a dead end in plan, in metres, the route a wrench aims at lies.
const END_AIM: (f64, f64) = (6.0, 60.0);
/// How far a dead end's wrench turns a kart, in degrees. It turns at least the first, so the
/// route is off to the side, and at most the second, which sends a kart running into a pillar
/// back over the road beside it.
const END_TURN: (f64, f64) = (20.0, 135.0);
/// The furthest `end_sweep` turns a kart, in degrees, when no route point lines up: nearly back
/// the way it came, as at the high balcony end of railing 8, where only a throw back along the
/// balcony lands.
const END_SWEEP_TURN: f64 = 165.0;
/// How far out along a wrench's throw, in metres, a kart lands. Every point from the first to the
/// second must lie over track, with no wall on the way (`every_wrench_throw_lands_on_track`).
pub const THROW_LANDING: (usize, usize) = (4, 20);
/// How far out from a rail, in metres, its own wall reaches, which `open_rail_walls` cuts above
/// it: walls nearer than this don't block the way off it.
pub const END_CLEAR: f64 = 1.0;
/// How far back from a dead end along its rail, in metres, the wrench's rail starts, and the
/// farthest it may step back to clear a corner wall or off-track strip beside the end.
const END_BACK: f64 = 3.0;
const END_BACK_MAX: f64 = 12.0;

/// A wrench on a grind rail: its own rail starts on the grind rail's ride path at `at` and
/// climbs away along `dir`, so a kart grinding into it leaves the way `dir` points.
#[derive(Clone, Debug)]
pub struct Wrench {
    #[cfg_attr(not(test), allow(dead_code))]
    pub label: String,
    /// The start of its rail, on the ride path, in Wii units.
    pub at: V3,
    /// Its heading in plan, a unit vector.
    pub dir: V3,
}

/// What `end_wrench` made of one rail end.
#[derive(Clone, Debug)]
pub struct EndCheck {
    #[cfg_attr(not(test), allow(dead_code))]
    pub label: String,
    pub wrench: Option<Wrench>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub why: String,
}

/// The heights of the faces of `tris` over (x, z).
fn faces_over<'a>(tris: &'a [&'a Tri], x: f64, z: f64) -> impl Iterator<Item = f64> + 'a {
    tris.iter().filter_map(move |t| {
        let [a, b, c] = t.v;
        let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        if d.abs() < 1e-9 {
            return None;
        }
        let w0 = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / d;
        let w1 = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / d;
        let w2 = 1.0 - w0 - w1;
        (w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6).then(|| w0 * a[1] + w1 * b[1] + w2 * c[1])
    })
}

/// The course model's upward faces within `reach` of `c` in plan, from `lo` to `hi` high.
fn tops_near(tris: &[Tri], c: V3, reach: f64, lo: f64, hi: f64) -> Vec<&Tri> {
    tris.iter()
        .filter(|t| unit(cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0])))[1] > 0.7)
        .filter(|t| t.v.iter().any(|v| plan_dist(*v, c) <= reach) && t.v.iter().all(|v| v[1] >= lo && v[1] <= hi))
        .collect()
}

impl Ground {
    /// The same ground with the upright faces of the course model's walls, pillars and shop
    /// fronts (`STAGE_WALLS`) as walls for the rail end checks. Most of the pillars and some of
    /// the walls have no Wii collision, and `collision` gives them some. Slivers that stand on a
    /// single point in plan block nothing, and `plan_tri_seg` can't place them.
    pub fn with_stage(mut self, tris: &[Tri]) -> Ground {
        let upright = |t: &&Tri| unit(cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0])))[1].abs() < 0.7;
        let spread = |t: &&Tri| (0..3).any(|i| plan_dist(t.v[i], t.v[(i + 1) % 3]) * SCALE > 0.01);
        self.stage = tris.iter().filter(|t| STAGE_WALLS.contains(&t.material.as_str())).filter(upright).filter(spread).map(|t| t.v).collect();
        self
    }

    /// The walls, the Wii's and the drawn ones, as faces.
    fn every_wall(&self) -> impl Iterator<Item = &[V3; 3]> {
        self.walls.iter().map(|w| &w.v).chain(&self.stage)
    }

    /// Whether a wall standing across the way `dir` crosses a-b in plan anywhere from `lo` to
    /// `hi`. It faces within 60 degrees of along the way, so a wall running beside it doesn't count.
    fn wall_across(&self, a: V3, b: V3, lo: f64, hi: f64, dir: V3) -> bool {
        self.every_wall().any(|v| {
            let n = cross(sub(v[1], v[0]), sub(v[2], v[0]));
            let plan = unit([n[0], 0.0, n[2]]);
            let (wlo, whi) = (v.iter().map(|p| p[1]).fold(f64::MAX, f64::min), v.iter().map(|p| p[1]).fold(f64::MIN, f64::max));
            dot(plan, unit([dir[0], 0.0, dir[2]])).abs() >= 0.5 && whi >= lo && wlo <= hi && plan_tri_seg(v, a, b) < 1e-6
        })
    }

    /// Whether any wall, the Wii's or a drawn one, crosses a-b in plan anywhere from `lo` to `hi`.
    fn blocked(&self, a: V3, b: V3, lo: f64, hi: f64) -> bool {
        self.every_wall().any(|v| {
            let (wlo, whi) = (v.iter().map(|p| p[1]).fold(f64::MAX, f64::min), v.iter().map(|p| p[1]).fold(f64::MIN, f64::max));
            whi >= lo && wlo <= hi && plan_tri_seg(v, a, b) < 1e-6
        })
    }
}

/// The course materials of the walls, pillars and shop fronts a kart hits.
const STAGE_WALLS: [&str; 7] = ["kabe1_m", "kabe2_m", "kabe3_m", "pole_m", "decoration_m", "decoration2_m", "shop_m"];

/// The fountains' centres from the KMP, in KMP order.
pub fn fountains(k: &kmp::Kmp) -> Vec<V3> {
    k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == FOUNTAIN_GOBJ).map(|r| kmp::vec3(r, "pos")).collect()
}

/// The rim of the fountain at `c` on the course model: on each of `RIM_BEARINGS` bearings, the
/// middle of the rim's flat top. The top is the run no steeper than `RIM_FLAT` around the crest,
/// the highest upward face `RIM_REACH` out from the centre and no higher than it. Points go round
/// from +X towards +Z.
pub fn fountain_rim(tris: &[Tri], c: V3) -> Option<Vec<V3>> {
    let (r0, r1) = (RIM_REACH.0 / SCALE, RIM_REACH.1 / SCALE);
    let near = tops_near(tris, c, r1 + 1.0 / SCALE, c[1] - 8.0 / SCALE, c[1]);
    let step = RIM_STEP / SCALE;
    let flat = RIM_FLAT.to_radians().tan() * step;
    let mut ring = vec![];
    for i in 0..RIM_BEARINGS {
        let a = std::f64::consts::TAU * i as f64 / RIM_BEARINGS as f64;
        let u = [a.cos(), 0.0, a.sin()];
        let at = |r: f64| [c[0] + u[0] * r, 0.0, c[2] + u[2] * r];
        let top = |r: f64| { let p = at(r); faces_over(&near, p[0], p[2]).fold(None, |m: Option<f64>, y| Some(m.map_or(y, |m| m.max(y)))) };
        let profile: Vec<(f64, Option<f64>)> = (0..).map(|k| r0 + k as f64 * step).take_while(|r| *r <= r1).map(|r| (r, top(r))).collect();
        let (crest_at, _) = profile.iter().enumerate().filter_map(|(k, (_, y))| y.map(|y| (k, y))).fold(None, |m: Option<(usize, f64)>, (k, y)| match m {
            Some((_, my)) if my >= y => m,
            _ => Some((k, y)),
        })?;
        let level = |a: usize, b: usize| matches!((profile[a].1, profile[b].1), (Some(ya), Some(yb)) if (ya - yb).abs() <= flat);
        let (mut lo, mut hi) = (crest_at, crest_at);
        while lo > 0 && level(lo - 1, lo) {
            lo -= 1;
        }
        while hi + 1 < profile.len() && level(hi, hi + 1) {
            hi += 1;
        }
        let r = (profile[lo].0 + profile[hi].0) / 2.0;
        let p = at(r);
        ring.push([p[0], top(r)?, p[2]]);
    }
    Some(ring)
}

/// How far the route turns round `c` while it passes within `reach` of it in plan and
/// `LOOP_ROUTE_RISE` of `y`: positive when it goes round from +X towards +Z.
fn route_sweep(route: &[V3], c: V3, y: f64, reach: f64) -> f64 {
    let near = |p: V3| plan_dist(p, c) <= reach && (p[1] - y).abs() * SCALE <= LOOP_ROUTE_RISE;
    route.windows(2).filter(|w| near(w[0]) && near(w[1])).map(|w| {
        let (a, b) = (sub(w[0], c), sub(w[1], c));
        a[0] * b[2] - a[2] * b[0]
    }).sum()
}

/// Where the route goes on to after it passes `c`: the first route point after its closest
/// pass, within `LOOP_ROUTE_RISE` of `y`, that is `LOOP_AIM` past `rim` out from the centre.
fn route_after(route: &[V3], c: V3, y: f64, rim: f64) -> Option<V3> {
    let level = |p: &V3| (p[1] - y).abs() * SCALE <= LOOP_ROUTE_RISE;
    let (closest, _) = route.iter().enumerate().filter(|(_, p)| level(p)).min_by(|a, b| plan_dist(*a.1, c).total_cmp(&plan_dist(*b.1, c)))?;
    let out = rim + LOOP_AIM / SCALE;
    route.iter().cycle().skip(closest).take(route.len()).find(|p| level(p) && plan_dist(**p, c) >= out).copied()
}

/// One closed rail round the rim of each fountain (KMP `GOBJ` 11), going the way the route
/// passes it, and its wrench. Each loop starts and ends at its wrench: the point on the rim
/// whose way round points most nearly at where the route goes next, so a kart riding the loop
/// meets the wrench within one lap and is thrown on along the route.
pub fn fountain_loops(tris: &[Tri], k: &kmp::Kmp) -> Vec<(Rail, Wrench)> {
    let route = route_points(k);
    let mut out = vec![];
    for (i, c) in fountains(k).into_iter().enumerate() {
        let Some(mut ring) = fountain_rim(tris, c) else { continue };
        let rim_y = ring.iter().map(|p| p[1]).sum::<f64>() / ring.len() as f64;
        let rim_r = ring.iter().map(|p| plan_dist(*p, c)).fold(0.0, f64::max);
        if route_sweep(&route, c, rim_y, rim_r + LOOP_AIM / SCALE) < 0.0 {
            ring.reverse();
        }
        let Some(target) = route_after(&route, c, rim_y, rim_r) else { continue };
        let n = ring.len();
        let span = ((LOOP_TANGENT / SCALE) / (length(&ring) / n as f64)).round().max(1.0) as usize;
        let ahead = |j: usize| unit([ring[(j + span) % n][0] - ring[(j + n - span) % n][0], 0.0, ring[(j + span) % n][2] - ring[(j + n - span) % n][2]]);
        let toward = |j: usize| unit([target[0] - ring[j][0], 0.0, target[2] - ring[j][2]]);
        let seam = (0..n).max_by(|&a, &b| dot(ahead(a), toward(a)).total_cmp(&dot(ahead(b), toward(b)))).unwrap_or(0);
        ring.rotate_left(seam);
        ring.push(ring[0]);
        let rail = Rail { kind: Kind::Fountain, label: format!("fountain {i} loop"), points: ring, curved: true, riser: vec![] };
        let at = add(rail.points[0], [0.0, rail.ride_lift() / SCALE, 0.0]);
        let wrench = Wrench { label: format!("fountain {i} wrench"), at, dir: unit([target[0] - at[0], 0.0, target[2] - at[2]]) };
        out.push((rail, wrench));
    }
    out
}

/// The point `back` along `points` from its last one, and the rail's direction there.
fn back_from_end(points: &[V3], back: f64) -> (V3, V3) {
    let mut left = back;
    for w in points.windows(2).rev() {
        let l = dist(w[0], w[1]);
        if l >= left {
            let d = unit(sub(w[1], w[0]));
            return (sub(w[1], mul(d, left)), d);
        }
        left -= l;
    }
    (points[0], unit(sub(points[points.len() - 1], points[0])))
}

/// Whether the last end of `points` (a rail ridden `lift` above it) is a dead end, and if it is,
/// the wrench that turns a kart off it towards the route. A dead end has a wall across the way
/// on within `END_LOOK`, or no floor within `END_DROP` below the way on,
/// or only floor that `off` calls off the track. Its wrench starts
/// `END_BACK` back along the rail, stepping back a metre at a time up to `END_BACK_MAX` until a
/// throw fits, and aims at the route point from `END_AIM` away and at most
/// `END_AIM_DROP` down that needs the least turn, between `END_TURN`, or else the turn from
/// `end_sweep` nearest the closest route point. The way there has no
/// wall in it and lands on track all through `THROW_LANDING`. The wrench stands upright on its
/// rail (`wrench_pose`), so a low rim such as a fountain's takes one as well as a balcony does.
/// An end in the floor, or the end of a closed ring, is no dead end.
/// The walls include the drawn ones `Ground::with_stage` adds. A `dropped` end is a dead end
/// whatever lies ahead (`spiral_drop`).
pub fn end_wrench(label: &str, points: &[V3], lift: f64, dropped: bool, ground: &Ground, route: &[V3], off: &dyn Fn(V3) -> bool) -> EndCheck {
    let check = |wrench: Option<Wrench>, why: &str| EndCheck { label: label.into(), wrench, why: why.into() };
    let e = points[points.len() - 1];
    if points.len() < 2 || dist(points[0], e) * SCALE < 1.0 {
        return check(None, "closed ring, no end");
    }
    let (_, d_end) = back_from_end(points, 1.0 / SCALE);
    let ride_end = add(e, mul(up_of(d_end), lift));
    if ground.floor_near(ride_end, ride_end[1] + 0.5 / SCALE, 0.5 / SCALE).is_some() {
        return check(None, "ends in the floor");
    }
    let out = unit([d_end[0], 0.0, d_end[2]]);
    let ahead = add(ride_end, mul(out, END_LOOK / SCALE));
    let (lo, hi) = (ride_end[1] - 0.5 / SCALE, ride_end[1] + 2.0 / SCALE);
    let walled = ground.wall_across(ride_end, ahead, lo, hi, out);
    let floor = ground.floor_below(ahead, ride_end[1]).filter(|f| (ride_end[1] - f) * SCALE <= END_DROP);
    let on_track = floor.is_some_and(|f| !off([ahead[0], f, ahead[2]]));
    if !walled && on_track && !dropped {
        return check(None, "track straight on");
    }
    let yaw = |v: V3| v[0].atan2(v[2]);
    let ahead_why = if walled {
        "wall ahead"
    } else if floor.is_none() {
        "drop ahead"
    } else if on_track {
        "spiral wall ends"
    } else {
        "off-track ground ahead"
    };
    let near_route = |at: V3| {
        route
            .iter()
            .filter(move |q| (END_AIM.0..=END_AIM.1).contains(&(plan_dist(**q, at) * SCALE)) && q[1] <= at[1] + 1.0 / SCALE && (at[1] - q[1]) * SCALE <= END_AIM_DROP)
    };
    let max_back = (length(points) * SCALE * 0.5).min(END_BACK_MAX).max(END_BACK);
    let mut saw_aim = false;
    let mut back_m = END_BACK;
    while back_m <= max_back + 1e-6 {
        let (p, d) = back_from_end(points, back_m / SCALE);
        let at = add(p, mul(up_of(d), lift));
        let out_at = unit([d[0], 0.0, d[2]]);
        let turn = |v: V3| ((yaw(v) - yaw(out_at) + 3.0 * std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI).to_degrees();
        let headroom = |dir: V3| wrench_headroom(ground, at, dir);
        let lands = |v: V3| throw_lands(ground, off, at, v);
        let (band_lo, band_hi) = (at[1] - 0.5 / SCALE, at[1] + 2.0 / SCALE);
        let aims: Vec<(V3, V3)> = near_route(at)
            .map(|q| (*q, unit([q[0] - at[0], 0.0, q[2] - at[2]])))
            .filter(|(_, v)| (END_TURN.0..=END_TURN.1).contains(&turn(*v).abs()))
            .filter(|(q, v)| {
                let reach = plan_dist(*q, at).min(THROW_LANDING.1 as f64 / SCALE);
                !ground.blocked(add(at, mul(*v, END_CLEAR / SCALE)), add(at, mul(*v, reach)), band_lo, band_hi)
            })
            .collect();
        saw_aim |= !aims.is_empty();
        let found = aims.iter().filter(|(_, v)| lands(*v)).min_by(|a, b| turn(a.1).abs().total_cmp(&turn(b.1).abs())).map(|&(q, v)| (q, v));
        // No route point lines up with a clear throw: sweep the turns instead, preferring one
        // towards the nearest route point.
        let found = found.or_else(|| {
            let q = *near_route(at).min_by(|a, b| plan_dist(**a, at).total_cmp(&plan_dist(**b, at)))?;
            let toward = unit([q[0] - at[0], 0.0, q[2] - at[2]]);
            end_sweep(out_at)
                .into_iter()
                .filter(|v| lands(*v))
                .min_by(|a, b| (dot(*b, toward) > 0.0).cmp(&(dot(*a, toward) > 0.0)).then_with(|| turn(*a).abs().total_cmp(&turn(*b).abs())))
                .map(|v| (q, v))
        });
        if let Some((q, v)) = found {
            return check(
                Some(Wrench { label: format!("{label} wrench"), at, dir: v }),
                &format!("{ahead_why}; {back_m:.0} m back, route {:.0} m off, turning {:.0} deg, {:.1} m over the floor", plan_dist(q, at) * SCALE, turn(v), headroom(v).min(99.0)),
            );
        }
        back_m += 1.0;
    }
    if !saw_aim {
        check(None, &format!("{ahead_why}, but no route in reach off to the side"))
    } else {
        check(None, &format!("{ahead_why}, but no throw towards the route lands on track"))
    }
}

/// The headings a dead end's wrench may throw along when no route point lines up: every 5
/// degrees from the least of `END_TURN` to `END_SWEEP_TURN` either side of `out`.
fn end_sweep(out: V3) -> Vec<V3> {
    let base = out[0].atan2(out[2]);
    (-(END_SWEEP_TURN as i32)..=END_SWEEP_TURN as i32)
        .step_by(5)
        .filter(|deg| deg.abs() as f64 >= END_TURN.0)
        .map(|deg| {
            let a = base + (deg as f64).to_radians();
            [a.sin(), 0.0, a.cos()]
        })
        .collect()
}

/// How high a wrench's rail starting at `at` and climbing along `dir` runs over the floor at
/// its lowest, in metres, past the grind rail's own wall, as the verdict reports it.
fn wrench_headroom(ground: &Ground, at: V3, dir: V3) -> f64 {
    let (climb, run) = (WRENCH_RAIL.1.to_radians(), WRENCH_RAIL.0 * WRENCH_RAIL.1.to_radians().cos());
    (0..=6)
        .map(|k| END_CLEAR + (run - END_CLEAR) * k as f64 / 6.0)
        .filter_map(|x| ground.floor_below(add(at, mul(dir, x / SCALE)), at[1]).map(|f| (at[1] - f) * SCALE + x * climb.tan()))
        .fold(f64::MAX, f64::min)
}

/// Whether a kart thrown from `at` along `v` lands on track from the first to the last of
/// `THROW_LANDING`, with no wall on the way.
fn throw_lands(ground: &Ground, off: &dyn Fn(V3) -> bool, at: V3, v: V3) -> bool {
    let (band_lo, band_hi) = (at[1] - 0.5 / SCALE, at[1] + 2.0 / SCALE);
    let mut prev = add(at, mul(v, END_CLEAR / SCALE));
    (THROW_LANDING.0..=THROW_LANDING.1).all(|s| {
        let p = add(at, mul(v, s as f64 / SCALE));
        let clear = !ground.blocked(prev, p, band_lo, band_hi);
        prev = p;
        clear && ground.floor_below(p, at[1]).is_some_and(|y| !off([p[0], y, p[2]]))
    })
}

/// Every rail end checked against `end_wrench`, both ends of each rail but the loops.
pub fn end_checks(rails: &[Rail], ground: &Ground, route: &[V3], off: &dyn Fn(V3) -> bool) -> Vec<EndCheck> {
    let mut out = vec![];
    for r in rails.iter().filter(|r| !r.is_loop() && r.points.len() >= 2) {
        let lift = r.ride_lift() / SCALE;
        let back: Vec<V3> = r.points.iter().rev().copied().collect();
        for (end, points) in [("start", back.as_slice()), ("end", r.points.as_slice())] {
            out.push(end_wrench(&format!("{} {end}", r.label), points, lift, spiral_drop(r, points, lift, ground), ground, route, off));
        }
    }
    out
}

/// Whether the last end of `points`, rail `r`'s points ridden `lift` above them, is the low end
/// of a spiral rail and hangs out of `HOP_REACH` over the floor. The rail stops there with the
/// wall under it, at the foot of a spiral the race leaves by or at the end of the halfpipe's
/// edge, and throws karts back onto the route even where the track runs on past it.
fn spiral_drop(r: &Rail, points: &[V3], lift: f64, ground: &Ground) -> bool {
    let (first, e) = (points[0], points[points.len() - 1]);
    let ride = e[1] + lift;
    matches!(r.kind, Kind::SpiralInner | Kind::SpiralOuter) && e[1] < first[1] && ground.floor_below(e, ride).is_some_and(|f| (ride - f) * SCALE > HOP_REACH)
}

/// Off-track ground by the route, as `offtrack::Track` judges it before any rail clears Lakitu
/// from it, or a floor Lakitu picks up from (`convert::rescue_floors`).
pub fn off_track(k: &kmp::Kmp, tris: &[kcl::Triangle]) -> impl Fn(V3) -> bool {
    let track = crate::offtrack::Track::new(k, tris);
    let palms: Vec<V3> = k.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == crate::convert::PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
    let rescue: Vec<kcl::Triangle> = crate::convert::rescue_floors(tris, &palms, track.route()).into_iter().map(|i| tris[i]).collect();
    move |p: V3| track.is_off(p) || rescue.iter().any(|t| kcl::floor_at_any(std::slice::from_ref(t), p[0], p[2]).is_some_and(|y| (y - p[1]).abs() * SCALE < 0.5))
}

/// Every wrench the course gets: one per fountain loop and one at each dead end.
pub fn course_wrenches(model_path: &Path, k: &kmp::Kmp, rails: &[Rail]) -> Result<Vec<Wrench>> {
    let model = brres::load(&std::fs::read(model_path)?)?;
    let tris = triangles(&model);
    let kcl_tris = kcl::parse(&std::fs::read(model_path.with_file_name("course.kcl"))?)?;
    let ground = Ground::new(&kcl_tris).with_stage(&tris);
    let mut out: Vec<Wrench> = if rails.iter().any(Rail::is_loop) { fountain_loops(&tris, k).into_iter().map(|(_, w)| w).collect() } else { vec![] };
    out.extend(end_checks(rails, &ground, &route_points(k), &off_track(k, &kcl_tris)).into_iter().filter_map(|c| c.wrench));
    Ok(out)
}

/// A wrench's rail and actor in world space: its rail's two points and their `Rotate`, where the
/// actor stands, and how the actor turns. The rail climbs along the throw as the shipped ones
/// do, but the actor stands upright on it: the shipped model lies along its local +Z from the
/// hub to the jaw, so copying the rail's turn would lay it along the throw. The actor turns +Z
/// to world up, jaw on top, with its flat face towards the throw.
pub fn wrench_pose(w: &Wrench, place: &Place) -> ([V3; 2], [f32; 3], V3, [f32; 3]) {
    let a = place.world(w.at);
    let plan = unit(sub(place.world(add(w.at, w.dir)), a));
    let (climb, length) = (WRENCH_RAIL.1.to_radians(), WRENCH_RAIL.0);
    let dir = [plan[0] * climb.cos(), climb.sin(), plan[2] * climb.cos()];
    let actor = add(add(a, mul(dir, WRENCH_ACTOR.0)), mul(up_of(dir), -WRENCH_ACTOR.1));
    ([a, add(a, mul(dir, length))], rotate_of(dir), actor, upright_of(plan))
}

/// Euler angles (`Rz * Ry * Rx`) that stand the wrench model's +Z straight up and turn its +Y
/// face along `plan`, a heading in plan.
fn upright_of(plan: V3) -> [f32; 3] {
    [-std::f32::consts::FRAC_PI_2, (-plan[0]).atan2(-plan[2]) as f32, 0.0]
}

/// Each wrench's own `RailSlidePath`, numbered on from rail `first`.
pub fn wrench_rails(wrenches: &[Wrench], place: &Place, first: usize) -> Vec<Byml> {
    wrenches
        .iter()
        .enumerate()
        .map(|(j, w)| {
            let i = first + j;
            let (ends, rot, _, _) = wrench_pose(w, place);
            let points = ends
                .iter()
                .enumerate()
                .map(|(k, p)| {
                    let mut node = Byml::map();
                    node.insert("Gyaml", Byml::Str(GYAML.into()));
                    node.insert("Hash", Byml::U64(point_hash(i, k)));
                    node.insert("InstanceId", Byml::Str(uuid(point_hash(i, k))));
                    node.insert("Name", Byml::Str("RailSlidePath.Node".into()));
                    node.insert("Parent", Byml::U64(rail_hash(i)));
                    node.insert("RectOffset", Byml::floats(&WRENCH_RECT.0));
                    node.insert("RectSize", Byml::floats(&WRENCH_RECT.1));
                    node.insert("Rotate", Byml::floats(&rot));
                    node.insert("Translation", Byml::floats(&p.map(|v| v as f32)));
                    node
                })
                .collect();
            let mut r = Byml::map();
            r.insert("Gyaml", Byml::Str(GYAML.into()));
            r.insert("Hash", Byml::U64(rail_hash(i)));
            r.insert("InstanceId", Byml::Str(uuid(rail_hash(i))));
            r.insert("IsClosed", Byml::Bool(false));
            r.insert("Name", Byml::Str("RailSlidePath".into()));
            r.insert("Points", Byml::Array(points));
            r
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Lakitu clearance

/// How far from a rail in plan, in metres, Lakitu never picks up a kart: a kart grinding a
/// rail, jumping off it or tricking near it always lands on floor.
pub const RAIL_RESCUE_CLEARANCE: f64 = 15.0;
/// How much wider the clearance gets for each metre below the rail, for the arc of a kart
/// jumping off it to either side.
pub const RAIL_JUMP_SPREAD: f64 = 1.0;
/// How far round the lap, in metres, a floor in a rail's clearance may join the race route from
/// the rail's own place on it and still be track. Further round, a kart that jumps off the rail
/// onto it would skip part of the lap, or lose it, so Lakitu picks it up there.
pub const RAIL_PROGRESS_GAP: f64 = 100.0;
/// How far above the rail the clearance reaches, for tricks off it, in metres.
pub const RAIL_JUMP_RISE: f64 = 8.0;
/// The room, in metres, a kart riding a rail keeps from walls on either side of its path.
pub const RIDE_CLEARANCE: f64 = 0.35;
/// The smallest piece the clearance cuts a pickup floor into, in Wii units. A piece still partly
/// inside at this size counts as inside.
const CLEARANCE_PIECE: f64 = 600.0;
const CLEARANCE_CELL: f64 = 2000.0;
/// How far below and above a rail, in metres, an invisible wall near it blocks getting on or off:
/// standing on the wall top or railing the rail runs along, or across the way off it.
pub const RAIL_WALL_BELOW: f64 = 2.0;
pub const RAIL_WALL_ABOVE: f64 = 6.0;

/// Points over triangle `v` no more than `step` apart, corners and edges included.
fn tri_samples(v: &[V3; 3], step: f64) -> impl Iterator<Item = V3> + '_ {
    let n = ((0..3).map(|k| dist(v[k], v[(k + 1) % 3])).fold(0.0, f64::max) / step).ceil().max(1.0) as usize;
    (0..=n).flat_map(move |i| (0..=n - i).map(move |j| {
        let (a, b) = (i as f64 / n as f64, j as f64 / n as f64);
        [0, 1, 2].map(|k| v[0][k] + a * (v[1][k] - v[0][k]) + b * (v[2][k] - v[0][k]))
    }))
}

/// The space around every rail where no floor is pickup ground: within
/// `RAIL_RESCUE_CLEARANCE` of the rail in plan, from `RAIL_JUMP_RISE` above it all the way
/// down, widening by `RAIL_JUMP_SPREAD` for each metre of drop. In Wii units, like the KCL.
#[derive(Clone)]
pub struct Clearance {
    segs: Vec<(V3, V3)>,
    kinds: Vec<Kind>,
    grid: HashMap<(i64, i64), Vec<usize>>,
    /// Each segment's place round the lap, in Wii units along the enemy route
    /// (`reach::Route`), once `with_route` sets it.
    progress: Vec<Option<f64>>,
}

fn clearance_cell(x: f64, z: f64) -> (i64, i64) {
    ((x / CLEARANCE_CELL).floor() as i64, (z / CLEARANCE_CELL).floor() as i64)
}

/// Where along a-b in plan lies closest to `p`, from 0 to 1, and how far away it is.
fn plan_closest(p: V3, a: V3, b: V3) -> (f64, f64) {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    let t = (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
    (t, (a[0] + t * dx - p[0]).hypot(a[2] + t * dz - p[2]))
}

/// The plan distance between triangle `v` and segment a-b: 0 where they overlap.
fn plan_tri_seg(v: &[V3; 3], a: V3, b: V3) -> f64 {
    let p2 = |p: V3| [p[0], p[2]];
    let tri = [p2(v[0]), p2(v[1]), p2(v[2])];
    let side = |o: [f64; 2], u: [f64; 2], w: [f64; 2]| (u[0] - o[0]) * (w[1] - o[1]) - (u[1] - o[1]) * (w[0] - o[0]);
    let inside = |q: [f64; 2]| {
        let s = [side(tri[0], tri[1], q), side(tri[1], tri[2], q), side(tri[2], tri[0], q)];
        s.iter().all(|&x| x >= 0.0) || s.iter().all(|&x| x <= 0.0)
    };
    if inside(p2(a)) || inside(p2(b)) {
        return 0.0;
    }
    let mut d = f64::MAX;
    for k in 0..3 {
        let (u, w) = (v[k], v[(k + 1) % 3]);
        let (s1, s2) = (side(p2(a), p2(b), p2(u)), side(p2(a), p2(b), p2(w)));
        let (s3, s4) = (side(p2(u), p2(w), p2(a)), side(p2(u), p2(w), p2(b)));
        if s1 * s2 < 0.0 && s3 * s4 < 0.0 {
            return 0.0;
        }
        d = d.min(plan_closest(u, a, b).1).min(plan_closest(a, u, w).1).min(plan_closest(b, u, w).1);
    }
    d
}

impl Clearance {
    /// The clearance around `rails`, for floors no lower than `lowest`.
    pub fn new(rails: &[Rail], lowest: f64) -> Clearance {
        let segs: Vec<(V3, V3)> = rails.iter().flat_map(|r| r.points.windows(2).map(|w| (w[0], w[1]))).collect();
        let kinds: Vec<Kind> = rails.iter().flat_map(|r| r.points.windows(2).map(|_| r.kind)).collect();
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, (a, b)) in segs.iter().enumerate() {
            let reach = Self::reach(a[1].max(b[1]) - lowest);
            let (c0, c1) = (clearance_cell(a[0].min(b[0]) - reach, a[2].min(b[2]) - reach), clearance_cell(a[0].max(b[0]) + reach, a[2].max(b[2]) + reach));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    grid.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        let progress = vec![None; segs.len()];
        Clearance { segs, kinds, grid, progress }
    }

    /// How far the clearance reaches in plan at `drop` Wii units below a rail, in Wii units.
    fn reach(drop: f64) -> f64 {
        (RAIL_RESCUE_CLEARANCE + RAIL_JUMP_SPREAD * drop.max(0.0) * SCALE) / SCALE
    }

    fn near_ids(&self, x0: f64, z0: f64, x1: f64, z1: f64) -> Vec<usize> {
        let (c0, c1) = (clearance_cell(x0, z0), clearance_cell(x1, z1));
        let mut ids: Vec<usize> = (c0.0..=c1.0).flat_map(|cx| (c0.1..=c1.1).map(move |cz| (cx, cz))).flat_map(|c| self.grid.get(&c).into_iter().flatten().copied()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn near(&self, x0: f64, z0: f64, x1: f64, z1: f64) -> impl Iterator<Item = &(V3, V3)> {
        self.near_ids(x0, z0, x1, z1).into_iter().map(|i| &self.segs[i])
    }

    /// Whether point `p` lies in the clearance.
    pub fn contains(&self, p: V3) -> bool {
        self.near(p[0], p[2], p[0], p[2]).any(|&(a, b)| {
            let (t, d) = plan_closest(p, a, b);
            let y = a[1] + t * (b[1] - a[1]);
            p[1] <= y + RAIL_JUMP_RISE / SCALE && d <= Self::reach(y - p[1])
        })
    }

    /// Whether any part of triangle `v` might lie in the clearance. It errs towards yes.
    pub fn touches(&self, v: &[V3; 3]) -> bool {
        !self.touching(v).is_empty()
    }

    /// The segments whose clearance any part of triangle `v` might lie in.
    fn touching(&self, v: &[V3; 3]) -> Vec<usize> {
        let lo = v.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
        let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
        let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max));
        let mut out = vec![];
        for i in self.near_ids(x0, z0, x1, z1) {
            let (a, b) = self.segs[i];
            let top = a[1].max(b[1]);
            if lo <= top + RAIL_JUMP_RISE / SCALE && plan_tri_seg(v, a, b) <= Self::reach(top - lo) {
                out.push(i);
            }
        }
        out
    }

    /// The same clearance, with each rail's place round the lap: that of the route sample
    /// nearest the middle of each segment.
    pub fn with_route(mut self, route: &crate::reach::Route) -> Clearance {
        self.progress = self.segs.iter().map(|&(a, b)| route.progress_at(mul(add(a, b), 0.5))).collect();
        self
    }

    /// Whether floor `v`, which drives back onto the route at progress `joins`, carries on
    /// from a rail whose clearance it touches: it joins the route within `RAIL_PROGRESS_GAP`
    /// of that rail's place round the lap. A floor the clearance doesn't touch, or one beside a
    /// rail with no place set, does too.
    pub fn follows(&self, v: &[V3; 3], joins: &[f64], route: &crate::reach::Route) -> bool {
        let near = self.touching(v);
        let placed: Vec<f64> = near.iter().filter_map(|&i| self.progress.get(i).copied().flatten()).collect();
        placed.len() < near.len() || placed.iter().any(|&p| joins.iter().any(|&j| route.gap(p, j) <= RAIL_PROGRESS_GAP / SCALE))
    }

    /// The kind of the first rail whose band triangle `v` enters: within `reach` metres of the
    /// rail in plan, from `RAIL_WALL_BELOW` below it to `RAIL_WALL_ABOVE` above it.
    pub fn band_rail(&self, v: &[V3; 3], reach: f64) -> Option<Kind> {
        let r = reach / SCALE;
        let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min) - r, v.iter().map(|p| p[0]).fold(f64::MIN, f64::max) + r);
        let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min) - r, v.iter().map(|p| p[2]).fold(f64::MIN, f64::max) + r);
        let (lo, hi) = (v.iter().map(|p| p[1]).fold(f64::MAX, f64::min), v.iter().map(|p| p[1]).fold(f64::MIN, f64::max));
        let near: Vec<usize> = self.near_ids(x0, z0, x1, z1).into_iter().filter(|&i| {
            let (a, b) = self.segs[i];
            lo <= a[1].max(b[1]) + RAIL_WALL_ABOVE / SCALE && hi >= a[1].min(b[1]) - RAIL_WALL_BELOW / SCALE && plan_tri_seg(v, a, b) <= r
        }).collect();
        if near.is_empty() {
            return None;
        }
        tri_samples(v, 0.25 / SCALE).find_map(|p| near.iter().find(|&&i| {
            let (a, b) = self.segs[i];
            let (t, d) = plan_closest(p, a, b);
            let y = a[1] + t * (b[1] - a[1]);
            d <= r && p[1] >= y - RAIL_WALL_BELOW / SCALE && p[1] <= y + RAIL_WALL_ABOVE / SCALE
        }).map(|&i| self.kinds[i]))
    }

    /// Triangle `v` cut into pieces inside the clearance (true) or wholly outside it (false).
    pub fn split(&self, v: [V3; 3]) -> Vec<([V3; 3], bool)> {
        let mut out = vec![];
        let mut stack = vec![v];
        while let Some(v) = stack.pop() {
            if !self.touches(&v) {
                out.push((v, false));
                continue;
            }
            let all_in = (0..=4).all(|i| (0..=4 - i).all(|j| {
                let (a, b) = (i as f64 / 4.0, j as f64 / 4.0);
                self.contains([0, 1, 2].map(|k| v[0][k] + a * (v[1][k] - v[0][k]) + b * (v[2][k] - v[0][k])))
            }));
            let edge = (0..3).map(|k| dist(v[k], v[(k + 1) % 3])).fold(0.0, f64::max);
            if all_in || edge <= CLEARANCE_PIECE {
                out.push((v, true));
                continue;
            }
            let m = |a: usize, b: usize| mul(add(v[a], v[b]), 0.5);
            let (m01, m12, m20) = (m(0, 1), m(1, 2), m(2, 0));
            stack.extend([[v[0], m01, m20], [m01, v[1], m12], [m20, m12, v[2]], [m01, m12, m20]]);
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Race file rails and the pipe model

/// The course's mapping from Wii units to world metres: KMP start at the anchor, turned by yaw.
#[derive(Clone, Copy)]
pub struct Place {
    pub origin: V3,
    pub at: V3,
    pub yaw: f64,
}

impl Place {
    pub fn world(&self, p: V3) -> V3 {
        let [x, y, z] = [0, 1, 2].map(|k| (p[k] - self.origin[k]) * crate::convert::SCALE[k]);
        let (c, s) = (self.yaw.cos(), self.yaw.sin());
        [self.at[0] + c * x + s * z, self.at[1] + y, self.at[2] - s * x + c * z]
    }

    /// The Wii point `world` maps from.
    pub fn wii(&self, w: V3) -> V3 {
        let [x, y, z] = sub(w, self.at);
        let (c, s) = (self.yaw.cos(), self.yaw.sin());
        let local = [c * x - s * z, y, s * x + c * z];
        [0, 1, 2].map(|k| local[k] / crate::convert::SCALE[k] + self.origin[k])
    }
}

/// One point of a written rail in world metres, on the surface it follows: its direction along
/// the rail and, on curved rails, its Bezier handles in and out.
#[derive(Clone, Copy)]
struct Node {
    p: V3,
    dir: V3,
    handles: Option<(V3, V3)>,
}

fn bezier(p0: V3, c1: V3, c2: V3, p3: V3, t: f64) -> V3 {
    let s = 1.0 - t;
    [0, 1, 2].map(|k| s * s * s * p0[k] + 3.0 * s * s * t * c1[k] + 3.0 * s * t * t * c2[k] + t * t * t * p3[k])
}

/// The curve through a run of nodes, about every `step` metres.
fn trace(run: &[Node], step: f64) -> Vec<V3> {
    let mut out = vec![run[0].p];
    for w in run.windows(2) {
        let (a, b) = (w[0], w[1]);
        let n = (dist(a.p, b.p) / step).ceil().max(1.0) as usize;
        for k in 1..=n {
            let t = k as f64 / n as f64;
            out.push(match (a.handles, b.handles) {
                (Some((_, c1)), Some((c2, _))) => bezier(a.p, c1, c2, b.p, t),
                _ => add(a.p, mul(sub(b.p, a.p), t)),
            });
        }
    }
    out
}

/// A rail's points in world metres, resampled for writing. Curved rails get evenly spaced
/// points with Bezier handles fitted to the polyline between them; straight ones split where
/// `splits_at` says and keep their corners, with long segments cut to `MAX_GAP`.
fn runs(rail: &Rail, place: &Place) -> Vec<Vec<Node>> {
    let w: Vec<V3> = rail.points.iter().map(|&p| place.world(p)).collect();
    if rail.curved {
        let total = length(&w);
        let closed = rail.is_loop();
        let n = ((total / if closed { LOOP_STEP } else { CURVE_STEP }).ceil() as usize + 1).max(2);
        let at = |s: f64| -> V3 {
            let s = if closed { s.rem_euclid(total) } else { s };
            let mut acc = 0.0;
            for seg in w.windows(2) {
                let l = dist(seg[0], seg[1]);
                if acc + l >= s {
                    return add(seg[0], mul(sub(seg[1], seg[0]), (s - acc) / l.max(1e-9)));
                }
                acc += l;
            }
            w[w.len() - 1]
        };
        let ss: Vec<f64> = (0..n).map(|i| total * i as f64 / (n - 1) as f64).collect();
        let h = (total / (n - 1) as f64 / 4.0).min(2.0);
        let mut nodes: Vec<Node> = ss.iter().map(|&s| Node { p: at(s), dir: if closed { unit(sub(at(s + h), at(s - h))) } else { unit(sub(at((s + h).min(total)), at((s - h).max(0.0)))) }, handles: None }).collect();
        // Handle lengths out of node i and into node i + 1, least squares against the polyline.
        let mut out_len = vec![0.0; n];
        let mut in_len = vec![0.0; n];
        for i in 0..n - 1 {
            let (p0, p3, t0, t3) = (nodes[i].p, nodes[i + 1].p, nodes[i].dir, nodes[i + 1].dir);
            let chord = dist(p0, p3);
            let (mut a11, mut a12, mut a22, mut r1, mut r2) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for j in 1..32 {
                let t = j as f64 / 32.0;
                let q = at(ss[i] + (ss[i + 1] - ss[i]) * t);
                let (b0, b1, b2, b3) = ((1.0 - t).powi(3), 3.0 * (1.0 - t).powi(2) * t, 3.0 * (1.0 - t) * t * t, t.powi(3));
                let r = sub(q, add(mul(p0, b0 + b1), mul(p3, b2 + b3)));
                a11 += b1 * b1;
                a12 -= b1 * b2 * dot(t0, t3);
                a22 += b2 * b2;
                r1 += b1 * dot(t0, r);
                r2 -= b2 * dot(t3, r);
            }
            let det = a11 * a22 - a12 * a12;
            let (mut a, mut b) = if det.abs() > 1e-12 { ((r1 * a22 - r2 * a12) / det, (a11 * r2 - a12 * r1) / det) } else { (chord / 3.0, chord / 3.0) };
            if !(a.is_finite() && b.is_finite()) {
                (a, b) = (chord / 3.0, chord / 3.0);
            }
            out_len[i] = a.clamp(0.1 * chord, 0.6 * chord);
            in_len[i + 1] = b.clamp(0.1 * chord, 0.6 * chord);
        }
        // A loop's last node is its first, so the two share their handles.
        (in_len[0], out_len[n - 1]) = if closed { (in_len[n - 1], out_len[0]) } else { (out_len[0], in_len[n - 1]) };
        for (i, node) in nodes.iter_mut().enumerate() {
            node.handles = Some((sub(node.p, mul(node.dir, in_len[i])), add(node.p, mul(node.dir, out_len[i]))));
        }
        return vec![nodes];
    }
    // Split at corners.
    let mut pieces: Vec<Vec<V3>> = vec![vec![w[0]]];
    for i in 1..w.len() {
        pieces.last_mut().unwrap().push(w[i]);
        if i + 1 < w.len() {
            if splits_at(w[i - 1], w[i], w[i + 1]) {
                pieces.push(vec![w[i]]);
            }
        }
    }
    let mut out = vec![];
    for piece in pieces.into_iter().filter(|p| length(p) >= MIN_LENGTH) {
        let mut pts = vec![piece[0]];
        for seg in piece.windows(2) {
            let n = (dist(seg[0], seg[1]) / MAX_GAP).ceil().max(1.0) as usize;
            for k in 1..=n {
                pts.push(add(seg[0], mul(sub(seg[1], seg[0]), k as f64 / n as f64)));
            }
        }
        let dirs: Vec<V3> = (0..pts.len()).map(|i| unit(sub(pts[(i + 1).min(pts.len() - 1)], pts[i.saturating_sub(1)]))).collect();
        let both: Vec<Node> = pts.into_iter().zip(dirs).map(|(p, dir)| Node { p, dir, handles: None }).collect();
        out.push(both);
    }
    out
}

/// The up direction square to `dir` in the vertical plane through it.
fn up_of(dir: V3) -> V3 {
    let up = sub([0.0, 1.0, 0.0], mul(dir, dir[1]));
    if len(up) < 1e-6 { [1.0, 0.0, 0.0] } else { unit(up) }
}

/// Where a kart rides a rail in world space: on the balustrade or railing bar, or along the pipe's top.
fn ride_offset(rail: &Rail, dir: V3) -> V3 {
    let lift = rail.ride_lift();
    if lift > 0.0 { mul(up_of(dir), lift) } else { [0.0; 3] }
}

fn ride_runs(rail: &Rail, place: &Place) -> Vec<Vec<Node>> {
    let mut runs = runs(rail, place);
    for node in runs.iter_mut().flatten() {
        let lift = ride_offset(rail, node.dir);
        node.p = add(node.p, lift);
        node.handles = node.handles.map(|(a, b)| (add(a, lift), add(b, lift)));
    }
    runs
}

/// Shipped pipe rails have an upward road face at the ride height. Sample the same
/// lifted Bezier that the game reads, including both ends of each straight run.
#[cfg(test)]
pub fn collision_tops(rails: &[Rail], place: &Place) -> Vec<crate::phive_writer::CollisionTri> {
    rail_tops(rails, place, &[], &[])
}

/// A wall a kart can ride up onto a rail from one side, in world space. `ride` is the ride point
/// and `out` the way out across the rail in plan. The kart climbs a flat upright face `edge`
/// metres out from the ride path, from the floor at its foot, `foot` high, up to `top`, then a
/// lip (`Climb::lip`) over onto the rail.
#[derive(Clone, Copy, Debug)]
pub struct Climb {
    pub ride: V3,
    pub out: V3,
    pub edge: f64,
    pub top: f64,
    pub foot: f64,
}

/// The most steps `rail_tops` puts on the lip from the ride path down to a climb face, so they
/// turn by 3.75 degrees or more each.
const LIP_STEPS: usize = 24;
/// The shortest step on a lip, in metres. Collision stores corners to 1/512 m, which would turn a
/// shorter step by several degrees.
const LIP_STEP: f64 = 0.05;
/// How far out from the ride path, in metres, the road strip along it reaches over a climb face
/// before its lip turns down.
const LIP_INSET: f64 = 0.05;
/// How far past a climb face, and over the ride path, `open_climbs` clears the way, in metres.
const CLIMB_ROOM: f64 = 0.6;

impl Climb {
    /// The lip from the ride path down to the climb face, so a kart riding up the face rolls over
    /// onto the rail: level from the road strip's edge, then a quarter circle as wide as the face
    /// is out from the strip or as deep as `top` is under the ride path, whichever is less,
    /// upright where it meets the face. Each point with its outward normal; the first two are
    /// the same point when the circle takes the whole width.
    pub fn lip(&self) -> Vec<(V3, V3)> {
        let w = self.edge - LIP_INSET;
        let r = w.min(self.ride[1] - self.top).max(0.0);
        let steps = ((r * std::f64::consts::FRAC_PI_2 / LIP_STEP).ceil() as usize).clamp(2, LIP_STEPS);
        let centre = add(self.ride, add(mul(self.out, LIP_INSET + w - r), [0.0, -r, 0.0]));
        let mut lip = vec![(add(self.ride, mul(self.out, LIP_INSET)), [0.0, 1.0, 0.0])];
        lip.extend((0..=steps).map(|k| {
            let turn = std::f64::consts::FRAC_PI_2 * k as f64 / steps as f64;
            let n = add(mul(self.out, turn.sin()), [0.0, turn.cos(), 0.0]);
            (add(centre, mul(n, r)), n)
        }));
        lip
    }

    /// The way a kart's underside goes from the foot of the climb face up onto the rail, each
    /// point with its outward normal: the face, then the lip.
    pub fn path(&self) -> Vec<(V3, V3)> {
        let base = add(self.ride, mul(self.out, self.edge));
        let mut path = vec![([base[0], self.foot - CLIMB_SINK, base[2]], self.out)];
        path.extend(self.lip().into_iter().rev());
        path
    }
}

/// How far below the floor at its foot, in metres, a climb face starts, so no seam opens there.
const CLIMB_SINK: f64 = 0.1;

/// The walls beside each ride line (`ride_lines`), at each of its points: on the left, then on
/// the right.
pub type Climbs = Vec<Vec<[Option<Climb>; 2]>>;

/// The ride points of each of the rails' runs, at most 1 m apart, each with the unit vector to
/// the right of the rail in plan.
pub fn ride_lines(rails: &[Rail], place: &Place) -> Vec<Vec<(V3, V3)>> {
    let mut lines = vec![];
    for rail in rails {
        for run in ride_runs(rail, place) {
            let points = if rail.curved {
                trace(&run, 1.0)
            } else {
                let mut points = vec![run[0].p];
                for w in run.windows(2) {
                    let n = dist(w[0].p, w[1].p).ceil().max(1.0) as usize;
                    points.extend((1..=n).map(|i| add(w[0].p, mul(sub(w[1].p, w[0].p), i as f64 / n as f64))));
                }
                points
            };
            lines.push(
                (0..points.len())
                    .map(|i| (points[i], unit(cross([0.0, 1.0, 0.0], sub(points[(i + 1).min(points.len() - 1)], points[i.saturating_sub(1)])))))
                    .collect(),
            );
        }
    }
    lines
}

/// Each run of `climbs` along a ride line on one side, as pairs of neighbours.
fn climb_pairs(climbs: &[Vec<[Option<Climb>; 2]>]) -> impl Iterator<Item = (Climb, Climb)> + '_ {
    climbs.iter().flat_map(|line| line.windows(2).flat_map(|w| (0..2).filter_map(move |s| Some((w[0][s]?, w[1][s]?)))))
}

/// Clears the way up each wall in `climbs`: every face from just over the floor at its foot to
/// `CLIMB_ROOM` over the ride path, and from the ride path to `CLIMB_ROOM` past the climb face.
/// Steps, panels, posts, kerbs, plants and invisible walls there would catch a kart on its way up.
/// Pickup ground (tag 6) stays, such as a grass bed behind a railing's climb face, so Lakitu
/// still waits there.
pub fn open_climbs(tris: &mut Vec<crate::phive_writer::CollisionTri>, climbs: &[Vec<[Option<Climb>; 2]>]) {
    open(tris, &climb_openings(climbs), |t| t.tag != 6);
}

/// Whether `open_climbs` clears a point.
pub fn climbs_clear(climbs: &[Vec<[Option<Climb>; 2]>]) -> impl Fn(V3) -> bool {
    let openings = climb_openings(climbs);
    move |p| openings.iter().any(|(centre, planes, _, _)| planes.iter().all(|&(axis, limit)| dot(sub(p, *centre), axis) <= limit))
}

/// The blocks `open_climbs` clears, one per pair of neighbouring climbs: in plan, the four-sided
/// shape from the ride path out along each climb's own `out`, so the blocks along a bend meet
/// with no gap on its outside, reaching 0.1 m past `CLIMB_ROOM` and 0.02 m past each end. It
/// starts `LIP_INSET` behind the ride path, under the road strip, to take in the drawn wall or
/// railing panel the rail stands on, which lies behind the climb face where no kart reaches.
fn climb_openings(climbs: &[Vec<[Option<Climb>; 2]>]) -> Vec<Opening> {
    let flat = |v: V3| { let l = v[0].hypot(v[2]); [v[0] / l, 0.0, v[2] / l] };
    climb_pairs(climbs)
        .filter_map(|(a, b)| {
            if plan_dist(a.ride, b.ride) < 1e-6 {
                return None;
            }
            let centre = mul(add(a.ride, b.ride), 0.5);
            let (high, low) = (a.ride[1].max(b.ride[1]) + CLIMB_ROOM + 0.1, a.foot.min(b.foot) + 0.05);
            let reach = a.edge.max(b.edge) + CLIMB_ROOM + 0.1;
            let (a_far, b_far) = (add(a.ride, mul(a.out, reach)), add(b.ride, mul(b.out, reach)));
            // Each side's axis faces away from the rest of the block, past the point it goes through.
            let side = |p: V3, along: V3, away: V3, margin: f64| {
                let mut axis = flat(cross([0.0, 1.0, 0.0], along));
                if dot(axis, away) < 0.0 { axis = mul(axis, -1.0); }
                (axis, dot(sub(p, centre), axis) + margin)
            };
            let planes = vec![
                side(a.ride, a.out, sub(a.ride, b.ride), 0.02), side(b.ride, b.out, sub(b.ride, a.ride), 0.02),
                side(a_far, sub(b_far, a_far), a.out, 0.0), side(a.ride, sub(b.ride, a.ride), mul(a.out, -1.0), LIP_INSET),
                ([0.0, 1.0, 0.0], high - centre[1]), ([0.0, -1.0, 0.0], centre[1] - low),
            ];
            let (a_back, b_back) = (add(a.ride, mul(a.out, -LIP_INSET)), add(b.ride, mul(b.out, -LIP_INSET)));
            let corners: Vec<V3> = [a_back, b_back, a_far, b_far].iter().flat_map(|&p| [[p[0], high, p[2]], [p[0], low, p[2]]]).collect();
            let lo = [0, 1, 2].map(|k| corners.iter().map(|p| p[k]).fold(f64::MAX, f64::min) - 0.05);
            let hi = [0, 1, 2].map(|k| corners.iter().map(|p| p[k]).fold(f64::MIN, f64::max) + 0.05);
            Some((centre, planes, lo, hi))
        })
        .collect()
}

/// Half-width, in metres, of the flat rail top on a half-sunk rim rail (`Rail::is_rim`), where
/// the sloped rim skirt meets the rail top.
pub const RIM_TOP_HALF: f64 = 0.15;

/// The road faces along the rails' ride paths (`collision_tops`), and each wall in `climbs` as a
/// flat upright face from the floor at its foot up to a lip onto the rail (`Climb::path`). There
/// the strip ends `LIP_INSET` out from the ride path, where the lip turns down; otherwise its
/// edge would hang over the top of the wall, and a kart cresting the wall would meet its
/// underside. Rim rails narrow to `RIM_TOP_HALF` so their sloped skirts meet the rail top flush.
/// Climb faces are road where they face up more than halfway, and ridable walls below that.
/// Stretches of strip beside a boost floor in `boosts` (world triangles) boost (`boost_spans`).
pub fn rail_tops(rails: &[Rail], place: &Place, climbs: &[Vec<[Option<Climb>; 2]>], boosts: &[[V3; 3]]) -> Vec<crate::phive_writer::CollisionTri> {
    use crate::phive_writer::CollisionTri;
    let mut tris = vec![];
    let push = |tris: &mut Vec<CollisionTri>, v: [V3; 3], tag: u16| {
        if len(cross(sub(v[1], v[0]), sub(v[2], v[0]))) > 1e-7 {
            tris.push(CollisionTri { v, tag });
        }
    };
    let mut n = 0usize;
    for rail in rails {
        let base_half = if rail.is_rim() { RIM_TOP_HALF } else { PIPE_RADIUS };
        for line in ride_lines(std::slice::from_ref(rail), place) {
            let mut previous: Option<(V3, V3, V3)> = None;
            for (i, (p, right)) in line.into_iter().enumerate() {
                let found = climbs.get(n).and_then(|l| l.get(i)).copied().unwrap_or([None, None]);
                let half = found.map(|c| if c.is_some() { LIP_INSET } else { base_half });
                let (left, right) = (sub(p, mul(right, half[0])), add(p, mul(right, half[1])));
                if let Some((q, a, b)) = previous {
                    for (v, tag) in boosted_strip(a, b, left, right, plan_dist(q, p), &boost_spans(q, p, boosts)) {
                        push(&mut tris, v, tag);
                    }
                }
                previous = Some((p, left, right));
            }
            n += 1;
        }
    }
    for (c0, c1) in climb_pairs(climbs) {
        let (l0, l1) = (c0.path(), c1.path());
        for k in 0..l0.len() - 1 {
            let quad = [l0[k].0, l1[k].0, l1[k + 1].0, l0[k + 1].0];
            let facing = add(l0[k].1, l0[k + 1].1);
            for v in [[quad[0], quad[1], quad[2]], [quad[0], quad[2], quad[3]]] {
                let n = cross(sub(v[1], v[0]), sub(v[2], v[0]));
                let v = if dot(n, facing) < 0.0 { [v[0], v[2], v[1]] } else { v };
                push(&mut tris, v, if n[1].abs() > 0.5 * len(n) { 0 } else { 5 });
            }
        }
    }
    tris
}

// ---------------------------------------------------------------------------------------------
// Boost

/// How far in plan from a rail's ride path a boost floor may reach for the rail to boost, in
/// metres: across the rail top to its edge, one pipe radius, and half a metre beyond, so a pipe
/// resting on the grass at the edge of a boost ramp boosts karts grinding it.
pub const BOOST_REACH: f64 = PIPE_RADIUS + 0.5;
/// How far below a rail's ride path a boost floor may lie for the rail to boost, in metres. The
/// pipes on the grass beside Coconut Mall's boost ramp ride 3.3 to 3.8 m over its pads; the
/// railings 6 m over the boost ramp at the top floor's exit are on another level. A floor higher
/// than the path is over the rail, not under it.
pub const BOOST_DROP: f64 = 4.5;

/// The stretches of the ride path a-b, in world metres, that boost, as fractions from 0 at `a`
/// to 1 at `b`: wherever a line across the path, out to `BOOST_REACH` either side, meets a boost
/// floor in `boosts` no more than `BOOST_DROP` below the path. Along a rail that runs over or
/// beside a boost pad, that is the pad's extent along the rail.
pub fn boost_spans(a: V3, b: V3, boosts: &[[V3; 3]]) -> Vec<(f64, f64)> {
    let run = plan_dist(a, b);
    if run < 1e-9 {
        return vec![];
    }
    let d = [(b[0] - a[0]) / run, (b[2] - a[2]) / run];
    let n = [-d[1], d[0]];
    let (lo, hi) = (a[1].min(b[1]) - BOOST_DROP, a[1].max(b[1]) + 0.05);
    let mut spans: Vec<(f64, f64)> = vec![];
    for t in boosts {
        if t.iter().all(|v| v[1] < lo) || t.iter().all(|v| v[1] > hi) {
            continue;
        }
        // The boost floor in the path's frame: along it from `a`, and across it.
        let poly: Vec<[f64; 2]> = t.iter().map(|v| [(v[0] - a[0]) * d[0] + (v[2] - a[2]) * d[1], (v[0] - a[0]) * n[0] + (v[2] - a[2]) * n[1]]).collect();
        let poly = clip(&clip(&poly, 0.0, 1.0, BOOST_REACH), 0.0, -1.0, BOOST_REACH);
        let poly = clip(&clip(&poly, 1.0, 0.0, run), -1.0, 0.0, 0.0);
        if poly.len() < 3 {
            continue;
        }
        let (mut s, mut e) = poly.iter().fold((f64::MAX, f64::MIN), |(s, e), p| (s.min(p[0]), e.max(p[0])));
        // Keep the part where the floor's plane, under the path, lies from `BOOST_DROP` below the
        // path up to it. Both heights change linearly along the path, so that part is one interval.
        let [p, q, r] = t;
        let nn = cross(sub(*q, *p), sub(*r, *p));
        if nn[1].abs() < 1e-9 {
            continue;
        }
        let gap = |x: f64| p[1] - (nn[0] * (a[0] + d[0] * x - p[0]) + nn[2] * (a[2] + d[1] * x - p[2])) / nn[1] - (a[1] + (b[1] - a[1]) * x / run);
        let (g0, g1) = (gap(0.0), (gap(run) - gap(0.0)) / run);
        for (bound, below) in [(0.05, true), (-BOOST_DROP, false)] {
            // g0 + g1 x <= bound (below) or >= bound.
            if g1.abs() < 1e-12 {
                if (g0 > bound) == below && (g0 - bound).abs() > 1e-12 {
                    e = s - 1.0;
                }
                continue;
            }
            let x = (bound - g0) / g1;
            if (g1 > 0.0) == below { e = e.min(x) } else { s = s.max(x) }
        }
        if e - s > 1e-6 {
            spans.push((s / run, e / run));
        }
    }
    spans.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: Vec<(f64, f64)> = vec![];
    for (s, e) in spans {
        match merged.last_mut() {
            Some(m) if s <= m.1 + 1e-9 => m.1 = m.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// The shortest piece, in metres, that `boosted_strip` cuts a strip into. Collision stores corners
/// to 1/512 m, so a shorter one would collapse into a face with no area.
const BOOST_PIECE: f64 = 0.01;

/// The two triangles of a road strip from edge (`a` left, `b` right) to edge (`left`, `right`),
/// `run` long, cut across where `spans` (`boost_spans`) start and stop. Each piece is
/// `RAIL_BOOST_TAG` inside a span and `RAIL_TOP_TAG` outside.
fn boosted_strip(a: V3, b: V3, left: V3, right: V3, run: f64, spans: &[(f64, f64)]) -> Vec<([V3; 3], u16)> {
    use crate::phive_writer::{RAIL_BOOST_TAG, RAIL_TOP_TAG};
    let piece = BOOST_PIECE / run.max(1e-9);
    let mut cuts = vec![0.0];
    let mut inner: Vec<f64> = spans.iter().flat_map(|&(s, e)| [s, e]).filter(|t| *t >= piece && *t <= 1.0 - piece).collect();
    inner.sort_by(f64::total_cmp);
    for t in inner {
        if t - cuts[cuts.len() - 1] >= piece {
            cuts.push(t);
        }
    }
    cuts.push(1.0);
    let at = |t: f64| (add(a, mul(sub(left, a), t)), add(b, mul(sub(right, b), t)));
    cuts.windows(2)
        .flat_map(|w| {
            let ((a0, b0), (l1, r1)) = (at(w[0]), at(w[1]));
            let mid = (w[0] + w[1]) / 2.0;
            let tag = if spans.iter().any(|&(s, e)| s <= mid && mid <= e) { RAIL_BOOST_TAG } else { RAIL_TOP_TAG };
            [([a0, l1, r1], tag), ([a0, r1, b0], tag)]
        })
        .collect()
}

/// A kart's approach to a rail can cross a wall that extends above the visible bar.
/// Cut that part of the wall and keep the faces below the rail and beside it.
struct RailOpening {
    centre: V3,
    forward: V3,
    side: V3,
    slope: f64,
    half_length: f64,
    lo: V3,
    hi: V3,
}

impl RailOpening {
    fn between(a: V3, b: V3) -> Option<Self> {
        let horizontal = plan_dist(a, b);
        if horizontal < 1e-6 {
            return None;
        }
        let forward = [(b[0] - a[0]) / horizontal, 0.0, (b[2] - a[2]) / horizontal];
        let margin = PIPE_RADIUS + 0.1;
        let lo = [a[0].min(b[0]) - margin, a[1].min(b[1]) - 0.1, a[2].min(b[2]) - margin];
        let hi = [a[0].max(b[0]) + margin, a[1].max(b[1]) + RAIL_JUMP_RISE + 0.1, a[2].max(b[2]) + margin];
        Some(Self {
            centre: mul(add(a, b), 0.5), forward, side: cross([0.0, 1.0, 0.0], forward),
            slope: (b[1] - a[1]) / horizontal, half_length: horizontal * 0.5, lo, hi,
        })
    }

    fn overlaps(&self, lo: V3, hi: V3) -> bool {
        (0..3).all(|i| self.lo[i] <= hi[i] && lo[i] <= self.hi[i])
    }

    fn cut(&self, tri: [V3; 3], kept: &mut Vec<[V3; 3]>) {
        // A wall within 45 degrees of upright that runs along the rail wholly to one side of the
        // ride path, `RIDE_CLEARANCE` or more from it, blocks neither the ride nor the way onto the
        // rail, and may be the course's edge, so it stays whole. The wall the rail sits on lies in
        // the ride path's own plane, and a roof or awning reaches over it; both are cut above it.
        let n = cross(sub(tri[1], tri[0]), sub(tri[2], tri[0]));
        let flat = n[0].hypot(n[2]);
        if flat > 1e-9 && n[1].abs() < 0.7 * len(n) {
            let across = [n[0] / flat, 0.0, n[2] / flat];
            let off = tri.map(|p| dot(sub(p, self.centre), self.side));
            let aside = off.iter().all(|&o| o > RIDE_CLEARANCE) || off.iter().all(|&o| o < -RIDE_CLEARANCE);
            if dot(across, self.forward).abs() < 0.3 && aside {
                kept.push(tri);
                return;
            }
        }
        cut_box(self.centre, &self.planes(), tri, kept);
    }

    /// The box `cut` clears, as outward axes and their distances from `centre`.
    fn planes(&self) -> [(V3, f64); 6] {
        let normal = sub([0.0, 1.0, 0.0], mul(self.forward, self.slope));
        [
            (self.forward, self.half_length + 0.05), (mul(self.forward, -1.0), self.half_length + 0.05),
            (self.side, PIPE_RADIUS), (mul(self.side, -1.0), PIPE_RADIUS),
            (normal, RAIL_JUMP_RISE), (mul(normal, -1.0), 0.05),
        ]
    }
}

/// The openings along `rails`' ride paths and up from them.
fn rail_openings(rails: &[Rail], place: &Place) -> Vec<RailOpening> {
    let mut openings = vec![];
    for rail in rails {
        for run in ride_runs(rail, place) {
            let points = if rail.curved { trace(&run, 0.5) } else { run.iter().map(|n| n.p).collect() };
            openings.extend(points.windows(2).filter_map(|w| RailOpening::between(w[0], w[1])));
        }
    }
    openings
}

/// Whether `open_rail_walls` clears a point over a ride path.
pub fn rails_clear(rails: &[Rail], place: &Place) -> impl Fn(V3) -> bool {
    let openings = rail_openings(rails, place);
    move |p| openings.iter().any(|o| o.overlaps(p, p) && o.planes().iter().all(|&(axis, limit)| dot(sub(p, o.centre), axis) <= limit))
}

/// Cuts out of `tri` the part inside the box of `planes` around `centre`, each an outward axis and
/// its distance from `centre`, and pushes the rest onto `kept`.
fn cut_box(centre: V3, planes: &[(V3, f64)], tri: [V3; 3], kept: &mut Vec<[V3; 3]>) {
    let mut inside = tri.to_vec();
    let start = kept.len();
    for &(axis, limit) in planes {
        let signed = |p| dot(sub(p, centre), axis) - limit;
        let mut next = vec![];
        let mut outside = vec![];
        let mut a = *inside.last().unwrap();
        for &b in &inside {
            let (da, db) = (signed(a), signed(b));
            if da * db < 0.0 {
                let at = add(a, mul(sub(b, a), da / (da - db)));
                next.push(at);
                outside.push(at);
            }
            if db <= 0.0 { next.push(b); }
            if db >= 0.0 { outside.push(b); }
            a = b;
        }
        if next.len() < 3 || inside.iter().all(|&p| signed(p) >= 0.0) {
            kept.truncate(start);
            kept.push(tri);
            return;
        }
        for i in 1..outside.len().saturating_sub(1) {
            let v = [outside[0], outside[i], outside[i + 1]];
            if len(cross(sub(v[1], v[0]), sub(v[2], v[0]))) > 1e-7 {
                kept.push(v);
            }
        }
        inside = next;
    }
}

/// The world-space box an opening cuts: its centre, its outward planes, and its corners' bounds.
type Opening = (V3, Vec<(V3, f64)>, V3, V3);

/// Cuts `openings` out of every face of `tris` that `cut` picks, keeping the rest of each.
fn open(tris: &mut Vec<crate::phive_writer::CollisionTri>, openings: &[Opening], cut: impl Fn(&crate::phive_writer::CollisionTri) -> bool) {
    let mut pieces = vec![];
    tris.retain(|t| {
        if !cut(t) { return true; }
        let lo = [0, 1, 2].map(|k| t.v.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
        let hi = [0, 1, 2].map(|k| t.v.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
        let mut faces = vec![t.v];
        for (centre, planes, _, _) in openings.iter().filter(|o| (0..3).all(|i| o.2[i] <= hi[i] && lo[i] <= o.3[i])) {
            let mut kept = vec![];
            for face in faces { cut_box(*centre, planes, face, &mut kept); }
            faces = kept;
        }
        if faces.as_slice() == [t.v] { return true; }
        pieces.extend(faces.into_iter().map(|v| crate::phive_writer::CollisionTri { v, tag: t.tag }));
        false
    });
    tris.extend(pieces);
}

/// Cuts the walls in `tris`, and with `every_kind` all faces, out of the way along `rails` and
/// up from them (`RailOpening`).
pub fn open_rail_walls(tris: &mut Vec<crate::phive_writer::CollisionTri>, rails: &[Rail], place: &Place, every_kind: bool) {
    let openings = rail_openings(rails, place);
    let mut pieces = vec![];
    tris.retain(|t| {
        if !every_kind && !matches!(t.tag, 2 | 5) { return true; }
        let lo = [0, 1, 2].map(|k| t.v.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
        let hi = [0, 1, 2].map(|k| t.v.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
        let mut faces = vec![t.v];
        for opening in openings.iter().filter(|o| o.overlaps(lo, hi)) {
            let mut kept = vec![];
            for face in faces { opening.cut(face, &mut kept); }
            faces = kept;
        }
        if faces.as_slice() == [t.v] { return true; }
        pieces.extend(faces.into_iter().map(|v| crate::phive_writer::CollisionTri { v, tag: t.tag }));
        false
    });
    tris.extend(pieces);
}

fn rail_hash(i: usize) -> u64 {
    0x00C0_C0A5_0000_0000 | i as u64
}
fn point_hash(i: usize, k: usize) -> u64 {
    0x00C0_C0A6_0000_0000 | ((i as u64) << 16) | k as u64
}
fn uuid(h: u64) -> String {
    format!("c0c0a000-0000-4000-8000-{:012x}", h & 0xFFFF_FFFF_FFFF)
}

/// Euler angles (`Rz * Ry * Rx`) that turn +Z along `dir`, keeping +Y up.
fn rotate_of(dir: V3) -> [f32; 3] {
    [(-dir[1]).clamp(-1.0, 1.0).asin() as f32, dir[0].atan2(dir[2]) as f32, 0.0]
}

/// The `RailSlidePath` rails for `rails`, in world space.
pub fn graph_rails(rails: &[Rail], place: &Place) -> Vec<Byml> {
    let mut out = vec![];
    for rail in rails {
        for run in ride_runs(rail, place) {
            let i = out.len();
            let points: Vec<Byml> = run
                .iter()
                .enumerate()
                .map(|(k, node)| {
                    let mut out_node = Byml::map();
                    out_node.insert("Gyaml", Byml::Str(GYAML.into()));
                    out_node.insert("Hash", Byml::U64(point_hash(i, k)));
                    out_node.insert("InstanceId", Byml::Str(uuid(point_hash(i, k))));
                    out_node.insert("Name", Byml::Str("RailSlidePath.Node".into()));
                    out_node.insert("Parent", Byml::U64(rail_hash(i)));
                    out_node.insert("RectOffset", Byml::floats(&[0.0, 0.5]));
                    out_node.insert("RectSize", Byml::floats(&[0.5, 1.0]));
                    out_node.insert("Rotate", Byml::floats(&rotate_of(node.dir)));
                    out_node.insert("Translation", Byml::floats(&node.p.map(|v| v as f32)));
                    if let Some((c0, c1)) = node.handles {
                        out_node.insert("Control0", Byml::floats(&c0.map(|v| v as f32)));
                        out_node.insert("Control1", Byml::floats(&c1.map(|v| v as f32)));
                    }
                    out_node
                })
                .collect();
            let mut r = Byml::map();
            r.insert("Gyaml", Byml::Str(GYAML.into()));
            r.insert("Hash", Byml::U64(rail_hash(i)));
            r.insert("InstanceId", Byml::Str(uuid(rail_hash(i))));
            r.insert("IsClosed", Byml::Bool(false));
            r.insert("Name", Byml::Str("RailSlidePath".into()));
            r.insert("Points", Byml::Array(points));
            out.push(r);
        }
    }
    out
}

/// A point on a written rail at `t` from 0 to 1 between nodes `a` and `b`: along the Bezier
/// handles when they have them, otherwise straight.
#[cfg(test)]
pub fn rail_point(a: &Byml, b: &Byml, t: f64) -> V3 {
    let p0 = a.vec3("Translation", [0.0; 3]).map(f64::from);
    let p3 = b.vec3("Translation", [0.0; 3]).map(f64::from);
    match (a.get("Control1"), b.get("Control0")) {
        (Some(c1), Some(c2)) => {
            let p1 = byml::vec3(Some(c1), [0.0; 3]).map(f64::from);
            let p2 = byml::vec3(Some(c2), [0.0; 3]).map(f64::from);
            let s = 1.0 - t;
            [0, 1, 2].map(|k| s * s * s * p0[k] + 3.0 * s * s * t * p1[k] + 3.0 * s * t * t * p2[k] + t * t * t * p3[k])
        }
        _ => add(p0, mul(sub(p3, p0), t)),
    }
}

/// The pipe along each piped rail (and along any lifted ramp on a curb rail), as one part in
/// metres from `centre`: rings of `PIPE_SIDES` corners about every metre on curves and at every
/// corner on straight runs, resting on the surface or half-buried on parking-lot strips, with flat
/// ends.
pub fn pipe_part(rails: &[Rail], place: &Place, centre: V3) -> Part {
    let (mut positions, mut normals, mut uvs, mut indices) = (vec![], vec![], vec![], vec![]);
    let mut add_pipe = |w: &[V3], center_lift: f64| {
        if w.len() < 2 {
            return;
        }
        let mut along = 0.0;
        let base = positions.len() as u32;
        for i in 0..w.len() {
            if i > 0 {
                along += dist(w[i], w[i - 1]);
            }
            let dir = unit(sub(w[(i + 1).min(w.len() - 1)], w[i.saturating_sub(1)]));
            let up = up_of(dir);
            let side = cross(up, dir);
            let c = add(sub(w[i], centre), mul(up, center_lift));
            for j in 0..=PIPE_SIDES {
                let a = std::f64::consts::TAU * j as f64 / PIPE_SIDES as f64;
                let n = add(mul(side, -a.sin()), mul(up, -a.cos()));
                positions.push(add(c, mul(n, PIPE_RADIUS)));
                normals.push(n);
                uvs.push([along / PIPE_U_LENGTH, PIPE_V * j as f64 / PIPE_SIDES as f64]);
            }
        }
        let ring = (PIPE_SIDES + 1) as u32;
        for i in 0..w.len() as u32 - 1 {
            for j in 0..PIPE_SIDES as u32 {
                let (a, b) = (base + i * ring + j, base + (i + 1) * ring + j);
                indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        // Flat ends, facing out along the rail.
        for (end, out_dir, flip) in [(0usize, -1.0, false), (w.len() - 1, 1.0, true)] {
            let dir = unit(sub(w[(end + 1).min(w.len() - 1)], w[end.saturating_sub(1)]));
            let n = mul(dir, out_dir);
            let up = up_of(dir);
            let c = add(sub(w[end], centre), mul(up, center_lift));
            let hub = positions.len() as u32;
            positions.push(c);
            normals.push(n);
            uvs.push([0.0, PIPE_V / 2.0]);
            let first = base + end as u32 * ring;
            for j in 0..PIPE_SIDES as u32 {
                let k = positions.len() as u32;
                for q in [first + j, first + j + 1] {
                    positions.push(positions[q as usize]);
                    normals.push(n);
                    uvs.push(uvs[q as usize]);
                }
                if flip { indices.extend([hub, k, k + 1]) } else { indices.extend([hub, k + 1, k]) }
            }
        }
    };
    for rail in rails {
        if rail.has_pipe() {
            // Curved pipes follow the written curve, about one ring a metre, so they sit under the ride.
            let w: Vec<V3> = if rail.curved {
                runs(rail, place).iter().flat_map(|r| trace(r, 1.0)).collect()
            } else {
                rail.points.iter().map(|&p| place.world(p)).collect()
            };
            add_pipe(&w, rail.pipe_center_lift());
        }
    }
    let mut textures = BTreeMap::new();
    textures.insert("_a0".to_string(), format!("{PIPE}_Alb"));
    textures.insert("_n0".to_string(), format!("{PIPE}_Nrm"));
    textures.insert("mix0".to_string(), format!("{PIPE}_Mix"));
    textures.insert("_occ0".to_string(), crate::convert::switch_tex_name("White", "Occ"));
    Part { name: "pipe_rail".into(), material: "pipe_rail".into(), donor_material: DONOR_MATERIAL.into(), textures, positions, normals, uvs, uv1: vec![], indices }
}

/// The shipped GymlArchive and RSDB names of an actor and its model take `CmnObj_{part}`.
pub fn actor(part: &str) -> String {
    format!("CmnObj_{part}_A_00")
}

pub fn model_file() -> String {
    format!("CmnObj_{PART}.CmnObj_{PART}_A.bfres.zs")
}

/// Everything the flags add, built from the course files.
pub struct Built {
    pub rails: Vec<Rail>,
    pub graph: Vec<Byml>,
    /// The pipe model and where its actor stands, when any rail has a pipe.
    pub model: Option<(Vec<u8>, V3, [f32; 3], [f32; 3])>,
    /// Where each wrench actor stands and how it turns, in world space.
    pub wrenches: Vec<(V3, [f32; 3])>,
    /// The actor and world position of each pickup over the halfpipes (`Spiral::pickups`).
    pub pickups: Vec<(&'static str, V3)>,
}

/// The rails the race file gets, its `RailSlidePath` rails with the wrenches' own rails after
/// them, and how the course is placed. Every rail here must come from `course_rails`, which the
/// `collision` step clears Lakitu around, or start on one as a wrench's rail does.
pub fn race_rails(brres_path: &Path, kmp_path: &Path, at: V3, yaw: f64, escalator: bool, wii: bool) -> Result<(Vec<Rail>, Vec<Byml>, Place)> {
    let k = kmp::parse(&std::fs::read(kmp_path)?)?;
    let place = Place { origin: k.start().ok_or("KMP has no KTPT start point")?, at, yaw };
    let rails = course_rails(brres_path, &k, escalator, wii)?;
    let mut graph = graph_rails(&rails, &place);
    let wrenches = course_wrenches(brres_path, &k, &rails)?;
    graph.extend(wrench_rails(&wrenches, &place, graph.len()));
    Ok((rails, graph, place))
}

/// Build the rails from the Wii course model and KMP, and the pipe model from `romfs`.
pub fn build(romfs: &Path, brres_path: &Path, kmp_path: &Path, at: V3, yaw: f64, escalator: bool, wii: bool) -> Result<Built> {
    let (rails, graph, place) = race_rails(brres_path, kmp_path, at, yaw, escalator, wii)?;
    let k = kmp::parse(&std::fs::read(kmp_path)?)?;
    let wrenches = course_wrenches(brres_path, &k, &rails)?.iter().map(|w| { let (_, _, at, rot) = wrench_pose(w, &place); (at, rot) }).collect();
    let pickups = if wii {
        let tris = triangles(&brres::load(&std::fs::read(brres_path)?)?);
        let mut pickups: Vec<(&'static str, V3)> = spirals(&tris, &k).iter().flat_map(Spiral::pickups).flat_map(|(kind, at)| at.into_iter().map(move |p| (kind.actor(), place.world(p)))).collect();
        let halfpipe = pickups.iter().filter(|p| p.0 == Pickup::Coins.actor()).count();
        let kcl_tris = kcl::parse(&std::fs::read(brres_path.with_file_name("course.kcl"))?)?;
        for l in route_coins(&k, &kcl_tris, &rails, &place, halfpipe) {
            println!("coins: a line of {} on {}", l.coins.len(), l.label);
            pickups.extend(l.coins.into_iter().map(|p| (Pickup::Coins.actor(), p)));
        }
        pickups
    } else {
        vec![]
    };
    let mut built = Built { rails, graph, model: None, wrenches, pickups };
    if built.rails.iter().any(Rail::has_pipe) {
        let mut part = pipe_part(&built.rails, &place, at);
        let donor_path = romfs.join(format!("Model/CmnObj_{SHIPPED}.CmnObj_{SHIPPED}_A.bfres.zs"));
        let donor = Donor::load(&donor_path)?;
        let samplers = donor.samplers(DONOR_MATERIAL);
        part.textures.retain(|s, _| samplers.contains(s));
        let raw = bfres_writer::build(&format!("CmnObj_{PART}"), &format!("CmnObj_{PART}_A"), std::slice::from_ref(&part), &donor)?;
        let lo = [0, 1, 2].map(|k| part.positions.iter().map(|p| p[k]).fold(f64::MAX, f64::min) as f32);
        let hi = [0, 1, 2].map(|k| part.positions.iter().map(|p| p[k]).fold(f64::MIN, f64::max) as f32);
        built.model = Some((raw, at, lo, hi));
    }
    Ok(built)
}

fn xyz(v: [f32; 3]) -> Byml {
    Byml::Map([("X", v[0]), ("Y", v[1]), ("Z", v[2])].into_iter().map(|(k, x)| (k.to_string(), Byml::F32(x))).collect())
}

fn set(root: &mut Byml, keys: &[&str], v: f32) {
    for key in keys {
        if let Some(field) = root.get_mut(key) {
            *field = match field {
                Byml::F64(_) => Byml::F64(v as f64),
                Byml::I32(_) => Byml::I32(v.round() as i32),
                Byml::U32(_) => Byml::U32(v.round() as u32),
                _ => Byml::F32(v),
            };
        }
    }
}

/// A copy of a 1.8.0 GymlArchive entry of the shipped sign board's `_A` variant, renamed to
/// `PART`, or `None` for other entries and for its collision and bake: the pipes are only
/// drawn, and karts ride them on the race file's rails. The bounds the game culls and loads it
/// by fit the pipes, which span the course.
pub fn actor_entry(name: &str, data: &[u8], model_bytes: usize, lo: [f32; 3], hi: [f32; 3]) -> Result<Option<(String, Vec<u8>)>> {
    let shipped = format!("CmnObj_{SHIPPED}");
    if !(name.contains(&actor(SHIPPED)) || name.contains(&format!("{shipped}.{shipped}_A."))) {
        return Ok(None);
    }
    let kind = name.rsplit('/').nth(1).unwrap_or("");
    if name.starts_with("Phive/") || matches!(kind, "PhysicsGParam" | "BakeLightList") {
        return Ok(None);
    }
    let (mut root, version) = byml::from_bytes(data)?;
    crate::rename(&mut root, SHIPPED, PART);
    let centre = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
    let radius = {
        let e = [0, 1, 2].map(|k| (hi[k] - lo[k]) / 2.0);
        (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt()
    };
    let reach = (2.0 * radius).max(1000.0);
    match kind {
        "ActorGParam" => {
            if let Some(Byml::Map(c)) = root.get_mut("Components") {
                c.remove("PhysicsRef");
            }
        }
        "ModelInfoGParam" => {
            if let Byml::Map(m) = &mut root {
                m.remove("BakeLightInfo");
                m.remove("IncludeBakeLight");
            }
        }
        "ActorInfoGParam" => {
            if let Byml::Map(m) = &mut root {
                m.insert("ModelAABBMin".into(), xyz(lo));
                m.insert("ModelAABBMax".into(), xyz(hi));
                m.insert("ModelCenter".into(), xyz(centre));
                m.remove("IsUseStaticCompound");
            }
            set(&mut root, &["ModelRadius"], radius);
            set(&mut root, &["ActorRadius"], radius + 10.0);
            set(&mut root, &["CalcDist", "LoadDist"], reach);
            if let Some(heap) = root.get_mut("RenderModelHeapSize").and_then(|h| h.get_mut("Default")) {
                let shipped = heap.as_f64().unwrap_or(0.0);
                *heap = Byml::I32(((model_bytes as f64 * 1.5).max(shipped) / 256.0).ceil() as i32 * 256);
            }
        }
        "FmdbExSummaryGParam" => {
            if let Byml::Map(m) = &mut root {
                m.insert("BoundingMin".into(), xyz(lo));
                m.insert("BoundingMax".into(), xyz(hi));
                m.insert("SphereBBCenter".into(), xyz(centre));
            }
            set(&mut root, &["SphereBBRadius"], radius);
        }
        _ => {}
    }
    Ok(Some((name.replace(SHIPPED, PART), byml::to_bytes(&root, version, false)?)))
}

/// A copy of the shipped sign board's RSDB Actor row, renamed to `PART`.
pub fn rsdb_row(rows: &[Byml]) -> Option<Byml> {
    let shipped = format!("/{}.", actor(SHIPPED));
    let mut row = rows.iter().find(|r| r.get("__RowId").and_then(Byml::as_str).is_some_and(|id| id.contains(&shipped)))?.clone();
    crate::rename(&mut row, SHIPPED, PART);
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Course {
        dir: std::path::PathBuf,
        model: brres::Brres,
        tris: Vec<Tri>,
        kmp: kmp::Kmp,
    }

    fn course() -> Option<Course> {
        let dir = crate::convert::wii_course_dir()?;
        let model = brres::load(&std::fs::read(dir.join("course_model.brres")).ok()?).ok()?;
        let kmp = kmp::parse(&std::fs::read(dir.join("course.kmp")).ok()?).ok()?;
        let tris = triangles(&model);
        Some(Course { dir, model, tris, kmp })
    }

    fn place(c: &Course) -> Place {
        Place { origin: c.kmp.start().unwrap(), at: [0.0; 3], yaw: 0.0 }
    }

    /// Sample a polyline every `step` units.
    fn samples(p: &[V3], step: f64) -> Vec<V3> {
        let mut out = vec![p[0]];
        for seg in p.windows(2) {
            let n = (dist(seg[0], seg[1]) / step).ceil().max(1.0) as usize;
            out.extend((1..=n).map(|k| add(seg[0], mul(sub(seg[1], seg[0]), k as f64 / n as f64))));
        }
        out
    }

    /// The highest surface of `material` within `reach` units below or above `p`, straight down.
    fn surface(tris: &[Tri], material: &str, p: V3, reach: f64) -> Option<f64> {
        tris.iter().filter(|t| t.material == material).filter_map(|t| t.height_at(p[0], p[2])).filter(|y| (y - p[1]).abs() <= reach).min_by(|a, b| (a - p[1]).abs().total_cmp(&(b - p[1]).abs()))
    }

    #[test]
    fn rail_nodes_turn_their_z_along_the_rail() {
        for dir in [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], unit([0.3, -0.4, 0.8]), unit([-0.7, 0.3, -0.2])] {
            let [rx, ry, _] = rotate_of(dir).map(f64::from);
            // Ry(ry) * Rx(rx) * +Z.
            let z = [rx.cos() * ry.sin(), -rx.sin(), rx.cos() * ry.cos()];
            assert!(dist(z, dir) < 1e-5, "{dir:?} -> {z:?}");
        }
    }

    #[test]
    fn long_and_bent_rails_split_the_way_shipped_ones_run() {
        let place = Place { origin: [0.0; 3], at: [0.0; 3], yaw: 0.0 };
        let m = 1.0 / SCALE;
        // 300 m straight, then a right angle, then 20 m.
        let rail = Rail { kind: Kind::Handrail, label: "t".into(), points: vec![[0.0; 3], [300.0 * m, 0.0, 0.0], [300.0 * m, 0.0, 20.0 * m]], curved: false, riser: vec![] };
        let runs = runs(&rail, &place);
        assert_eq!(runs.len(), 2, "split at the corner");
        for r in &runs {
            assert!(r.len() >= 2);
            assert!(r.windows(2).all(|w| dist(w[0].p, w[1].p) <= MAX_GAP + 1e-6));
        }
        let rails = graph_rails(&[rail], &place);
        let hashes: std::collections::BTreeSet<u64> = rails.iter().flat_map(|r| r.array("Points").iter().filter_map(|p| p.u64_of("Hash"))).collect();
        assert_eq!(hashes.len(), rails.iter().map(|r| r.array("Points").len()).sum::<usize>(), "point hashes are unique");
        for r in &rails {
            assert_eq!(r.str_or("Name", ""), "RailSlidePath");
            for p in r.array("Points") {
                assert_eq!(p.u64_of("Parent"), r.u64_of("Hash"));
            }
        }
    }

    #[test]
    fn wall_opening_keeps_the_wall_below_a_sloping_rail() {
        let place = Place { origin: [0.0; 3], at: [0.0; 3], yaw: 0.0 };
        let rail = Rail {
            kind: Kind::Handrail, label: String::new(), curved: false, riser: vec![],
            points: vec![[0.0; 3], [0.0, 5.0 / SCALE, 10.0 / SCALE]],
        };
        for tag in [2u16, 5u16] {
            let wall = crate::phive_writer::CollisionTri { v: [[0.0, -3.0, 1.0], [0.0, 9.0, 5.0], [0.0, -3.0, 9.0]], tag };
            let orig_n = unit(cross(sub(wall.v[1], wall.v[0]), sub(wall.v[2], wall.v[0])));
            let side = crate::phive_writer::CollisionTri { v: wall.v.map(|p| add(p, [2.0, 0.0, 0.0])), tag };
            let mut tris = vec![wall, side];
            open_rail_walls(&mut tris, std::slice::from_ref(&rail), &place, false);
            assert!(tris.iter().any(|t| t.v == side.v));
            let below: Vec<_> = tris.iter().filter(|t| t.v[0][0] == 0.0).collect();
            assert!(!below.is_empty());
            assert!(below.iter().all(|t| t.tag == tag));
            for t in &below {
                let n = unit(cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0])));
                assert!(dot(n, orig_n) > 0.99, "cut piece flipped winding");
            }
            assert!(below.iter().flat_map(|t| t.v).all(|p| p[1] <= 0.5 * p[2] - 0.05 + 1e-7));
            assert!(below.iter().flat_map(|t| t.v).any(|p| p == wall.v[0]));
        }
    }

    #[test]
    fn landing_faces_follow_the_written_path_for_every_rail_kind() {
        let place = Place { origin: [10.0; 3], at: [60.0, 1500.0, -1026.0], yaw: 0.7 };
        for kind in [Kind::Escalator, Kind::Handrail, Kind::SpiralInner, Kind::SpiralOuter, Kind::Planter, Kind::Ledge, Kind::Strip, Kind::Curb] {
            let curved = matches!(kind, Kind::SpiralInner | Kind::SpiralOuter | Kind::Planter);
            let points = (0..50).map(|i| {
                let angle = i as f64 * 0.12;
                [40.0 * angle.cos(), -angle, 40.0 * angle.sin()].map(|x| x / SCALE)
            }).collect();
            let rail = Rail { kind, label: String::new(), points, curved, riser: vec![] };
            let rails = std::slice::from_ref(&rail);
            let graph = graph_rails(rails, &place);
            let pts = graph[0].array("Points");
            assert_eq!(graph.len(), 1);
            assert!(pts.len() > 12);
            let bare = matches!(kind, Kind::Escalator | Kind::Handrail | Kind::Curb);
            assert_eq!(pipe_part(rails, &place, place.at).positions.is_empty(), bare);
            let first = pts[0].vec3("Translation", [0.0; 3]).map(f64::from);
            let lift = dist(first, place.world(rail.points[0]));
            let expected_lift = match kind {
                Kind::Escalator | Kind::Handrail | Kind::Curb => 0.0,
                Kind::Strip | Kind::Planter | Kind::Fountain => PIPE_RADIUS,
                Kind::SpiralInner | Kind::SpiralOuter | Kind::Ledge => 2.0 * PIPE_RADIUS,
            };
            assert!((lift - expected_lift).abs() < 0.001, "{kind:?}: lift {lift}, expected {expected_lift}");
            for p in pts {
                assert_eq!(p.get("RectSize"), Some(&Byml::floats(&[0.5, 1.0])));
                assert_eq!(p.get("RectOffset"), Some(&Byml::floats(&[0.0, 0.5])));
                assert_eq!(p.get("Control0").is_some(), curved);
                assert_eq!(p.get("Control1").is_some(), curved);
            }
            let tops = collision_tops(rails, &place);
            assert!(!tops.is_empty());
            for tri in &tops {
                let [a, b, c] = tri.v;
                let n = unit(cross(sub(b, a), sub(c, a)));
                assert!(n[1] > 0.9, "{kind:?}: collision top normal {n:?}");
                assert_eq!(tri.tag, crate::phive_writer::RAIL_TOP_TAG);
            }
            for w in pts.windows(2) {
                for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let q = rail_point(&w[0], &w[1], t);
                    assert!(tops.iter().any(|tri| {
                        let [a, b, c] = tri.v;
                        let n = cross(sub(b, a), sub(c, a));
                        let dy = dot(sub(q, a), n) / n[1];
                        let hit = sub(q, [0.0, dy, 0.0]);
                        dy.abs() < 0.015 && [(a, b), (b, c), (c, a)].into_iter().all(|(u, v)| cross(sub(v, u), sub(hit, u))[1] >= -0.001)
                    }), "{kind:?} has no landing face at {q:?}");
                }
            }
        }
    }

    #[test]
    fn pipes_sit_on_their_surface_with_the_ride_along_their_top() {
        let place = Place { origin: [0.0; 3], at: [0.0; 3], yaw: 0.0 };
        let m = 1.0 / SCALE;
        let rail = Rail { kind: Kind::Ledge, label: "t".into(), points: vec![[0.0; 3], [10.0 * m, 0.0, 0.0]], curved: false, riser: vec![] };
        let part = pipe_part(std::slice::from_ref(&rail), &place, [0.0; 3]);
        let ys: Vec<f64> = part.positions.iter().map(|p| p[1]).collect();
        let (lo, hi) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        assert!(lo > -0.05 && lo < 0.05, "pipe bottom {lo}");
        assert!((hi - 2.0 * PIPE_RADIUS).abs() < 0.05, "pipe top {hi}");
        let g = graph_rails(std::slice::from_ref(&rail), &place);
        let y = g[0].array("Points")[0].vec3("Translation", [0.0; 3])[1] as f64;
        assert!((y - hi).abs() < 0.05, "ride at {y}, pipe top {hi}");
        assert!(part.indices.iter().all(|&i| (i as usize) < part.positions.len()));
    }

    fn painted(a: V3, b: V3) -> Strip {
        let e = unit(sub(b, a));
        let side = mul(unit(cross([0.0, 1.0, 0.0], e)), 60.0);
        Strip { corners: vec![add(a, side), sub(a, side), add(b, side), sub(b, side)], ends: [a, b], u_dir: e }
    }

    /// Strips 8.2 m long, 2.4 m apart, along `dir` from `from`, in Wii units.
    fn painted_row(from: V3, dir: V3, n: usize) -> Vec<Strip> {
        let m = 1.0 / SCALE;
        (0..n).map(|i| painted(add(from, mul(dir, 10.6 * m * i as f64)), add(from, mul(dir, (10.6 * i as f64 + 8.2) * m)))).collect()
    }

    #[test]
    fn strip_rows_take_in_skewed_strips_and_split_where_they_bend() {
        let m = 1.0 / SCALE;
        let mut strips = painted_row([0.0; 3], [1.0, 0.0, 0.0], 6);
        // One strip painted 4 degrees off the row, as some on the real course are.
        let (a, b) = (strips[3].ends[0], strips[3].ends[1]);
        strips[3] = painted(add(a, [0.0, 0.0, -25.0]), add(b, [0.0, 0.0, 25.0]));
        // A row that turns by 10 degrees after four strips.
        let bent = painted_row([0.0, 0.0, 50.0 * m], [1.0, 0.0, 0.0], 4);
        let turn = unit([10f64.to_radians().cos(), 0.0, 10f64.to_radians().sin()]);
        let after = painted_row(add(bent[3].ends[1], mul(turn, 2.4 * m)), turn, 4);
        strips.extend(bent);
        strips.extend(after);
        strips.push(painted([0.0, 0.0, 100.0 * m], [8.2 * m, 0.0, 100.0 * m]));
        let mut sizes: Vec<usize> = strip_rows(&strips).iter().map(|r| r.spans.len()).collect();
        sizes.sort();
        assert_eq!(sizes, [1, 4, 4, 6]);
    }

    #[test]
    fn strip_pipes_stay_half_sunk_the_whole_row_and_dive_at_its_ends() {
        let place = Place { origin: [0.0; 3], at: [0.0; 3], yaw: 0.0 };
        let rows = strip_rows(&painted_row([0.0; 3], [1.0, 0.0, 0.0], 17));
        assert_eq!(rows.len(), 1);
        let rails: Vec<Rail> = strip_runs(&rows[0]).into_iter().map(|points| Rail { kind: Kind::Strip, label: "strip".into(), points, curved: false, riser: vec![] }).collect();
        assert_eq!(rails.len(), 1, "one unbroken run along the row");
        let mut level = 0.0;
        for (k, r) in rails.iter().enumerate() {
            // Straight in plan, in the road at the pipe's centre between its elbows.
            assert!(r.points.iter().all(|p| p[2].abs() * SCALE < 0.03 && p[1] <= 1e-9));
            level += r.points.windows(2).filter(|w| w[0][1].abs() < 1e-9 && w[1][1].abs() < 1e-9).map(|w| dist(w[0], w[1])).sum::<f64>();
            // A smooth slope: no bend sharper than 5 degrees from one point to the next.
            let w: Vec<V3> = r.points.iter().map(|&p| place.world(p)).collect();
            for s in w.windows(3) {
                let turn = dot(unit(sub(s[1], s[0])), unit(sub(s[2], s[1]))).min(1.0).acos().to_degrees();
                assert!(turn <= 5.0, "bend of {turn:.1} degrees");
            }
            let graph = graph_rails(std::slice::from_ref(r), &place);
            assert_eq!(graph.len(), 1, "one grind rail per run");
            let path: Vec<V3> = graph[0].array("Points").iter().map(|p| p.vec3("Translation", [0.0; 3]).map(f64::from)).collect();
            for end in [path[0], path[path.len() - 1]] {
                assert!(end[1] < -0.03, "run {k} ends with its top {:.3} m from the road, not under it", end[1]);
            }
            assert!((path.iter().map(|p| p[1]).fold(f64::MIN, f64::max) - PIPE_RADIUS).abs() < 1e-4);
            // The pipe's top and the rail's road top follow the path.
            let pipe = pipe_part(std::slice::from_ref(r), &place, [0.0; 3]);
            let tops = collision_tops(std::slice::from_ref(r), &place);
            for p in &path {
                // The long straight run splits into several paths, so a path point can fall
                // between the pipe's vertices: check it lies on the pipe's surface instead.
                assert!(w.windows(2).any(|s| (seg_dist(*p, s[0], s[1]) - PIPE_RADIUS).abs() < 1e-3), "no pipe top at {p:.3?}");
                assert!(tops.iter().flat_map(|t| t.v).any(|v| (dist(v, *p) - PIPE_RADIUS).abs() < 1e-3 && (v[1] - p[1]).abs() < 1e-3), "no road top at {p:.3?}");
            }
            // Nothing of the pipe shows past the ends of the run.
            let ends = [path[0][0], path[path.len() - 1][0]];
            for q in pipe.positions.iter().filter(|q| q[0] <= ends[0] + 1e-6 || q[0] >= ends[1] - 1e-6) {
                assert!(q[1] < 0.0, "pipe at {q:.3?} shows above the road past the end of the run");
            }
        }
        let span = rails.last().unwrap().points.last().unwrap()[0] - rails[0].points[0][0];
        assert!(level / span > 0.95, "half-sunk for {:.0}% of the row", 100.0 * level / span);
    }

    #[test]
    fn parking_strip_rows_are_straight_and_half_sunk_end_to_end() {
        let Some(c) = course() else { return };
        let p = place(&c);
        let rails = all(&c.model, &c.tris, &c.kmp, None, true, false);
        let mut lines: BTreeMap<usize, Vec<&Rail>> = BTreeMap::new();
        for r in rails.iter().filter(|r| r.kind == Kind::Strip) {
            lines.entry(r.label.split(' ').nth(2).unwrap().parse().unwrap()).or_default().push(r);
        }
        for (i, runs) in &lines {
            println!("strip line {i}: {} runs from {:.0?} to {:.0?}", runs.len(), runs[0].points[0], runs.last().unwrap().points.last().unwrap());
        }
        assert_eq!(lines.len(), 21, "one straight line for each painted row");
        for (i, runs) in &lines {
            let (a, b) = (plan(runs[0].points[0]), plan(*runs.last().unwrap().points.last().unwrap()));
            let span = dist(a, b);
            let mut level = 0.0;
            for r in runs {
                for q in &r.points {
                    assert!(seg_dist(plan(*q), a, b) * SCALE < 0.03, "strip line {i} leaves its line at {q:.0?}");
                }
                let top = r.points.iter().map(|q| q[1]).fold(f64::MIN, f64::max);
                level += r.points.windows(2).filter(|w| top - w[0][1] < 1.0 && top - w[1][1] < 1.0).map(|w| dist(w[0], w[1])).sum::<f64>();
                for g in graph_rails(std::slice::from_ref(*r), &p) {
                    let path = g.array("Points");
                    let road = p.world([0.0, top, 0.0])[1];
                    for end in [&path[0], &path[path.len() - 1]] {
                        let y = end.vec3("Translation", [0.0; 3])[1] as f64;
                        assert!(y < road - 0.03, "{}: ends {:.3} m from the road, not under it", r.label, y - road);
                    }
                }
            }
            println!("strip line {i}: {:.1} m, {} runs, {:.0}% half-sunk", span * SCALE, runs.len(), 100.0 * level / span);
            assert_eq!(runs.len(), 1, "strip line {i} breaks into {} runs", runs.len());
            assert!(level / span > 0.9, "strip line {i} is half-sunk for only {:.0}% of its length", 100.0 * level / span);
        }
    }

    #[test]
    fn strip_pipes_sink_into_the_road_with_flush_ride_and_collision() {
        let place = Place { origin: [0.0; 3], at: [0.0; 3], yaw: 0.0 };
        let m = 1.0 / SCALE;
        let rail = Rail { kind: Kind::Strip, label: "strip".into(), points: vec![[0.0; 3], [12.0 * m, 0.0, 0.0]], curved: false, riser: vec![] };
        let rails = std::slice::from_ref(&rail);
        let part = pipe_part(rails, &place, [0.0; 3]);
        let ys: Vec<f64> = part.positions.iter().map(|p| p[1]).collect();
        let (lo, hi) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        assert!((lo + PIPE_RADIUS).abs() < 0.05, "sunk strip bottom {lo}, expected {}", -PIPE_RADIUS);
        assert!((hi - PIPE_RADIUS).abs() < 0.05, "sunk strip top {hi}, expected {PIPE_RADIUS}");
        let g = graph_rails(rails, &place);
        for p in g[0].array("Points") {
            let y = p.vec3("Translation", [0.0; 3])[1] as f64;
            assert!((y - PIPE_RADIUS).abs() < 1e-4, "sunk strip ride at {y}, expected {PIPE_RADIUS}");
        }
        let tops = collision_tops(rails, &place);
        assert!(!tops.is_empty());
        for tri in &tops {
            assert_eq!(tri.tag, crate::phive_writer::RAIL_TOP_TAG);
            let n = unit(cross(sub(tri.v[1], tri.v[0]), sub(tri.v[2], tri.v[0])));
            assert!(n[1] > 0.99, "strip collision normal {n:?}");
            for v in tri.v {
                assert!((v[1] - PIPE_RADIUS).abs() < 1e-4, "strip collision top y={}, expected {PIPE_RADIUS}", v[1]);
            }
        }
    }

    #[test]
    fn escalator_rails_have_no_pipe_and_ride_balustrade_tops() {
        let Some(c) = course() else { return };
        let rails = escalators(&c.tris, &c.kmp);
        assert!(!rails.is_empty());
        assert!(rails.iter().all(|r| !r.has_pipe()));
        let p = place(&c);
        assert!(pipe_part(&rails, &p, [0.0; 3]).positions.is_empty(), "escalators must not emit pipe geometry");
        let graph = graph_rails(&rails, &p);
        assert_eq!(graph.len(), rails.len());
        for (rail, g) in rails.iter().zip(&graph) {
            for pt in g.array("Points") {
                let w = pt.vec3("Translation", [0.0; 3]).map(f64::from);
                let wii = p.wii(w);
                let s = surface(&c.tris, BALUSTRADE, wii, 20.0).unwrap_or(f64::MAX);
                assert!((s - wii[1]).abs() * SCALE <= 0.03, "{}: ride point {:.3} m off balustrade top", rail.label, (s - wii[1]) * SCALE);
            }
        }
    }

    /// Every escalator rail runs along the middle of its balustrade's flat top, from foot to
    /// head: at each point the top, measured across the belt every half unit, reaches as far to
    /// one side of the rail as to the other, within 3 cm.
    #[test]
    fn escalator_rails_run_along_the_middle_of_the_balustrade_top() {
        let Some(c) = course() else { return };
        let rows = escalator_rows(&c.kmp);
        let rails = escalators(&c.tris, &c.kmp);
        assert!(!rails.is_empty());
        for r in &rails {
            let gi: usize = r.label.split(' ').nth(1).unwrap().parse().unwrap();
            let f = Frame::of(rows[gi]);
            let (mut worst, mut widths) = (0.0f64, (f64::MAX, 0.0f64));
            for p in samples(&r.points, 25.0) {
                let l = f.local(p);
                let flat = |x: f64| surface(&c.tris, BALUSTRADE, f.world([x, l[1], l[2]]), 20.0).is_some_and(|y| (y - p[1]).abs() <= 5.0);
                assert!(flat(l[0]), "{}: no balustrade top under {p:.0?}", r.label);
                let edge = |dir: f64| (1..=1200).map(|k| l[0] + dir * k as f64 * 0.5).take_while(|&x| flat(x)).last().unwrap_or(l[0]);
                let (left, right) = (edge(-1.0), edge(1.0));
                let off = (left + right) / 2.0 - l[0];
                worst = worst.max(off.abs());
                widths = (widths.0.min(right - left), widths.1.max(right - left));
                assert!(off.abs() * SCALE <= 0.03, "{}: {:.2} m off the middle of a {:.2} m top at local z {:.0}", r.label, off * SCALE, (right - left) * SCALE, l[2]);
            }
            println!("{}: at most {:.3} m off the middle, top {:.2} to {:.2} m wide", r.label, worst * SCALE, widths.0 * SCALE, widths.1 * SCALE);
        }
    }

    #[test]
    fn two_rails_on_each_escalator_belt_along_its_balustrades() {
        let Some(c) = course() else { return };
        let rails = escalators(&c.tris, &c.kmp);
        let rows = escalator_rows(&c.kmp);
        let belts: usize = rows.iter().map(|r| if r["id"][0] as u16 == 0x0260 { 2 } else { 1 }).sum();
        for r in &rails {
            println!("{}: {} points, {:.1} m", r.label, r.points.len(), length(&r.points) * SCALE);
        }
        assert_eq!(rails.len(), 2 * belts, "one rail per balustrade side");
        for (gi, row) in rows.iter().enumerate() {
            let f = Frame::of(row);
            let own: Vec<&Rail> = rails.iter().filter(|r| r.label.starts_with(&format!("escalator {gi} "))).collect();
            assert_eq!(own.len(), if row["id"][0] as u16 == 0x0260 { 4 } else { 2 }, "escalator {gi}");
            for r in own {
                let ends = [f.local(r.points[0]), f.local(r.points[r.points.len() - 1])];
                let (foot, head) = if ends[0][2] > ends[1][2] { (ends[0], ends[1]) } else { (ends[1], ends[0]) };
                assert!(foot[2] > -200.0 && foot[2] < 1500.0, "{}: foot at local z {:.0}", r.label, foot[2]);
                assert!(head[2] < -4300.0 && head[2] > -6500.0, "{}: head at local z {:.0}", r.label, head[2]);
                for p in samples(&r.points, 50.0) {
                    let l = f.local(p);
                    assert!(l[1] - tread_y(l[2]) >= 100.0, "{}: {:.0} above the tread at z {:.0}", r.label, l[1] - tread_y(l[2]), l[2]);
                    let s = surface(&c.tris, BALUSTRADE, p, 20.0).unwrap_or(f64::MAX);
                    assert!((s - p[1]).abs() * SCALE <= 0.03, "{}: {:.3} m off the balustrade top", r.label, (s - p[1]) * SCALE);
                }
            }
        }
    }

    #[test]
    fn railings_follow_the_bar_top_without_crossing_gaps() {
        let Some(c) = course() else { return };
        let rails = handrails(&c.tris);
        let lifts = railing_lifts(&c.tris);
        // Each railing's top, cut across its corners as its bar is.
        let cut_tops: Vec<(V3, V3)> = railing_tops(&c.tris).iter().flat_map(|top| chamfered(top, SCALE).windows(2).map(|w| (w[0], w[1])).collect::<Vec<_>>()).collect();
        let tops: Vec<(V3, V3)> = c
            .tris
            .iter()
            .filter(|t| t.material == RAILING.0 && t.railing_rows().is_some())
            .flat_map(|t| [(t.v[0], t.v[1]), (t.v[1], t.v[2]), (t.v[2], t.v[0])])
            .chain(cut_tops.iter().copied())
            .collect();
        let total: f64 = rails.iter().map(|r| length(&r.points) * SCALE).sum();
        println!("{} railings, {total:.1} m", rails.len());
        assert_eq!(rails.len(), 23, "all 23 railing components covered");
        for r in &rails {
            assert!(length(&r.points) * SCALE >= MIN_LENGTH);
            for p in samples(&r.points, 50.0) {
                let p = [p[0], p[1] - lifts.iter().map(|l| l.at(p)).sum::<f64>(), p[2]];
                let d = tops.iter().map(|(a, b)| seg_dist(p, *a, *b)).fold(f64::MAX, f64::min);
                assert!(d * SCALE <= 0.03, "{}: {:.3} m from a railing edge at {p:.0?}", r.label, d * SCALE);
            }
        }
        // Every rideable railing span (>= MIN_LENGTH), including the upper boardwalk, Coco Burger,
        // sloped entrance stairs, ground curved railing, and high closed-loop spectator balconies,
        // has a matching RailSlidePath segment aligned flush to its top edge.
        let pl = place(&c);
        let g = graph_rails(&rails, &pl);
        let segs: Vec<(V3, V3)> = g
            .iter()
            .flat_map(|r| {
                let pts = r.array("Points");
                pts.windows(2).map(|w| (w[0].vec3("Translation", [0.0; 3]).map(f64::from), w[1].vec3("Translation", [0.0; 3]).map(f64::from))).collect::<Vec<_>>()
            })
            .collect();
        for (name, wii_pt) in [
            ("upper boardwalk", [3000.0, 3175.0, -26030.0]),
            ("coco burger walkway", [6000.0, 3175.0, -20778.0]),
            ("entrance stairs left", [-18194.0, 1491.0, -4835.5]),
            ("entrance stairs right", [-13104.0, 1491.0, -4835.5]),
            ("ground curved railing", [-6032.0, 1747.0, -44519.0]),
            ("high atrium spectator balcony", [-15636.0, 5087.0, -24644.0]),
            ("skylight atrium closed loop", [4725.0, 4966.0, -51180.0]),
        ] {
            // The railing's top nearest the spot, across the cut where the spot is on a corner.
            let on = cut_tops.iter().map(|(a, b)| { let t = (dot(sub(wii_pt, *a), sub(*b, *a)) / dot(sub(*b, *a), sub(*b, *a)).max(1e-9)).clamp(0.0, 1.0); add(*a, mul(sub(*b, *a), t)) }).min_by(|p, q| dist(*p, wii_pt).total_cmp(&dist(*q, wii_pt))).unwrap();
            assert!(dist(on, wii_pt) * SCALE < 1.5, "{name} at {wii_pt:.0?} is {:.2} m from any railing top", dist(on, wii_pt) * SCALE);
            let wp = pl.world(on);
            let d = segs.iter().map(|(a, b)| seg_dist(wp, *a, *b)).fold(f64::MAX, f64::min);
            assert!(d <= 0.05, "{name} at {wii_pt:.0?} has no grind rail within 5 cm (nearest {d:.2} m)");
        }
    }

    #[test]
    fn boardwalk_railing_ramps_up_to_the_spiral_pipe() {
        let Some(c) = course() else { return };
        let lifts = railing_lifts(&c.tris);
        assert_eq!(lifts.len(), 1, "only the upper boardwalk railing meets a higher spiral end: {lifts:?}");
        let spiral = spirals(&c.tris, &c.kmp).into_iter().find(|s| s.inner.first().is_some_and(|p| plan_dist(*p, lifts[0].end) * SCALE < 0.1)).expect("a spiral starts at the lifted end");
        let ride = spiral.inner[0][1] + 2.0 * PIPE_RADIUS / SCALE;
        let rail = handrails(&c.tris).into_iter().find(|r| r.points.iter().any(|p| plan_dist(*p, lifts[0].end) < 1.0)).unwrap();
        let end = *[rail.points[0], rail.points[rail.points.len() - 1]].iter().min_by(|a, b| plan_dist(**a, lifts[0].end).total_cmp(&plan_dist(**b, lifts[0].end))).unwrap();
        assert!((end[1] - ride).abs() * SCALE <= 0.03, "railing end {:.3} m off the spiral's ride height", (end[1] - ride) * SCALE);
        // The ramp climbs steadily from the boardwalk height and never steeper than 10 degrees.
        let ramp: Vec<V3> = rail.points.iter().copied().filter(|p| plan_dist(*p, lifts[0].end) <= lifts[0].run + 1.0).collect();
        assert!(ramp.len() >= 8, "{} ramp points", ramp.len());
        for w in ramp.windows(2) {
            let slope = (w[1][1] - w[0][1]).abs() / plan_dist(w[0], w[1]).max(1e-9);
            assert!(slope.atan().to_degrees() <= 10.0, "ramp at {:.0?} is {:.1} degrees", w[0], slope.atan().to_degrees());
        }
        let far = rail.points.iter().filter(|p| plan_dist(**p, lifts[0].end) > lifts[0].run + 1.0).map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!((far - (lifts[0].end[1])).abs() < 1.0, "the rest of the railing keeps its height");
    }

    #[test]
    fn each_spiral_has_walls_that_wind_down_with_it() {
        let Some(c) = course() else { return };
        let spirals = spirals(&c.tris, &c.kmp);
        assert_eq!(spirals.len(), 2, "two spiral ramps");
        let mut bad = vec![];
        // Whether a point lies on the edge of a spiral wall face, within 20 cm.
        let wall_edges: Vec<(V3, V3)> = c.tris.iter().filter(|t| t.material == SPIRAL_WALL.0).flat_map(|t| [(t.v[0], t.v[1]), (t.v[1], t.v[2]), (t.v[2], t.v[0])]).collect();
        let on_wall = |p: V3| wall_edges.iter().any(|(a, b)| seg_dist(p, *a, *b) * SCALE <= 0.2);
        for (i, s) in spirals.iter().enumerate() {
            for (name, wall) in [("inner", &s.inner), ("outer", &s.outer)] {
                let r: Vec<f64> = wall.iter().map(|p| (p[0] - s.axis[0]).hypot(p[2] - s.axis[1])).collect();
                let mean = r.iter().sum::<f64>() / r.len() as f64;
                let spread = r.iter().map(|v| (v - mean).abs()).fold(0.0, f64::max);
                let drop = (wall[0][1] - wall[wall.len() - 1][1]) * SCALE;
                println!(
                    "spiral {i} {name}: axis {:.0?}, {:.1} m long, {:.2} turns, drops {drop:.1} m, radius {:.1} m within {:.1} m",
                    s.axis,
                    length(wall) * SCALE,
                    turns(wall, s.axis),
                    mean * SCALE,
                    spread * SCALE
                );
                let mut low = f64::MAX;
                let climbs: Vec<(usize, f64)> = wall
                    .iter()
                    .enumerate()
                    .filter_map(|(k, p)| {
                        let up = p[1] - low;
                        low = low.min(p[1]);
                        (up > WALL_RISE / SCALE).then_some((k, up))
                    })
                    .collect();
                println!("  ends {:.0?} .. {:.0?}, {} points, climbs {climbs:.0?}", wall[0], wall[wall.len() - 1], wall.len());
                for (ok, what) in [
                    (length(wall) * SCALE > 30.0, "is short"),
                    (climbs.is_empty(), "climbs somewhere"),
                    (wall.windows(2).all(|w| [0.25, 0.5, 0.75].iter().all(|&t| on_wall(add(w[0], mul(sub(w[1], w[0]), t))))), "has a gap"),
                    (spread < 0.25 * mean, "radius wanders"),
                ] {
                    if !ok {
                        bad.push(format!("spiral {i} {name} {what}"));
                    }
                }
            }
            // The rails written along the walls stay on them.
            for (kind, wall) in [(Kind::SpiralInner, &s.inner), (Kind::SpiralOuter, &s.tail)].into_iter().filter(|(_, w)| w.len() > 1) {
                let rail = Rail { kind, label: String::new(), points: wall.clone(), curved: true, riser: vec![] };
                let p = place(&c);
                let world: Vec<V3> = wall.iter().map(|&q| p.world(q)).collect();
                for g in graph_rails(std::slice::from_ref(&rail), &p) {
                    let pts = g.array("Points");
                    for w in pts.windows(2) {
                        for t in [0.0, 0.25, 0.5, 0.75] {
                            let q = rail_point(&w[0], &w[1], t);
                            let on = q[1] - 2.0 * PIPE_RADIUS;
                            let d = world.windows(2).map(|s| seg_dist([q[0], on, q[2]], s[0], s[1])).fold(f64::MAX, f64::min);
                            if d > 0.25 {
                                bad.push(format!("spiral {i} {kind:?}: pipe {d:.2} m off the wall top"));
                            }
                        }
                    }
                }
            }
        }
        bad.dedup();
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// Each spiral's inner rail, and the outdoor one's rail along the outer wall past the
    /// halfpipe, run along the top edge of the wall, as Liam asks, not on a seam partway up the
    /// curve of its face: every
    /// 0.5 m, a spiral wall face's edge lies within 0.2 m, and no face reaches into the pipe over
    /// it (`pipe_gap`). The flower cutouts the `model` step drops from beside spiral rails don't
    /// count, and neither does the boardwalk within `WALL_END_CLEAR` of where its railing ramps
    /// up to meet the pipe.
    #[test]
    fn every_spiral_rail_lies_on_a_wall_top_edge() {
        let Some(c) = course() else { return };
        let edges: Vec<(V3, V3)> = c.tris.iter().filter(|t| t.material == SPIRAL_WALL.0).flat_map(|t| [(t.v[0], t.v[1]), (t.v[1], t.v[2]), (t.v[2], t.v[0])]).collect();
        let shop2 = c.model.models.iter().flat_map(|m| &m.materials).find(|m| m.name == "shop2_m").and_then(|m| m.textures.iter().find(|t| !t.contains("shadow"))).and_then(|t| c.model.textures.get(t)).map(|t| [t.width as f64, t.height as f64]).expect("shop2_m texture");
        let flower = |t: &Tri| t.material == "shop2_m" && crate::convert::is_shop2_flower_uv(t.texel.map(|[u, v]| [u / shop2[0], v / shop2[1]]));
        let faces: Vec<&Tri> = c.tris.iter().filter(|t| standing(t) && !flower(t)).collect();
        let joins: Vec<V3> = railing_lifts(&c.tris).iter().map(|l| l.end).collect();
        let mut bad = vec![];
        for (i, s) in spirals(&c.tris, &c.kmp).iter().enumerate() {
            assert!(s.inner.len() > 1, "spiral {i} has no inner rail");
            for (name, wall) in [("inner", &s.inner), ("tail", &s.tail)].into_iter().filter(|(_, w)| w.len() > 1) {
                let points = samples(wall, 0.5 / SCALE);
                let joined = |e: V3| joins.iter().any(|j| plan_dist(*j, e) < 1.0 / SCALE);
                let skip = (WALL_END_CLEAR / 0.5) as usize;
                let (head, tail) = (if joined(points[0]) { skip } else { 0 }, if joined(points[points.len() - 1]) { skip } else { 0 });
                for (k, &p) in points.iter().enumerate() {
                    let off = edges.iter().map(|(a, b)| seg_dist(p, *a, *b)).fold(f64::MAX, f64::min) * SCALE;
                    if off > 0.2 {
                        bad.push(format!("spiral {i} {name}: {off:.2} m off a wall edge at {p:.0?}"));
                        continue;
                    }
                    if k < head || k + tail >= points.len() {
                        continue;
                    }
                    let (a, b) = (points[k.saturating_sub(1)], points[(k + 1).min(points.len() - 1)]);
                    let gap = pipe_gap(faces.iter().copied(), p, (a[1] - b[1]).abs() / plan_dist(a, b).max(1e-9)) * SCALE;
                    if gap < PIPE_RADIUS {
                        bad.push(format!("spiral {i} {name}: a face {gap:.2} m away reaches into the pipe at {p:.0?}"));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{} points, first {:#?}", bad.len(), &bad[..bad.len().min(10)]);
    }

    #[test]
    fn the_inner_edge_of_both_spirals_is_railed_top_to_bottom() {
        let Some(c) = course() else { return };
        let routes = spiral_routes(&c.kmp);
        let spirals = spirals(&c.tris, &c.kmp);
        assert_eq!(spirals.len(), 2, "two spiral ramps");
        let mut bad = vec![];
        for (i, (s, route)) in spirals.iter().zip(&routes).enumerate() {
            let route_drop = (route[0][1] - route[route.len() - 1][1]).abs();
            let wall = &s.inner;
            let over = wall.iter().map(|&p| (p[1] - route_y(route, p)) * SCALE).sum::<f64>() / wall.len() as f64;
            let drop = wall[0][1] - wall[wall.len() - 1][1];
            println!("spiral {i} inner: {:.2} of {:.2} turns, drops {:.1} of {:.1} m, {over:.1} m over the route", turns(wall, s.axis), turns(route, s.axis), drop * SCALE, route_drop * SCALE);
            if turns(wall, s.axis) < 0.8 * turns(route, s.axis) {
                bad.push(format!("spiral {i} inner misses part of the turn"));
            }
            if drop < 0.75 * route_drop {
                bad.push(format!("spiral {i} inner misses part of the drop"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn every_yellow_strip_gets_a_rail_along_it() {
        let Some(c) = course() else { return };
        let bar = strip_bar(&c.model).expect("yellow bar in sh_road_line");
        let t = &c.model.textures[STRIP.1];
        let strips = strips(&c.tris, bar, [t.width as f64, t.height as f64]);
        println!("bar texels {bar:?}; {} strips", strips.len());
        let widths: Vec<f64> = strips.iter().map(|s| { let e = unit(sub(s.ends[1], s.ends[0])); 2.0 * s.corners.iter().map(|q| { let d = sub(*q, s.ends[0]); len(sub(d, mul(e, dot(d, e)))) }).fold(0.0, f64::max) * SCALE }).collect();
        println!("strip widths {:.2} to {:.2} m", widths.iter().cloned().fold(f64::MAX, f64::min), widths.iter().cloned().fold(f64::MIN, f64::max));
        for s in &strips {
            println!("  {:.1} m from {:.0?} to {:.0?}", dist(s.ends[0], s.ends[1]) * SCALE, s.ends[0], s.ends[1]);
        }
        assert!(!strips.is_empty());
        let rails = all(&c.model, &c.tris, &c.kmp, None, true, false);
        let strip_rails: Vec<&Rail> = rails.iter().filter(|r| r.kind == Kind::Strip).collect();
        let ends = |r: &Rail| [plan(r.points[0]), plan(r.points[r.points.len() - 1])];
        for (i, s) in strips.iter().enumerate() {
            // A rail runs along the strip's long side, which is the way its bar is painted.
            let axis = unit(sub(s.ends[1], s.ends[0]));
            assert!(dot(axis, s.u_dir).abs() > 0.99, "strip {i} runs across its bar");
            let mid = plan(mul(add(s.ends[0], s.ends[1]), 0.5));
            // Within the painted bar: no farther from its centre line than its corners reach.
            let half_width = s.corners.iter().map(|q| { let d = sub(*q, s.ends[0]); len(sub(d, mul(axis, dot(d, axis)))) }).fold(0.0, f64::max);
            let on = strip_rails.iter().find(|r| {
                let [a, b] = ends(r);
                let e = unit(sub(b, a));
                let t = dot(sub(mid, a), e);
                seg_dist(mid, a, b) <= half_width && t > 0.0 && t < dist(a, b) && dot(e, axis).abs() > 0.99
            });
            let r = on.unwrap_or_else(|| panic!("strip {i} at {mid:.0?} has no rail along it"));
            // The rail covers the strip from end to end.
            let [a, b] = ends(r);
            let e = unit(sub(b, a));
            for p in [s.ends[0], s.ends[1]] {
                let t = dot(sub(plan(p), a), e);
                assert!(t > -5.0 && t < dist(a, b) + 5.0, "{}: strip {i} end {p:.0?} is past the rail", r.label);
            }
        }
        for r in &strip_rails {
            // On the painted top wherever a strip lies under it, between the dives at its ends.
            let top = r.points.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
            for p in samples(&r.points, 25.0).into_iter().filter(|p| top - p[1] < 0.5) {
                if let Some(y) = surface(&c.tris, STRIP.0, p, 10.0) {
                    assert!((y - p[1]).abs() * SCALE <= 0.03, "{}: {:.3} m off the strip", r.label, (y - p[1]) * SCALE);
                }
            }
        }
    }

    /// The lowest floor the `collision` step clears Lakitu down to.
    fn lowest(k: &[crate::kcl::Triangle]) -> f64 {
        k.iter().flat_map(|t| t.v).map(|v| v[1]).fold(crate::convert::GROUND_Y, f64::min)
    }

    #[test]
    fn every_rail_in_the_race_file_has_a_lakitu_clearance() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let model = c.dir.join("course_model.brres");
        let kmp_path = c.dir.join("course.kmp");
        let (at, yaw) = ([120.0, 35.0, -80.0], 0.6);
        let (_, graph, place) = race_rails(&model, &kmp_path, at, yaw, true, true).unwrap();
        // What the `collision` step clears Lakitu around.
        let clear = Clearance::new(&course_rails(&model, &c.kmp, true, true).unwrap(), lowest(&k));
        assert!(!graph.is_empty());
        for r in &graph {
            for p in r.array("Points") {
                let w = p.vec3("Translation", [0.0; 3]).map(f64::from);
                let wii = place.wii(w);
                assert!(clear.contains(wii), "RailSlidePath {:x} has no Lakitu clearance at {w:.1?}", r.u64_of("Hash").unwrap_or(0));
            }
        }
        // And the clearance reaches out to its full width at the rail's level.
        let p = place.wii(graph[0].array("Points")[0].vec3("Translation", [0.0; 3]).map(f64::from));
        let out = (RAIL_RESCUE_CLEARANCE - 0.5) / SCALE;
        assert!([[out, 0.0], [-out, 0.0], [0.0, out], [0.0, -out]].iter().all(|o| clear.contains([p[0] + o[0], p[1] - 2.0 * PIPE_RADIUS / SCALE, p[2] + o[1]])));
    }

    #[test]
    fn the_clearance_widens_below_a_rail_and_cuts_floors_along_its_edge() {
        let m = 1.0 / SCALE;
        let rail = Rail { kind: Kind::Strip, label: "t".into(), points: vec![[0.0, 20.0 * m, 0.0], [50.0 * m, 20.0 * m, 0.0]], curved: false, riser: vec![] };
        let c = Clearance::new(std::slice::from_ref(&rail), 0.0);
        assert!(c.contains([25.0 * m, 20.0 * m, 14.0 * m]));
        assert!(!c.contains([25.0 * m, 20.0 * m, 16.0 * m]));
        // 20 m down, the jump-off arc reaches 15 + 20 m out.
        assert!(c.contains([25.0 * m, 0.0, 34.0 * m]));
        assert!(!c.contains([25.0 * m, 0.0, 36.0 * m]));
        assert!(!c.contains([25.0 * m, 30.0 * m, 0.0]), "high above the rail is outside");
        // A big floor under the rail's end splits into pieces inside and pieces wholly outside.
        let floor = [[-100.0 * m, 0.0, -100.0 * m], [100.0 * m, 0.0, -100.0 * m], [0.0, 0.0, 100.0 * m]];
        let pieces = c.split(floor);
        assert!(pieces.iter().any(|p| p.1) && pieces.iter().any(|p| !p.1));
        for (v, inside) in pieces {
            if !inside {
                assert!(!c.touches(&v));
            }
        }
    }

    #[test]
    fn grassy_ledges_get_one_rail_on_each_side_of_their_straight() {
        let Some(c) = course() else { return };
        let rails = ledges(&c.tris, &c.kmp);
        for r in &rails {
            println!("{}: {} points, {:.1} m, from {:.0?} to {:.0?}", r.label, r.points.len(), length(&r.points) * SCALE, r.points[0], r.points[r.points.len() - 1]);
        }
        let route = route_points(&c.kmp);
        let axis_of = |r: &Rail| unit(sub(r.points[r.points.len() - 1], r.points[0]));
        let mut ramp = false;
        for a in &rails {
            // Continuous along the grass top.
            for p in samples(&a.points, 1.0 / SCALE) {
                let y = surface(&c.tris, LEDGE.0, p, 20.0);
                assert!(y.is_some_and(|y| (y - p[1]).abs() * SCALE <= 0.03), "{}: no grass top under {p:.0?} ({y:?})", a.label);
            }
            // The straight it flanks: the route below it, beside it and alongside it.
            let e = axis_of(a);
            let lateral = |p: V3, r: &Rail| {
                let d = sub(p, r.points[0]);
                d[0] * e[2] - d[2] * e[0]
            };
            let along = |p: V3| dot(sub(p, a.points[0]), e);
            let span = length(&a.points);
            let straight: Vec<V3> = route
                .iter()
                .copied()
                .filter(|p| along(*p) > 0.0 && along(*p) < span && lateral(*p, a).abs() * SCALE < LEDGE_REACH)
                .filter(|p| a.points.iter().any(|q| ((q[1] - p[1]) * SCALE) > LEDGE_DROP.0 - 0.1 && ((q[1] - p[1]) * SCALE) < LEDGE_DROP.1 + 1.0 && plan_dist(*q, *p) * SCALE < 80.0))
                .collect();
            assert!(!straight.is_empty(), "{} has no straight beside it", a.label);
            let side = lateral(straight[0], a).signum();
            // Exactly one rail on the far side of the straight, along the same stretch.
            let across: Vec<&Rail> = rails
                .iter()
                .filter(|b| !std::ptr::eq(*b, a) && dot(axis_of(b), e).abs() > 0.95)
                .filter(|b| b.points.iter().all(|q| along(*q) > -5.0 / SCALE && along(*q) < span + 5.0 / SCALE))
                .filter(|b| straight.iter().filter(|p| lateral(**p, b).signum() == -lateral(**p, a).signum()).count() * 2 > straight.len())
                .collect();
            assert_eq!(across.len(), 1, "{}: one rail on the other side of its straight", a.label);
            let b = across[0];
            assert!(lateral(b.points[0], a).signum() == side, "{}: {} is across the straight", a.label, b.label);
            // Both within the straight's extent.
            let (s0, s1) = (straight.iter().map(|p| along(*p)).fold(f64::MAX, f64::min), straight.iter().map(|p| along(*p)).fold(f64::MIN, f64::max));
            for r in [a, b] {
                for q in &r.points {
                    assert!((along(*q) - s0) * SCALE > -6.0 && (along(*q) - s1) * SCALE < 6.0, "{}: {q:.0?} is past its straight ({:.1} to {:.1} m)", r.label, s0 * SCALE, s1 * SCALE);
                }
            }
            ramp |= (a.points[a.points.len() - 1][1] - a.points[0][1]) * SCALE > 20.0;
        }
        assert!(ramp, "the ramp to the jump has its grassy ledges");
    }

    #[test]
    fn the_planter_inside_a_spiral_has_a_rail_round_its_rim() {
        let Some(c) = course() else { return };
        let spirals = spirals(&c.tris, &c.kmp);
        let rims: Vec<(usize, Vec<V3>)> = spirals.iter().enumerate().filter_map(|(i, s)| planter_rim(&c.tris, s).map(|r| (i, r))).collect();
        assert_eq!(rims.len(), 1, "one spiral has a grass planter at its foot");
        let (i, rim) = &rims[0];
        let s = &spirals[*i];
        let centre = mul(rim.iter().fold([0.0; 3], |a, p| add(a, *p)), 1.0 / rim.len() as f64);
        println!("spiral {i} planter rim: {} points, {:.1} m round, centre {centre:.0?}, {:.1} m from the axis, top at {:.0}", rim.len(), length(rim) * SCALE, plan_dist(centre, [s.axis[0], 0.0, s.axis[1]]) * SCALE, rim[0][1]);
        // The written curve, pipe and all, stays on the ring's top.
        let p = place(&c);
        let rail = Rail { kind: Kind::Planter, label: String::new(), points: rim.clone(), curved: true, riser: vec![] };
        for g in graph_rails(std::slice::from_ref(&rail), &p) {
            for w in g.array("Points").windows(2) {
                for t in [0.0, 0.25, 0.5, 0.75] {
                    let q = p.wii(sub(rail_point(&w[0], &w[1], t), [0.0, PIPE_RADIUS, 0.0]));
                    let y = surface(&c.tris, BALUSTRADE, q, 20.0);
                    assert!(y.is_some_and(|y| (y - q[1]).abs() * SCALE <= 0.03), "rim rail leaves the ring top at {q:.0?} ({y:?})");
                }
            }
        }
        // Round the whole rim but the 1 m opening, with no gap.
        assert!((dist(rim[0], rim[rim.len() - 1]) * SCALE - 1.0).abs() < 0.2);
        assert!(rim.windows(2).all(|w| surface(&c.tris, BALUSTRADE, mul(add(w[0], w[1]), 0.5), 20.0).is_some()), "rim rail crosses a gap");
        // Reachable from the floor: the floor just outside the ring is at most 1.5 m below the rim.
        for q in rim.iter().step_by(3) {
            let out = add(*q, mul(unit(sub(*q, [centre[0], q[1], centre[2]])), 600.0));
            let floor = c.tris.iter().filter(|t| t.normal()[1] > 0.9 && t.material != BALUSTRADE).filter_map(|t| t.height_at(out[0], out[2])).filter(|y| *y < q[1]).fold(f64::MIN, f64::max);
            assert!((q[1] - floor) * SCALE <= 1.5, "rim at {q:.0?} is {:.1} m above the floor", (q[1] - floor) * SCALE);
        }
    }

    #[test]
    fn exit_dividers_have_handrails_and_lakitu_clearance() {
        let Some(c) = course() else { return };
        let rails = all(&c.model, &c.tris, &c.kmp, None, false, true);
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let clear = Clearance::new(&rails, lowest(&k));
        // Both `fence_m` dividers flanking the exit pink jump ramp (x = 19305 and x = 14229,
        // z = -5501..-4575, y = 3542..3577) are already emitted once each by `handrails` and
        // covered by `Clearance`, with no pipe drawn on top.
        for x in [19305.0, 14229.0] {
            let matching: Vec<&Rail> = rails
                .iter()
                .filter(|r| r.points.iter().all(|p| (p[0] - x).abs() < 10.0 && (-5520.0..=-4555.0).contains(&p[2])))
                .collect();
            assert_eq!(matching.len(), 1, "expected one rail on exit divider x={x}, got {}", matching.len());
            let r = matching[0];
            assert_eq!(r.kind, Kind::Handrail);
            assert!(!r.has_pipe());
            assert!((length(&r.points) * SCALE - 11.1).abs() < 0.3, "{}: unexpected length {:.1} m", r.label, length(&r.points) * SCALE);
            for p in samples(&r.points, 50.0) {
                assert!(clear.contains(p), "{}: missing Lakitu clearance at {p:.0?}", r.label);
            }
        }
    }

    /// Wii collision for a road 100 m square at y 0, with a wall 10 m tall across it at each x
    /// in `walls`, in metres.
    fn flat_ground(walls: &[f64]) -> Ground {
        let m = 1.0 / SCALE;
        let tri = |v: [[f64; 3]; 3], flag: u16| kcl::Triangle { v: v.map(|p| p.map(|x| x * m)), flag };
        let mut t = vec![
            tri([[-50.0, 0.0, -50.0], [-50.0, 0.0, 50.0], [50.0, 0.0, 50.0]], 0),
            tri([[-50.0, 0.0, -50.0], [50.0, 0.0, 50.0], [50.0, 0.0, -50.0]], 0),
        ];
        for &x in walls {
            t.push(tri([[x, 0.0, -50.0], [x, 10.0, -50.0], [x, 10.0, 50.0]], 12));
            t.push(tri([[x, 0.0, -50.0], [x, 10.0, 50.0], [x, 0.0, 50.0]], 12));
        }
        Ground::new(&t)
    }

    #[test]
    fn sloped_ends_ease_down_into_the_floor_and_stop_at_walls() {
        let m = 1.0 / SCALE;
        let lift = 2.0 * PIPE_RADIUS * m;
        let (end, dir) = ([0.0, 3.0 * m, 0.0], [1.0, 0.0, 0.0]);
        let run = sloped_end(&flat_ground(&[]), end, dir, 0.0, lift).unwrap();
        let path = [vec![end], run].concat();
        let last = path[path.len() - 1];
        assert!(((last[1] + lift) * SCALE + GROUND_DEPTH).abs() < 1e-9, "ride ends {:.3} m up", (last[1] + lift) * SCALE);
        // From the rail's level end it steepens by the same amount each metre to `GROUND_SLOPE`.
        let steep = GROUND_SLOPE.to_radians().tan();
        let grades: Vec<f64> = path.windows(2).map(|w| (w[0][1] - w[1][1]) / plan_dist(w[0], w[1])).collect();
        assert!(grades[0] <= steep * GROUND_STEP / GROUND_EASE, "first grade {:.3}", grades[0]);
        assert!(grades.iter().all(|&g| g > 0.0 && g <= steep + 1e-9));
        assert!(grades.windows(2).all(|g| g[1] - g[0] <= steep * GROUND_STEP / GROUND_EASE + 1e-9));
        // A wall across the way stops it, but not the end of the wall the rail rides.
        assert!(sloped_end(&flat_ground(&[10.0]), end, dir, 0.0, lift).is_none());
        assert!(sloped_end(&flat_ground(&[0.5]), end, dir, 0.0, lift).is_some());
        // Nor does it run off the end of the floor.
        assert!(sloped_end(&flat_ground(&[]), [45.0 * m, 3.0 * m, 0.0], dir, 0.0, lift).is_none());
        // A level rail runs down at both ends.
        let mut rails = vec![Rail { kind: Kind::Ledge, label: String::new(), points: vec![[-10.0 * m, 3.0 * m, 0.0], [10.0 * m, 3.0 * m, 0.0]], curved: false, riser: vec![] }];
        ground_ends(&mut rails, &flat_ground(&[]), |_, _| true);
        let p = &rails[0].points;
        assert!(p[0][0] < -20.0 * m && p[p.len() - 1][0] > 20.0 * m, "runs from {:.1} to {:.1} m", p[0][0] * SCALE, p[p.len() - 1][0] * SCALE);
        // A pipe resting on the floor gets no run; one 0.2 m over it, out of a hop's reach, does.
        for (y, runs) in [(0.0, false), (0.2, true)] {
            let mut rails = vec![Rail { kind: Kind::Ledge, label: String::new(), points: vec![[-10.0 * m, y * m, 0.0], [10.0 * m, y * m, 0.0]], curved: false, riser: vec![] }];
            ground_ends(&mut rails, &flat_ground(&[]), |_, _| true);
            assert_eq!(rails[0].points.len() > 2, runs, "a pipe {y} m over the floor");
        }
    }

    /// Rails other than the spirals' run on only from a low end that hangs over the floor, down into
    /// it. Each run ends `GROUND_DEPTH` under the floor, drops no steeper than
    /// `GROUND_SLOPE` and crosses no step in the floor. The race file's path, the road top, the
    /// pipe and the Lakitu clearance all reach its end.
    #[test]
    fn rails_run_down_into_the_floor_at_their_low_ends() {
        let Some(c) = course() else { return };
        let k = kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let plain = all(&c.model, &c.tris, &c.kmp, None, true, true);
        let rails = course_rails(&c.dir.join("course_model.brres"), &c.kmp, true, true).unwrap();
        assert_eq!(plain.len(), rails.len());
        let place = place(&c);
        let clear = Clearance::new(&rails, lowest(&k));
        let steep = GROUND_SLOPE.to_radians().tan();
        for (before, r) in plain.iter().zip(&rails) {
            assert_eq!(before.label, r.label);
            // The spirals' inner rails run on to a hop over the road in `spiral_rails`.
            if before.points == r.points || r.kind == Kind::SpiralInner {
                continue;
            }
            assert!(r.has_pipe() && !matches!(r.kind, Kind::Strip | Kind::SpiralOuter), "{} got a run", r.label);
            let (n, start) = (before.points.len(), r.points.iter().position(|p| *p == before.points[0]).unwrap());
            assert_eq!(r.points[start..start + n], before.points[..], "{}: the rail itself moved", r.label);
            let lift = r.ride_lift() / SCALE;
            let runs = [(before.points[n - 1], r.points[..=start].iter().rev().copied().collect::<Vec<_>>()), (before.points[0], r.points[start + n - 1..].to_vec())];
            for (far, run) in runs.into_iter().filter(|(_, run)| run.len() > 1) {
                assert!(run[0][1] <= far[1] + 1.0 / SCALE, "{}: a run from its top end", r.label);
                let end = run[run.len() - 1];
                let mut floor = ground.floor_below(run[0], run[0][1] + lift).unwrap();
                for s in samples(&run, 0.25 / SCALE) {
                    let f = ground.floor_near(s, floor, GROUND_FLOOR_STEP / SCALE).unwrap_or_else(|| panic!("{}: no floor under the run at {s:.0?}", r.label));
                    assert!((f - floor).abs() * SCALE <= 0.2,"{}: a {:.2} m step in the floor under the run", r.label, (f - floor) * SCALE);
                    floor = f;
                }
                let under = (floor - end[1] - lift) * SCALE;
                assert!((under - GROUND_DEPTH).abs() < 1e-6, "{}: the ride ends {under:.3} m under the floor", r.label);
                for w in run.windows(2) {
                    let g = (w[0][1] - w[1][1]) / plan_dist(w[0], w[1]);
                    assert!(g > 0.0 && g <= steep + 1e-9, "{}: a run step at {:.1} degrees", r.label, g.atan().to_degrees());
                }
                // The written path, the road top and the pipe reach the end, and Lakitu stays away.
                let ride = add(place.world(end), [0.0, r.ride_lift(), 0.0]);
                let graph = graph_rails(std::slice::from_ref(r), &place);
                let written = graph.iter().flat_map(|g| g.array("Points")).map(|p| p.vec3("Translation", [0.0; 3]).map(f64::from)).map(|p| dist(p, ride)).fold(f64::MAX, f64::min);
                assert!(written < 0.2, "{}: the written path ends {written:.2} m from the run's end", r.label);
                let top = collision_tops(std::slice::from_ref(r), &place).iter().flat_map(|t| t.v).map(|p| dist(p, ride)).fold(f64::MAX, f64::min);
                assert!(top < PIPE_RADIUS + 0.2, "{}: the road top ends {top:.2} m from the run's end", r.label);
                let centre = add(place.world(end), [0.0, r.pipe_center_lift(), 0.0]);
                let pipe = pipe_part(std::slice::from_ref(r), &place, [0.0; 3]).positions.iter().map(|&p| dist(p, centre)).fold(f64::MAX, f64::min);
                assert!(pipe < PIPE_RADIUS + 0.2, "{}: the pipe ends {pipe:.2} m from the run's end", r.label);
                assert!(clear.contains([end[0], floor, end[2]]), "{}: Lakitu waits at the run's end", r.label);
                println!("{}: {:.1} m run from {:.2} m over the floor", r.label, length(&run) * SCALE, (run[0][1] + lift - ground.floor_below(run[0], run[0][1] + lift).unwrap()) * SCALE);
            }
        }
    }

    /// Every curb rail runs along the middle of a brick curb's flat top, within a few
    /// centimetres, and leaves the top only to ramp up to a railing near an end.
    #[test]
    fn curb_rails_run_along_the_middle_of_each_curb_top() {
        let Some(c) = course() else { return };
        let rails = all(&c.model, &c.tris, &c.kmp, None, true, true);
        let curbs: Vec<&Rail> = rails.iter().filter(|r| r.kind == Kind::Curb).collect();
        assert!(curbs.len() >= 2, "{} curb rails", curbs.len());
        let tops: Vec<&Tri> = c.tris.iter().filter(|t| t.material == CURB && t.normal()[1] > 0.99).collect();
        // The longest ramp: up to a railing `GROUND_GAP`'s top above the curb.
        let ramp = 1.5 * GROUND_GAP.1 / GROUND_SLOPE.to_radians().tan() / SCALE;
        let mut checked = 0;
        let mut worst: f64 = 0.0;
        for r in &curbs {
            assert!(!r.has_pipe() && r.ride_lift() == 0.0, "{} draws a pipe", r.label);
            let p = &r.points;
            // Corners, and ends, where another curb may meet this one across it.
            let corners: Vec<V3> = p.windows(3).filter(|w| dot(unit(plan(sub(w[1], w[0]))), unit(plan(sub(w[2], w[1])))) < 5f64.to_radians().cos()).map(|w| w[1]).chain([p[0], p[p.len() - 1]]).collect();
            let total = length(p);
            let mut along = 0.0;
            for w in p.windows(2) {
                let d = unit(plan(sub(w[1], w[0])));
                let across = [-d[2], 0.0, d[0]];
                let n = (plan_dist(w[0], w[1]) * SCALE).ceil().max(1.0) as usize;
                for i in 0..n {
                    let s = add(w[0], mul(sub(w[1], w[0]), i as f64 / n as f64));
                    let at = along + dist(w[0], s);
                    // Past a ramp's foot, the rail rises off the curb and runs on up a railing.
                    let off = r.riser.iter().any(|q| dot(plan(sub(s, q[0])), plan(sub(q[q.len() - 1], q[0]))) > 0.0);
                    if off || corners.iter().any(|q| plan_dist(*q, s) * SCALE < 2.0) {
                        continue;
                    }
                    let near: Vec<&&Tri> = tops.iter().filter(|t| plan_tri_seg(&t.v, s, s) * SCALE < 4.0).collect();
                    let y = near.iter().filter_map(|t| t.height_at(s[0], s[2])).filter(|y| *y <= s[1] + 0.01 / SCALE).max_by(f64::total_cmp);
                    let y = y.unwrap_or_else(|| panic!("{}: no curb top under {s:.0?}", r.label));
                    // How far the top reaches from `s` each way across the rail, in 1 cm steps.
                    let reach = |side: f64| {
                        (1..=300).find(|k| {
                            let q = add(s, mul(across, side * *k as f64 * 0.01 / SCALE));
                            !near.iter().any(|t| t.height_at(q[0], q[2]).is_some_and(|h| (h - y).abs() * SCALE < 0.01))
                        }).unwrap_or(300) as f64 * 0.01
                    };
                    let (left, right) = (reach(1.0), reach(-1.0));
                    assert!((left - right).abs() / 2.0 <= 0.05, "{}: {:.2} m off the middle of the curb top at {s:.0?}, {left:.2} m of it on one side and {right:.2} m on the other", r.label, (left - right).abs() / 2.0);
                    worst = worst.max((left - right).abs() / 2.0);
                    let over = (s[1] - y) * SCALE;
                    if at.min(total - at) > ramp {
                        assert!(over.abs() <= 0.01, "{}: rides {over:.2} m over the curb at {s:.0?}", r.label);
                    }
                    checked += 1;
                }
                along += dist(w[0], w[1]);
            }
        }
        println!("{} curb rails, at most {:.2} m off the middle over {checked} points", curbs.len(), worst);
        assert!(checked > 500, "{checked} points checked");
    }

    /// A curb rail that runs on under a railing rises off the curb top to the railing's low end,
    /// meets the railing's grade there and carries on up it as one rail, no steeper than
    /// `GROUND_SLOPE`, so the ride has no gap, step or end at the join.
    #[test]
    fn a_curb_rail_rises_onto_a_railing_as_one_rail() {
        let m = 1.0 / SCALE;
        let railing = Rail { kind: Kind::Handrail, label: "railing".into(), points: vec![[0.6 * m, 4.0 * m, 0.0], [0.6 * m, 7.0 * m, -26.0 * m]], curved: false, riser: vec![] };
        let mut points = vec![[0.0, m, 200.0 * m], [0.0, m, 0.5 * m]];
        let riser = curb_lead(&mut points, &[&railing]).unwrap();
        assert_eq!(riser[0][1], m, "the riser starts on the curb top");
        let mut rails = vec![railing.clone(), Rail { kind: Kind::Curb, label: "curb".into(), points, curved: false, riser: vec![riser] }];
        join_railings(&mut rails);
        assert_eq!(rails.len(), 1, "the curb rail and the railing are one rail");
        let p = &rails[0].points;
        assert_eq!(p[p.len() - 1], railing.points[1]);
        let grade = |a: V3, b: V3| ((b[1] - a[1]) / plan_dist(a, b)).atan().to_degrees();
        assert!(p.windows(2).all(|w| grade(w[0], w[1]).abs() <= GROUND_SLOPE + 1e-9), "a step past {GROUND_SLOPE} degrees");
        let j = p.iter().position(|q| *q == railing.points[0]).unwrap();
        let bend = grade(p[j - 1], p[j]) - grade(p[j], p[j + 1]);
        assert!(bend.abs() < 1.0, "the ride bends {bend:.1} degrees at the join");
    }
    #[test]
    fn a_loop_is_written_smooth_through_its_seam() {
        let place = Place { origin: [10.0; 3], at: [60.0, 1500.0, -1026.0], yaw: 0.7 };
        let r = 14.0 / SCALE;
        let mut points: Vec<V3> = (0..64).map(|i| {
            let a = std::f64::consts::TAU * i as f64 / 64.0;
            [r * a.cos(), 300.0, r * a.sin()]
        }).collect();
        points.push(points[0]);
        let rail = Rail { kind: Kind::Fountain, label: "loop".into(), points, curved: true, riser: vec![] };
        let graph = graph_rails(std::slice::from_ref(&rail), &place);
        assert_eq!(graph.len(), 1);
        assert_eq!(graph[0].get("IsClosed"), Some(&Byml::Bool(false)));
        let pts = graph[0].array("Points");
        let (first, last) = (&pts[0], &pts[pts.len() - 1]);
        for key in ["Translation", "Rotate", "Control0", "Control1"] {
            let (a, b) = (first.vec3(key, [0.0; 3]), last.vec3(key, [0.0; 3]));
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 1e-3), "{key}: {a:?} at the start, {b:?} at the end");
        }
        // The written curve stays on the ring at the ride height, through the seam too.
        let centre = place.world([0.0, 300.0, 0.0]);
        for w in pts.windows(2) {
            for t in 0..=10 {
                let q = rail_point(&w[0], &w[1], t as f64 / 10.0);
                let off = (plan_dist(q, centre) - 14.0).abs();
                assert!(off < 0.02, "the ride strays {off:.3} m off the ring at {q:.2?}");
                assert!((q[1] - centre[1] - PIPE_RADIUS).abs() < 1e-3);
            }
        }
    }

    /// The top of the course model over `p` within 1 m of its height.
    fn model_top(c: &Course, p: V3) -> Option<f64> {
        let near = tops_near(&c.tris, p, 30.0 / SCALE, p[1] - 20.0 / SCALE, p[1] + 20.0 / SCALE);
        faces_over(&near, p[0], p[2]).filter(|y| (y - p[1]).abs() * SCALE < 1.0).min_by(|a, b| (a - p[1]).abs().total_cmp(&(b - p[1]).abs()))
    }

    #[test]
    fn each_fountain_gets_one_closed_rail_on_its_rim() {
        let Some(c) = course() else { return };
        let model = c.dir.join("course_model.brres");
        let rails = course_rails(&model, &c.kmp, true, true).unwrap();
        let loops: Vec<&Rail> = rails.iter().filter(|r| r.is_loop()).collect();
        let centres = fountains(&c.kmp);
        assert_eq!(centres.len(), 2);
        assert_eq!(loops.len(), centres.len(), "one loop per fountain");
        for (r, centre) in loops.iter().zip(&centres) {
            let (first, last) = (r.points[0], r.points[r.points.len() - 1]);
            assert_eq!(first, last, "{}: the loop closes", r.label);
            assert!(r.has_pipe() && r.curved);
            let crest = r.points.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
            let radii: Vec<f64> = r.points.iter().map(|p| plan_dist(*p, *centre) * SCALE).collect();
            println!("{}: {} points, {:.1} m round, radius {:.2}..{:.2} m, rim {:.2} m below the centre", r.label, r.points.len(), length(&r.points) * SCALE,
                radii.iter().cloned().fold(f64::MAX, f64::min), radii.iter().cloned().fold(0.0, f64::max), (centre[1] - crest) * SCALE);
            for (p, radius) in r.points.iter().zip(&radii) {
                assert!((RIM_REACH.0..=RIM_REACH.1).contains(radius));
                let top = model_top(&c, *p).unwrap_or_else(|| panic!("{}: nothing under {p:.0?}", r.label));
                assert!((p[1] - top).abs() * SCALE < 0.03, "{}: {:.3} m off the rim at {p:.0?}", r.label, (p[1] - top) * SCALE);
                // The flat top falls about 0.2 m across; the slopes either side fall far more.
                assert!((crest - p[1]) * SCALE <= 0.3, "{}: {p:.0?} is off the rim's flat top", r.label);
            }
        }
        // The path the race file gets rides the pipe's top all the way round.
        let place = place(&c);
        let (_, graph, _) = race_rails(&model, &c.dir.join("course.kmp"), place.at, place.yaw, true, true).unwrap();
        for centre in &centres {
            let ring = graph.iter().find(|g| {
                let pts = g.array("Points");
                let (a, b) = (pts[0].vec3("Translation", [0.0; 3]), pts[pts.len() - 1].vec3("Translation", [0.0; 3]));
                pts.len() > 2 && a == b && plan_dist(place.wii(a.map(f64::from)), *centre) * SCALE < RIM_REACH.1
            }).expect("the loop's RailSlidePath");
            for w in ring.array("Points").windows(2) {
                for t in 0..10 {
                    let q = place.wii(rail_point(&w[0], &w[1], t as f64 / 10.0));
                    let top = model_top(&c, sub(q, [0.0, PIPE_RADIUS / SCALE, 0.0])).unwrap();
                    let lift = (q[1] - top) * SCALE;
                    assert!((lift - PIPE_RADIUS).abs() < 0.05, "the ride is {lift:.3} m over the rim at {q:.0?}");
                }
            }
        }
    }

    #[test]
    fn fountain_loops_go_the_way_the_route_passes() {
        let Some(c) = course() else { return };
        let route = route_points(&c.kmp);
        let loops = fountain_loops(&c.tris, &c.kmp);
        assert_eq!(loops.len(), 2);
        for ((rail, _), centre) in loops.iter().zip(fountains(&c.kmp)) {
            let rim_r = rail.points.iter().map(|p| plan_dist(*p, centre)).fold(0.0, f64::max);
            let route_way = route_sweep(&route, centre, rail.points[0][1], rim_r + LOOP_AIM / SCALE);
            let loop_way: f64 = rail.points.windows(2).map(|w| {
                let (a, b) = (sub(w[0], centre), sub(w[1], centre));
                a[0] * b[2] - a[2] * b[0]
            }).sum();
            println!("{}: the route sweeps {:.0} m^2 round it, the loop {:.0} m^2", rail.label, route_way * SCALE * SCALE, loop_way * SCALE * SCALE);
            assert!(route_way != 0.0 && route_way.signum() == loop_way.signum(), "{} goes against the route", rail.label);
        }
    }

    #[test]
    fn fountain_wrenches_point_where_the_route_goes_next() {
        let Some(c) = course() else { return };
        let route = route_points(&c.kmp);
        for ((rail, w), centre) in fountain_loops(&c.tris, &c.kmp).iter().zip(fountains(&c.kmp)) {
            let n = rail.points.len();
            let seam = add(rail.points[0], [0.0, rail.ride_lift() / SCALE, 0.0]);
            assert!(dist(w.at, seam) * SCALE < 0.01, "{} stands off the loop's seam", w.label);
            let rim_r = rail.points.iter().map(|p| plan_dist(*p, centre)).fold(0.0, f64::max);
            let next = route_after(&route, centre, rail.points[0][1], rim_r).unwrap();
            let exit = unit([next[0] - w.at[0], 0.0, next[2] - w.at[2]]);
            // The loop's way round at the seam, over `LOOP_TANGENT` either side.
            let span = ((LOOP_TANGENT / SCALE) / (length(&rail.points) / (n - 1) as f64)).round() as usize;
            let way = unit([rail.points[span][0] - rail.points[n - 1 - span][0], 0.0, rail.points[span][2] - rail.points[n - 1 - span][2]]);
            let (aim, along) = (dot(w.dir, exit).clamp(-1.0, 1.0).acos().to_degrees(), dot(w.dir, way).clamp(-1.0, 1.0).acos().to_degrees());
            println!("{}: aims {aim:.1} deg off the route's way on, {along:.1} deg off the loop", w.label);
            assert!(aim < 3.0 && along < 3.0, "{}: {aim:.1} deg off the route, {along:.1} deg off the loop", w.label);
        }
    }

    /// `v` turned by Euler angles `r` the way the race file reads them (`Rz * Ry * Rx`).
    fn euler_turn(r: [f32; 3], v: V3) -> V3 {
        let ((sx, cx), (sy, cy), (sz, cz)) = ((r[0] as f64).sin_cos(), (r[1] as f64).sin_cos(), (r[2] as f64).sin_cos());
        let x = [v[0], cx * v[1] - sx * v[2], sx * v[1] + cx * v[2]];
        let y = [cy * x[0] + sy * x[2], x[1], -sy * x[0] + cy * x[2]];
        [cz * y[0] - sz * y[1], sz * y[0] + cz * y[1], y[2]]
    }

    /// The wrench rule for the whole course. Every dead end of every rail gets a wrench, unless
    /// it hands off: to the road (track straight on, or the rail ends in the floor), to another
    /// rail whose end lies within 2 m, or to Lakitu, where no heading at any spot `end_wrench`
    /// tries lands a throw on track (checked heading by heading, all the way round). Every
    /// wrench stands like a "Y", as Liam drew it: the model's hub-to-jaw axis (+Z) within 2
    /// degrees of straight up with the jaw on top, its flat face (+Y) level and towards the throw.
    #[test]
    fn every_dead_rail_end_has_an_upright_wrench() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let route = route_points(&c.kmp);
        let ground = ground.with_stage(&c.tris);
        let off = off_track(&c.kmp, &k);
        let checks = end_checks(&rails, &ground, &route, &off);
        let wrenches = course_wrenches(&c.dir.join("course_model.brres"), &c.kmp, &rails).unwrap();
        assert!(wrenches.len() <= crate::WRENCH_DRAWS, "{} wrenches, past the {} cap", wrenches.len(), crate::WRENCH_DRAWS);
        let place = place(&c);
        for w in &wrenches {
            let (_, _, _, rot) = wrench_pose(w, &place);
            let (jaw, face) = (euler_turn(rot, [0.0, 0.0, 1.0]), euler_turn(rot, [0.0, 1.0, 0.0]));
            let tilt = jaw[1].clamp(-1.0, 1.0).acos().to_degrees();
            let plan = unit(sub(place.world(add(w.at, w.dir)), place.world(w.at)));
            assert!(tilt < 2.0, "{}: jaw {tilt:.1} deg off straight up", w.label);
            assert!(face[1].abs() < 0.03 && dot(face, plan) > 0.999, "{}: face {face:?} not level towards the throw {plan:?}", w.label);
        }
        let ends: Vec<(&str, V3)> = rails.iter().filter(|r| !r.is_loop() && r.points.len() >= 2).flat_map(|r| [(r.label.as_str(), r.points[0]), (r.label.as_str(), r.points[r.points.len() - 1])]).collect();
        let mut iter = checks.iter();
        let mut lakitu = vec![];
        for r in rails.iter().filter(|r| !r.is_loop() && r.points.len() >= 2) {
            let lift = r.ride_lift() / SCALE;
            let back: Vec<V3> = r.points.iter().rev().copied().collect();
            for pts in [&back, &r.points] {
                let e = iter.next().unwrap();
                let end = pts[pts.len() - 1];
                let handoff = ends.iter().any(|(l, p)| *l != r.label && dist(*p, end) * SCALE <= 2.0);
                if e.wrench.is_some() || handoff || matches!(e.why.as_str(), "closed ring, no end" | "ends in the floor" | "track straight on") {
                    continue;
                }
                let max_back = (length(pts) * SCALE * 0.5).min(END_BACK_MAX).max(END_BACK);
                let mut back_m = END_BACK;
                while back_m <= max_back + 1e-6 {
                    let (p, d) = back_from_end(pts, back_m / SCALE);
                    let at = add(p, mul(up_of(d), lift));
                    for deg in (0..360).step_by(5) {
                        let a = (deg as f64).to_radians();
                        let v = [a.sin(), 0.0, a.cos()];
                        assert!(!throw_lands(&ground, &off, at, v), "{}: a throw {back_m} m back, heading {deg} deg, lands on track but the end has no wrench: {}", e.label, e.why);
                    }
                    back_m += 1.0;
                }
                lakitu.push(e.label.clone());
            }
        }
        println!("{} upright wrenches; dead ends left to Lakitu, with no throw onto track: {lakitu:?}", wrenches.len());
    }

    #[test]
    fn wrench_rails_copy_the_shipped_ones() {
        let place = Place { origin: [10.0; 3], at: [60.0, 1500.0, -1026.0], yaw: 0.7 };
        let w = Wrench { label: "w".into(), at: [100.0, 200.0, 300.0], dir: unit([1.0, 0.0, 1.0]) };
        let rails = wrench_rails(std::slice::from_ref(&w), &place, 40);
        let pts = rails[0].array("Points");
        assert_eq!(pts.len(), 2);
        let (a, b) = (pts[0].vec3("Translation", [0.0; 3]).map(f64::from), pts[1].vec3("Translation", [0.0; 3]).map(f64::from));
        assert!((dist(a, b) - WRENCH_RAIL.0).abs() < 1e-3);
        assert!(((b[1] - a[1]) / WRENCH_RAIL.0 - WRENCH_RAIL.1.to_radians().sin()).abs() < 1e-3);
        assert!(dist(a, place.world(w.at)) < 1e-3);
        let (_, rot, actor, _) = wrench_pose(&w, &place);
        assert_eq!(pts[0].vec3("Rotate", [0.0; 3]), rot);
        let d = unit(sub(b, a));
        let o = sub(actor, a);
        assert!((dot(o, d) - WRENCH_ACTOR.0).abs() < 1e-3 && (dot(o, up_of(d)) + WRENCH_ACTOR.1).abs() < 1e-3);
        assert_eq!(rails[0].u64_of("Hash"), Some(rail_hash(40)));
    }

    #[test]
    fn rail_ends_get_wrenches_by_the_rule() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let route = route_points(&c.kmp);
        let ground = ground.with_stage(&c.tris);
        let checks = end_checks(&rails, &ground, &route, &off_track(&c.kmp, &k));
        for e in &checks {
            println!("END {:34} {} {}", e.label, if e.wrench.is_some() { "WRENCH" } else { "-     " }, e.why);
        }
        // Liam's spots: the foot of the mall spiral's inner rail, by the arch, and the end of the
        // outdoor spiral's edge rail past the halfpipe both throw karts back onto the route.
        for label in ["spiral 0 SpiralInner end", "spiral 1 SpiralOuter end"] {
            let end = checks.iter().find(|e| e.label == label).unwrap();
            let w = end.wrench.as_ref().unwrap_or_else(|| panic!("no wrench at {label}: {}", end.why));
            let near = route.iter().min_by(|a, b| plan_dist(**a, w.at).total_cmp(&plan_dist(**b, w.at))).unwrap();
            assert!(dot(w.dir, unit([near[0] - w.at[0], 0.0, near[2] - w.at[2]])) > 0.0, "{label}: the wrench throws away from the route");
        }
    }

    /// Liam's spot: under the COCONUT GARDEN arch at the mall spiral's foot, no rail slopes down
    /// into the floor. The spiral has no rail along its outer wall, and its inner rail ends where
    /// the wall's top turns up again, hanging over the road with a wrench at its end.
    #[test]
    fn no_rail_dives_into_the_floor_under_the_arch() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let s = &spirals(&c.tris, &c.kmp)[0];
        assert!(s.leaves_at_foot(), "the race drives down the mall spiral");
        assert!(rails.iter().all(|r| r.label != "spiral 0 SpiralOuter"), "the mall spiral's outer wall has a rail");
        let inner = rails.iter().find(|r| r.label == "spiral 0 SpiralInner").unwrap();
        assert!(inner.points.ends_with(&s.inner[TURN_BACK - 1..]), "the inner rail runs on past the wall's foot");
        let foot = s.inner[s.inner.len() - 1];
        for r in rails.iter().filter(|r| r.has_pipe()) {
            for p in samples(&r.points, 0.5 / SCALE).into_iter().filter(|p| plan_dist(*p, foot) * SCALE < 30.0) {
                let ride = p[1] + r.ride_lift() / SCALE;
                let over = ground.floor_below(p, ride + GROUND_FLOOR_STEP / SCALE).map(|f| (ride - f) * SCALE);
                assert!(over.is_none_or(|o| o > HOP_REACH), "{} rides {over:.2?} m over the floor at {p:.0?} by the arch", r.label);
            }
        }
        let checks = end_checks(std::slice::from_ref(inner), &ground.with_stage(&c.tris), &route_points(&c.kmp), &off_track(&c.kmp, &k));
        let end = checks.iter().find(|e| e.label == "spiral 0 SpiralInner end").unwrap();
        assert!(end.wrench.is_some(), "no wrench at the mall spiral's foot: {}", end.why);
    }

    /// How high over the floor, in metres, the ride path of `points` (ridden `lift` above them) is
    /// at each point.
    fn rides_over(ground: &Ground, points: &[V3], lift: f64) -> Vec<f64> {
        points.iter().map(|p| (p[1] + lift - ground.floor_below(*p, p[1] + lift + GROUND_FLOOR_STEP / SCALE).unwrap()) * SCALE).collect()
    }

    /// No face of the course but the flower cutouts (which `model` drops along spiral rails) and
    /// the wall the rail rides along `wall` comes within `PIPE_RADIUS` of the pipe along `points`.
    fn assert_pipe_clear(c: &Course, label: &str, points: &[V3], wall: &[V3]) {
        let faces = pipe_faces(&c.tris, points[0], (length(points) * SCALE + 10.0) / SCALE, wall);
        let points = samples(points, 0.5 / SCALE);
        for (k, &p) in points.iter().enumerate() {
            let (a, b) = (points[k.saturating_sub(1)], points[(k + 1).min(points.len() - 1)]);
            let gap = pipe_gap(faces.iter().copied(), p, (a[1] - b[1]).abs() / plan_dist(a, b).max(1e-9)) * SCALE;
            assert!(gap >= PIPE_RADIUS, "{label}: a face {gap:.2} m away reaches into the pipe at {p:.0?}");
        }
    }

    /// Liam's snake: the race climbs the outdoor spiral, and its inner rail is one pipe from the
    /// wall's top down round the planter at its foot, between the planter and the striped pillars,
    /// to a hop over the road, no steeper than `GROUND_SLOPE` past the wall and never into the road.
    #[test]
    fn the_climbed_spiral_rail_snakes_round_the_planter_to_the_road() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let s = &spirals(&c.tris, &c.kmp)[1];
        assert!(!s.leaves_at_foot(), "the race climbs the outdoor spiral");
        let inner: Vec<&Rail> = rails.iter().filter(|r| r.label == "spiral 1 SpiralInner").collect();
        assert_eq!(inner.len(), 1, "the snake isn't one rail with the wall's top");
        let inner = inner[0];
        let kept = inner.points.iter().zip(&s.inner).take_while(|(a, b)| a == b).count();
        assert!(kept > 1 && kept < s.inner.len(), "the rail keeps {kept} of the wall's {} points before it turns", s.inner.len());
        let snake = &inner.points[kept..];
        let over = rides_over(&ground, snake, inner.ride_lift() / SCALE);
        let end = over[over.len() - 1];
        println!("the snake is {:.1} m long and ends {end:.2} m over the road", length(snake) * SCALE);
        assert!(end > 0.0 && end <= FOOT_HOP + 1e-9, "the snake ends {end:.2} m over the road");
        assert!(over.iter().all(|&o| o > 0.0), "the snake dips into the road");
        let steep = GROUND_SLOPE.to_radians().tan();
        for w in snake.windows(2) {
            assert!(w[0][1] - w[1][1] <= plan_dist(w[0], w[1]) * steep + 1e-6, "the snake is steeper than {GROUND_SLOPE} degrees at {:.0?}", w[1]);
        }
        let rim = planter_rim(&c.tris, s).expect("the outdoor spiral's planter");
        let ring = &rim[..rim.len() - 1];
        let centre = mul(ring.iter().fold([0.0; 3], |a, p| add(a, *p)), 1.0 / ring.len() as f64);
        let angle = |p: V3| (p[2] - centre[2]).atan2(p[0] - centre[0]).to_degrees();
        let sweep = (angle(snake[snake.len() - 1]) - angle(snake[0])).abs();
        assert!(sweep >= 20.0, "the snake turns only {sweep:.0} degrees round the planter");
        let poles: Vec<&Tri> = c.tris.iter().filter(|t| t.material == "pole_m").collect();
        let by_poles = samples(snake, 0.5 / SCALE).iter().map(|p| poles.iter().map(|t| plan_gap(*p, &t.v)).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min) * SCALE;
        assert!(by_poles < 3.0, "the snake passes {by_poles:.1} m from the striped pillars");
        assert_pipe_clear(&c, &inner.label, &inner.points[kept - 1..], &s.inner);
    }

    /// The race drives down the mall spiral, so its inner rail starts on its own over the floor at
    /// the top, a hop up from it, and turns onto the wall's top, clear of the building the wall
    /// meets there.
    #[test]
    fn the_mall_spiral_rail_starts_a_hop_over_the_floor() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let s = &spirals(&c.tris, &c.kmp)[0];
        let inner = rails.iter().find(|r| r.label == "spiral 0 SpiralInner").unwrap();
        let kept = inner.points.iter().rev().zip(s.inner.iter().rev()).take_while(|(a, b)| a == b).count();
        assert!(kept + TURN_BACK > s.inner.len() && inner.points.len() > kept, "no run before the wall's top");
        let head = &inner.points[..inner.points.len() - kept + 1];
        let over = rides_over(&ground, head, inner.ride_lift() / SCALE);
        println!("the run is {:.1} m long and starts {:.2} m over the floor", length(head) * SCALE, over[0]);
        assert!(over[0] > 0.0 && over[0] <= FOOT_HOP + 1e-9, "the rail starts {:.2} m over the floor", over[0]);
        assert!(over.iter().all(|&o| o > 0.0), "the run dips into the floor");
        assert_pipe_clear(&c, &inner.label, head, &s.inner);
    }

    /// Over each halfpipe hang an item box, then a line of coins, by turns, from the first in race
    /// order, in the arc a kart flies off the lip: `PICKUP_ARC` over the halfpipe's top and
    /// `PICKUP_IN` in from it, above a point on the halfpipe.
    #[test]
    fn halfpipe_pickups_alternate_along_the_jump_arc() {
        let Some(c) = course() else { return };
        for (i, s) in spirals(&c.tris, &c.kmp).iter().enumerate() {
            let picks = s.pickups();
            assert!(picks.len() >= 4, "spiral {i} has {} pickups", picks.len());
            let r = |q: V3| (q[0] - s.axis[0]).hypot(q[2] - s.axis[1]);
            for (n, (kind, at)) in picks.iter().enumerate() {
                assert_eq!(*kind, if n % 2 == 0 { Pickup::ItemBox } else { Pickup::Coins }, "spiral {i} pickup {n}");
                assert_eq!(at.len(), if *kind == Pickup::Coins { COINS } else { 1 });
                for &p in at {
                    let lip = s.lip_at(p).unwrap_or_else(|| panic!("spiral {i} pickup {n} past the halfpipe's ends"));
                    let (up, inward) = ((p[1] - lip[1]) * SCALE, (r(lip) - r(p)) * SCALE);
                    assert!((up - PICKUP_ARC).abs() < 0.3, "spiral {i} pickup {n} hangs {up:.2} m over the lip");
                    assert!((inward - PICKUP_IN).abs() < 0.3, "spiral {i} pickup {n} hangs {inward:.2} m in from the lip");
                    assert!(s.on_halfpipe(sub(p, [0.0, PICKUP_ARC / SCALE, 0.0])), "spiral {i} pickup {n} hangs over no halfpipe");
                }
            }
            // Race order: the first pickup is nearest the end of the spiral the race enters by.
            let entry = s.route[0];
            let d = |n: usize| plan_dist(picks[n].1[0], entry);
            assert!(d(0) < d(picks.len() - 1), "spiral {i}'s pickups run against the race");
        }
    }

    /// Liam's spot: the end of the railing along the upper boardwalk's edge, where it runs into a
    /// brick pillar at the top of the first escalators, throws karts back over the road toward
    /// the chevrons.
    #[test]
    fn the_boardwalk_railing_throws_karts_off_before_the_pillar() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let checks = end_checks(&rails, &ground.with_stage(&c.tris), &route_points(&c.kmp), &off_track(&c.kmp, &k));
        let end = checks.iter().find(|e| e.label == "railing 8 end").unwrap();
        let w = end.wrench.as_ref().unwrap_or_else(|| panic!("no wrench before the boardwalk pillar: {}", end.why));
        assert!(end.why.starts_with("wall ahead"), "{}", end.why);
        let barriers = crate::chevron::beside(&c.dir.join("course.kcl")).unwrap();
        let b = barriers.iter().map(|b| b.base).min_by(|a, b| plan_dist(*a, w.at).total_cmp(&plan_dist(*b, w.at))).unwrap();
        assert!(plan_dist(b, w.at) * SCALE < 30.0 && dot(w.dir, unit([b[0] - w.at[0], 0.0, b[2] - w.at[2]])) > 0.0, "the wrench throws away from the chevrons");
    }

    /// No rail runs along a railing, where karts grind the railing. The red rims of the planter
    /// boxes under the boardwalk fences, two of the grassy ledges, are the ones that did.
    #[test]
    fn no_rail_runs_along_a_railing() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let railings = handrails(&c.tris);
        let beside: Vec<String> = ledges(&c.tris, &c.kmp).into_iter().filter(|r| along_railing(r, &railings)).map(|r| r.label).collect();
        assert_eq!(beside, ["grassy ledge 0", "grassy ledge 1"]);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&Ground::new(&k)), true, true);
        assert!(rails.iter().all(|r| r.kind == Kind::Handrail || !along_railing(r, &railings)));
        assert!(!rails.iter().any(|r| beside.contains(&r.label)));
    }

    #[test]
    fn every_wrench_throw_lands_on_track() {
        use crate::{convert, kcl, offtrack};
        let Some(c) = course() else { return };
        let k = kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let wrenches = course_wrenches(&c.dir.join("course_model.brres"), &c.kmp, &rails).unwrap();
        assert!(wrenches.len() >= 3, "two fountain wrenches and the spiral top's");
        assert!(wrenches.len() <= crate::WRENCH_DRAWS, "{} wrenches, past the {} the actor info draws", wrenches.len(), crate::WRENCH_DRAWS);
        let ground = ground.with_stage(&c.tris);
        // Lakitu's pickup ground as the `collision` step writes it, as in `lakitu_never_waits_near_a_rail`.
        let clear = Clearance::new(&rails, lowest(&k));
        let track = offtrack::Track::new(&c.kmp, &k).with_clearance(Some(clear.clone()));
        let palms: Vec<V3> = c.kmp.rows("GOBJ").iter().filter(|r| r["id"][0] as u16 == convert::PALM_GOBJ).map(|r| kmp::vec3(r, "pos")).collect();
        let rescue = convert::rescue_floors(&k, &palms, track.route());
        let mut pickup: Vec<[V3; 3]> = rescue.iter().flat_map(|&i| clear.split(k[i].v)).filter(|(_, inside)| !inside).map(|(v, _)| v).collect();
        let solid = |t: &kcl::Triangle| convert::facing_up(&t.v) > 0.7 && matches!(kcl::classify(t.flag), Some(kcl::Surface::Road | kcl::Surface::OffRoad | kcl::Surface::Boost));
        let mut cache = HashMap::new();
        for (_, t) in k.iter().enumerate().filter(|(i, t)| !rescue.contains(i) && solid(t)) {
            pickup.extend(track.split(t.v, &mut cache).into_iter().filter(|(_, off)| *off).map(|(v, _)| v));
        }
        let off = off_track(&c.kmp, &k);
        let water: Vec<[V3; 3]> = k.iter().filter(|t| t.flag == 0x0042 && fountains(&c.kmp).iter().any(|f| t.v.iter().all(|v| plan_dist(*v, *f) * SCALE < 15.0))).map(|t| t.v).collect();
        let over = |faces: &[[V3; 3]], p: V3, y: f64| faces.iter().any(|v| {
            let t = Tri { v: *v, material: String::new(), texel: [[0.0; 2]; 3] };
            let hit = faces_over(&[&t], p[0], p[2]).any(|h| (h - y).abs() * SCALE < 0.5);
            hit
        });
        for w in &wrenches {
            let mut prev = add(w.at, mul(w.dir, END_CLEAR / SCALE));
            let mut landed = 0;
            for s in THROW_LANDING.0..=THROW_LANDING.1 {
                let p = add(w.at, mul(w.dir, s as f64 / SCALE));
                assert!(!ground.blocked(prev, p, w.at[1] - 0.5 / SCALE, w.at[1] + 2.0 / SCALE), "{}: a wall stands {s} m out", w.label);
                prev = p;
                let Some(y) = ground.floor_below(p, w.at[1]) else { panic!("{}: no floor {s} m out at {p:.0?}", w.label) };
                assert!(!over(&pickup, p, y), "{}: Lakitu ground {s} m out at {p:.0?}", w.label);
                assert!(!over(&water, p, y), "{}: fountain water {s} m out at {p:.0?}", w.label);
                assert!(!off([p[0], y, p[2]]), "{}: off the track {s} m out at {p:.0?}", w.label);
                landed += 1;
            }
            println!("{}: {landed} landing spots from 4 to 20 m out, all track", w.label);
        }
    }

    /// Liam's fountain rims: each rim rail's pipe sits half-sunk in the rim's top, its top
    /// `PIPE_RADIUS` over the rim within 3 cm all the way round, with the ride along it.
    #[test]
    fn rim_pipes_sit_half_sunk_in_the_rim() {
        let Some(c) = course() else { return };
        let place = place(&c);
        let rims: Vec<Rail> = course_rails(&c.dir.join("course_model.brres"), &c.kmp, true, true).unwrap().into_iter().filter(|r| matches!(r.kind, Kind::Fountain | Kind::Planter)).collect();
        assert_eq!(rims.len(), 3, "two fountain loops and the planter rim");
        for r in &rims {
            assert!((r.ride_lift() - PIPE_RADIUS).abs() < 1e-9, "{} rides {:.2} m over its rim", r.label, r.ride_lift());
            let part = pipe_part(std::slice::from_ref(r), &place, [0.0; 3]);
            let tops: Vec<V3> = part.positions.iter().zip(&part.normals).filter(|(_, n)| n[1] > 0.999).map(|(p, _)| *p).collect();
            assert!(tops.len() > 50, "{}: {} pipe tops", r.label, tops.len());
            let mut worst: f64 = 0.0;
            for t in &tops {
                let q = place.wii(*t);
                let rim = model_top(&c, sub(q, [0.0, PIPE_RADIUS / SCALE, 0.0])).unwrap_or_else(|| panic!("{}: no rim under the pipe at {t:.2?}", r.label));
                let over = (q[1] - rim) * SCALE;
                assert!((over - PIPE_RADIUS).abs() <= 0.03, "{}: the pipe top stands {over:.3} m over the rim at {t:.2?}", r.label);
                worst = worst.max((over - PIPE_RADIUS).abs());
            }
            println!("{}: {} pipe tops, at most {worst:.3} m off {PIPE_RADIUS} m over the rim", r.label, tops.len());
        }
    }

    /// How far a polyline turns in plan at each inner point, in degrees.
    fn plan_turns(p: &[V3]) -> Vec<f64> {
        p.windows(3).map(|w| plan_turn(w[0], w[1], w[2])).collect()
    }

    #[test]
    fn chamfers_cut_corners_into_45_degree_turns() {
        let at = |x: f64, z: f64| [x, 0.0, z];
        // A square corner between long legs: the cut runs 3 m along each.
        let c = chamfered(&[at(0.0, 0.0), at(20.0, 0.0), at(20.0, 20.0)], 1.0);
        assert_eq!(c.len(), 4, "{c:?}");
        assert!(dist(c[1], at(17.0, 0.0)) < 1e-9 && dist(c[2], at(20.0, 3.0)) < 1e-9, "{c:?}");
        // A short return into a wall goes whole, so the cut ends where the rail did.
        let c = chamfered(&[at(0.0, 0.0), at(20.0, 0.0), at(20.0, 3.06)], 1.0);
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(dist(c[1], at(16.94, 0.0)) < 1e-9 && dist(c[2], at(20.0, 3.06)) < 1e-9, "{c:?}");
        // Sharper corners take more cuts, each turning the same and none more than 45 degrees.
        for deg in [60.0f64, 100.0, 135.0, 170.0] {
            let a = deg.to_radians();
            let c = chamfered(&[at(0.0, 0.0), at(20.0, 0.0), at(20.0 + 20.0 * a.cos(), 20.0 * a.sin())], 1.0);
            let turns = plan_turns(&c);
            assert_eq!(turns.len(), (deg / CHAMFER_TURN).ceil() as usize, "{deg} deg: {turns:?}");
            assert!(turns.iter().all(|t| (t - deg / turns.len() as f64).abs() < 1e-6), "{deg} deg: {turns:?}");
            assert!(dist(c[0], at(0.0, 0.0)) < 1e-9 && dist(c[c.len() - 1], at(20.0 + 20.0 * a.cos(), 20.0 * a.sin())) < 1e-9);
        }
        // A curb's 0.22 m jog merges instead of turning back on itself.
        let c = chamfered(&[at(0.0, 0.0), at(10.0, 0.0), at(10.0, 0.22), at(20.0, 0.22)], 1.0);
        assert!(plan_turns(&c).iter().all(|t| *t < 5.0), "{c:?}");
        assert!(dist(c[0], at(0.0, 0.0)) < 1e-9 && dist(c[c.len() - 1], at(20.0, 0.22)) < 1e-9);
        // On a slope each end of a cut keeps its leg's height.
        let c = chamfered(&[[0.0, 0.0, 0.0], [20.0, 2.0, 0.0], [20.0, 4.0, 20.0]], 1.0);
        assert!((c[1][1] - 1.7).abs() < 1e-9 && (c[2][1] - 2.3).abs() < 1e-9, "{c:?}");
        // A pipe still splits where it dives, and no longer at a cut.
        assert!(splits_at(at(0.0, 0.0), at(10.0, 0.0), [20.0, -8.0, 0.0]));
        assert!(!splits_at(at(0.0, 0.0), at(10.0, 0.0), at(17.0, 7.0)));
    }

    /// Railings, ledges and curbs each ride round their corners as one rail, turning no more
    /// than `CHAMFER_TURN` at any point.
    #[test]
    fn straight_rails_ride_round_their_corners() {
        let Some(c) = course() else { return };
        let k = crate::kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let ground = Ground::new(&k);
        let rails = all(&c.model, &c.tris, &c.kmp, Some(&ground), true, true);
        let place = place(&c);
        let mut cuts = 0;
        for r in rails.iter().filter(|r| matches!(r.kind, Kind::Handrail | Kind::Ledge | Kind::Curb)) {
            let turns = plan_turns(&r.points);
            let worst = turns.iter().copied().fold(0.0, f64::max);
            assert!(worst <= CHAMFER_TURN + 0.5, "{} turns {worst:.1} deg at one point", r.label);
            cuts += turns.iter().filter(|t| **t >= 20.0).count();
            let n = runs(r, &place).len();
            assert_eq!(n, 1, "{} splits into {n} rails", r.label);
        }
        println!("{cuts} cut corners");
        assert!(cuts >= 20, "{cuts} cut corners");
    }

    /// Liam's corner by the toilets and lift sign: the boardwalk railing turns into the display
    /// case beside it and rides on round as one rail. The 45 degree cut takes all of the 3.06 m
    /// return, so it ends on the case's corner where the railing did, and starts as far back
    /// along the boardwalk as the case's front stands from the railing.
    #[test]
    fn the_railing_by_the_toilets_sign_rides_into_the_display_case() {
        let Some(c) = course() else { return };
        let place = place(&c);
        let (corner, end) = ([329.49, 25.99, -346.14], [329.48, 25.99, -343.08]);
        let mut w = handrails(&c.tris)
            .into_iter()
            .map(|r| (runs(&r, &place).len(), r.points.iter().map(|p| place.world(*p)).collect::<Vec<V3>>()))
            .find(|(_, w)| [w[0], w[w.len() - 1]].iter().any(|p| dist(*p, end) < 0.1))
            .expect("no railing ends by the display case");
        assert_eq!(w.0, 1, "the railing splits");
        if dist(w.1[0], end) < 0.1 {
            w.1.reverse();
        }
        let p = &w.1;
        let n = p.len();
        assert!(dist(p[n - 1], end) < 0.01, "the railing ends at {:.2?}", p[n - 1]);
        let back = plan_dist(p[n - 2], corner);
        assert!((back - 3.06).abs() < 0.05, "the cut starts {back:.2} m back from the corner");
        let turn = plan_turn(p[n - 3], p[n - 2], p[n - 1]);
        assert!((turn - 45.0).abs() < 0.5, "the cut turns {turn:.1} deg off the boardwalk");
    }

    /// A pad under a rail boosts it over the pad's length, as does one beside it within
    /// `BOOST_REACH`. One too far to the side, too far below or over the rail doesn't.
    #[test]
    fn boost_spans_cover_a_pad_under_or_beside_the_path() {
        let pad = |x0: f64, x1: f64, z0: f64, z1: f64, y: f64| [[[x0, y, z0], [x1, y, z0], [x1, y, z1]], [[x0, y, z0], [x1, y, z1], [x0, y, z1]]];
        let (a, b) = ([0.0, 1.0, 0.0], [10.0, 1.0, 0.0]);
        let span = |p: [[V3; 3]; 2]| boost_spans(a, b, &p);
        let close = |s: Vec<(f64, f64)>, e: (f64, f64)| s.len() == 1 && (s[0].0 - e.0).abs() < 1e-9 && (s[0].1 - e.1).abs() < 1e-9;
        assert!(close(span(pad(2.0, 5.0, -2.0, 2.0, 0.0)), (0.2, 0.5)), "{:?}", span(pad(2.0, 5.0, -2.0, 2.0, 0.0)));
        assert!(close(span(pad(-3.0, 4.0, 0.5, 3.0, 0.0)), (0.0, 0.4)));
        assert!(close(span(pad(2.0, 5.0, BOOST_REACH - 0.01, 3.0, 0.0)), (0.2, 0.5)));
        assert!(span(pad(2.0, 5.0, BOOST_REACH + 0.01, 3.0, 0.0)).is_empty());
        assert!(span(pad(2.0, 5.0, -2.0, 2.0, 1.0 - BOOST_DROP - 0.01)).is_empty());
        assert!(span(pad(2.0, 5.0, -2.0, 2.0, 1.2)).is_empty());
        // Two pads in a row make one stretch.
        let mut two = pad(2.0, 5.0, -2.0, 2.0, 0.0).to_vec();
        two.extend(pad(5.0, 6.0, -2.0, 2.0, 0.0));
        assert!(close(boost_spans(a, b, &two), (0.2, 0.6)));
    }

    /// Every stretch of a rail top over or beside a boost floor boosts, to within a few
    /// centimetres of where the floor starts and stops along the rail, and nothing else on any
    /// rail does. The boosting tops lie where the plain tops do, with the rail top's metal road.
    #[test]
    fn rail_tops_boost_over_and_beside_boost_floors_and_nowhere_else() {
        use crate::phive_writer::{RAIL_BOOST_TAG, RAIL_TOP_TAG};
        let Some(c) = course() else { return };
        let kcl = kcl::parse(&std::fs::read(c.dir.join("course.kcl")).unwrap()).unwrap();
        let place = place(&c);
        let boosts: Vec<[V3; 3]> = kcl.iter().filter(|t| kcl::classify(t.flag) == Some(kcl::Surface::Boost)).map(|t| t.v.map(|p| place.world(p))).collect();
        let rails = course_rails(&c.dir.join("course_model.brres"), &c.kmp, true, true).unwrap();
        let area = |ts: &[crate::phive_writer::CollisionTri]| ts.iter().map(|t| len(cross(sub(t.v[1], t.v[0]), sub(t.v[2], t.v[0]))) / 2.0).sum::<f64>();
        // Whether the path at `s`, heading `d`, has a boost floor across it within reach.
        let boosting = |s: V3, d: V3| {
            let n = mul(unit([-d[2], 0.0, d[0]]), BOOST_REACH);
            boosts.iter().any(|t| {
                let nn = cross(sub(t[1], t[0]), sub(t[2], t[0]));
                let floor = t[0][1] - (nn[0] * (s[0] - t[0][0]) + nn[2] * (s[2] - t[0][2])) / nn[1];
                plan_tri_seg(t, sub(s, n), add(s, n)) < 1e-9 && floor <= s[1] + 0.05 && floor >= s[1] - BOOST_DROP
            })
        };
        let mut boosted = vec![];
        for r in &rails {
            let tops = rail_tops(std::slice::from_ref(r), &place, &[], &boosts);
            let plain = collision_tops(std::slice::from_ref(r), &place);
            assert!((area(&tops) - area(&plain)).abs() < 1e-6, "{}: boosting changed the top's area", r.label);
            assert!(tops.iter().all(|t| matches!(t.tag, RAIL_TOP_TAG | RAIL_BOOST_TAG)));
            let near = |a: V3, b: V3| boosts.iter().any(|t| plan_tri_seg(t, a, b) < BOOST_REACH + 1.0);
            let mut length = 0.0;
            for run in ride_runs(r, &place) {
                let pts: Vec<V3> = if r.curved { trace(&run, 1.0) } else { run.iter().map(|n| n.p).collect() };
                for w in pts.windows(2) {
                    let d = sub(w[1], w[0]);
                    let along = plan_dist(w[0], w[1]);
                    if along < 1e-6 || !near(w[0], w[1]) {
                        continue;
                    }
                    let local: Vec<&crate::phive_writer::CollisionTri> = tops.iter().filter(|t| plan_tri_seg(&t.v, w[0], w[1]) < 0.01).collect();
                    let n = (along / 0.01).ceil() as usize;
                    for i in 0..=n {
                        let s = add(w[0], mul(d, i as f64 / n as f64));
                        let at = |x: f64| add(w[0], mul(d, (i as f64 / n as f64 + x / along).clamp(0.0, 1.0)));
                        let expected = boosting(s, d);
                        let tag = local.iter().find(|t| plan_tri_seg(&t.v, s, s) < 1e-9).map(|t| t.tag);
                        let Some(tag) = tag else { continue };
                        if (tag == RAIL_BOOST_TAG) != expected {
                            // Only where the floor starts or stops, within a few centimetres.
                            assert!(boosting(at(-0.03), d) != expected || boosting(at(0.03), d) != expected, "{}: {} at {s:.2?}", r.label, if expected { "no boost over a boost floor" } else { "a boost with no boost floor" });
                        }
                        if expected {
                            length += along / n as f64;
                        }
                    }
                }
            }
            if !tops.iter().any(|t| t.tag == RAIL_BOOST_TAG) {
                assert_eq!(length, 0.0, "{}: no boost over a boost floor", r.label);
                continue;
            }
            println!("{} boosts over {length:.1} m", r.label);
            boosted.push(r.label.clone());
        }
        // The pipes along the grass beside the boost ramp between the upper floors, in Liam's screenshot.
        for label in ["grassy ledge 2", "grassy ledge 3"] {
            assert!(boosted.iter().any(|b| b == label), "{label} gets no boost: {boosted:?}");
        }
    }
}

