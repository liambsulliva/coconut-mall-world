//! Where a kart on each floor of the Wii course can drive to and from the race route, and how far
//! round the lap it joins it.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::convert::facing_up;
use crate::{kcl, kmp};

/// The highest step, in Wii units, a kart drives up from one floor onto the next. It drops off
/// any height.
pub const STEP: f64 = 30.0;
/// How far apart, in Wii units, two floors' corners may sit in plan and still join.
const JOIN: f64 = 25.0;
/// How far a route point floats over the floor that carries it, and how far it may sink into
/// it, in Wii units. The route cuts under a ramp's crest. Of the floors in that band, the
/// nearest in height carries it.
const ROUTE_ABOVE: f64 = 300.0;
const ROUTE_BELOW: f64 = 250.0;
/// The spacing of the route samples, in Wii units.
const SAMPLE: f64 = 200.0;
const CELL: f64 = 500.0;
/// How far round the lap, in metres, a kart may get by leaving the route for a stretch of floor
/// off it, less the way it drives there and back: more is a shortcut, or a way back the lap.
pub const SHORTCUT_GAIN: f64 = 100.0;
/// How far from the route, in metres in plan, a floor that makes a shortcut is still the track's
/// edge.
pub const SHORTCUT_EDGE: f64 = 20.0;
/// The longest drive off the route, in metres, a shortcut is looked for along.
const SHORTCUT_REACH: f64 = 600.0;

fn cell(x: f64, z: f64) -> (i64, i64) {
    ((x / CELL).floor() as i64, (z / CELL).floor() as i64)
}

fn d3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The enemy and item routes sampled about every `SAMPLE` units, each sample with its progress
/// round the lap in Wii units along the enemy route. An item route sample takes the progress of
/// the enemy route sample nearest it.
pub struct Route {
    pub samples: Vec<([f64; 3], f64)>,
    pub lap: f64,
}

/// The points of route `pt` (grouped by `ph`) sampled along each group and on to the groups
/// after it, with the distance along the route from the start of group 0, and the length of the
/// shortest way round from group 0 back to it.
fn walk_route(k: &kmp::Kmp, pt: &str, ph: &str) -> (Vec<([f64; 3], f64)>, f64) {
    let pts: Vec<[f64; 3]> = k.rows(pt).iter().map(|r| kmp::vec3(r, "pos")).collect();
    let groups = k.rows(ph);
    let mut out = vec![];
    if groups.is_empty() || pts.is_empty() {
        return (out, 0.0);
    }
    let seg = |a: [f64; 3], b: [f64; 3], from: f64, out: &mut Vec<([f64; 3], f64)>| {
        let l = d3(a, b);
        let n = (l / SAMPLE).ceil().max(1.0) as usize;
        for s in 1..=n {
            let t = s as f64 / n as f64;
            out.push(([0, 1, 2].map(|q| a[q] + (b[q] - a[q]) * t), from + l * t));
        }
        l
    };
    let mut start: Vec<Option<f64>> = vec![None; groups.len()];
    start[0] = Some(0.0);
    let (mut lap, mut queue) = (f64::MAX, vec![0usize]);
    while let Some(g) = queue.pop() {
        let (s0, n) = (groups[g]["start"][0] as usize, groups[g]["length"][0] as usize);
        let mut acc = start[g].unwrap_or(0.0);
        out.push((pts[s0], acc));
        for i in s0 + 1..s0 + n {
            acc += seg(pts[i - 1], pts[i], acc, &mut out);
        }
        for &nx in &groups[g]["next"] {
            if nx == 255.0 {
                continue;
            }
            let nx = nx as usize;
            let head = pts[groups[nx]["start"][0] as usize];
            if nx == 0 {
                lap = lap.min(acc + d3(pts[s0 + n - 1], head));
            } else if start[nx].is_none() {
                let l = seg(pts[s0 + n - 1], head, acc, &mut out);
                start[nx] = Some(acc + l);
                queue.push(nx);
            }
        }
    }
    (out, if lap == f64::MAX { 0.0 } else { lap })
}

impl Route {
    pub fn new(k: &kmp::Kmp) -> Route {
        let (mut samples, lap) = walk_route(k, "ENPT", "ENPH");
        let enemy = samples.clone();
        let (items, _) = walk_route(k, "ITPT", "ITPH");
        samples.extend(items.into_iter().filter_map(|(p, _)| enemy.iter().min_by(|a, b| d3(a.0, p).total_cmp(&d3(b.0, p))).map(|e| (p, e.1))));
        Route { samples, lap }
    }

    /// The progress of the route sample nearest `p`.
    pub fn progress_at(&self, p: [f64; 3]) -> Option<f64> {
        self.samples.iter().min_by(|a, b| d3(a.0, p).total_cmp(&d3(b.0, p))).map(|s| s.1)
    }

