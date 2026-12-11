//! 所有路线模式共用的几何约束；输入和输出一律使用 BD-09。

use super::geo::{distance, m_per_deg_lat, m_per_deg_lng};
use crate::error::{Error, ErrorKind};

type Point = (f64, f64);

/// 一次规划固定的围栏、障碍物和起终点。
#[derive(Debug, Clone, Default)]
pub struct RouteConstraints {
    /// 允许活动的围栏；空数组表示没有官方边界。
    pub fence: Vec<Point>,
    /// 与主围栏共同构成允许区域的重叠围栏，按并集校验。
    pub extra_fences: Vec<Vec<Point>>,
    /// 已归一到 BD-09 的建筑、水体和手绘禁区。
    pub blockers: Vec<Vec<Point>>,
    /// 必须保留的起点。
    pub start: Option<Point>,
    /// 必须保留的终点；闭环时等于起点。
    pub end: Option<Point>,
}

fn interpolate(a: Point, b: Point, t: f64) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn edge_distance(p: Point, a: Point, b: Point) -> f64 {
    let lat = m_per_deg_lat(p.0);
    let lng = m_per_deg_lng(p.0);
    let (ax, ay) = ((a.1 - p.1) * lng, (a.0 - p.0) * lat);
    let (dx, dy) = ((b.1 - a.1) * lng, (b.0 - a.0) * lat);
    let norm = dx * dx + dy * dy;
    let t = if norm > 1e-12 {
        (-(ax * dx + ay * dy) / norm).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (ax + t * dx).hypot(ay + t * dy)
}

fn on_boundary(ring: &[Point], p: Point) -> bool {
    (0..ring.len()).any(|i| edge_distance(p, ring[i], ring[(i + 1) % ring.len()]) < 0.005)
}

/// 判断点是否在围栏内部或边界上，避免边界数值误差被当成越界。
#[must_use]
pub fn inside_or_boundary(ring: &[Point], p: Point) -> bool {
    ring.len() >= 3 && (super::fence_route::contains(ring, p.0, p.1) || on_boundary(ring, p))
}

/// 为缺省锚点找一个实际位于多边形内的位置，凹多边形的顶点均值可能在外部。
#[must_use]
pub fn interior_anchor(ring: &[Point]) -> Option<Point> {
    if ring.len() < 3 || ring.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return None;
    }
    let count = u32::try_from(ring.len()).ok()?;
    let mean = ring.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    let mean = (mean.0 / f64::from(count), mean.1 / f64::from(count));
    if super::fence_route::contains(ring, mean.0, mean.1) && !on_boundary(ring, mean) {
        return Some(mean);
    }
    let mut rows: Vec<_> = ring.iter().map(|p| p.0).collect();
    rows.sort_by(f64::total_cmp);
    rows.dedup();
    let mut best = None;
    let mut width = 0.0;
    for pair in rows.windows(2) {
        let lat = f64::midpoint(pair[0], pair[1]);
        let mut crossings = Vec::new();
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            if (a.0 > lat) != (b.0 > lat) {
                crossings.push(a.1 + (lat - a.0) / (b.0 - a.0) * (b.1 - a.1));
            }
        }
        crossings.sort_by(f64::total_cmp);
        for pair in crossings.as_chunks::<2>().0 {
            if pair[1] - pair[0] > width {
                width = pair[1] - pair[0];
                best = Some((lat, f64::midpoint(pair[0], pair[1])));
            }
        }
    }
    best
}

fn cuts(a: Point, b: Point, ring: &[Point]) -> Vec<f64> {
    let lat = m_per_deg_lat(a.0);
    let lng = m_per_deg_lng(a.0);
    let r = ((b.1 - a.1) * lng, (b.0 - a.0) * lat);
    let cross = |u: Point, v: Point| u.0 * v.1 - u.1 * v.0;
    let mut result = vec![0.0, 1.0];
    for i in 0..ring.len() {
        let c = ring[i];
        let d = ring[(i + 1) % ring.len()];
        let q = ((c.1 - a.1) * lng, (c.0 - a.0) * lat);
        let s = ((d.1 - c.1) * lng, (d.0 - c.0) * lat);
        let denom = cross(r, s);
        if denom.abs() > 1e-9 {
            let t = cross(q, s) / denom;
            let u = cross(q, r) / denom;
            if (-1e-9..=1.0 + 1e-9).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&u) {
                result.push(t.clamp(0.0, 1.0));
            }
        } else if cross(q, r).abs() < 1e-7 {
            let norm = r.0 * r.0 + r.1 * r.1;
            if norm > 1e-12 {
                for v in [q, (q.0 + s.0, q.1 + s.1)] {
                    result.push(((v.0 * r.0 + v.1 * r.1) / norm).clamp(0.0, 1.0));
                }
            }
        }
    }
    result.sort_by(f64::total_cmp);
    result.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    result
}

