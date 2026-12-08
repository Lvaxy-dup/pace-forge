#![allow(
    clippy::cast_precision_loss,
    reason = "整数转浮点是距离、像素与计数口径，值域远小于 2^53"
)]
#![allow(
    clippy::needless_pass_by_value,
    reason = "参数按值收是接口约定（axum 提取器 / marker 语义），改引用会引入不必要的生命周期"
)]

//! `/api/points` `/api/fences` `/api/blockers`：点位、围栏与手绘禁区。

use crate::error::Error;
use crate::web::dto::map_data::BlockersForm;
use crate::web::http::{json_err, json_err_kind, json_ok, query_param};
use crate::web::state::{Shared, lock_state};
use serde_json::{Value, json};

/// 只查围栏 + 打卡点，不生成轨迹。
///
/// 以前围栏和打卡点**只**出现在 `/api/plan` 的响应里，也就是说用户得先
/// 画一条线、跑完一次规划才能看见自己学校的电子围栏和必到点在哪儿——
/// issue #3 里「得先在手绘图上生成轨迹之后才能看到点位」说的就是这个。
/// 查点位本身是一次只读的 GET，没理由绑在规划上。
///
/// 锚点优先级：query 的 `lat`/`lng` > 围栏质心。两边都没有就没法查
/// （服务端必须知道你在哪个校区），明确报错而不是猜一个坐标。
pub(crate) fn handle_points(
    request: tiny_http::Request,
    state: Shared,
    query: &str,
) -> Result<(), Error> {
    let client = {
        let st = lock_state(&state);
        if !st.logged_in() {
            return json_err(request, "请先登录");
        }
        let Some(c) = st.client() else {
            return json_err(request, "当前账号没有可用会话，请重新登录");
        };
        c.clone()
    };

    // 围栏：能拿到就一起返回（画图要它），拿不到也不阻断查点位
    let fences = crate::api::fence::fetch_fences(&client).unwrap_or_default();

    // 锚点（内部 BD-09）：query 优先，其次围栏质心
    let lat = query_param(query, "lat").and_then(|v| v.parse::<f64>().ok());
    let lng = query_param(query, "lng").and_then(|v| v.parse::<f64>().ok());
    let anchor = match (lat, lng) {
        (Some(a), Some(b)) if !(a == 0.0 && b == 0.0) => {
            // query 给的是底图坐标（GCJ-02），内部统一落到 BD-09（点位接口发送前再转回 GCJ-02）
            let (ba, bo) = crate::api::coord::gcj02_to_bd09(a, b);
            (ba, bo, "query".to_string())
        }
        _ => {
            let Some(f) = fences.iter().find(|f| f.ring.len() >= 3) else {
                return json_err(
                    request,
                    "拿不到校区围栏，也没有给锚点：请在「纬度/经度」里填学校坐标再查",
                );
            };
            let n = f.ring.len() as f64;
            let a = f.ring.iter().map(|p| p.0).sum::<f64>() / n;
            let b = f.ring.iter().map(|p| p.1).sum::<f64>() / n;
            (a, b, format!("围栏「{}」质心", f.name))
        }
    };

    // 按锚点挑选命中的围栏，避免多校区学校总是回第一个围栏
    let picked = if fences.is_empty() {
        None
    } else {
        crate::api::fence::select_by_anchor(&fences, (anchor.0, anchor.1), -1).ok()
    };
    let ring_to_gcj = |ring: &[(f64, f64)]| -> Vec<Value> {
        ring.iter()
            .map(|&(la, lo)| {
                let (gl, go) = crate::api::coord::bd09_to_gcj02(la, lo);
                json!([gl, go])
            })
            .collect()
    };
    let fence_json = picked
        .as_ref()
        .map(|pk| {
            let ring = pk.selected.polygons.first().cloned().unwrap_or_default();
            json!({
                "id": pk.selected.fence_id,
                "runAreaId": pk.selected.run_area_id,
                "name": pk.selected.name,
                "fallback": pk.fallback,
                "distance": pk.distance_m,
                "ringGcj": ring_to_gcj(&ring),
                "ring": ring,
                "allPolygonsGcj": pk.selected.polygons.iter().map(|r| ring_to_gcj(r)).collect::<Vec<_>>(),
            })
        })
        .or_else(|| {
            fences.first().map(|f| {
                json!({
                    "id": f.id,
                    "name": f.name,
                    "ringGcj": ring_to_gcj(&f.ring),
                    "ring": f.ring,
                })
            })
        });
    let run_area_id = picked
        .as_ref()
        .map(|pk| pk.selected.run_area_id.to_string());

    let distance_m: i64 = query_param(query, "distance")
        .and_then(|v| v.parse::<f64>().ok())
        .map_or(2000, |km| {
            crate::number::round_to_i64(km * 1000.0).unwrap_or(0)
        });

    // 与 flow::stage_points 共用缓存槽：先查点位再生成轨迹时不重复消耗 5 分钟 3 次限流，
    // 且保证前端预览到的打卡点与规划生成的打卡点完全一致。
    match crate::api::points::fetch_points_cached_at(
        &client,
        anchor.0,
        anchor.1,
        run_area_id.as_deref(),
        Some(distance_m),
    ) {
        Ok(ctx) => {
            let points: Vec<Value> = ctx
                .coords
                .iter()
                .enumerate()
                .map(|(i, &(a, b))| {
                    let (ga, go) = ctx.gcj_coords.get(i).copied().unwrap_or((a, b));
                    let raw = ctx.points.get(i);
                    json!({
                        "index": i + 1,
                        "lat": a,
                        "lng": b,
                        "gcjLat": ga,
                        "gcjLng": go,
                        "name": raw
                            .and_then(|r| r.get("pointName"))
                            .and_then(|v| v.as_str())
                            .unwrap_or(""),
                        "isFixed": raw
                            .and_then(|r| r.get("isFixed"))
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(-1),
                    })
                })
                .collect();
            json_ok(
                request,
                json!({
                    "count": points.len(),
                    "points": points,
                    "fence": fence_json,
                    "anchorFrom": anchor.2,
                    "distance": distance_m,
                }),
            )
        }
        Err(e) => json_err_kind(request, &e),
    }
}