    /// The progress of the route sample nearest `p` in plan among those on its level, or of the
    /// nearest sample if none is. A ramp passing overhead is nearer than the road beside it.
    pub fn progress_on(&self, p: [f64; 3]) -> Option<f64> {
        let plan = |q: [f64; 3]| (q[0] - p[0]).hypot(q[2] - p[2]);
        self.samples.iter().filter(|s| (s.0[1] - p[1]).abs() <= crate::offtrack::LEVEL).min_by(|a, b| plan(a.0).total_cmp(&plan(b.0))).map(|s| s.1).or_else(|| self.progress_at(p))
    }

    /// How far round the lap progress `a` is from `b`, either way, in Wii units.
    pub fn gap(&self, a: f64, b: f64) -> f64 {
        if self.lap <= 0.0 {
            return (a - b).abs();
        }
        let d = (a - b).rem_euclid(self.lap);
        d.min(self.lap - d)
    }

    /// The least gap between any of `a` and any of `b`.
    fn gap_any(&self, a: &[f64], b: &[f64]) -> f64 {
        a.iter().flat_map(|&p| b.iter().map(move |&q| (p, q))).map(|(p, q)| self.gap(p, q)).fold(f64::MAX, f64::min)
    }
}

/// How a floor off the race route fails to belong to the track.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stray {
    /// A kart reaches it from the route but can't drive back.
    Pit,
    /// It joins the route at two places more than `SHORTCUT_GAIN` apart round the lap, less the
    /// drive between them. The part more than `SHORTCUT_EDGE` from the route is pickup ground.
    Shortcut,
}

/// The floors of a course a kart drives on, the moves between them, and where each joins the
/// race route.
pub struct Reach {
    /// The face of `tris` each floor is.
    faces: Vec<usize>,
    of_face: HashMap<usize, usize>,
    centre: Vec<[f64; 3]>,
    /// For each floor, the floors a kart drives onto from it, and those it drives onto it from.
    onto: Vec<Vec<usize>>,
    from: Vec<Vec<usize>>,
    /// For each floor the route crosses, the progress of each route sample over it.
    crossed: HashMap<usize, Vec<f64>>,
    /// For each floor, the floor the route crosses it drives back to soonest, and how far it
    /// drives in plan, in Wii units.
    back: Vec<Option<(usize, f64)>>,
    /// Whether a kart on the route reaches each floor.
    reached: Vec<bool>,
}

impl Reach {
    /// `floor` picks the faces of `tris` a kart drives on, and `walled` says whether a wall
    /// stands between two floor points.
    pub fn new(tris: &[kcl::Triangle], route: &Route, floor: impl Fn(usize) -> bool, walled: impl Fn([f64; 3], [f64; 3]) -> bool) -> Reach {
        let faces: Vec<usize> = (0..tris.len()).filter(|&i| floor(i) && facing_up(&tris[i].v) > 0.7).collect();
        let of_face: HashMap<usize, usize> = faces.iter().enumerate().map(|(n, &i)| (i, n)).collect();
        let centre: Vec<[f64; 3]> = faces.iter().map(|&i| {
            let v = tris[i].v;
            [0, 1, 2].map(|a| (v[0][a] + v[1][a] + v[2][a]) / 3.0)
        }).collect();
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (n, &i) in faces.iter().enumerate() {
            let v = tris[i].v;
            let (x0, x1) = (v.iter().map(|p| p[0]).fold(f64::MAX, f64::min) - JOIN, v.iter().map(|p| p[0]).fold(f64::MIN, f64::max) + JOIN);
            let (z0, z1) = (v.iter().map(|p| p[2]).fold(f64::MAX, f64::min) - JOIN, v.iter().map(|p| p[2]).fold(f64::MIN, f64::max) + JOIN);
            let (c0, c1) = (cell(x0, z0), cell(x1, z1));
            for cx in c0.0..=c1.0 {
                for cz in c0.1..=c1.1 {
                    grid.entry((cx, cz)).or_default().push(n);
                }
            }
        }
        let height = |n: usize, x: f64, z: f64| kcl::floor_at_any(std::slice::from_ref(&tris[faces[n]]), x, z);
        // A kart drives from floor n onto floor m past a corner of n where m's corner sits beside
        // it, or m itself lies under it, no more than `STEP` higher, and no wall stands between.
        let mut onto: Vec<Vec<usize>> = vec![vec![]; faces.len()];
        for (n, &i) in faces.iter().enumerate() {
            for v in tris[i].v {
                for &m in grid.get(&cell(v[0], v[2])).into_iter().flatten() {
                    if m == n || onto[n].contains(&m) {
                        continue;
                    }
                    let corner = tris[faces[m]].v.iter().filter(|q| (q[0] - v[0]).hypot(q[2] - v[2]) < JOIN).map(|q| q[1]).min_by(|a, b| (a - v[1]).abs().total_cmp(&(b - v[1]).abs()));
                    let y = corner.or_else(|| height(m, v[0], v[2]).filter(|y| *y < v[1]));
                    if y.is_some_and(|y| y - v[1] <= STEP) && !walled(centre[n], centre[m]) {
                        onto[n].push(m);
                    }
                }
            }
        }
        let mut from: Vec<Vec<usize>> = vec![vec![]; faces.len()];
        for (n, ms) in onto.iter().enumerate() {
            for &m in ms {
                from[m].push(n);
            }
        }
        let mut crossed: HashMap<usize, Vec<f64>> = HashMap::new();
        for &(p, f) in &route.samples {
            let top = grid
                .get(&cell(p[0], p[2]))
                .into_iter()
                .flatten()
                .filter_map(|&n| height(n, p[0], p[2]).filter(|y| p[1] - y >= -ROUTE_BELOW && p[1] - y <= ROUTE_ABOVE).map(|y| (n, y)))
                .min_by(|a, b| (a.1 - p[1]).abs().total_cmp(&(b.1 - p[1]).abs()));
            if let Some((n, _)) = top {
                crossed.entry(n).or_default().push(f);
            }
        }
        let mut reach = Reach { faces, of_face, centre, onto, from, crossed, back: vec![], reached: vec![] };
        let seeds: Vec<usize> = reach.crossed.keys().copied().collect();
        reach.back = reach.spread(&seeds, false, f64::MAX, true).into_iter().map(|b| b.map(|(s, d)| (s, d))).collect();
        reach.reached = reach.spread(&seeds, true, f64::MAX, true).iter().map(Option::is_some).collect();
        reach
    }

