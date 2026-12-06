//! Off-track ground, where Lakitu picks a kart up, worked out from the KMP route and the Wii's
//! walls. Mario Kart World fences few courses with invisible walls: a kart that leaves the track
//! lands on pickup ground instead.

use crate::rails::Clearance;
use crate::{kcl, kmp};
use std::collections::HashMap;

/// How far past the quads between consecutive checkpoints the track still reaches, in Wii units.
const MARGIN: f64 = 1000.0;
/// Route points this far from a floor point in plan, and within `LEVEL` of it in height, count
/// as its stretch of track.
const REACH: f64 = 8000.0;
/// Height within which a route point and a floor point are on the same level, in Wii units.
pub const LEVEL: f64 = 600.0;
/// How many of the nearest route points on its level must all be behind walls for a floor point
/// to be walled off.
const NEAREST: usize = 24;
/// The smallest piece a floor face is cut into; a piece still mixed at this size stays track.
const MIN_PIECE: f64 = 600.0;
/// The smallest piece the grass ground is cut into: one of its fine cells.
const MIN_GROUND_PIECE: f64 = 1000.0;
/// Visible walls block the view of the route only in connected runs at least this long across in
/// plan (wider than a pillar, at most 14 m across), so a pillar can't wall off the road behind
/// it; invisible walls always do.
const WALL_RUN: f64 = 1700.0;
/// How close to the route, in plan on its level, a walled-off floor point still counts as track.
const CLEAR: f64 = 800.0;
/// How far from the route, in plan on its level, a floor point is off the track whatever stands
/// between: roofs, tops and the grounds round the course a kart reaches by a jump or a wall
/// ride.
pub const OFF_ROUTE: f64 = 3333.0;
/// How close to the route, in plan on its level, grass the course model draws is still track:
/// the edge of a bed the route crosses.
const GRASS_CLEAR: f64 = CLEAR;
/// How far above or below drawn grass a floor point still lies on it, in Wii units.
const GRASS_LEVEL: f64 = 150.0;
/// The height above a floor point at which walls block its view of the route: about a kart's.
const SIGHT: f64 = 150.0;
/// Grid cell for the route and wall lookups, in Wii units.
const CELL: f64 = 2000.0;

pub struct Track {
    quads: Vec<[[f64; 2]; 4]>,
    route: Vec<[f64; 3]>,
    route_grid: HashMap<(i64, i64), Vec<usize>>,
    /// Walls that block the view of the route: invisible walls (marked true) and long runs of
    /// other walls.
    walls: Vec<([[f64; 3]; 3], bool)>,
    wall_grid: HashMap<(i64, i64), Vec<usize>>,
    /// The space around the grind rails, which is never off the track.
    clearance: Option<Clearance>,
    /// The grass the course model draws on floors, filed by plan cell.
    grass: Vec<[[f64; 3]; 3]>,
    grass_grid: HashMap<(i64, i64), Vec<usize>>,
}

fn cell(x: f64, z: f64) -> (i64, i64) {
    ((x / CELL).floor() as i64, (z / CELL).floor() as i64)
}

fn in_poly(q: &[[f64; 2]], x: f64, z: f64) -> bool {
    let mut inside = false;
    for i in 0..q.len() {
        let (a, b) = (q[i], q[(i + 1) % q.len()]);
        if (a[1] > z) != (b[1] > z) && x < a[0] + (z - a[1]) * (b[0] - a[0]) / (b[1] - a[1]) {
            inside = !inside;
        }
    }
    inside
}

fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let s = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
    (a[0] + s * dx - p[0]).hypot(a[1] + s * dz - p[1])
}

/// Whether plan segments p-q and a-b cross, touching ends excluded.
fn crosses(p: [f64; 2], q: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let side = |o: [f64; 2], u: [f64; 2], v: [f64; 2]| (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0]);
    let (d1, d2) = (side(a, b, p), side(a, b, q));
    let (d3, d4) = (side(p, q, a), side(p, q, b));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Where triangle `v` crosses the level `h`, as a plan segment.
