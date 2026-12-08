#![allow(
    clippy::needless_pass_by_value,
    reason = "参数按值收是接口约定（axum 提取器 / marker 语义），改引用会引入不必要的生命周期"
)]

//! 起跑时段、学期进度、出口设置、设备机型与网络自检。

use crate::error::Error;
use crate::web::dto::meta::{DeviceForm, EgressForm};
use crate::web::http::{host_short, json_err, json_err_kind, json_ok, percent_encode, query_param};
use crate::web::state::{Shared, device_scope, lock_state};
use serde_json::{Value, json};

/// 算补跑时刻。查询参数：`mode`=at|ago|rand，`hhmm`、`days`、`minutes`、`dur`。
///
/// 只算不跑，前端拿到结果给用户确认；确认后再带着 `startAtMs` 调 `/api/run`。
pub(crate) fn handle_starttimes(request: tiny_http::Request) -> Result<(), Error> {
    use crate::api::start_time as st;

    let q = request.url().split_once('?').map_or("", |x| x.1);
    let get = |k: &str| -> Option<String> {
        q.split('&').find_map(|kv| {
            let (a, b) = kv.split_once('=')?;
            if a == k {
                Some(b.replace("%3A", ":").replace("%20", " ").clone())
            } else {
                None
            }
        })
    };

    let mode = get("mode").unwrap_or_else(|| "now".into());
    let dur_s: i64 = get("dur").and_then(|v| v.parse().ok()).unwrap_or(720);
    let days: i64 = get("days").and_then(|v| v.parse().ok()).unwrap_or(0);
    let now = crate::crypto::envelope::now_ms();
    let tz = st::default_tz_offset_min();

    let result = match mode.as_str() {
        "at" => {
            let hhmm = get("hhmm").unwrap_or_else(|| "07:30".into());
            match st::parse_hhmm(&hhmm) {
                Ok((h, m)) => st::specified(now, days, h, m, dur_s),
                Err(e) => return json_err_kind(request, &e),
            }
        }
        "ago" => {
            let mins: i64 = get("minutes").and_then(|v| v.parse().ok()).unwrap_or(60);
            st::ago(now, mins, dur_s)
        }
        "rand" => {
            use rand::RngExt;
            let r: f64 = rand::rng().random();
            st::random_in_day(now, days, dur_s, r)
        }
        // 现在跑就是现在跑，不参与钳制（前端也不会拿它去弹确认框）
        "now" => Ok(st::StartTime {
            ms: now,
            clamped: false,
        }),
        other => return json_err(request, &format!("未知模式 {other}")),
    };

    match result {
        Ok(x) => json_ok(
            request,
            json!({
                "mode": mode,
                "startMs": x.ms,
                "stopMs": x.stop_ms(dur_s),
                "startText": st::format_ms(x.ms, tz),
                "stopText": st::format_ms(x.stop_ms(dur_s), tz),
                "clamped": x.clamped,
                "durationSec": dur_s,
                "nowText": st::format_ms(now, tz),
                "limits": {
                    "maxDaysAgo": st::MAX_DAYS_AGO,
                    "maxAgoMin": st::MAX_AGO_MIN,
                    "randHourLo": st::RAND_HOUR_LO,
                    "randHourHi": st::RAND_HOUR_HI,
                },
            }),
        ),
        Err(e) => json_err_kind(request, &e),
    }
}

