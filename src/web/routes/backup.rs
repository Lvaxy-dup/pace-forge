#![allow(
    clippy::needless_pass_by_value,
    reason = "参数按值收是路由处理器统一约定"
)]
#![allow(
    clippy::too_many_lines,
    reason = "导入导出流程需按序完成校验、落盘与状态重建，拆散反而割裂事务边界"
)]

//! 防锁号加密迁移包（`.pfbackup`）：一键导出 / 导入完整运行环境。
//!
//! 解决换机或重装系统时的两大痛点：
//! 1. 漏拷 `.pace-forge-device-id-*` 导致服务端判「新设备」直接触发 `10121` 锁号一小时；
//! 2. `accounts.json` 密码绑定本机 `machine_key`，直接拷到新电脑解不开。
//!
//! 加密规范（Encrypt-then-MAC）：
//! - 口令经 100,000 轮迭代 SHA-256 KDF（带 16B 随机盐）派生 16B AES 密钥 + 32B HMAC 密钥；
//! - AES-128-CBC (PKCS#7) + 16B 随机 IV 加密 UTF-8 JSON 载荷；
//! - HMAC-SHA256 覆盖 `version || salt || iv || ciphertext`，解密前常量时间验签，防篡改与错口令。

use crate::api::{accounts, client, egress, session};
use crate::error::{Error, ErrorKind};
use crate::track::roadnet;
use crate::web::http::{json_err, json_err_kind, json_ok};
use crate::web::routes::presets::{RoutePreset, load_presets_in, update_presets_in};
use crate::web::state::{Shared, lock_state};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const BACKUP_PREFIX: &str = "PFBACKUP1:";
const KDF_ROUNDS: u32 = 100_000;
const MIN_PASSPHRASE_CHARS: usize = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupAccount {
    id: String,
    username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    #[serde(default)]
    uid: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    unid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    school: String,
    #[serde(default)]
    last_login_ms: i64,
    #[serde(default)]
    last_submit_ms: i64,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupPayload {
    format_version: u32,
    exported_at_ms: i64,
    accounts: Vec<BackupAccount>,
    /// `scope`（空串代表默认，或手机号）→ 32 位十六进制 `device_id`。
    #[serde(default)]
    device_ids: BTreeMap<String, String>,
    /// `scope` → 机型代号。
    #[serde(default)]
    device_models: BTreeMap<String, String>,
    /// 本地手绘建筑禁区多边形。
    #[serde(default)]
    blockers: Vec<Vec<(f64, f64)>>,
    /// 路线预设列表。
    #[serde(default)]
    presets: Vec<RoutePreset>,
    /// 出口代理（仅保留已脱敏的 `http://host:port`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    egress_proxy: Option<String>,
}

/// 标准 HMAC-SHA256（RFC 2104），纯安全 Rust，无需引入额外 crate。
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut mac = [0u8; 32];
    mac.copy_from_slice(&out);
    mac
}

/// 迭代 100,000 轮 SHA-256 派生 `(enc_key[16], mac_key[32])`。
fn derive_backup_keys(passphrase: &str, salt: &[u8; 16]) -> ([u8; 16], [u8; 32]) {
    let mut state = [0u8; 32];
    let mut h = Sha256::new();
    h.update(b"pace-forge/pfbackup/v1");
    h.update(salt);
    h.update(passphrase.as_bytes());
    state.copy_from_slice(&h.finalize());

    for round in 0..KDF_ROUNDS {
        let mut step = Sha256::new();
        step.update(state);
        step.update(salt);
        step.update(passphrase.as_bytes());
        step.update(round.to_be_bytes());
        state.copy_from_slice(&step.finalize());
    }

    let mut enc_h = Sha256::new();
    enc_h.update(b"enc");
    enc_h.update(state);
    let enc_d = enc_h.finalize();
    let mut enc_key = [0u8; 16];
    enc_key.copy_from_slice(&enc_d[..16]);

    let mut mac_h = Sha256::new();
    mac_h.update(b"mac");
    mac_h.update(state);
    let mac_d = mac_h.finalize();
    let mut mac_key = [0u8; 32];
    mac_key.copy_from_slice(&mac_d);

    (enc_key, mac_key)
}

fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn seal_backup(payload: &BackupPayload, passphrase: &str) -> Result<String, Error> {
    use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    use base64::Engine as _;
    use rand::RngExt as _;
    type Enc = cbc::Encryptor<aes::Aes128>;

    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(ErrorKind::client(format!(
            "备份加密口令至少需要 {MIN_PASSPHRASE_CHARS} 个字符"
        )));
    }

    let plaintext = serde_json::to_vec(payload)
        .map_err(|e| ErrorKind::client(format!("序列化备份载荷失败: {e}")))?;

    let mut rng = rand::rng();
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    rng.fill(&mut salt);
    rng.fill(&mut iv);

    let (enc_key, mac_key) = derive_backup_keys(passphrase, &salt);
    let ct = Enc::new(&enc_key.into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(&plaintext);

    let mut mac_input = Vec::with_capacity(BACKUP_PREFIX.len() + 32 + ct.len());
    mac_input.extend_from_slice(BACKUP_PREFIX.as_bytes());
    mac_input.extend_from_slice(&salt);
    mac_input.extend_from_slice(&iv);
    mac_input.extend_from_slice(&ct);
    let mac = hmac_sha256(&mac_key, &mac_input);

    let mut blob = Vec::with_capacity(64 + ct.len());
    blob.extend_from_slice(&salt);
    blob.extend_from_slice(&iv);
    blob.extend_from_slice(&mac);
    blob.extend_from_slice(&ct);

    Ok(format!(
        "{BACKUP_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(blob)
    ))
}

fn open_backup(content: &str, passphrase: &str) -> Result<BackupPayload, Error> {
    use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
    use base64::Engine as _;
    type Dec = cbc::Decryptor<aes::Aes128>;

    let trimmed = content.trim();
    let Some(b64) = trimmed.strip_prefix(BACKUP_PREFIX) else {
        return Err(ErrorKind::client(
            "不是合法的 pace-forge 迁移包（缺少 PFBACKUP1: 文件头）".into(),
        ));
    };
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| ErrorKind::client(format!("迁移包 Base64 损坏: {e}")))?;
    if raw.len() < 80 || (raw.len() - 64) % 16 != 0 {
        return Err(ErrorKind::client("迁移包长度异常或已截断".into()));
    }

    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    salt.copy_from_slice(&raw[..16]);
    iv.copy_from_slice(&raw[16..32]);
    let expected_mac = &raw[32..64];
    let ct = &raw[64..];

    let (enc_key, mac_key) = derive_backup_keys(passphrase, &salt);
    let mut mac_input = Vec::with_capacity(BACKUP_PREFIX.len() + 32 + ct.len());
    mac_input.extend_from_slice(BACKUP_PREFIX.as_bytes());
    mac_input.extend_from_slice(&salt);
    mac_input.extend_from_slice(&iv);
    mac_input.extend_from_slice(ct);
    let actual_mac = hmac_sha256(&mac_key, &mac_input);

    if !ct_eq_bytes(&actual_mac, expected_mac) {
        return Err(ErrorKind::client(
            "解密失败：备份口令错误或文件已被篡改".into(),
        ));
    }

    let pt = Dec::new(&enc_key.into(), &iv.into())
        .decrypt_padded_vec::<Pkcs7>(ct)
        .map_err(|e| ErrorKind::client(format!("迁移包解密失败: {e}")))?;

    let payload: BackupPayload = serde_json::from_slice(&pt)
        .map_err(|e| ErrorKind::client(format!("迁移包内容解析失败: {e}")))?;
    if payload.format_version != 1 {
        return Err(ErrorKind::client(format!(
            "不支持的迁移包版本: v{}",
            payload.format_version
        )));
    }
    Ok(payload)
}

