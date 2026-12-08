#![allow(
    clippy::doc_markdown,
    reason = "文档里这些是专有名词和路径，加反引号会把正文切碎"
)]
#![allow(
    clippy::format_push_string,
    reason = "逐段拼接是为了与真机报文逐字节对齐，换行和分隔由后续片段决定"
)]
#![allow(
    clippy::redundant_closure_for_method_calls,
    reason = "闭包写法与相邻的 map 链一致，换成方法引用会让类型推断更绕"
)]

//! 机型 → `SoC` 表（关 issue #18）。
//!
//! 背景：`cpuModel` 原来一直发 `arm64-v8a`（ABI），真机这里是 `SM8550`
//! 这类芯片代号。表分两层：
//!
//! - `platforms`：芯片平台代号（`ro.board.platform`）→ `SoC` 型号；
//! - `models`：机型 code → 平台代号。`src` 只用来记来源、方便复核，**可以留空**；
//!   留空的条目照样参与查表（`devices` 里会标「未标出处」）。
//!
//! 查表流程：机型 code / 平台代号 → SoC。查不到就退回 ABI，并在日志里说
//! 一句「未收录」——不静默换成别的值。
//!
//! 表是编译进二进制的（`include_str!`），不依赖运行目录，也不需要网络。

use crate::error::{Error, ErrorKind};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// 编译进二进制的人工表（平台 + 带出处的机型 `SoC`）。
const RAW: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/data/devices.json"));

/// 编译进二进制的官方目录（model code → codename / 营销名 / 品牌）。
///
/// 它**只用来认设备，不用来推 `SoC`**：官方目录里没有芯片字段，硬从 codename
/// 猜平台就是编。作用有两个——校验手填的 model code 是否真实存在、
/// 在 `devices` 里把 `2211133C` 显示成「Xiaomi 13 (fuxi)」。
const CATALOG: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/data/device_catalog.json"
));

/// 查不到表时发出去的 `cpuModel` 值。与历史行为一致（ABI），换设备字段
/// 不影响已有账号的 `DeviceId`。
pub const ABI_FALLBACK: &str = "arm64-v8a";

#[derive(Debug, Clone)]
/// 一个 `SoC` 平台。
pub struct Platform {
    /// `SoC` 型号，真机 `cpuModel` 就是这一层（`SM8550`）
    pub soc: String,
    /// 商品名（`骁龙 8 Gen 2`），只用于打印
    pub name: String,
    /// 厂商（`Qualcomm`），只用于打印。
    pub vendor: String,
    /// 该芯片常见搭载的 Android 大版本号（如 `14` / `15`）。
    pub os_version: String,
    /// 该芯片主流上市年份（用于对齐合理安装时间窗）。
    pub release_year: u16,
}

#[derive(Debug, Clone)]
/// 一款内置主流机型档案。
pub struct Model {
    /// 平台代号（`kalama`），再查 `Platform`
    pub platform: String,
    /// 品牌（`Xiaomi`），只用于打印。
    pub brand: String,
    /// 常见营销名（如 `Xiaomi 14`）。
    pub name: String,
    /// 常见 Android 大版本号（如 `14`）。
    pub os_version: String,
    /// 物理分辨率（如 `1200x2670`）。
    pub physic_pixel: String,
    /// 逻辑分辨率（如 `400x890`）。
    pub logic_pixel: String,
    /// 上市年份（如 `2024`）。
    pub release_year: u16,
    /// 出处。空字符串视为「不可信」，`resolve` 不会用它
    pub src: String,
}

/// 绑定机型后联动解析出的整套硬件画像。
#[derive(Debug, Clone)]
pub struct ResolvedDeviceSpec {
    /// 实际发出的 `cpuModel`（如 `SM8650`，未命中时为 `arm64-v8a`）。
    pub cpu_model: String,
    /// 实际发出的 `deviceName`（真实 `Build.MODEL` 或默认 `Android Device`）。
    pub device_name: String,
    /// 实际发出的 `osVersion`（如 `14` / `15`）。
    pub os_version: String,
    /// 实际发出的 `physicPixel`（如 `1200x2670`）。
    pub physic_pixel: String,
    /// 实际发出的 `logicPixel`（如 `400x890`）。
    pub logic_pixel: String,
    /// 机型上市年份（用于合理化 `appInstallTime`）。
    pub release_year: u16,
    /// 是否仍处于 `arm64-v8a` ABI 兜底态。
    pub abi_fallback: bool,
    /// 是否命中了内置主流真机档案。
    pub curated: bool,
    /// 品牌名（供前端展示）。
    pub brand: String,
    /// 营销名（供前端展示）。
    pub marketing_name: String,
}