pub(crate) fn handle_semester(request: tiny_http::Request, state: Shared) -> Result<(), Error> {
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

    let mut out = serde_json::Map::new();
    // 原始响应也带上，字段名不对时能直接看。
    // 这里必须和 fetch_summary 一样带 sid：空 body 服务端回的是空学期
    // （sname=""、全部 0），和下面的 summary 对不上。
    let sid = crate::api::semester::fetch_goal(&client, 1)
        .ok()
        .map(|g| g.sid)
        .filter(|s| *s > 0);
    let raw_body = match sid {
        Some(s) => json!({ "sid": s }),
        None => json!({}),
    };
    if let Ok(raw) = client.request(
        "POST",
        &format!(
            "{}{}",
            crate::crypto::consts::hosts::RUN,
            crate::api::semester::SUMMARY_PATH
        ),
        Some(&raw_body),
    ) && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(d) = v.get("data")
    {
        out.insert("summaryRaw".into(), d.clone());
    }

    match crate::api::semester::fetch_summary(&client) {
        Ok(sm) => {
            out.insert(
                "summary".into(),
                json!({
                    "sname": sm.sname,
                    "semesterDis": sm.semester_dis,
                    "semesterValidDis": sm.semester_valid_dis,
                    "semesterCount": sm.semester_count,
                    "semesterValidCount": sm.semester_valid_count,
                    "validRatio": sm.valid_ratio(),
                    "text": sm.summary(),
                }),
            );
        }
        Err(e) => {
            out.insert("summaryError".into(), json!(e.to_string()));
        }
    }
    if let Ok(raw) = client.request(
        "POST",
        &format!(
            "{}{}",
            crate::crypto::consts::hosts::RUN,
            crate::api::semester::PERSONAL_PATH
        ),
        Some(&json!({"runMode": 1})),
    ) && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(d) = v.get("data")
    {
        out.insert("goalRaw".into(), d.clone());
    }

    match crate::api::semester::fetch_goal(&client, 1) {
        Ok(g) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| crate::number::u128_to_i64_saturating(d.as_millis()));
            out.insert(
                "goal".into(),
                json!({
                    "targetDis": g.target_dis,
                    "targetCount": g.target_count,
                    "daysLeft": g.days_left(now),
                    "inTerm": g.in_term(now),
                    // 2 = 按里程考核，次数两项服务端给 0；前端据此说明而不是显示成 0 次
                    "goalMethod": g.goal_method,
                }),
            );
        }
        Err(e) => {
            out.insert("goalError".into(), json!(e.to_string()));
        }
    }
    json_ok(request, Value::Object(out))
}

// ---------- 围栏列表（地图上画出来） ----------

/// 按 rrid 从 OBS 拉历史记录的原始轨迹。
///
/// 轨迹不在 `get_one_record` 里返回（实测 50 条记录该字段全为 null），
/// 但记录列表带了 uuid 和 startTime，拼出 objectKey 就能直接从 OBS 取。
/// App 自己走不走这条路还没定论，见 docs/notes/TRAJECTORY-DISPLAY.md。
/// 读本地手绘禁区。
/// 保存出口配置。改完要重建所有 client——agent 是建 client 时创建的，
/// 不重建的话新出口要到下次重启才生效。
pub(crate) fn handle_egress_put(
    request: tiny_http::Request,
    state: Shared,
    body: &Value,
) -> Result<(), Error> {
    use crate::api::egress;
    let form = EgressForm::parse(body);
    let spec = form.proxy();
    if let Err(e) = egress::save_proxy(spec) {
        return json_err_kind(request, &e);
    }
    let n = {
        let mut st = lock_state(&state);
        st.rebuild_all_clients()
    };
    json_ok(
        request,
        json!({
            "proxy": egress::current_proxy(),
            "desc": egress::proxy_description(),
            "rebuilt": n,
            "note": if spec.is_some() {
                "已保存，提交链路下一次请求起走这个出口"
            } else {
                "已清除，回到直连"
            },
        }),
    )
}

fn mask_device_id(id: &str) -> String {
    if id.len() <= 10 {
        return id.to_string();
    }
    format!("{}••••••{}", &id[..6], &id[id.len() - 4..])
}

