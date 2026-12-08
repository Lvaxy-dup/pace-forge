#![allow(
    clippy::needless_pass_by_value,
    reason = "参数按值收是路由处理器统一约定"
)]

//! 常用路线预设库：持久化保存校园路线、起终点、海拔、配速与手绘点位，
//! 支持一键加载与反向跑（降低轨迹同向重合度）。

use crate::api::session;
use crate::error::{Error, ErrorKind};
use crate::web::http::{json_err, json_err_kind, json_ok};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// 最多保存 50 条预设，避免本地文件无限膨胀。
const MAX_PRESETS: usize = 50;
/// 单条手绘路线最多 5000 个顶点。
const MAX_CUSTOM_POINTS: usize = 5_000;

/// 一条可复用的刷跑路线预设。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoutePreset {
    /// 预设唯一 ID。
    pub id: String,
    /// 展示名称（如「东区操场 2km」「南门环线」）。
    pub name: String,
    /// 跑法：`1` 记分跑 / `4` 户外跑。
    #[serde(default = "default_sport_type")]
    pub sport_type: u8,
    /// 路线模式：`free` / `stadium` / `draw`。
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 操场道次（1–8）。
    #[serde(default = "default_lane")]
    pub lane: u8,
    /// 目标里程（km）。
    pub distance: f64,
    /// 配速下限（分/km）。
    pub pace_min: f64,
    /// 配速上限（分/km）。
    pub pace_max: f64,
    /// 可选最低海拔（m）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_min: Option<f64>,
    /// 可选最高海拔（m）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_max: Option<f64>,
    /// 可选定位起点纬度（GCJ-02）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_lat: Option<f64>,
    /// 可选定位起点经度（GCJ-02）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_lng: Option<f64>,
    /// 可选自定义终点纬度（GCJ-02）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_lat: Option<f64>,
    /// 可选自定义终点经度（GCJ-02）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_lng: Option<f64>,
    /// 是否跳过路网走纯几何。
    #[serde(default)]
    pub no_roads: bool,
    /// 可选手绘轨迹点 `[[lat, lng], ...]`。
    #[serde(default)]
    pub custom_path: Vec<[f64; 2]>,
    /// 最后更新时间戳（毫秒）。
    #[serde(default)]
    pub updated_at_ms: i64,
}

fn default_sport_type() -> u8 {
    1
}

fn default_mode() -> String {
    "free".to_string()
}

fn default_lane() -> u8 {
    1
}