/// 对完整线段做围栏裁剪，包括两端在外、中间在内和凹形围栏的情况。
#[must_use]
pub fn clip_segment(a: Point, b: Point, ring: &[Point]) -> Vec<(Point, Point)> {
    cuts(a, b, ring)
        .windows(2)
        .filter_map(|pair| {
            let middle = interpolate(a, b, f64::midpoint(pair[0], pair[1]));
            inside_or_boundary(ring, middle)
                .then(|| (interpolate(a, b, pair[0]), interpolate(a, b, pair[1])))
        })
        .collect()
}

fn overlaps(a: Point, b: Point, ring: &[Point], pad_m: f64) -> bool {
    let dy = pad_m / m_per_deg_lat(a.0);
    let dx = pad_m / m_per_deg_lng(a.0);
    let bounds = super::roadnet::bbox_of(ring, 0.0);
    bounds.0 <= a.0.max(b.0) + dy
        && bounds.2 >= a.0.min(b.0) - dy
        && bounds.1 <= a.1.max(b.1) + dx
        && bounds.3 >= a.1.min(b.1) - dx
}

impl RouteConstraints {
    fn fences(&self) -> impl Iterator<Item = &[Point]> {
        std::iter::once(self.fence.as_slice())
            .chain(self.extra_fences.iter().map(Vec::as_slice))
            .filter(|ring| ring.len() >= 3)
    }

    fn inside_fences(&self, point: Point) -> bool {
        (self.fence.is_empty() && self.extra_fences.is_empty())
            || self.fences().any(|ring| inside_or_boundary(ring, point))
    }

    /// 点是否满足统一几何约束。
    #[must_use]
    pub fn allows_point(&self, p: Point) -> bool {
        (-90.0..=90.0).contains(&p.0)
            && (-180.0..=180.0).contains(&p.1)
            && self.inside_fences(p)
            && !self.blockers.iter().any(|ring| inside_or_boundary(ring, p))
    }