/// 供前端展示与一键绑定的主流真机预设条目。
#[derive(Debug, Clone)]
pub struct CuratedModel {
    /// 机型 code（`ro.product.model`，如 `23127PN0CC`）。
    pub model: String,
    /// 品牌（如 `Xiaomi`）。
    pub brand: String,
    /// 营销名（如 `Xiaomi 14`）。
    pub name: String,
    /// 芯片平台代号（如 `pineapple`）。
    pub platform: String,
    /// 实际 `cpuModel`（如 `SM8650`）。
    pub soc: String,
    /// 芯片中文名（如 `骁龙 8 Gen 3`）。
    pub soc_name: String,
    /// 系统版本（如 `14`）。
    pub os_version: String,
    /// 物理分辨率（如 `1200x2670`）。
    pub physic_pixel: String,
    /// 逻辑分辨率（如 `400x890`）。
    pub logic_pixel: String,
    /// 上市年份。
    pub release_year: u16,
}

#[derive(Debug, Default)]
/// 内置机型表：机型 → 平台 → `SoC`。
pub struct Table {
    /// 平台代号 → 平台信息。
    pub platforms: BTreeMap<String, Platform>,
    /// 机型代号 → 机型信息。
    pub models: BTreeMap<String, Model>,
}

/// 官方目录里的一条：只描述「这台设备叫什么」，不含芯片。
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    /// 机型代号（`venus`）。
    pub codename: String,
    /// 商品名。
    pub name: String,
    /// 品牌。
    pub brand: String,
}

/// 目录解析一次。
pub fn catalog() -> &'static BTreeMap<String, CatalogEntry> {
    static C: OnceLock<BTreeMap<String, CatalogEntry>> = OnceLock::new();
    C.get_or_init(|| {
        let mut out = BTreeMap::new();
        let Ok(v) = serde_json::from_str::<Value>(CATALOG) else {
            return out;
        };
        if let Some(map) = v.get("devices").and_then(|x| x.as_object()) {
            for (k, val) in map {
                out.insert(
                    k.clone(),
                    CatalogEntry {
                        codename: val
                            .get("device")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: val
                            .get("name")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        brand: val
                            .get("brand")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    },
                );
            }
        }
        out
    })
}

/// 在内置主流档案与官方目录里按关键词搜：内置主流真机与 model code 前缀优先，其次营销名/品牌包含。
///
/// 返回 `(model_code, 条目)`，最多 `limit` 条。给 Web 的机型选择框用。
#[must_use]
pub fn search_catalog(q: &str, limit: usize) -> Vec<(String, CatalogEntry)> {
    let q = q.trim().to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut exact = Vec::new();
    let mut fuzzy = Vec::new();
    // 先搜内置主流真机（含华为等非 GMS 机型），命中体验更好
    for (code, m) in &table().models {
        let code_l = code.to_lowercase();
        let entry = CatalogEntry {
            codename: catalog()
                .get(code)
                .map_or_else(|| m.platform.clone(), |e| e.codename.clone()),
            name: if m.name.is_empty() {
                code.clone()
            } else {
                m.name.clone()
            },
            brand: m.brand.clone(),
        };
        if code_l.starts_with(&q) {
            exact.push((code.clone(), entry));
        } else if entry.name.to_lowercase().contains(&q)
            || entry.brand.to_lowercase().contains(&q)
            || m.platform.to_lowercase().contains(&q)
        {
            fuzzy.push((code.clone(), entry));
        }
    }
    for (code, e) in catalog() {
        if table().models.contains_key(code) {
            continue;
        }
        let code_l = code.to_lowercase();
        if code_l.starts_with(&q) {
            exact.push((code.clone(), e.clone()));
        } else if e.name.to_lowercase().contains(&q) || e.brand.to_lowercase().contains(&q) {
            fuzzy.push((code.clone(), e.clone()));
        }
        if exact.len() >= limit && fuzzy.len() >= limit {
            break;
        }
    }
    exact.extend(fuzzy);
    exact.truncate(limit);
    exact
}