fn fingerprint_json(scope: &str, model: Option<&str>) -> Value {
    let spec = crate::api::device_table::resolve_device_spec(model);
    let profile = if scope.is_empty() {
        crate::api::client::DeviceProfile::default()
    } else {
        crate::api::client::DeviceProfile::for_account(scope)
    };
    json!({
        "deviceName": profile.device_name,
        "cpuModel": profile.cpu_model,
        "osVersion": profile.os_version,
        "physicPixel": profile.physic_pixel,
        "logicPixel": profile.logic_pixel,
        "deviceIdMasked": mask_device_id(&profile.device_id),
        "appVersion": profile.app_version,
        "appInstallTime": profile.app_install_time,
        "appUpdateTime": profile.app_update_time,
        "releaseYear": spec.release_year,
        "curated": spec.curated,
        "brand": spec.brand,
        "marketingName": spec.marketing_name,
        "abiFallback": spec.abi_fallback,
    })
}

/// 当前账号的机型配置（`?q=` 有值时顺带搜官方目录，附带实时请求头指纹预览与撞机检测）。
pub(crate) fn handle_device_get(
    request: tiny_http::Request,
    state: Shared,
    query: &str,
) -> Result<(), Error> {
    use crate::api::{client, device_table};
    let (scope, cur_id, cur_model, all_accounts) = {
        let st = lock_state(&state);
        let all: Vec<(String, String, String)> = st
            .book
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.label(), device_scope(&a.id)))
            .collect();
        match st.current_account() {
            Some(a) => {
                let sc = device_scope(&a.id);
                (sc.clone(), a.id.clone(), client::account_model(&sc), all)
            }
            None => (String::new(), String::new(), None, all),
        }
    };
    let spec = device_table::resolve_device_spec(cur_model.as_deref());
    let cpu = spec.cpu_model.clone();
    let hit = cur_model
        .as_deref()
        .and_then(|m| {
            device_table::catalog_lookup(m)
                .map(|e| json!({"name": e.name, "brand": e.brand, "codename": e.codename}))
                .or_else(|| {
                    spec.curated.then(|| {
                        json!({
                            "name": spec.marketing_name,
                            "brand": spec.brand,
                            "codename": m,
                        })
                    })
                })
        });

    // 体检：检测 ABI 兜底、通用 deviceName 以及多账号撞机风险
    let mut duplicate_accounts = Vec::new();
    let mut unbound_count = 0usize;
    for (id, label, sc) in &all_accounts {
        let m = client::account_model(sc);
        let s = device_table::resolve_device_spec(m.as_deref());
        if s.abi_fallback {
            unbound_count += 1;
        }
        if id != &cur_id
            && let (Some(a), Some(b)) = (cur_model.as_deref(), m.as_deref())
            && a.eq_ignore_ascii_case(b)
        {
            duplicate_accounts.push(label.clone());
        }
    }
    let generic_name = spec.device_name == "Android Device";
    let mut warnings = Vec::new();
    if spec.abi_fallback {
        warnings.push("当前 cpuModel 仍为 arm64-v8a（ABI 兜底），建议一键绑定主流真机".into());
    }
    if generic_name {
        warnings.push("当前 deviceName 仍为通用占位值「Android Device」，建议绑定具体机型代码".into());
    }
    if !duplicate_accounts.is_empty() {
        warnings.push(format!(
            "当前机型与以下账号撞机：{}（建议各账号使用不同真机）",
            duplicate_accounts.join("、")
        ));
    }

    let mut out = json!({
        "scope": scope,
        "model": cur_model,
        "cpuModel": cpu,
        "abiFallback": spec.abi_fallback,
        "catalogHit": hit,
        "devices": device_table::catalog().len(),
        "fingerprint": fingerprint_json(&scope, cur_model.as_deref()),
        "health": {
            "abiFallback": spec.abi_fallback,
            "genericName": generic_name,
            "duplicateAccounts": duplicate_accounts,
            "warnings": warnings,
        },
        "accountCount": all_accounts.len(),
        "unboundCount": unbound_count,
    });
    // 三种查询：?brand= 取该品牌机型；?q= 关键词搜；都没有就列品牌 + 平台 + 内置主流预设。
    let q = query_param(query, "q").unwrap_or_default();
    let brand = query_param(query, "brand").unwrap_or_default();
    let list = if !brand.trim().is_empty() {
        device_table::models_of_brand(&brand, 300)
    } else if q.trim().is_empty() {
        Vec::new()
    } else {
        device_table::search_catalog(&q, 16)
    };
    let found: Vec<Value> = list
        .into_iter()
        .map(|(code, e)| {
            let soc = device_table::soc_for_model(&code);
            json!({
                "model": code,
                "name": e.name,
                "brand": e.brand,
                "codename": e.codename,
                "hasSoc": soc.is_some(),
                "soc": soc,
            })
        })
        .collect();
    out["results"] = json!(found);
    if brand.trim().is_empty() && q.trim().is_empty() {
        let brands: Vec<Value> = device_table::brands()
            .into_iter()
            .map(|(name, count)| json!({"name": name, "count": count}))
            .collect();
        let platforms: Vec<Value> = device_table::platforms()
            .into_iter()
            .map(|(code, soc, name, vendor)| {
                json!({"code": code, "soc": soc, "name": name, "vendor": vendor})
            })
            .collect();
        let curated: Vec<Value> = device_table::curated_models()
            .into_iter()
            .map(|m| {
                json!({
                    "model": m.model,
                    "brand": m.brand,
                    "name": m.name,
                    "platform": m.platform,
                    "soc": m.soc,
                    "socName": m.soc_name,
                    "osVersion": m.os_version,
                    "physicPixel": m.physic_pixel,
                    "logicPixel": m.logic_pixel,
                    "releaseYear": m.release_year,
                })
            })
            .collect();
        out["brands"] = json!(brands);
        out["platforms"] = json!(platforms);
        out["curated"] = json!(curated);
        out["suggested"] = json!(
            device_table::suggested(9)
                .into_iter()
                .map(|(code, e)| json!({"model": code, "name": e.name, "brand": e.brand}))
                .collect::<Vec<_>>()
        );
    }
    json_ok(request, out)
}