    /// 完整线段是否留在围栏内且不穿过障碍物，不能仅检查两个端点。
    #[must_use]
    pub fn allows_segment(&self, a: Point, b: Point) -> bool {
        if !self.allows_point(a) || !self.allows_point(b) {
            return false;
        }
        let mut boundary_cuts: Vec<_> = self.fences().flat_map(|ring| cuts(a, b, ring)).collect();
        boundary_cuts.sort_by(f64::total_cmp);
        boundary_cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-9);
        if boundary_cuts
            .windows(2)
            .any(|pair| !self.inside_fences(interpolate(a, b, f64::midpoint(pair[0], pair[1]))))
        {
            return false;
        }
        !self
            .blockers
            .iter()
            .filter(|ring| overlaps(a, b, ring, 0.0))
            .any(|ring| {
                let cuts = cuts(a, b, ring);
                cuts.iter()
                    .any(|&t| inside_or_boundary(ring, interpolate(a, b, t)))
                    || cuts.windows(2).any(|pair| {
                        inside_or_boundary(ring, interpolate(a, b, f64::midpoint(pair[0], pair[1])))
                    })
            })
    }

    /// 在围栏和障碍物约束下连接两点；无可行路径时明确失败。
    ///
    /// # Errors
    /// 起终点落在禁区、图过大或几何不连通时返回错误。
    pub fn connect(&self, a: Point, b: Point) -> Result<Vec<Point>, Error> {
        if !self.allows_point(a) || !self.allows_point(b) {
            return Err(ErrorKind::fence(
                "起点、终点或必经点落在围栏外/建筑禁区内，请检查位置与禁区标注".into(),
            ));
        }
        if self.allows_segment(a, b) {
            return Ok(vec![a, b]);
        }
        let mut nodes = vec![a, b];
        nodes.extend(
            self.fences()
                .flatten()
                .copied()
                .filter(|p| self.allows_point(*p)),
        );
        for ring in self
            .blockers
            .iter()
            .filter(|ring| overlaps(a, b, ring, 100.0))
        {
            for &p in ring {
                for direction in 0..8 {
                    let angle = f64::from(direction) * std::f64::consts::FRAC_PI_4;
                    let q = (
                        p.0 + angle.sin() * 3.0 / m_per_deg_lat(p.0),
                        p.1 + angle.cos() * 3.0 / m_per_deg_lng(p.0),
                    );
                    if self.allows_point(q) {
                        nodes.push(q);
                    }
                }
            }
        }
        if nodes.len() > 1024 {
            return Err(ErrorKind::fence(
                "局部避障图超过 1024 个候选点，请缩小规划范围或简化禁区轮廓".into(),
            ));
        }
        let mut costs = vec![f64::INFINITY; nodes.len()];
        let mut prev = vec![None; nodes.len()];
        let mut visited = vec![false; nodes.len()];
        costs[0] = 0.0;
        for _ in 0..nodes.len() {
            let Some(i) = (0..nodes.len())
                .filter(|&i| !visited[i] && costs[i].is_finite())
                .min_by(|&i, &j| costs[i].total_cmp(&costs[j]))
            else {
                break;
            };
            if i == 1 {
                break;
            }
            visited[i] = true;
            for j in 0..nodes.len() {
                if visited[j] {
                    continue;
                }
                let cost = costs[i] + distance(nodes[i], nodes[j]);
                if cost < costs[j] && self.allows_segment(nodes[i], nodes[j]) {
                    costs[j] = cost;
                    prev[j] = Some(i);
                }
            }
        }
        if !costs[1].is_finite() {
            return Err(ErrorKind::fence(
                "起终点之间没有找到满足围栏和建筑约束的连接，已停止生成".into(),
            ));
        }
        let mut result = vec![b];
        let mut index = 1;
        while let Some(parent) = prev[index] {
            result.push(nodes[parent]);
            index = parent;
        }
        result.reverse();
        Ok(result)
    }

    /// 修复所有分支的几何连接并保留指定起终点；非法中间点不会被强行保留。
    ///
    /// # Errors
    /// 端点或任意连接不可行时返回错误。
    pub fn repair(&self, path: &[Point], step_m: f64) -> Result<Vec<Point>, Error> {
        if path.len() < 2 || !step_m.is_finite() || step_m <= 0.0 {
            return Err(ErrorKind::fence("路线或采样步长无效".into()));
        }
        let start = self.start.unwrap_or(path[0]);
        let end = self.end.unwrap_or(path[path.len() - 1]);
        let mut controls = vec![start];
        controls.extend(path.iter().copied().filter(|p| self.allows_point(*p)));
        controls.push(end);
        let mut out = vec![start];
        for next in controls.into_iter().skip(1) {
            let last = out[out.len() - 1];
            if distance(last, next) < 0.001 {
                continue;
            }
            let connection = self.connect(last, next)?;
            for pair in connection.windows(2) {
                let segments = (distance(pair[0], pair[1]) / step_m).ceil().max(1.0);
                if segments > 100_000.0 || out.len() > 200_000 {
                    return Err(ErrorKind::fence("连接路线过长，已停止生成".into()));
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "已检查有限正数及点数上限"
                )]
                let segments = segments as u32;
                for i in 1..=segments {
                    out.push(interpolate(
                        pair[0],
                        pair[1],
                        f64::from(i) / f64::from(segments),
                    ));
                }
            }
        }
        if let Some(last) = out.last_mut() {
            *last = end;
        }
        self.validate(&out)?;
        Ok(out)
    }

    /// 最终验收；任何采样或平滑操作之后都可复用此检查。
    ///
    /// # Errors
    /// 路线不连续、越界、穿楼或起终点被移动时返回错误。
    pub fn validate(&self, path: &[Point]) -> Result<(), Error> {
        if path.len() < 2 {
            return Err(ErrorKind::fence("有效路线点不足".into()));
        }
        let start_err = self.start.map_or(0.0, |p| distance(p, path[0]));
        let end_err = self.end.map_or(0.0, |p| distance(p, path[path.len() - 1]));
        if start_err > 0.05 || end_err > 0.05 {
            return Err(ErrorKind::fence(format!(
                "最终路线起终点偏离设定位置（起点偏差 {start_err:.2}m，终点偏差 {end_err:.2}m）"
            )));
        }
        if let Some(index) = path
            .windows(2)
            .position(|pair| !self.allows_segment(pair[0], pair[1]))
        {
            return Err(ErrorKind::fence(format!(
                "最终路线第 {} 段穿过建筑/禁区或围栏外部，已停止生成；请调整路线或增加时长以容纳拐角",
                index + 1
            )));
        }
        Ok(())
    }

    /// 报文序列化再反解后的几何验收。
    ///
    /// 提交报文会将 BD-09 转为 7 位小数的 GCJ-02，`verify_view` 再反算回 BD-09；
    /// 这一非迭代逆变换叠加小数截断在中国境内会产生约 0.05~0.23m 的固有漂移，
    /// 直接拿纯 BD-09 的 0.05m / 0.005m 阈值硬卡反解点列会导致全国绝大部分坐标
    /// 误报「起终点偏离」或边界顶点越界。
    ///
    /// 这里先对送检前的 BD-09 轨迹 `expected` 执行严格的 [`Self::validate`]，再核对
    /// 反解点列 `decoded` 点数一致且逐点偏移不超过 `max_drift_m`，既容忍坐标系往返
    /// 精度损失，也能抓出报文阶段的坐标系错位、丢点或改点。
    ///
    /// # Errors
    /// 送检前轨迹违反几何约束、反解点数不一致，或任意点偏移超过 `max_drift_m` 时返回错误。
    pub fn validate_roundtrip(
        &self,
        expected: &[Point],
        decoded: &[Point],
        max_drift_m: f64,
    ) -> Result<(), Error> {
        if !max_drift_m.is_finite() || max_drift_m < 0.0 {
            return Err(ErrorKind::fence("序列化校验容差无效".into()));
        }
        self.validate(expected)?;
        if decoded.len() != expected.len() {
            return Err(ErrorKind::fence(format!(
                "报文反解点数与规划不一致（规划 {} 点，反解 {} 点）",
                expected.len(),
                decoded.len()
            )));
        }
        for (index, (&want, &got)) in expected.iter().zip(decoded.iter()).enumerate() {
            let drift = distance(want, got);
            if !drift.is_finite() || drift > max_drift_m {
                return Err(ErrorKind::fence(format!(
                    "报文反解第 {} 点偏离规划轨迹 {drift:.2}m（容差 {max_drift_m:.2}m），疑似坐标转换或序列化异常",
                    index + 1
                )));
            }
        }
        Ok(())
    }

    /// 在保持采样点数量、起终点及必经点坐标的前提下修复采样后的切角。
    ///
    /// # Errors
    /// 时间网格的点数不足以容纳必要拐角时返回错误，不增加或伪造时间戳。
    pub fn repair_samples(&self, path: &[Point], protected: &[Point]) -> Result<Vec<Point>, Error> {
        if self.validate(path).is_ok() {
            return Ok(path.to_vec());
        }
        if path.len() < 2 {
            return Err(ErrorKind::fence("采样点不足".into()));
        }
        let is_fixed = |p: Point| protected.iter().any(|q| distance(p, *q) <= 0.05);
        let mut controls = Vec::new();
        for (i, &point) in path.iter().enumerate() {
            if self.allows_point(point) {
                controls.push(point);
            } else if i == 0 || i + 1 == path.len() || is_fixed(point) {
                return Err(ErrorKind::fence("固定采样点与围栏或建筑约束冲突".into()));
            }
        }
        let mut repaired = vec![controls[0]];
        for pair in controls.windows(2) {
            repaired.extend(self.connect(pair[0], pair[1])?.into_iter().skip(1));
        }
        while repaired.len() > path.len() {
            let candidate = (1..repaired.len() - 1)
                .filter(|&i| {
                    !is_fixed(repaired[i]) && self.allows_segment(repaired[i - 1], repaired[i + 1])
                })
                .min_by(|&i, &j| {
                    let loss = |k: usize| {
                        distance(repaired[k - 1], repaired[k])
                            + distance(repaired[k], repaired[k + 1])
                            - distance(repaired[k - 1], repaired[k + 1])
                    };
                    loss(i).total_cmp(&loss(j))
                });
            let Some(index) = candidate else {
                return Err(ErrorKind::fence(
                    "当前时长的采样点数不足以同时保留必经点并绕开建筑，请增加时长或调整路线".into(),
                ));
            };
            repaired.remove(index);
        }
        while repaired.len() < path.len() {
            let index = (0..repaired.len() - 1)
                .max_by(|&i, &j| {
                    distance(repaired[i], repaired[i + 1])
                        .total_cmp(&distance(repaired[j], repaired[j + 1]))
                })
                .unwrap_or(0);
            repaired.insert(
                index + 1,
                interpolate(repaired[index], repaired[index + 1], 0.5),
            );
        }
        self.validate(&repaired)?;
        Ok(repaired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        (
            30.0 + y / m_per_deg_lat(30.0),
            104.0 + x / m_per_deg_lng(30.0),
        )
    }

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
        vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)]
    }

    fn u_fence() -> Vec<Point> {
        [
            (0., 0.),
            (100., 0.),
            (100., 100.),
            (70., 100.),
            (70., 30.),
            (30., 30.),
            (30., 100.),
            (0., 100.),
        ]
        .into_iter()
        .map(|(x, y)| p(x, y))
        .collect()
    }

    #[test]
    fn overlapping_fences_allow_union_without_crossing_gaps() {
        let mut c = RouteConstraints {
            fence: rectangle(0., 0., 60., 100.),
            extra_fences: vec![rectangle(40., 0., 100., 100.)],
            ..Default::default()
        };
        assert!(c.allows_segment(p(10., 50.), p(90., 50.)));
        c.extra_fences = vec![rectangle(70., 0., 100., 100.)];
        assert!(!c.allows_segment(p(10., 50.), p(90., 50.)));
        assert!(c.connect(p(10., 50.), p(90., 50.)).is_err());
    }

    #[test]
    fn detects_crossing_building_even_with_both_endpoints_outside() {
        let c = RouteConstraints {
            blockers: vec![rectangle(40., -10., 60., 10.)],
            ..Default::default()
        };
        assert!(c.allows_point(p(0., 0.)) && c.allows_point(p(100., 0.)));
        assert!(!c.allows_segment(p(0., 0.), p(100., 0.)));
        let route = c.connect(p(0., 0.), p(100., 0.)).unwrap();
        assert!(route.len() > 2);
        c.validate(&route).unwrap();
        assert!(super::super::geo::path_length(&route) > 100.0);
    }

    #[test]
    fn grazing_building_corner_is_rejected() {
        let c = RouteConstraints {
            blockers: vec![rectangle(40., 0., 60., 20.)],
            ..Default::default()
        };
        assert!(!c.allows_segment(p(20., 20.), p(60., -20.)));
        assert!(!c.allows_segment(p(0., 0.), p(100., 0.)));
    }

    #[test]
    fn concave_fence_rejects_shortcut_and_finds_internal_connection() {
        let c = RouteConstraints {
            fence: u_fence(),
            ..Default::default()
        };
        let (a, b) = (p(10., 80.), p(90., 80.));
        assert!(!c.allows_segment(a, b));
        let route = c.connect(a, b).unwrap();
        c.validate(&route).unwrap();
        assert!(super::super::geo::path_length(&route) > 140.0);
        let parts = clip_segment(a, b, &c.fence);
        assert_eq!(parts.len(), 2);
        for (a, b) in parts {
            assert!(c.allows_segment(a, b));
        }
    }

    #[test]
    fn clips_segment_with_both_endpoints_outside() {
        let ring = rectangle(0., 0., 100., 100.);
        let parts = clip_segment(p(-20., 50.), p(120., 50.), &ring);
        assert_eq!(parts.len(), 1);
        assert!((distance(parts[0].0, parts[0].1) - 100.).abs() < 0.1);
    }

    #[test]
    fn repair_preserves_anchors_and_routes_final_connection_around_building() {
        let c = RouteConstraints {
            fence: rectangle(-20., -40., 120., 40.),
            extra_fences: Vec::new(),
            blockers: vec![rectangle(40., -10., 60., 10.)],
            start: Some(p(0., 0.)),
            end: Some(p(100., 0.)),
        };
        let route = c.repair(&[p(10., 0.), p(50., 0.), p(90., 0.)], 5.).unwrap();
        assert_eq!(route[0], c.start.unwrap());
        assert_eq!(*route.last().unwrap(), c.end.unwrap());
        c.validate(&route).unwrap();
    }

    #[test]
    fn closed_route_returns_to_exact_start() {
        let a = p(0., 0.);
        let c = RouteConstraints {
            start: Some(a),
            end: Some(a),
            ..Default::default()
        };
        let route = c
            .repair(&[p(10., 0.), p(20., 20.), p(30., 0.)], 5.)
            .unwrap();
        assert_eq!(route[0], a);
        assert_eq!(*route.last().unwrap(), a);
    }

    #[test]
    fn impossible_or_blocked_anchor_fails_instead_of_moving_anchor() {
        let c = RouteConstraints {
            fence: rectangle(0., 0., 100., 100.),
            blockers: vec![rectangle(45., -10., 55., 110.)],
            ..Default::default()
        };
        assert!(c.connect(p(10., 50.), p(90., 50.)).is_err());
        assert!(c.connect(p(50., 50.), p(90., 50.)).is_err());
        assert!(c.connect(p(-10., 50.), p(90., 50.)).is_err());
    }

    #[test]
    fn final_samples_preserve_count_endpoints_and_checkpoint() {
        let path = vec![
            p(0., 0.),
            p(10., 0.),
            p(20., 0.),
            p(30., 0.),
            p(70., 0.),
            p(80., 0.),
            p(90., 0.),
            p(100., 0.),
        ];
        let cp = path[1];
        let c = RouteConstraints {
            blockers: vec![rectangle(40., -10., 60., 10.)],
            start: Some(path[0]),
            end: path.last().copied(),
            ..Default::default()
        };
        let safe = c.repair_samples(&path, &[cp]).unwrap();
        assert_eq!(safe.len(), path.len());
        assert!(safe.contains(&cp));
        c.validate(&safe).unwrap();
    }

    #[test]
    fn insufficient_sample_budget_is_an_error() {
        let c = RouteConstraints {
            blockers: vec![rectangle(40., -10., 60., 10.)],
            ..Default::default()
        };
        assert!(c.repair_samples(&[p(0., 0.), p(100., 0.)], &[]).is_err());
    }

    #[test]
    fn concave_fence_default_anchor_is_inside() {
        let ring = u_fence();
        let anchor = interior_anchor(&ring).unwrap();
        assert!(inside_or_boundary(&ring, anchor));
        assert!(!on_boundary(&ring, anchor));
        assert!(interior_anchor(&[p(0., 0.), p(1., 0.), p(2., 0.)]).is_none());
    }

    #[test]
    fn validate_roundtrip_tolerates_bd09_gcj02_precision_and_catches_real_drift() {
        let roundtrip = |pt: Point| -> Point {
            let (glat, glng) = crate::api::coord::bd09_to_gcj02(pt.0, pt.1);
            let glat = (glat * 1e7).round() / 1e7;
            let glng = (glng * 1e7).round() / 1e7;
            crate::api::coord::gcj02_to_bd09(glat, glng)
        };
        for base in [
            (34.226_782, 117.207_937),
            (30.0, 104.0),
            (39.9, 116.4),
            (45.75, 126.63),
        ] {
            let dlat = 50.0 / m_per_deg_lat(base.0);
            let dlng = 50.0 / m_per_deg_lng(base.0);
            // 故意让路线经过围栏边界顶点，验证 0.1~0.2m 往返漂移不会误判越界。
            let fence = vec![
                base,
                (base.0, base.1 + dlng),
                (base.0 + dlat, base.1 + dlng),
                (base.0 + dlat, base.1),
            ];
            let expected = vec![
                base,
                (base.0, base.1 + dlng),
                (base.0 + dlat, base.1 + dlng),
            ];
            let decoded: Vec<_> = expected.iter().copied().map(roundtrip).collect();
            let c = RouteConstraints {
                fence,
                start: Some(expected[0]),
                end: Some(expected[2]),
                ..Default::default()
            };
            // 纯 validate 在这些坐标上会因 0.06~0.13m 往返误差而误拒；validate_roundtrip 应放行。
            c.validate_roundtrip(&expected, &decoded, 0.5).unwrap();

            // 丢点或坐标错位（未转坐标系）必须拦住。
            assert!(c.validate_roundtrip(&expected, &decoded[..2], 0.5).is_err());
            let mut shifted = decoded.clone();
            shifted[0] = crate::api::coord::bd09_to_gcj02(expected[0].0, expected[0].1);
            assert!(c.validate_roundtrip(&expected, &shifted, 0.5).is_err());
        }
    }
}