/// 品牌列表：`(品牌名原文, 机型数)`，按机型数降序、同名按字母序。
#[must_use]
pub fn brands() -> Vec<(String, usize)> {
    // 按小写合并：官方目录里 `Vivo` / `vivo` 是两个品牌名，同属一家，列表
    // 里出现两次会让人以为选错了。显示名取第一次出现的那种写法。
    let mut m: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for e in catalog().values() {
        let key = e.brand.to_lowercase();
        let slot = m.entry(key).or_insert_with(|| (e.brand.clone(), 0));
        slot.1 += 1;
    }
    let mut v: Vec<(String, usize)> = m.into_iter().map(|(_, (name, n))| (name, n)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// 某个品牌下的机型：按营销名去重（国行/国际常是同一个名字多个 code），
/// 返回 `(model code, 条目)`。
#[must_use]
pub fn models_of_brand(brand: &str, limit: usize) -> Vec<(String, CatalogEntry)> {
    let b = brand.trim().to_lowercase();
    let mut out: Vec<(String, CatalogEntry)> = Vec::new();
    for (code, e) in catalog() {
        if e.brand.to_lowercase() != b {
            continue;
        }
        if out.iter().any(|(_, x)| x.name == e.name) {
            continue;
        }
        out.push((code.clone(), e.clone()));
    }
    // 按机型名排序，稳定、可预期。试过「名字里数字越大越新」的排法，但官方
    // 目录里混着投影仪（`Mi Laser Projector 150"`）和型号数字（`Redmi 10 2022`），
    // 数字排序反而把不相干的顶到最前。定位靠搜索框，不靠排序猜。
    out.sort_by(|a, b| {
        a.1.name
            .to_lowercase()
            .cmp(&b.1.name.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    out.truncate(limit);
    out
}

/// 平台下拉用的列表：`(平台代号, SoC, 商品名, 厂商)`。
#[must_use]
pub fn platforms() -> Vec<(String, String, String, String)> {
    table()
        .platforms
        .iter()
        .map(|(code, p)| {
            (
                code.clone(),
                p.soc.clone(),
                p.name.clone(),
                p.vendor.clone(),
            )
        })
        .collect()
}

/// 面板默认展示：常见品牌里按 code 排一批，给用户一个可点的地方。
///
/// 不做「热门」排序——没有可靠的机型销量数据，排出来就是编。按品牌 + code
/// 稳定列举，用户看到的是「官方目录里确实存在的机型」。
#[must_use]
pub fn suggested(limit: usize) -> Vec<(String, CatalogEntry)> {
    const BRANDS: [&str; 4] = ["xiaomi", "redmi", "iqoo", "oneplus"];
    let mut out = Vec::new();
    for brand in BRANDS {
        let mut picked = 0;
        for (code, e) in catalog() {
            if e.brand.to_lowercase() != brand {
                continue;
            }
            // 同一机型常有多个 code（国行/国际），按名字去一次重
            if out
                .iter()
                .any(|(_, x): &(String, CatalogEntry)| x.name == e.name)
            {
                continue;
            }
            out.push((code.clone(), e.clone()));
            picked += 1;
            if picked >= 3 {
                break;
            }
            if out.len() >= limit {
                return out;
            }
        }
        if out.len() >= limit {
            break;
        }
    }
    out.truncate(limit);
    out
}

/// 按 model code 查官方目录。查不到就是「目录里没有这台」。
#[must_use]
pub fn catalog_lookup(model: &str) -> Option<&'static CatalogEntry> {
    catalog().get(model.trim())
}

fn parse_table(raw: &str) -> Table {
    let mut t = Table::default();
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return t;
    };
    if let Some(p) = v.get("platforms").and_then(|x| x.as_object()) {
        for (k, val) in p {
            let Some(soc) = val.get("soc").and_then(|x| x.as_str()) else {
                continue;
            };
            t.platforms.insert(
                k.clone(),
                Platform {
                    soc: soc.to_string(),
                    name: val
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    vendor: val
                        .get("vendor")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    os_version: val
                        .get("osVersion")
                        .and_then(|x| x.as_str())
                        .unwrap_or("13")
                        .to_string(),
                    release_year: val
                        .get("releaseYear")
                        .and_then(Value::as_u64)
                        .and_then(|y| u16::try_from(y).ok())
                        .unwrap_or(2023),
                },
            );
        }
    }
    if let Some(m) = v.get("models").and_then(|x| x.as_object()) {
        for (k, val) in m {
            let Some(platform) = val.get("platform").and_then(|x| x.as_str()) else {
                continue;
            };
            t.models.insert(
                k.clone(),
                Model {
                    platform: platform.to_string(),
                    brand: val
                        .get("brand")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    name: val
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    os_version: val
                        .get("osVersion")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    physic_pixel: val
                        .get("physicPixel")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    logic_pixel: val
                        .get("logicPixel")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    release_year: val
                        .get("releaseYear")
                        .and_then(Value::as_u64)
                        .and_then(|y| u16::try_from(y).ok())
                        .unwrap_or(0),
                    src: val
                        .get("src")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                },
            );
        }
    }
    t
}

/// 用户级机型映射（运行时覆盖层）：`<数据目录>/device_models.json`。
///
/// 内置表是编译进二进制的，改不了；但「我这台机器是 2211133C、平台 kalama」
/// 这种映射属于本机事实，应该能就地记下来。格式与内置 `models` 同构：
/// `{"<model code>": {"platform": "<ro.board.platform>", "src": "..."}}`。
fn user_models_path() -> std::path::PathBuf {
    crate::api::session::data_dir().join("device_models.json")
}

fn load_user_models_at(path: &std::path::Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    if let Some(m) = v.get("models").and_then(|x| x.as_object()) {
        for (k, val) in m {
            if let Some(p) = val.get("platform").and_then(|x| x.as_str()) {
                out.insert(k.clone(), p.to_string());
            }
        }
    }
    out
}

/// 用户层缓存的唯一实例。写入方和读取方必须拿到同一个——各自声明一个
/// 函数内 `static` 是两份独立缓存，写完了读侧还是旧值。
struct UserModelSnapshot {
    path: std::path::PathBuf,
    models: BTreeMap<String, String>,
}

fn user_cache() -> &'static std::sync::Mutex<Option<UserModelSnapshot>> {
    static CACHE: OnceLock<std::sync::Mutex<Option<UserModelSnapshot>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// 用户层映射（进程内缓存，写入后刷新）。
fn user_models_at(path: &std::path::Path) -> BTreeMap<String, String> {
    let lock = user_cache();
    let mut g = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.as_ref().is_none_or(|snapshot| snapshot.path != path) {
        *g = Some(UserModelSnapshot {
            path: path.to_path_buf(),
            models: load_user_models_at(path),
        });
    }
    g.as_ref()
        .map_or_else(BTreeMap::new, |snapshot| snapshot.models.clone())
}

/// 记一条用户级映射并刷缓存。`platform` 必须在内置 `platforms` 里。
///
/// # Errors
///
/// 失败时返回 [`Error`]：`ErrorKind` 区分登录态、限频、网络、厂商拒绝、围栏几何
/// 与本机 IO，调用方按类别决定提示与是否重试。
pub fn set_user_model(model: &str, platform: &str) -> Result<(), Error> {
    set_user_model_at(&user_models_path(), model, platform)
}

fn set_user_model_at(path: &std::path::Path, model: &str, platform: &str) -> Result<(), Error> {
    let model = model.trim();
    let platform = platform.trim();
    if model.is_empty() || platform.is_empty() {
        return Err(ErrorKind::client("机型 code 和平台代号都要填".into()));
    }
    if soc_for_platform(platform).is_none() {
        return Err(ErrorKind::client(format!(
            "平台代号 `{platform}` 不在内置表里（可选：{}）",
            table()
                .platforms
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(" / ")
        )));
    }
    let _transaction = crate::api::session::lock_file(path)?;
    let mut all: Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({ "models": {} }));
    all["models"][model] = serde_json::json!({ "platform": platform, "src": "web" });
    let text = serde_json::to_string_pretty(&all)?;
    crate::api::session::write_file_private(path, text.as_bytes())?;
    // 刷新缓存（与读取侧共用 user_cache()）
    {
        let lock = user_cache();
        let mut g = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = Some(UserModelSnapshot {
            path: path.to_path_buf(),
            models: load_user_models_at(path),
        });
    }
    Ok(())
}

/// 全局表，解析一次。
pub fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| parse_table(RAW))
}