    /// Shortest drives from `seeds`: onto each floor (`forward`) or from it back to them, as the
    /// seed and the length in plan, in Wii units, no longer than `limit`. With `through` false,
    /// only floors the route doesn't cross lie between.
    fn spread(&self, seeds: &[usize], forward: bool, limit: f64, through: bool) -> Vec<Option<(usize, f64)>> {
        let mut best: Vec<Option<(usize, f64)>> = vec![None; self.faces.len()];
        let mut heap = BinaryHeap::new();
        for &s in seeds {
            best[s] = Some((s, 0.0));
            heap.push((Reverse(0u64), s));
        }
        while let Some((Reverse(d), n)) = heap.pop() {
            let Some((seed, dist)) = best[n] else { continue };
            if d as f64 > dist || (!through && n != seed && self.crossed.contains_key(&n)) {
                continue;
            }
            let next = if forward { &self.onto[n] } else { &self.from[n] };
            for &m in next {
                let nd = dist + (self.centre[n][0] - self.centre[m][0]).hypot(self.centre[n][2] - self.centre[m][2]);
                if nd <= limit && best[m].is_none_or(|(_, cur)| nd < cur) {
                    best[m] = Some((seed, nd));
                    heap.push((Reverse(nd as u64), m));
                }
            }
        }
        best
    }

    /// Whether a kart on the route drives onto face `i`, dropping off any height on the way.
    pub fn reached(&self, i: usize) -> bool {
        self.of_face.get(&i).is_some_and(|&n| self.reached[n])
    }

    /// Whether face `i` is a floor a kart drives on.
    pub fn is_floor(&self, i: usize) -> bool {
        self.of_face.contains_key(&i)
    }

    /// Where a kart on face `i` drives back onto the route soonest: the progress of each route
    /// sample over the floor it reaches, and how far it drives in plan. None for a face it can't
    /// drive back from, or that isn't a floor.
    pub fn back(&self, i: usize) -> Option<(&[f64], f64)> {
        let (to, d) = self.back[*self.of_face.get(&i)?]?;
        Some((&self.crossed[&to], d))
    }

    /// Whether the route crosses face `i`.
    pub fn crossed(&self, i: usize) -> bool {
        self.of_face.get(&i).is_some_and(|n| self.crossed.contains_key(n))
    }

    /// The floors off the route that don't belong to the track, by face of `tris`. Each floor the
    /// route crosses is a way on and off; a floor between two of them makes a shortcut where the
    /// lap between them is longer than the drive through it by more than `SHORTCUT_GAIN`.
    pub fn strays(&self, route: &Route) -> HashMap<usize, Stray> {
        let scale = crate::convert::SCALE[0];
        let (limit, gain) = (SHORTCUT_REACH / scale, SHORTCUT_GAIN / scale);
        let mut ins: Vec<Vec<(usize, f64)>> = vec![vec![]; self.faces.len()];
        let mut outs: Vec<Vec<(usize, f64)>> = vec![vec![]; self.faces.len()];
        let mut ways: Vec<usize> = self.crossed.keys().copied().collect();
        ways.sort_unstable();
        for &w in &ways {
            for (forward, list) in [(true, &mut ins), (false, &mut outs)] {
                for (n, b) in self.spread(&[w], forward, limit, false).into_iter().enumerate() {
                    if let Some((_, d)) = b.filter(|_| !self.crossed.contains_key(&n)) {
                        list[n].push((w, d));
                    }
                }
            }
        }
        let mut out = HashMap::new();
        for n in 0..self.faces.len() {
            if self.crossed.contains_key(&n) {
                continue;
            }
            if self.reached[n] && self.back[n].is_none() {
                out.insert(self.faces[n], Stray::Pit);
                continue;
            }
            let skips = ins[n].iter().any(|&(a, da)| outs[n].iter().any(|&(b, db)| route.gap_any(&self.crossed[&a], &self.crossed[&b]) - da - db > gain));
            if skips {
                out.insert(self.faces[n], Stray::Shortcut);
            }
        }
        out
    }
}