pub(crate) fn handle_fences(
    request: tiny_http::Request,
    state: Shared,
    _query: &str,
) -> Result<(), Error> {
    // 先把 client 克隆出来再放锁。Client 是 Clone，网络请求几十秒，
    // 持着 Mutex 做 IO 会让 /api/accounts 之类的请求全部排队，
    // 页面看起来就是「服务假死」。
    let client = {
        let st = lock_state(&state);
        if !st.logged_in() {
            return json_err(request, "请先登录");
        }
        let Some(c) = st.client() else {
            return json_err(request, "当前账号没有可用会话，请重新登录");
        };
        c.clone()
    };
    match crate::api::fence::fetch_fences(&client) {
        Ok(fs) => {
            let list: Vec<Value> = fs
                .iter()
                .map(|f| {
                    // 同上：`ring` 是 BD-09，底图吃 GCJ-02。两个都给，
                    // 前端优先用 `ringGcj`（老前端读 `ring` 也不会崩）。
                    let ring_gcj: Vec<Value> = f
                        .ring
                        .iter()
                        .map(|&(la, lo)| {
                            let (gl, go) = crate::api::coord::bd09_to_gcj02(la, lo);
                            json!([gl, go])
                        })
                        .collect();
                    json!({
                        "id": f.id,
                        "name": f.name,
                        "ring": f.ring,
                        "ringGcj": ring_gcj,
                    })
                })
                .collect();
            json_ok(request, json!({"count": list.len(), "fences": list}))
        }
        Err(e) => json_err_kind(request, &e),
    }
}

// ---------- 真跑：提交 ----------

pub(crate) fn handle_blockers_get(request: tiny_http::Request) -> Result<(), Error> {
    let polys = crate::track::roadnet::load_local_blockers();
    json_ok(
        request,
        json!({
            "count": polys.len(),
            "polys": polys
                .iter()
                .map(|p| p.iter().map(|q| vec![q.0, q.1]).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        }),
    )
}

/// 保存本地手绘禁区。body: {"polys":[[[lat,lng],...], ...]}
///
/// 用法：OSM 在国内校园没有建筑轮廓，规划出来的轨迹会从楼里穿过去。
/// 在地图上把楼圈成矩形，存一份，之后所有规划都会绕开。
pub(crate) fn handle_blockers_put(request: tiny_http::Request, body: &Value) -> Result<(), Error> {
    let form = BlockersForm::parse(body);
    let Some(arr) = form.polys_array() else {
        return json_err(request, "polys 必须是数组");
    };
    let arr = arr.clone();
    if arr.len() > 200 {
        return json_err(request, "禁区最多 200 块");
    }
    let mut polys: Vec<Vec<(f64, f64)>> = Vec::new();
    for poly in arr {
        let Some(pts) = poly.as_array() else {
            return json_err(request, "每块禁区要是 [[lat,lng], ...]");
        };
        let pts: Vec<(f64, f64)> = pts
            .iter()
            .filter_map(|p| {
                let a = p.as_array()?;
                Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
            })
            .collect();
        if pts.len() < 3 {
            return json_err(request, "每块禁区至少要 3 个点");
        }
        for p in &pts {
            if !(-90.0..=90.0).contains(&p.0) || !(-180.0..=180.0).contains(&p.1) {
                return json_err(request, "坐标超出经纬度范围");
            }
        }
        polys.push(pts);
    }
    match crate::track::roadnet::save_local_blockers(&polys) {
        Ok(()) => json_ok(request, json!({"saved": polys.len()})),
        Err(e) => json_err_kind(request, &e),
    }
}