/// 设置当前账号的机型。`model` 为空/null 表示清掉（回到 ABI）。
pub(crate) fn handle_device_put(
    request: tiny_http::Request,
    state: Shared,
    body: &Value,
) -> Result<(), Error> {
    use crate::api::client;
    let scope = {
        let st = lock_state(&state);
        match st.current_account() {
            Some(a) => device_scope(&a.id),
            None => return json_err(request, "请先登录再设置机型"),
        }
    };
    let dev = DeviceForm::parse(body);
    let model = dev.model();
    if let Some(m) = model
        && (m.len() > 64 || m.chars().any(char::is_control))
    {
        return json_err(request, "机型 code 不合法（最长 64，不能含控制字符）");
    }
    // 给了平台代号就顺手记一条用户级映射（内置表查不到 SoC 时用得上）
    if let (Some(m), Some(plat)) = (model, dev.platform())
        && let Err(e) = crate::api::device_table::set_user_model(m, plat)
    {
        return json_err_kind(request, &e);
    }
    if let Err(e) = client::save_account_model(&scope, model) {
        return json_err_kind(request, &e);
    }
    // 重建当前 client，让新的整套设备指纹立刻生效（不动 device_id）
    {
        let mut st = lock_state(&state);
        st.rebuild_client(&scope);
    }
    let spec = crate::api::device_table::resolve_device_spec(model);
    let hit = model
        .and_then(crate::api::device_table::catalog_lookup)
        .map(|e| json!({"name": e.name, "brand": e.brand, "codename": e.codename}));
    json_ok(
        request,
        json!({
            "model": model,
            "cpuModel": spec.cpu_model,
            "abiFallback": spec.abi_fallback,
            "catalogHit": hit,
            "fingerprint": fingerprint_json(&scope, model),
            "note": "整套设备指纹已更新并立即生效，原 device_id 保持不变（不触发 10121）"
        }),
    )
}