fn slice(v: &[[f64; 3]; 3], h: f64) -> Option<([f64; 2], [f64; 2])> {
    let mut pts = vec![];
    for k in 0..3 {
        let (a, b) = (v[k], v[(k + 1) % 3]);
        if (a[1] - h) * (b[1] - h) < 0.0 || (a[1] == h && b[1] != h) {
            let t = (h - a[1]) / (b[1] - a[1]);
            pts.push([a[0] + t * (b[0] - a[0]), a[2] + t * (b[2] - a[2])]);
        }
    }
    (pts.len() >= 2).then(|| (pts[0], pts[1]))
}

/// The plan extent of upright triangle `v`: its two vertices farthest apart in plan.
fn footprint(v: &[[f64; 3]; 3]) -> ([f64; 2], [f64; 2]) {
    let d = |a: usize, b: usize| (v[a][0] - v[b][0]).hypot(v[a][2] - v[b][2]);
    let (a, b) = [(0, 1), (1, 2), (2, 0)].into_iter().max_by(|x, y| d(x.0, x.1).total_cmp(&d(y.0, y.1))).unwrap();
    ([v[a][0], v[a][2]], [v[b][0], v[b][2]])
}

/// Points every 200 units along each KMP route section `pt` in groups `ph`, each group joined to
/// the groups after it.
fn route_samples(k: &kmp::Kmp, pt: &str, ph: &str) -> Vec<[f64; 3]> {
    let pts: Vec<[f64; 3]> = k.rows(pt).iter().map(|r| kmp::vec3(r, "pos")).collect();
    let groups = k.rows(ph);
    let mut segs: Vec<([f64; 3], [f64; 3])> = vec![];
    for g in groups {
        let (s, n) = (g["start"][0] as usize, g["length"][0] as usize);
        for i in s..(s + n).min(pts.len()).saturating_sub(1) {
            segs.push((pts[i], pts[i + 1]));
        }
        let Some(&last) = (s + n).checked_sub(1).and_then(|i| pts.get(i)) else { continue };
        for &nx in &g["next"] {
            if let Some(&first) = groups.get(nx as usize).and_then(|h| pts.get(h["start"][0] as usize)) {
                segs.push((last, first));
            }
        }
    }
    segs.into_iter()
        .flat_map(|(a, b)| {
            let steps = ((0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f64>().sqrt() / 200.0).ceil().max(1.0) as usize;
            (0..=steps).map(move |s| {
                let t = s as f64 / steps as f64;
                [0, 1, 2].map(|k| a[k] + t * (b[k] - a[k]))
            })
        })
        .collect()
}

impl Track {
    pub fn new(k: &kmp::Kmp, tris: &[kcl::Triangle]) -> Track {
        let ck = k.rows("CKPT");
        let ckph = k.rows("CKPH");
        let pt = |i: usize| ck.get(i).map(|c| ([c["left"][0], c["left"][1]], [c["right"][0], c["right"][1]]));
        let mut quads = vec![];
        for g in ckph {
            let (s, n) = (g["start"][0] as usize, g["length"][0] as usize);
            let mut pairs: Vec<(usize, usize)> = (s..(s + n).saturating_sub(1)).map(|i| (i, i + 1)).collect();
            pairs.extend(g["next"].iter().filter_map(|&nx| ckph.get(nx as usize)).map(|h| (s + n - 1, h["start"][0] as usize)));
            for (i, j) in pairs {
                if let (Some((l0, r0)), Some((l1, r1))) = (pt(i), pt(j)) {
                    quads.push([l0, r0, r1, l1]);
                }
            }
        }
        let mut route = route_samples(k, "ENPT", "ENPH");
        route.extend(route_samples(k, "ITPT", "ITPH"));
        let mut route_grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, p) in route.iter().enumerate() {
            route_grid.entry(cell(p[0], p[2])).or_default().push(i);
        }
        let all: Vec<&kcl::Triangle> = tris.iter().filter(|t| t.flag & 0x1f == 0x0d || kcl::classify(t.flag) == Some(kcl::Surface::Wall)).collect();
        // Runs of wall triangles joined where they share a corner.
        let mut parent: Vec<usize> = (0..all.len()).collect();
        fn root(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        let mut corners: HashMap<[i64; 3], usize> = HashMap::new();
        for (i, t) in all.iter().enumerate() {
            for v in t.v {
                let key = v.map(|x| (x / 10.0).round() as i64);
                match corners.get(&key) {
                    Some(&j) => {
                        let (ra, rb) = (root(&mut parent, i), root(&mut parent, j));
                        parent[ra] = rb;
                    }
                    None => {
                        corners.insert(key, i);
                    }
                }
            }
        }
        let mut extent: HashMap<usize, [f64; 4]> = HashMap::new();
        for (i, t) in all.iter().enumerate() {
            let r = root(&mut parent, i);
            let e = extent.entry(r).or_insert([f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
            for v in t.v {
                *e = [e[0].min(v[0]), e[1].min(v[2]), e[2].max(v[0]), e[3].max(v[2])];
            }
        }
        let mut walls = vec![];
        for (i, t) in all.iter().enumerate() {
            let e = extent[&root(&mut parent, i)];
            let invisible = t.flag & 0x1f == 0x0d;
            if invisible || (e[2] - e[0]).hypot(e[3] - e[1]) >= WALL_RUN {
                walls.push((t.v, invisible));
            }
        }
        let mut wall_grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, (v, _)) in walls.iter().enumerate() {
            let (c0, c1) = (cell(v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MAX, f64::min)), cell(v.iter().map(|p| p[0]).fold(f64::MIN, f64::max), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max)));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    wall_grid.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        Track { quads, route, route_grid, walls, wall_grid, clearance: None, grass: vec![], grass_grid: HashMap::new() }
    }

    /// The same track, with no floor in `clearance` off it.
    pub fn with_clearance(mut self, clearance: Option<Clearance>) -> Track {
        self.clearance = clearance;
        self
    }

    /// The same track, with the grass the course model draws: off the route, it is pickup ground.
    pub fn with_grass(mut self, grass: Vec<[[f64; 3]; 3]>) -> Track {
        self.grass_grid.clear();
        for (i, v) in grass.iter().enumerate() {
            let (c0, c1) = (cell(v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MAX, f64::min)), cell(v.iter().map(|p| p[0]).fold(f64::MIN, f64::max), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max)));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    self.grass_grid.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        self.grass = grass;
        self
    }

    fn on_grass(&self, p: [f64; 3]) -> bool {
        self.grass_grid.get(&cell(p[0], p[2])).into_iter().flatten().any(|&i| {
            let t = kcl::Triangle { v: self.grass[i], flag: 0 };
            kcl::floor_at_any(std::slice::from_ref(&t), p[0], p[2]).is_some_and(|y| (y - p[1]).abs() <= GRASS_LEVEL)
        })
    }

    /// Whether floor point `p` lies off the race route whatever the walls and rails round it: no
    /// route point on its level within `OFF_ROUTE`, or on grass further than `GRASS_CLEAR` from
    /// the nearest.
    pub fn off_route(&self, p: [f64; 3]) -> bool {
        let nearest = self.route_gap(p, OFF_ROUTE);
        nearest == f64::MAX || (nearest > GRASS_CLEAR && self.on_grass(p))
    }

    /// Whether floor point `p` lies within `CLEAR` of the route on its level in plan: the edge of
    /// the road itself, whatever the floor round it.
    pub fn near_route(&self, p: [f64; 3]) -> bool {
        self.route_gap(p, CLEAR) <= CLEAR
    }

    /// How far floor point `p` lies from the nearest route point on its level in plan, if one
    /// lies within `r`.
    pub fn route_gap(&self, p: [f64; 3], r: f64) -> f64 {
        self.route_near(p[0], p[2], r)
            .filter(|q| (q[1] - p[1]).abs() <= LEVEL)
            .map(|q| (q[0] - p[0]).hypot(q[2] - p[2]))
            .filter(|&d| d <= r)
            .fold(f64::MAX, f64::min)
    }

    fn near_rail(&self, v: &[[f64; 3]; 3]) -> bool {
        self.clearance.as_ref().is_some_and(|c| c.touches(v))
    }

    /// Points along the enemy and item routes.
    pub fn route(&self) -> &[[f64; 3]] {
        &self.route
    }

    /// Route points within `r` of (x, z) in plan.
    fn route_near(&self, x: f64, z: f64, r: f64) -> impl Iterator<Item = &[f64; 3]> {
        let (c0, c1) = (cell(x - r, z - r), cell(x + r, z + r));
        (c0.0..=c1.0)
            .flat_map(move |cx| (c0.1..=c1.1).map(move |cz| (cx, cz)))
            .flat_map(|c| self.route_grid.get(&c).into_iter().flatten())
            .map(|&i| &self.route[i])
            .filter(move |p| (p[0] - x).hypot(p[2] - z) <= r)
    }

    /// Whether a wall cuts the view from floor point `p` to route point `q` in plan: a visible
    /// wall where it stands at `SIGHT` above `p`; an invisible wall (`Some(true)`) anywhere along
    /// its footprint, when it reaches that height and starts at most `LEVEL` above `p`, as the
    /// Wii often stacks one on top of a visible wall.
    pub(crate) fn walled(&self, p: [f64; 3], q: [f64; 3]) -> Option<bool> {
        let h = p[1] + SIGHT;
        let (c0, c1) = (cell(p[0].min(q[0]), p[2].min(q[2])), cell(p[0].max(q[0]), p[2].max(q[2])));
        let mut out = None;
        for &i in (c0.0..=c1.0).flat_map(|cx| (c0.1..=c1.1).map(move |cz| (cx, cz))).flat_map(|c| self.wall_grid.get(&c).into_iter().flatten()) {
            let (v, invisible) = self.walls[i];
            let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |(l, u), p| (l.min(p[1]), u.max(p[1])));
            let seg = if invisible {
                if lo > p[1] + LEVEL || hi < h {
                    continue;
                }
                Some(footprint(&v))
            } else {
                slice(&v, h)
            };
            let Some((a, b)) = seg else { continue };
            if crosses([p[0], p[2]], [q[0], q[2]], a, b) {
                if invisible {
                    return Some(true);
                }
                out = Some(false);
            }
        }
        out
    }

    /// Whether floor point `p` is off the track (`is_off_past_rails`). Inside a rail's clearance
    /// only floor off the route is.
    pub fn is_off(&self, p: [f64; 3]) -> bool {
        self.off_route(p) || (!self.clearance.as_ref().is_some_and(|c| c.contains(p)) && self.is_off_past_rails(p))
    }

    /// Whether floor point `p` is off the track whatever rails stand by it: off the route
    /// (`off_route`), more than `MARGIN` outside every checkpoint quad, or at least `CLEAR` from
    /// the route on its level with each of the nearest route points there behind a wall, an
    /// invisible wall for at least one of them. Visible walls alone stand between lanes as often
    /// as between track and the ground beside it.
    pub fn is_off_past_rails(&self, p: [f64; 3]) -> bool {
        if self.off_route(p) {
            return true;
        }
        let q = [p[0], p[2]];
        if !self.quads.iter().any(|quad| in_poly(quad, q[0], q[1]) || (0..4).any(|i| seg_dist(q, quad[i], quad[(i + 1) % 4]) <= MARGIN)) {
            return true;
        }
        let mut near: Vec<&[f64; 3]> = self.route_near(p[0], p[2], REACH).filter(|r| (r[1] - p[1]).abs() <= LEVEL).collect();
        if near.is_empty() {
            return false;
        }
        near.sort_by(|a, b| (a[0] - p[0]).hypot(a[2] - p[2]).total_cmp(&(b[0] - p[0]).hypot(b[2] - p[2])));
        if (near[0][0] - p[0]).hypot(near[0][2] - p[2]) < CLEAR {
            return false;
        }
        let mut invisible = false;
        for r in near.iter().take(NEAREST) {
            match self.walled(p, **r) {
                None => return false,
                Some(inv) => invisible |= inv,
            }
        }
        invisible
    }

    /// Whether a route point stands over triangle `v` on its level.
    fn under_route(&self, v: &[[f64; 3]; 3]) -> bool {
        let t = kcl::Triangle { v: *v, flag: 0 };
        let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
        let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max));
        let r = (x1 - x0).max(z1 - z0);
        self.route_near((x0 + x1) / 2.0, (z0 + z1) / 2.0, r).any(|p| kcl::floor_at_any(std::slice::from_ref(&t), p[0], p[2]).is_some_and(|y| (y - p[1]).abs() <= LEVEL))
    }

    /// Floor triangle `v` cut into pieces that are each wholly off the track (true) or not
    /// (false). A piece still mixed at `MIN_PIECE` stays track, and so does one of that size a
    /// route point stands over.
    pub fn split(&self, v: [[f64; 3]; 3], cache: &mut HashMap<[i64; 3], bool>) -> Vec<([[f64; 3]; 3], bool)> {
        self.split_by(v, cache, &|p| self.is_off(p))
    }

    /// Floor triangle `v` cut the same way, with `off` judging each point, and `cache` holding
    /// what it said.
    pub fn split_by(&self, v: [[f64; 3]; 3], cache: &mut HashMap<[i64; 3], bool>, off: &dyn Fn([f64; 3]) -> bool) -> Vec<([[f64; 3]; 3], bool)> {
        let mut out = vec![];
        self.split_into(v, cache, off, &mut out);
        out
    }

    fn split_into(&self, v: [[f64; 3]; 3], cache: &mut HashMap<[i64; 3], bool>, is_off: &dyn Fn([f64; 3]) -> bool, out: &mut Vec<([[f64; 3]; 3], bool)>) {
        // A barycentric grid of 15 points, quarters along each edge.
        let mut offs = 0;
        let mut n = 0;
        for i in 0..=4 {
            for j in 0..=4 - i {
                let (a, b) = (i as f64 / 4.0, j as f64 / 4.0);
                let p = [0, 1, 2].map(|k| v[0][k] + a * (v[1][k] - v[0][k]) + b * (v[2][k] - v[0][k]));
                let key = p.map(|x| (x * 4.0).round() as i64);
                let off = *cache.entry(key).or_insert_with(|| is_off(p));
                offs += off as usize;
                n += 1;
            }
        }
        if offs == 0 {
            out.push((v, false));
            return;
        }
        if offs == n && !self.near_rail(&v) && !self.under_route(&v) {
            out.push((v, true));
            return;
        }
        let edge = (0..3).map(|k| (0..3).map(|a| (v[(k + 1) % 3][a] - v[k][a]).powi(2)).sum::<f64>().sqrt()).fold(0.0, f64::max);
        // At the smallest size a piece is off where every point of it is, whatever rail lies by.
        if edge <= MIN_PIECE {
            out.push((v, offs == n && !self.under_route(&v)));
            return;
        }
        let m = |a: usize, b: usize| [0, 1, 2].map(|k| (v[a][k] + v[b][k]) / 2.0);
        let (m01, m12, m20) = (m(0, 1), m(1, 2), m(2, 0));
        let quarters = [[v[0], m01, m20], [m01, v[1], m12], [m20, m12, v[2]], [m01, m12, m20]];
        let start = out.len();
        for t in quarters {
            self.split_into(t, cache, is_off, out);
        }
        // Four quarters that each came back whole and all the same are the triangle itself: every
        // face costs the game memory to load.
        let pieces = &out[start..];
        if pieces.len() == 4 && pieces.iter().zip(&quarters).all(|(p, q)| p.0 == *q && p.1 == pieces[0].1) {
            let off = pieces[0].1;
            out.truncate(start);
            out.push((v, off));
        }
    }

    /// Rectangle `[x0, z0, x1, z1]` at height `y` cut the same way, with `is_off` judging each
    /// point.
    pub fn split_rect(&self, r: [f64; 4], y: f64, cache: &mut HashMap<[i64; 3], bool>, is_off: &dyn Fn([f64; 3]) -> bool) -> Vec<([f64; 4], bool)> {
        let mut out = vec![];
        self.split_rect_into(r, y, cache, is_off, &mut out);
        out
    }

    fn split_rect_into(&self, r: [f64; 4], y: f64, cache: &mut HashMap<[i64; 3], bool>, is_off: &dyn Fn([f64; 3]) -> bool, out: &mut Vec<([f64; 4], bool)>) {
        let [x0, z0, x1, z1] = r;
        let mut offs = 0;
        for i in 0..=4 {
            for j in 0..=4 {
                let p = [x0 + (x1 - x0) * i as f64 / 4.0, y, z0 + (z1 - z0) * j as f64 / 4.0];
                let key = p.map(|x| (x * 4.0).round() as i64);
                offs += *cache.entry(key).or_insert_with(|| is_off(p)) as usize;
            }
        }
        let near_rail = offs == 25 && [[[x0, y, z0], [x1, y, z0], [x1, y, z1]], [[x0, y, z0], [x1, y, z1], [x0, y, z1]]].iter().any(|t| self.near_rail(t));
        if offs == 0 || (offs == 25 && !near_rail) || (x1 - x0).max(z1 - z0) <= MIN_GROUND_PIECE {
            out.push((r, offs == 25 && !near_rail));
            return;
        }
        let (xm, zm) = ((x0 + x1) / 2.0, (z0 + z1) / 2.0);
        let quarters = [[x0, z0, xm, zm], [xm, z0, x1, zm], [x0, zm, xm, z1], [xm, zm, x1, z1]];
        let start = out.len();
        for q in quarters {
            self.split_rect_into(q, y, cache, is_off, out);
        }
        // As in `split_into`: four whole quarters that all agree are the rectangle itself.
        let pieces = &out[start..];
        if pieces.len() == 4 && pieces.iter().zip(&quarters).all(|(p, q)| p.0 == *q && p.1 == pieces[0].1) {
            let off = pieces[0].1;
            out.truncate(start);
            out.push((r, off));
        }
    }
}