/// 导出加密迁移包：`POST /api/backup/export`。
pub(crate) fn handle_backup_export(
    request: tiny_http::Request,
    state: Shared,
    body: &Value,
) -> Result<(), Error> {
    let passphrase = body.get("passphrase").and_then(Value::as_str).unwrap_or("");
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return json_err(
            request,
            &format!("请设置至少 {MIN_PASSPHRASE_CHARS} 位加密口令"),
        );
    }

    let home = session::home_dir();
    let dir = session::data_dir();

    let book_accounts = {
        let st = lock_state(&state);
        st.book.accounts.clone()
    };

    let mut device_ids = BTreeMap::new();
    let mut device_models = BTreeMap::new();
    if let Some(default_dev) = client::read_device_id_in(&home, "") {
        device_ids.insert(String::new(), default_dev);
    }
    if let Some(default_model) = client::device_model_in(&home, "") {
        device_models.insert(String::new(), default_model);
    }

    let mut exported_accounts = Vec::with_capacity(book_accounts.len());
    for a in &book_accounts {
        let plain_pw = if a.password_enc.is_empty() {
            None
        } else {
            accounts::open_password(&a.password_enc).ok()
        };
        let scope = if a.username.is_empty() {
            a.id.as_str()
        } else {
            a.username.as_str()
        };
        if let Some(did) = client::read_device_id_in(&home, scope) {
            device_ids.insert(scope.to_string(), did);
        }
        if let Some(m) = client::device_model_in(&home, scope) {
            device_models.insert(scope.to_string(), m);
        }
        exported_accounts.push(BackupAccount {
            id: a.id.clone(),
            username: a.username.clone(),
            password: plain_pw,
            uid: a.uid.clone(),
            token: a.token.clone(),
            unid: a.unid.clone(),
            name: a.name.clone(),
            school: a.school.clone(),
            last_login_ms: a.last_login_ms,
            last_submit_ms: a.last_submit_ms,
            enabled: a.enabled,
        });
    }

    let blockers = roadnet::load_local_blockers();
    let presets = load_presets_in(&dir);
    let egress_proxy = egress::current_proxy().and_then(|raw| egress::parse_proxy(&raw).ok());

    let now_ms = crate::crypto::envelope::now_ms();
    let payload = BackupPayload {
        format_version: 1,
        exported_at_ms: now_ms,
        accounts: exported_accounts,
        device_ids,
        device_models,
        blockers,
        presets,
        egress_proxy,
    };

    let sealed = match seal_backup(&payload, passphrase) {
        Ok(s) => s,
        Err(e) => return json_err_kind(request, &e),
    };

    let (y, m, d, _) =
        crate::api::obs::civil_from_days((now_ms / 1000 + 8 * 3600).div_euclid(86_400), 0);
    let filename = format!("pace-forge-backup-{y:04}{m:02}{d:02}.pfbackup");

    json_ok(
        request,
        json!({
            "filename": filename,
            "content": sealed,
            "summary": {
                "accounts": payload.accounts.len(),
                "deviceIds": payload.device_ids.len(),
                "deviceModels": payload.device_models.len(),
                "blockers": payload.blockers.len(),
                "presets": payload.presets.len(),
                "hasProxy": payload.egress_proxy.is_some(),
            }
        }),
    )
}