/// 一键智能匹配真实主流机型：`POST /api/device/auto`。
///
/// - `all = false`（默认）：为当前账号随机挑选一台主流国行真机，避开其他账号已用机型及当前旧机型；
/// - `all = true`：批量为多个账号分配互不重复的真机（`onlyUnbound = true` 仅补齐未绑定账号）。
pub(crate) fn handle_device_auto(
    request: tiny_http::Request,
    state: Shared,
    body: &Value,
) -> Result<(), Error> {
    use crate::api::{client, device_table};

    let all_mode = body.get("all").and_then(Value::as_bool).unwrap_or(false);
    let only_unbound = body
        .get("onlyUnbound")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let salt = crate::number::i64_to_u64(crate::crypto::envelope::now_ms()).unwrap_or(1);

    if !all_mode {
        let (scope, exclude) = {
            let st = lock_state(&state);
            let Some(cur) = st.current_account() else {
                return json_err(request, "请先登录再自动匹配机型");
            };
            let cur_sc = device_scope(&cur.id);
            let mut ex = Vec::new();
            for a in &st.book.accounts {
                let sc = device_scope(&a.id);
                if let Some(m) = client::account_model(&sc) {
                    ex.push(m);
                }
            }
            (cur_sc, ex)
        };
        let Some(picked) = device_table::pick_auto_model(&scope, salt, &exclude) else {
            return json_err(request, "内置主流机型库为空，无法自动匹配");
        };
        if let Err(e) = client::save_account_model(&scope, Some(&picked)) {
            return json_err_kind(request, &e);
        }
        {
            let mut st = lock_state(&state);
            st.rebuild_client(&scope);
        }
        let spec = device_table::resolve_device_spec(Some(&picked));
        return json_ok(
            request,
            json!({
                "model": picked,
                "name": spec.marketing_name,
                "brand": spec.brand,
                "cpuModel": spec.cpu_model,
                "fingerprint": fingerprint_json(&scope, Some(&picked)),
                "note": format!(
                    "已自动匹配真机：{} {}（{} / Android {} / {}），device_id 未变",
                    spec.brand, spec.marketing_name, spec.cpu_model, spec.os_version, spec.physic_pixel
                ),
            }),
        );
    }

    // 多账号批量防撞机分配
    let targets: Vec<(String, String, String)> = {
        let st = lock_state(&state);
        st.book
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.label(), device_scope(&a.id)))
            .collect()
    };
    if targets.is_empty() {
        return json_err(request, "当前账号池为空");
    }

    let mut taken: Vec<String> = Vec::new();
    let mut need_assign: Vec<(String, String, String)> = Vec::new();
    let mut skipped = 0usize;
    for (id, label, sc) in targets {
        let existing = client::account_model(&sc);
        let existing_spec = device_table::resolve_device_spec(existing.as_deref());
        if only_unbound && !existing_spec.abi_fallback {
            if let Some(m) = existing {
                taken.push(m);
            }
            skipped += 1;
        } else {
            need_assign.push((id, label, sc));
        }
    }

    let mut assigned_items = Vec::new();
    let mut rebuilt_scopes = Vec::new();
    for (idx, (id, label, sc)) in need_assign.into_iter().enumerate() {
        let Some(picked) = device_table::pick_auto_model(&sc, salt.wrapping_add(idx as u64), &taken)
        else {
            continue;
        };
        if let Err(e) = client::save_account_model(&sc, Some(&picked)) {
            return json_err_kind(request, &e);
        }
        taken.push(picked.clone());
        rebuilt_scopes.push(sc);
        let spec = device_table::resolve_device_spec(Some(&picked));
        assigned_items.push(json!({
            "id": id,
            "label": label,
            "model": picked,
            "brand": spec.brand,
            "name": spec.marketing_name,
            "cpuModel": spec.cpu_model,
            "osVersion": spec.os_version,
        }));
    }
    if !rebuilt_scopes.is_empty() {
        let mut st = lock_state(&state);
        for sc in &rebuilt_scopes {
            st.rebuild_client(sc);
        }
    }

    json_ok(
        request,
        json!({
            "total": assigned_items.len() + skipped,
            "assigned": assigned_items.len(),
            "skipped": skipped,
            "items": assigned_items,
            "note": format!(
                "已为 {} 个账号分配互不重复的真实机型（跳过 {} 个已绑定账号），device_id 均保持不变",
                assigned_items.len(),
                skipped
            ),
        }),
    )
}