/// What lies behind an invisible wall.
pub enum Behind {
    /// Rescue ground, on at least one side.
    Rescue,
    /// Track floor on both sides, or on one side with nothing on the other; `drop` when one side
    /// is floor at the wall's foot and the other lands more than `DROP` below it, as at a
    /// balcony over the track below.
    Track { drop: bool },
    /// Nothing on either side.
    Nothing,
}

/// How far below an invisible wall's foot the floor past it must be for the wall to guard a drop.
const DROP: f64 = 300.0;

/// Where a kart lands: floor triangles and grass rectangles, each marked rescue or not.
pub struct Landing<'a> {
    floors: &'a [([[f64; 3]; 3], bool)],
    ground: &'a [([f64; 4], bool)],
    ground_y: f64,
    floor_grid: HashMap<(i64, i64), Vec<usize>>,
    ground_grid: HashMap<(i64, i64), Vec<usize>>,
}

impl<'a> Landing<'a> {
    pub fn new(floors: &'a [([[f64; 3]; 3], bool)], ground: &'a [([f64; 4], bool)], ground_y: f64) -> Self {
        let mut floor_grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, (v, _)) in floors.iter().enumerate() {
            let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min), v.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
            let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min), v.iter().map(|p| p[2]).fold(f64::MIN, f64::max));
            let (c0, c1) = (cell(x0, z0), cell(x1, z1));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    floor_grid.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        let mut ground_grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, (r, _)) in ground.iter().enumerate() {
            let (c0, c1) = (cell(r[0], r[1]), cell(r[2], r[3]));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    ground_grid.entry((cx, cz)).or_default().push(i);
                }
            }
        }
        Landing { floors, ground, ground_y, floor_grid, ground_grid }
    }

    /// The heights of the floors at (x, z) between `lo` and `hi`.
    fn heights(&self, x: f64, z: f64, lo: f64, hi: f64) -> Vec<f64> {
        self.floor_grid
            .get(&cell(x, z))
            .into_iter()
            .flatten()
            .filter_map(|&i| kcl::floor_at_any(&[kcl::Triangle { v: self.floors[i].0, flag: 0 }], x, z))
            .filter(|y| (lo..=hi).contains(y))
            .collect()
    }

    /// The highest floor at (x, z) at or below `top` (the grass when there is none), with its
    /// height and whether it is rescue ground.
    fn at(&self, x: f64, z: f64, top: f64) -> Option<(f64, bool)> {
        let c = cell(x, z);
        let floor = self.floor_grid.get(&c).into_iter().flatten().filter_map(|&i| {
            let (v, rescue) = self.floors[i];
            kcl::floor_at_any(&[kcl::Triangle { v, flag: 0 }], x, z).filter(|&y| y <= top).map(|y| (y, rescue))
        });
        floor.max_by(|p, q| p.0.total_cmp(&q.0)).or_else(|| {
            if top < self.ground_y {
                return None;
            }
            let mut g = self.ground_grid.get(&c).into_iter().flatten().map(|&i| self.ground[i]);
            g.find(|(r, _)| (r[0]..=r[2]).contains(&x) && (r[1]..=r[3]).contains(&z)).map(|(_, rescue)| (self.ground_y, rescue))
        })
    }
}