/// 机型 code → `SoC` 型号。
///
/// 查找顺序：用户层（`device_models.json`）→ 内置 `models` 层。
/// `src` 留空不影响结果：出处是给复核用的，不是准入门槛。
#[must_use]
pub fn soc_for_model(model: &str) -> Option<String> {
    soc_for_model_at(&user_models_path(), model)
}

fn soc_for_model_at(path: &std::path::Path, model: &str) -> Option<String> {
    let model = model.trim();
    if let Some(platform) = user_models_at(path).get(model)
        && let Some(soc) = soc_for_platform(platform)
    {
        return Some(soc.to_string());
    }
    let t = table();
    let m = t.models.get(model)?;
    t.platforms.get(&m.platform).map(|p| p.soc.clone())
}

/// 平台代号 → `SoC` 型号（表里没有就是没有）。
#[must_use]
pub fn soc_for_platform(platform: &str) -> Option<&'static str> {
    table().platforms.get(platform).map(|p| p.soc.as_str())
}

/// 列出全部内置主流真机档案（按年份降序、品牌与营销名升序）。
#[must_use]
pub fn curated_models() -> Vec<CuratedModel> {
    let t = table();
    let mut out = Vec::with_capacity(t.models.len());
    for (code, m) in &t.models {
        let Some(p) = t.platforms.get(&m.platform) else {
            continue;
        };
        let os_version = if m.os_version.is_empty() {
            p.os_version.clone()
        } else {
            m.os_version.clone()
        };
        let release_year = if m.release_year > 0 {
            m.release_year
        } else {
            p.release_year
        };
        out.push(CuratedModel {
            model: code.clone(),
            brand: m.brand.clone(),
            name: if m.name.is_empty() {
                code.clone()
            } else {
                m.name.clone()
            },
            platform: m.platform.clone(),
            soc: p.soc.clone(),
            soc_name: p.name.clone(),
            os_version,
            physic_pixel: if m.physic_pixel.is_empty() {
                "1080x2400".into()
            } else {
                m.physic_pixel.clone()
            },
            logic_pixel: if m.logic_pixel.is_empty() {
                "393x873".into()
            } else {
                m.logic_pixel.clone()
            },
            release_year,
        });
    }
    out.sort_by(|a, b| {
        b.release_year
            .cmp(&a.release_year)
            .then_with(|| a.brand.to_lowercase().cmp(&b.brand.to_lowercase()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// 按账号 `scope` 与随机盐 `salt` 从内置主流真机中挑选一台不与 `exclude` 撞车的真实机型。
#[must_use]
pub fn pick_auto_model(scope: &str, salt: u64, exclude: &[String]) -> Option<String> {
    use sha2::{Digest, Sha256};

    let all = curated_models();
    if all.is_empty() {
        return None;
    }
    let fresh: Vec<&CuratedModel> = all
        .iter()
        .filter(|m| !exclude.iter().any(|x| x.eq_ignore_ascii_case(&m.model)))
        .collect();
    let pool: Vec<&CuratedModel> = if fresh.is_empty() {
        all.iter().collect()
    } else {
        fresh
    };
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update(b":");
    hasher.update(salt.to_le_bytes());
    let digest = hasher.finalize();
    let idx_raw = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    let idx = usize::try_from(idx_raw % (pool.len() as u64)).unwrap_or(0);
    Some(pool[idx].model.clone())
}

/// 根据配置的机型 code（或平台代号）联动解析整套硬件画像。
///
/// - 未设机型：严格维持历史默认值（`arm64-v8a` / `Android Device` / `13` / `1080x2400`），不破坏存量行为；
/// - 命中内置主流真机：同步联动 `cpuModel`、`deviceName`（真实 `Build.MODEL`）、`osVersion`、
///   `physicPixel`、`logicPixel` 与 `releaseYear`；
/// - 仅命中用户级映射或官方目录：仍发送真实 `deviceName`，并按芯片平台年代联动 `osVersion` 与 `releaseYear`；
/// - 直接填平台代号（如 `kalama`）：联动 `cpuModel` / `osVersion` / `releaseYear`，不把平台名误发为 `deviceName`。
#[must_use]
pub fn resolve_device_spec(model: Option<&str>) -> ResolvedDeviceSpec {
    let default_spec = || ResolvedDeviceSpec {
        cpu_model: ABI_FALLBACK.to_string(),
        device_name: "Android Device".to_string(),
        os_version: "13".to_string(),
        physic_pixel: "1080x2400".to_string(),
        logic_pixel: "393x873".to_string(),
        release_year: 2023,
        abi_fallback: true,
        curated: false,
        brand: String::new(),
        marketing_name: String::new(),
    };

    let Some(raw) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return default_spec();
    };
    let t = table();

    // 1. 优先检查用户级覆盖层（若同时命中内置表，保留内置表的分辨率与营销名，仅替换平台）
    let user_plat = user_models_at(&user_models_path()).get(raw).cloned();
    if let Some(m) = t.models.get(raw) {
        let plat_key = user_plat.as_deref().unwrap_or(m.platform.as_str());
        if let Some(p) = t.platforms.get(plat_key) {
            return ResolvedDeviceSpec {
                cpu_model: p.soc.clone(),
                device_name: raw.to_string(),
                os_version: if m.os_version.is_empty() {
                    p.os_version.clone()
                } else {
                    m.os_version.clone()
                },
                physic_pixel: if m.physic_pixel.is_empty() {
                    "1080x2400".into()
                } else {
                    m.physic_pixel.clone()
                },
                logic_pixel: if m.logic_pixel.is_empty() {
                    "393x873".into()
                } else {
                    m.logic_pixel.clone()
                },
                release_year: if m.release_year > 0 {
                    m.release_year
                } else {
                    p.release_year
                },
                abi_fallback: false,
                curated: true,
                brand: m.brand.clone(),
                marketing_name: if m.name.is_empty() {
                    raw.to_string()
                } else {
                    m.name.clone()
                },
            };
        }
    }

    // 2. 用户级自定义机型 → 平台映射
    if let Some(plat_key) = user_plat
        && let Some(p) = t.platforms.get(&plat_key)
    {
        let cat = catalog_lookup(raw);
        return ResolvedDeviceSpec {
            cpu_model: p.soc.clone(),
            device_name: raw.to_string(),
            os_version: p.os_version.clone(),
            physic_pixel: "1080x2400".into(),
            logic_pixel: "393x873".into(),
            release_year: p.release_year,
            abi_fallback: false,
            curated: false,
            brand: cat.map_or_else(String::new, |c| c.brand.clone()),
            marketing_name: cat.map_or_else(|| raw.to_string(), |c| c.name.clone()),
        };
    }

    // 3. 直接填了平台代号（如 kalama / pineapple / sun）
    if let Some(p) = t.platforms.get(raw) {
        return ResolvedDeviceSpec {
            cpu_model: p.soc.clone(),
            device_name: "Android Device".into(),
            os_version: p.os_version.clone(),
            physic_pixel: "1080x2400".into(),
            logic_pixel: "393x873".into(),
            release_year: p.release_year,
            abi_fallback: false,
            curated: false,
            brand: p.vendor.clone(),
            marketing_name: p.name.clone(),
        };
    }

    // 4. 仅在官方目录里（或手填型号），尚未绑定芯片平台：发真实 deviceName 但标出 ABI 兜底
    let cat = catalog_lookup(raw);
    ResolvedDeviceSpec {
        cpu_model: ABI_FALLBACK.to_string(),
        device_name: raw.to_string(),
        os_version: "13".into(),
        physic_pixel: "1080x2400".into(),
        logic_pixel: "393x873".into(),
        release_year: 2023,
        abi_fallback: true,
        curated: false,
        brand: cat.map_or_else(String::new, |c| c.brand.clone()),
        marketing_name: cat.map_or_else(|| raw.to_string(), |c| c.name.clone()),
    }
}

/// 实际发出去的 `cpuModel`：
///
/// 1. 配置 `device.model`（env `PACE_DEVICE_MODEL`）有值且能查到 → `SoC` 型号；
/// 2. 查不到 → `arm64-v8a`，并在 stderr 说一句「未收录」（同一个值只报一次，
///    批量提交时不刷屏）。
#[must_use]
pub fn cpu_model() -> String {
    let cfg = crate::config::global();
    let model = cfg.device.model.trim();
    if model.is_empty() {
        return ABI_FALLBACK.to_string();
    }
    // 先按机型 code 查 models，查不到再按平台代号直接查——`device.model = "kalama"`
    // 这种「我只知道芯片」的用法也要能用，否则表里那层平台数据白摆着。
    if let Some(soc) = soc_for_model(model).or_else(|| soc_for_platform(model).map(str::to_string))
    {
        soc
    } else {
        warn_once(&format!(
            "PACE_DEVICE_MODEL={model} 未收录（models 层没有带出处的对应项），cpuModel 仍发 {ABI_FALLBACK}"
        ));
        ABI_FALLBACK.to_string()
    }
}

fn warn_once(msg: &str) {
    use std::sync::Mutex;
    static SEEN: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(Vec::new()));
    let mut g = seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.iter().any(|m| m == msg) {
        return;
    }
    g.push(msg.to_string());
    eprintln!("[device] {msg}");
}

/// `pace-forge devices` 的输出：表内容 + 覆盖率 + 补表方法。
#[must_use]
pub fn report() -> String {
    let t = table();
    let mut out = String::new();
    out.push_str(&format!(
        "[表] 平台 {} 条，机型 {} 条（编译进二进制，离线可用）\n",
        t.platforms.len(),
        t.models.len()
    ));
    out.push_str("\n平台 → SoC：\n");
    for (code, p) in &t.platforms {
        out.push_str(&format!(
            "  {code:<11} {:<8} {}（{}）\n",
            p.soc, p.name, p.vendor
        ));
    }
    if t.models.is_empty() {
        out.push_str("\n机型表为空：\n");
        out.push_str("  只有平台层能直接用（如 PACE_DEVICE_MODEL 走平台代号），具体机型还没收。\n");
        out.push_str(
            "  收法：真机跑 `adb shell getprop ro.product.model` + `getprop ro.board.platform`，\n",
        );
        out.push_str("        把两行结果连同出处（截图/日期）写进 data/devices.json 的 models。\n");
    } else {
        out.push_str("\n机型 → 平台：\n");
        for (code, m) in &t.models {
            out.push_str(&format!(
                "  {code:<14} → {:<11} {}（出处：{}）\n",
                m.platform, m.brand, m.src
            ));
        }
    }
    out.push_str(&format!(
        "\n目录：官方 model code {} 条（Google Play 设备目录，中国品牌子集）\n",
        catalog().len()
    ));
    let cur = cpu_model();
    let model = crate::config::global().device.model.clone();
    let model = model.trim();
    // 已经按平台代号命中 SoC 时不必再说「目录未命中」——平台代号本来就不在
    // 官方 model code 目录里，那句话只会变成噪音。
    if cur == ABI_FALLBACK && !model.is_empty() {
        match catalog_lookup(model) {
            Some(e) => out.push_str(&format!(
                "  目录命中：{model} → {} {}（codename {}）\n",
                e.brand, e.name, e.codename
            )),
            None => out.push_str(&format!(
                "  目录未命中：{model}（不是已知官方 model code，可能是笔误或平台代号）\n"
            )),
        }
    }
    out.push_str(&format!("\n[当前] cpuModel 实际发：{cur}\n"));
    if cur == ABI_FALLBACK {
        out.push_str(
            "        （ABI 兜底。设 device.model = <机型或平台代号>（env PACE_DEVICE_MODEL）才会发 SoC 型号）\n",
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_parses_and_has_platforms() {
        let t = table();
        assert!(
            t.platforms.len() >= 10,
            "平台表应有内容: {}",
            t.platforms.len()
        );
        assert_eq!(soc_for_platform("kalama"), Some("SM8550"));
        assert_eq!(soc_for_platform("mt6989"), Some("MT6989"));
        assert_eq!(soc_for_platform("不存在的平台"), None);
    }

    #[test]
    fn model_without_source_still_resolves() {
        // 出处只用于复核，不是准入门槛：填了机型 code 就能查表
        let t = parse_table(
            r#"{"platforms":{"kalama":{"soc":"SM8550","name":"","vendor":""}},
                "models":{"X1":{"platform":"kalama","brand":"b","src":""}}}"#,
        );
        let m = t.models.get("X1").expect("条目要在");
        assert!(m.src.trim().is_empty(), "src 可以为空");
        let soc = t.platforms.get(&m.platform).map(|p| p.soc.as_str());
        assert_eq!(soc, Some("SM8550"), "没标出处也要能解析出 SoC");
        // 用户层覆盖：内置表里没有的能就地补
        // （测试里不写盘，只验查找顺序靠前的分支会在 set_user_model 里校验平台）
    }

    #[test]
    fn default_model_falls_back_to_abi() {
        // 无配置来源时行为与历史一致
        assert_eq!(cpu_model(), ABI_FALLBACK);
        assert_eq!(ABI_FALLBACK, "arm64-v8a");
    }

    #[test]
    fn platform_code_also_works_as_model() {
        // 只知道芯片时可以直接填平台代号
        let soc =
            soc_for_model("kalama").or_else(|| soc_for_platform("kalama").map(str::to_string));
        assert_eq!(soc.as_deref(), Some("SM8550"));
        assert_eq!(soc_for_platform("mt6989"), Some("MT6989"));
    }

    #[test]
    fn catalog_identifies_real_devices() {
        let c = catalog();
        assert!(c.len() > 4000, "官方目录应有数千条: {}", c.len());
        let e = catalog_lookup("2211133C").expect("Xiaomi 13 的 model code 必须在目录里");
        assert_eq!(e.codename, "fuxi");
        assert!(e.name.contains("Xiaomi 13"), "{}", e.name);
        let one = catalog_lookup("PJD110").expect("OnePlus 12");
        assert!(one.name.contains("OnePlus 12"), "{}", one.name);
        assert!(catalog_lookup("NOT_A_CODE").is_none());
    }

    /// 目录只用来认设备，不能反过来推 SoC。
    #[test]
    fn catalog_does_not_imply_soc() {
        // 2013022（早期红米）在官方目录里，但未收录进内置 models 表，仍退回 ABI
        assert!(catalog_lookup("2013022").is_some());
        assert_eq!(
            soc_for_model("2013022"),
            None,
            "未收录进 models 表的目录条目仍给 ABI"
        );
        assert_eq!(soc_for_model("fuxi"), None, "目录不含 codename 映射");
    }

    /// 内置主流真机档案必须联动完整的 SoC / 系统版本 / 分辨率 / 上市年份。
    #[test]
    fn curated_models_resolve_full_hardware_profile() {
        assert!(curated_models().len() >= 30, "应内置足够多的主流国行真机");
        let mi15 = resolve_device_spec(Some("24129PN74C"));
        assert!(!mi15.abi_fallback);
        assert!(mi15.curated);
        assert_eq!(mi15.cpu_model, "SM8750");
        assert_eq!(mi15.device_name, "24129PN74C");
        assert_eq!(mi15.os_version, "15");
        assert_eq!(mi15.physic_pixel, "1200x2670");
        assert_eq!(mi15.logic_pixel, "400x890");
        assert_eq!(mi15.release_year, 2025);

        let unconfigured = resolve_device_spec(None);
        assert!(unconfigured.abi_fallback);
        assert_eq!(unconfigured.cpu_model, ABI_FALLBACK);
        assert_eq!(unconfigured.device_name, "Android Device");
    }

    /// 自动挑机必须避开已占用机型，多号不撞机。
    #[test]
    fn pick_auto_model_avoids_excluded_and_collisions() {
        let mut taken = Vec::new();
        for i in 0..15 {
            let scope = format!("acc_{i}");
            let chosen = pick_auto_model(&scope, 12345, &taken).expect("应挑出机型");
            assert!(!taken.contains(&chosen), "第 {i} 个账号撞机了：{chosen}");
            assert!(soc_for_model(&chosen).is_some(), "挑出的机型必须带真实 SoC");
            taken.push(chosen);
        }
    }

    #[test]
    fn search_finds_by_code_and_name() {
        // code 前缀
        let by_code = search_catalog("2211133", 5);
        assert!(
            by_code.iter().any(|(c, _)| c == "2211133C"),
            "按 code 搜不到: {:?}",
            by_code.iter().map(|(c, _)| c).collect::<Vec<_>>()
        );
        // 营销名
        let by_name = search_catalog("xiaomi 13", 10);
        assert!(
            by_name.iter().any(|(_, e)| e.name.contains("Xiaomi 13")),
            "按名字搜不到"
        );
        // 空查询不要返回全表
        assert!(search_catalog("", 10).is_empty());
        assert!(search_catalog("   ", 10).is_empty());
    }

    /// 写入用户层后，同一进程里立刻要能查到（缓存必须共用一份）。
    ///
    /// 显式注入隔离路径，使用与生产相同的写入和缓存查找逻辑。
    #[test]
    fn user_model_takes_effect_immediately() {
        let temp = crate::test_support::TestDir::new("user-model");
        let path = temp.data().join("device_models.json");
        crate::test_support::assert_isolated(&path, "用户机型映射");
        set_user_model_at(&path, "UNIT_TEST_MODEL", "kalama").expect("写用户层");
        assert_eq!(
            soc_for_model_at(&path, "UNIT_TEST_MODEL").as_deref(),
            Some("SM8550"),
            "写完立刻要生效"
        );
        // 平台代号不在内置表里要报错，不能默默写进去
        assert!(set_user_model_at(&path, "UNIT_TEST_MODEL", "不存在的平台").is_err());
        let other = temp.data().join("other-models.json");
        assert_eq!(
            soc_for_model_at(&other, "UNIT_TEST_MODEL"),
            None,
            "缓存按路径隔离"
        );
        assert_eq!(
            soc_for_model_at(&path, "UNIT_TEST_MODEL").as_deref(),
            Some("SM8550")
        );
    }

    #[test]
    fn brands_and_brand_models_are_grouped() {
        let bs = brands();
        assert!(bs.len() >= 6, "品牌数太少: {bs:?}");
        // 大小写合并后不该出现两个 Vivo
        let vivo: Vec<&String> = bs
            .iter()
            .map(|(n, _)| n)
            .filter(|n| n.eq_ignore_ascii_case("vivo"))
            .collect();
        assert_eq!(vivo.len(), 1, "品牌名大小写要合并: {bs:?}");
        let xiaomi = bs
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("xiaomi"))
            .expect("要有小米");
        assert!(xiaomi.1 > 100, "小米机型数: {}", xiaomi.1);
        let list = models_of_brand("Xiaomi", 200);
        // 排序稳定：同一品牌的列表按名字不区分大小写升序
        let names: Vec<String> = list
            .iter()
            .take(8)
            .map(|(_, e)| e.name.to_lowercase())
            .collect();
        assert!(
            names.windows(2).all(|w| w[0] <= w[1]),
            "排序不对: {names:?}"
        );
        assert!(!list.is_empty());
        assert!(
            list.iter()
                .all(|(_, e)| e.brand.eq_ignore_ascii_case("xiaomi"))
        );
        // 名字去重
        let mut names: Vec<&str> = list.iter().map(|(_, e)| e.name.as_str()).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n, "同一营销名只该出现一次");
        assert!(models_of_brand("不存在的品牌", 10).is_empty());
        assert_eq!(platforms().len(), table().platforms.len());
    }

    #[test]
    fn suggested_is_not_empty_and_deduped() {
        let list = suggested(8);
        assert!(!list.is_empty(), "面板默认要有点东西可点");
        let mut names: Vec<&str> = list.iter().map(|(_, e)| e.name.as_str()).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n, "同一机型不该重复出现");
    }

    #[test]
    fn report_is_readable() {
        let r = report();
        assert!(r.contains("平台 → SoC"));
        assert!(r.contains("cpuModel"));
    }
}