/// 网络自检：分别探 Overpass 三个端点和高德瓦片，各自报耗时与错误。
///
/// 生成轨迹卡在「拉路网 / 建筑 / 瓦片」时，最需要回答的是「到底哪条不通」。
/// 这里只做连通性探测（一个空 bbox 的极小查询、一张瓦片），不参与生成，
/// 也不写缓存，失败不影响任何功能。
pub(crate) fn handle_netcheck(request: tiny_http::Request) -> Result<(), Error> {
    use std::time::{Duration, Instant};
    let mut items: Vec<Value> = Vec::new();

    // Overpass：空 bbox 查询，只验证能否拿到 elements。
    let enc = percent_encode("[out:json][timeout:5];node(0,0,0.01,0.01);out;");
    for host in crate::track::roadnet::OVERPASS_HOSTS {
        let t0 = Instant::now();
        let (ok, detail) = match ureq::get(&format!("{host}?data={enc}"))
            .set("User-Agent", "pace-forge/0.1 (netcheck)")
            .timeout(Duration::from_secs(8))
            .call()
        {
            Ok(r) => match r.into_string() {
                Ok(t) if t.contains("\"elements\"") => (true, "连通".to_string()),
                Ok(_) => (false, "返回内容异常".to_string()),
                Err(e) => (false, format!("读取失败: {e}")),
            },
            Err(e) => (false, format!("{e}")),
        };
        items.push(json!({
            "name": format!("Overpass {}", host_short(host)),
            "ok": ok,
            "ms": crate::number::u128_to_u64_saturating(t0.elapsed().as_millis()),
            "detail": detail
        }));
    }

    // 高德瓦片：拿一张固定瓦片（北京附近），只验证能不能下载到图。
    let tile = "https://webrd01.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=1&style=8&x=3360&y=1558&z=17";
    let t0 = Instant::now();
    let (ok, detail) = match ureq::get(tile)
        .set("User-Agent", "Mozilla/5.0 (compatible; pace-forge/0.1)")
        .set("Referer", "https://www.amap.com/")
        .timeout(Duration::from_secs(6))
        .call()
    {
        Ok(r) => {
            use std::io::Read as _;
            let mut rd = r.into_reader().take(4096);
            let mut buf = Vec::new();
            match rd.read_to_end(&mut buf) {
                Ok(_) if buf.len() > 512 => (true, "连通".to_string()),
                Ok(_) => (false, "返回内容过短（可能被拦截）".to_string()),
                Err(e) => (false, format!("读取失败: {e}")),
            }
        }
        Err(e) => (false, format!("{e}")),
    };
    items.push(json!({
        "name": "高德瓦片 webrd01",
        "ok": ok,
        "ms": crate::number::u128_to_u64_saturating(t0.elapsed().as_millis()),
        "detail": detail
    }));

    let all_ok = items.iter().all(|i| i["ok"].as_bool().unwrap_or(false));
    let hint = if all_ok {
        "链路都通：卡住就不是网络问题，看结果面板里的「[耗时]」行定位在哪一段"
    } else {
        "有一项不通：对应那一步会等满超时才放弃，生成因此变慢；日志里的 [roads]/[block]/[tiles] 就是它"
    };
    json_ok(
        request,
        json!({"allOk": all_ok, "hint": hint, "items": items, "version": crate::VERSION}),
    )
}