/// 导入加密迁移包：`POST /api/backup/import`。
pub(crate) fn handle_backup_import(
    request: tiny_http::Request,
    state: Shared,
    body: &Value,
) -> Result<(), Error> {
    let passphrase = body.get("passphrase").and_then(Value::as_str).unwrap_or("");
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    let overwrite = body
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if passphrase.is_empty() || content.trim().is_empty() {
        return json_err(request, "请提供迁移包内容和解密口令");
    }

    let payload = match open_backup(content, passphrase) {
        Ok(p) => p,
        Err(e) => return json_err_kind(request, &e),
    };

    let home = session::home_dir();
    let dir = session::data_dir();

    // 1. 先恢复设备 ID 与机型（必须在重建 client 之前完成，保证恢复后立即生效且防 10121）
    let mut restored_device_ids = 0usize;
    for (scope, did) in &payload.device_ids {
        if let Err(e) = client::write_device_id_in(&home, scope, did) {
            return json_err_kind(request, &e);
        }
        restored_device_ids += 1;
    }
    let mut restored_models = 0usize;
    for (scope, model) in &payload.device_models {
        if let Err(e) = client::save_account_model_in(&home, scope, Some(model)) {
            return json_err_kind(request, &e);
        }
        restored_models += 1;
    }

    // 2. 恢复账号库（用当前新机器的 machine_key 重新加密密码）
    let mut imported_accounts = 0usize;
    {
        let mut st = lock_state(&state);
        let mut book = if overwrite {
            accounts::Book::default()
        } else {
            st.book.clone()
        };
        let current = if overwrite { None } else { st.current.clone() };
        for ba in &payload.accounts {
            let enc = match &ba.password {
                Some(pw) if !pw.is_empty() => match accounts::seal_password(pw) {
                    Ok(enc) => enc,
                    Err(e) => return json_err_kind(request, &e),
                },
                _ => String::new(),
            };
            let acc = accounts::Account {
                id: ba.id.clone(),
                username: ba.username.clone(),
                password_enc: enc,
                uid: ba.uid.clone(),
                token: ba.token.clone(),
                unid: ba.unid.clone(),
                name: ba.name.clone(),
                school: ba.school.clone(),
                last_login_ms: ba.last_login_ms,
                last_submit_ms: ba.last_submit_ms,
                enabled: ba.enabled,
            };
            book.upsert(acc);
            imported_accounts += 1;
        }
        let installed = st.install_account_book(&dir, book, current);
        // 账号库已落盘但兼容会话保存失败时，内存仍需能使用已导入的账号。
        st.rebuild_all_clients();
        if let Err(e) = installed {
            return json_err_kind(request, &e);
        }
    }

    // 3. 恢复建筑禁区
    let mut restored_blockers = 0usize;
    if overwrite || !payload.blockers.is_empty() {
        if let Err(e) = roadnet::save_local_blockers(&payload.blockers) {
            return json_err_kind(request, &e);
        }
        restored_blockers = payload.blockers.len();
    }

    // 4. 合并或覆盖路线预设
    let mut restored_presets = 0usize;
    if overwrite || !payload.presets.is_empty() {
        let restored = update_presets_in(&dir, |existing| {
            if overwrite {
                existing.clear();
            }
            for p in &payload.presets {
                if let Some(slot) = existing.iter_mut().find(|x| x.id == p.id) {
                    *slot = p.clone();
                } else {
                    if existing.len() >= 50 {
                        return Err(ErrorKind::client(
                            "导入后路线预设超过 50 条，请先清理旧预设".into(),
                        ));
                    }
                    existing.push(p.clone());
                }
            }
            Ok(payload.presets.len())
        });
        match restored {
            Ok(count) => restored_presets = count,
            Err(e) => return json_err_kind(request, &e),
        }
    }

    // 5. 恢复出口代理（可选）
    if overwrite || payload.egress_proxy.is_some() {
        if let Err(e) = egress::save_proxy(payload.egress_proxy.as_deref()) {
            return json_err_kind(request, &e);
        }
        let mut st = lock_state(&state);
        st.rebuild_all_clients();
    }

    json_ok(
        request,
        json!({
            "importedAccounts": imported_accounts,
            "restoredDeviceIds": restored_device_ids,
            "restoredModels": restored_models,
            "restoredBlockers": restored_blockers,
            "restoredPresets": restored_presets,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload() -> BackupPayload {
        let mut dids = BTreeMap::new();
        dids.insert(
            "13800000000".into(),
            "0123456789abcdef0123456789abcdef".into(),
        );
        BackupPayload {
            format_version: 1,
            exported_at_ms: 1_760_000_000_000,
            accounts: vec![BackupAccount {
                id: "1001".into(),
                username: "13800000000".into(),
                password: Some("Secret#123".into()),
                uid: "1001".into(),
                token: "tok-abc".into(),
                unid: "unid-xyz".into(),
                name: "测试账号".into(),
                school: "示例大学".into(),
                last_login_ms: 1_760_000_000_000,
                last_submit_ms: 0,
                enabled: true,
            }],
            device_ids: dids,
            device_models: BTreeMap::new(),
            blockers: Vec::new(),
            presets: Vec::new(),
            egress_proxy: Some("http://127.0.0.1:7890".into()),
        }
    }

    #[test]
    fn backup_seal_and_open_roundtrip() {
        let p = sample_payload();
        let sealed = seal_backup(&p, "strong-pass-123").unwrap();
        assert!(sealed.starts_with(BACKUP_PREFIX));
        let opened = open_backup(&sealed, "strong-pass-123").unwrap();
        assert_eq!(opened.accounts.len(), 1);
        assert_eq!(opened.accounts[0].password.as_deref(), Some("Secret#123"));
        assert_eq!(
            opened.device_ids.get("13800000000").map(String::as_str),
            Some("0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn wrong_passphrase_and_tamper_are_rejected() {
        let p = sample_payload();
        let sealed = seal_backup(&p, "correct-pass").unwrap();
        assert!(open_backup(&sealed, "wrong-pass").is_err());

        // 篡改密文末尾字节，HMAC 必须直接拒绝
        let mut tampered = sealed.clone();
        let last = tampered.pop().unwrap_or('A');
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(open_backup(&tampered, "correct-pass").is_err());
    }

    #[test]
    fn short_passphrase_is_rejected() {
        let p = sample_payload();
        assert!(seal_backup(&p, "123").is_err());
    }
}