/// 从指定数据目录读取路线预设列表（文件不存在或损坏时返回空列表）。
#[must_use]
pub(crate) fn load_presets_in(dir: &Path) -> Vec<RoutePreset> {
    let path = dir.join("presets.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<RoutePreset>>(&raw).unwrap_or_default()
}

/// 将路线预设列表原子落盘到指定数据目录（权限 0600）。
pub(crate) fn save_presets_in(dir: &Path, list: &[RoutePreset]) -> Result<(), Error> {
    let text = serde_json::to_string_pretty(list)
        .map_err(|e| ErrorKind::client(format!("序列化路线预设失败: {e}")))?;
    session::write_file_private(&dir.join("presets.json"), text.as_bytes())
}

fn validate_preset(p: &mut RoutePreset) -> Result<(), Error> {
    p.name = p.name.trim().to_string();
    if p.name.is_empty() || p.name.chars().count() > 60 {
        return Err(ErrorKind::client("预设名称需在 1~60 字之间".into()));
    }
    if !(0.5..=42.0).contains(&p.distance) || !p.distance.is_finite() {
        return Err(ErrorKind::client("里程需在 0.5~42 km 之间".into()));
    }
    if !(2.0..=15.0).contains(&p.pace_min)
        || !(2.0..=15.0).contains(&p.pace_max)
        || p.pace_max < p.pace_min
    {
        return Err(ErrorKind::client("配速区间不合法".into()));
    }
    if !matches!(p.sport_type, 1 | 4) {
        return Err(ErrorKind::client("跑法只支持 1（记分跑）或 4（户外跑）".into()));
    }
    if !matches!(
        p.mode.as_str(),
        "free" | "stadium" | "stadium_spatial" | "draw"
    ) {
        return Err(ErrorKind::client(
            "路线模式只支持 free / stadium / stadium_spatial / draw".into(),
        ));
    }
    if p.custom_path.len() > MAX_CUSTOM_POINTS {
        return Err(ErrorKind::client(format!(
            "手绘轨迹点数不能超过 {MAX_CUSTOM_POINTS}"
        )));
    }
    for pt in &p.custom_path {
        if !(-90.0..=90.0).contains(&pt[0]) || !(-180.0..=180.0).contains(&pt[1]) {
            return Err(ErrorKind::client("手绘轨迹包含非法经纬度".into()));
        }
    }
    p.lane = p.lane.clamp(1, 8);
    if p.id.trim().is_empty() {
        p.id = crate::api::client::uuid_v4();
    } else {
        p.id = p.id.trim().to_string();
    }
    p.updated_at_ms = crate::crypto::envelope::now_ms();
    Ok(())
}

/// 获取全部路线预设：`GET /api/presets`。
pub(crate) fn handle_presets_get(request: tiny_http::Request) -> Result<(), Error> {
    let mut items = load_presets_in(&session::data_dir());
    items.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
    json_ok(request, json!({ "count": items.len(), "items": items }))
}

/// 新建或更新路线预设：`POST /api/presets`。
pub(crate) fn handle_presets_save(request: tiny_http::Request, body: &Value) -> Result<(), Error> {
    let mut preset: RoutePreset = match serde_json::from_value(body.clone()) {
        Ok(p) => p,
        Err(e) => return json_err(request, &format!("预设参数格式错误: {e}")),
    };
    if let Err(e) = validate_preset(&mut preset) {
        return json_err_kind(request, &e);
    }

    let dir = session::data_dir();
    let mut list = load_presets_in(&dir);
    if let Some(slot) = list.iter_mut().find(|x| x.id == preset.id) {
        *slot = preset.clone();
    } else {
        if list.len() >= MAX_PRESETS {
            return json_err(
                request,
                &format!("最多保存 {MAX_PRESETS} 条路线预设，请先删除旧预设"),
            );
        }
        list.push(preset.clone());
    }
    if let Err(e) = save_presets_in(&dir, &list) {
        return json_err_kind(request, &e);
    }
    json_ok(request, json!({ "preset": preset, "count": list.len() }))
}

/// 删除一条路线预设：`DELETE /api/presets/{id}`。
pub(crate) fn handle_presets_delete(
    request: tiny_http::Request,
    id: &str,
) -> Result<(), Error> {
    let dir = session::data_dir();
    let mut list = load_presets_in(&dir);
    let before = list.len();
    list.retain(|x| x.id != id);
    let removed = list.len() != before;
    if removed && let Err(e) = save_presets_in(&dir, &list) {
        return json_err_kind(request, &e);
    }
    json_ok(request, json!({ "removed": removed, "count": list.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;

    #[test]
    fn preset_roundtrip_save_and_load() {
        let dir = TestDir::new("presets");
        let mut p = RoutePreset {
            id: String::new(),
            name: "东区操场 2km".into(),
            sport_type: 1,
            mode: "stadium".into(),
            lane: 2,
            distance: 2.0,
            pace_min: 5.8,
            pace_max: 6.5,
            alt_min: Some(45.0),
            alt_max: Some(55.0),
            center_lat: Some(30.67),
            center_lng: Some(104.06),
            end_lat: None,
            end_lng: None,
            no_roads: false,
            custom_path: Vec::new(),
            updated_at_ms: 0,
        };
        validate_preset(&mut p).unwrap();
        assert!(!p.id.is_empty());
        save_presets_in(dir.home(), &[p.clone()]).unwrap();
        let loaded = load_presets_in(dir.home());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "东区操场 2km");
    }
}