/// What a kart would land on past invisible wall `t`: 150 and 500 units out from it on either
/// side, the highest floor at or below the level it crosses at, which is the wall's foot or any
/// floor beside the wall that the wall rises past.
pub fn wall_behind(t: &kcl::Triangle, landing: &Landing) -> Behind {
    let [a, b, c] = t.v;
    let (e1, e2) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[0] * e2[1] - e1[1] * e2[0]];
    let len = n[0].hypot(n[1]);
    if len < 1e-9 {
        return Behind::Track { drop: false };
    }
    let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[2] + b[2] + c[2]) / 3.0];
    let foot = a[1].min(b[1]).min(c[1]);
    let top = a[1].max(b[1]).max(c[1]);
    let out = |s: f64, d: f64| (mid[0] + s * d * n[0] / len, mid[1] + s * d * n[1] / len);
    let mut levels: Vec<f64> = [1.0, -1.0].iter().flat_map(|&s| {
        let (x, z) = out(s, 150.0);
        landing.heights(x, z, foot + 50.0, top - 50.0)
    }).collect();
    levels.push(foot);
    for level in levels {
        if [1.0, -1.0].iter().any(|&s| [150.0, 500.0].iter().any(|&d| {
            let (x, z) = out(s, d);
            landing.at(x, z, level + 50.0).is_some_and(|l| l.1)
        })) {
            return Behind::Rescue;
        }
    }
    let (mut sides, mut at_foot, mut below) = (0, false, false);
    for s in [1.0, -1.0] {
        let lands: Vec<(f64, bool)> = [150.0, 500.0].iter().filter_map(|&d| {
            let (x, z) = out(s, d);
            landing.at(x, z, foot + 50.0)
        }).collect();
        sides += !lands.is_empty() as usize;
        let low = lands.iter().any(|l| l.0 < foot - DROP);
        below |= low;
        at_foot |= !lands.is_empty() && !low;
    }
    if sides == 0 { Behind::Nothing } else { Behind::Track { drop: at_foot && below } }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floor wholly off the track that a route point stands over is cut only where it must be,
    /// round that point: the rest comes back in as few pieces as the cuts allow, every face
    /// costing the game memory to load.
    #[test]
    fn a_split_keeps_whole_what_needs_no_cut() {
        let route = vec![[100.0, 0.0, 100.0]];
        let route_grid = HashMap::from([(cell(100.0, 100.0), vec![0])]);
        let track = Track { quads: vec![], route, route_grid, walls: vec![], wall_grid: HashMap::new(), clearance: None, grass: vec![], grass_grid: HashMap::new() };
        let v = [[0.0, 0.0, 0.0], [0.0, 0.0, 20000.0], [20000.0, 0.0, 0.0]];
        let pieces = track.split_by(v, &mut HashMap::new(), &|_| true);
        let area = |v: &[[f64; 3]; 3]| ((v[1][0] - v[0][0]) * (v[2][2] - v[0][2]) - (v[2][0] - v[0][0]) * (v[1][2] - v[0][2])).abs() / 2.0;
        assert!((pieces.iter().map(|p| area(&p.0)).sum::<f64>() - area(&v)).abs() < 1e-3, "the pieces don't cover the floor");
        assert!(pieces.iter().any(|p| !p.1) && pieces.iter().filter(|p| !p.1).all(|p| track.under_route(&p.0)), "only the piece under the route stays track");
        assert!(pieces.len() <= 4 * 6, "{} pieces where 6 cuts down to the route point need at most 24", pieces.len());
    }

    #[test]
    fn walls_cut_sight_lines_only_at_their_height() {
        // A wall 1000 long across x = 0, standing on y = 0 and 400 tall.
        let wall = [[0.0, 0.0, -500.0], [0.0, 0.0, 500.0], [0.0, 400.0, 0.0]];
        let grid = HashMap::from([(-1, -1), (-1, 0), (0, -1), (0, 0)].map(|c| (c, vec![0])));
        let track = Track { quads: vec![], route: vec![], route_grid: HashMap::new(), walls: vec![(wall, true)], wall_grid: grid, clearance: None, grass: vec![], grass_grid: HashMap::new() };
        assert_eq!(track.walled([-100.0, 0.0, 0.0], [100.0, 0.0, 0.0]), Some(true));
        assert_eq!(track.walled([-100.0, 2000.0, 0.0], [100.0, 2000.0, 0.0]), None);
        assert_eq!(track.walled([-100.0, 0.0, 900.0], [100.0, 0.0, 900.0]), None);
    }
}
