#![allow(
    clippy::assert_is_empty,
    reason = "断言统一写成 assert_eq! 形态，与相邻的长度断言保持一致"
)]
#![allow(
    clippy::assigning_clones,
    reason = "克隆赋值是两段所有权独立的路径，改成 clone_from 会改变借用关系"
)]
#![allow(
    clippy::doc_markdown,
    reason = "文档里这些是专有名词和路径，加反引号会把正文切碎"
)]
#![allow(
    clippy::needless_pass_by_value,
    reason = "参数按值收是接口约定（axum 提取器 / marker 语义），改引用会引入不必要的生命周期"
)]
#![allow(
    clippy::similar_names,
    reason = "几何公式里 lat/lng/x/y 是通用记号，改名反而看不清式子"
)]

//! 控制台进程态：账号簿、每个账号的 `Client`、会话归属与设备作用域。

use crate::api::client::{Client, DeviceProfile};
use crate::api::login::UserProfile;
use crate::api::{accounts, session};
use crate::error::{Error, ErrorKind};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub(super) type Shared = Arc<Mutex<State>>;

pub(super) struct State {
    /// 账号库（落盘）。
    pub(super) book: crate::api::accounts::Book,
    /// 每个账号一个独立 Client，token 互不干扰。
    pub(super) clients: std::collections::HashMap<String, Client>,
    /// 当前选中的账号 id。
    pub(super) current: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum AccountSessionAction {
    Logout,
    Delete,
}

impl State {
    /// 从磁盘恢复所有账号的登录态。
    ///
    /// 两条来源都要看：登录成功时会写 `session.json`，但 `accounts.json` 里那一
    /// 条不一定已经跟上（uid/token 为空）。只看 book 的话，重启一次就掉登录，
    /// 用户得重新过一次极验——而 session.json 里明明有完整 token。
    pub(super) fn restore() -> Self {
        let book = restore_account_book(&session::data_dir());
        let mut clients = std::collections::HashMap::new();
        for a in &book.accounts {
            if a.logged_in() {
                clients.insert(a.id.clone(), make_client(&a.uid, &a.token, &a.unid));
            }
        }
        let current = book
            .accounts
            .iter()
            .find(|a| a.logged_in())
            .map(|a| a.id.clone());
        if let Some(id) = &current {
            println!("[web] 恢复 {} 个账号，当前={id}", clients.len());
        }
        Self {
            book,
            clients,
            current,
        }
    }

    /// 改了设备字段（机型）之后重建这个账号的 client：下一次请求就带新 cpuModel。
    ///
    /// 只重建 clients 里的条目，不动 book 里的凭据——设备字段和登录态是两回事。
    pub(super) fn rebuild_client(&mut self, uid: &str) {
        let found = self
            .book
            .accounts
            .iter()
            .find(|a| a.id == uid || a.username == uid)
            .map(|a| (a.id.clone(), a.uid.clone(), a.token.clone(), a.unid.clone()));
        if let Some((id, u, t, un)) = found {
            self.clients.insert(id, make_client(&u, &t, &un));
        }
    }

    /// 全部账号重建 client（改出口后调用）。返回重建个数。
    pub(super) fn rebuild_all_clients(&mut self) -> usize {
        let list: Vec<(String, String, String, String)> = self
            .book
            .accounts
            .iter()
            .map(|a| (a.id.clone(), a.uid.clone(), a.token.clone(), a.unid.clone()))
            .collect();
        let mut n = 0;
        for (id, u, t, un) in list {
            self.clients.insert(id, make_client(&u, &t, &un));
            n += 1;
        }
        n
    }

    /// 当前账号。
    pub(super) fn current_account(&self) -> Option<&crate::api::accounts::Account> {
        self.current.as_ref().and_then(|id| self.book.get(id))
    }

    /// 当前账号是否可发请求。
    pub(super) fn logged_in(&self) -> bool {
        self.current_account()
            .is_some_and(super::super::api::accounts::Account::logged_in)
    }

    /// 当前账号的 Client。
    pub(super) fn client(&self) -> Option<&Client> {
        self.current.as_ref().and_then(|id| self.clients.get(id))
    }

    /// 某账号的 Client。
    pub(super) fn client_of(&self, id: &str) -> Option<&Client> {
        self.clients.get(id)
    }

    /// 在同一次持锁读取中校验账号并固定提交使用的客户端。
    pub(super) fn submission_context(
        &self,
        expect_id: Option<&str>,
    ) -> Result<(String, Client), Error> {
        let id = self
            .current
            .as_deref()
            .ok_or_else(|| ErrorKind::Auth("请先登录".into()))?;
        if let Some(want) = expect_id.filter(|want| *want != id) {
            return Err(ErrorKind::client(format!(
                "当前登录的是 {id}，不是 expectUid 指定的 {want}，已拒绝提交"
            )));
        }
        if !self.logged_in() {
            return Err(ErrorKind::Auth("请先登录".into()));
        }
        let client = self
            .client_of(id)
            .ok_or_else(|| ErrorKind::Auth("当前账号没有可用会话，请重新登录".into()))?;
        Ok((id.to_string(), client.clone()))
    }

    /// 更新实际提交账号，期间切换当前账号不改变提交归属。
    pub(super) fn mark_submitted(
        &mut self,
        dir: &Path,
        id: &str,
        now_ms: i64,
    ) -> Result<(), Error> {
        let account = self
            .book
            .get_mut(id)
            .ok_or_else(|| ErrorKind::client("提交期间账号已移除，未更新本地提交时间".into()))?;
        account.last_submit_ms = now_ms;
        accounts::save_in_dir(dir, &self.book)
    }

    /// 用新登录结果更新一个账号。
    pub(super) fn apply_login(&mut self, id: &str, p: &UserProfile) {
        if let Some(a) = self.book.get_mut(id) {
            a.uid = p.uid.clone();
            a.token = p.token.clone();
            a.unid = p.unid.clone();
            a.name = p.name.clone();
            a.school = p.campus_name.clone();
            a.last_login_ms = crate::crypto::envelope::now_ms();
            // 能登录成功就说明凭据有效，标记启用；否则 login-all 会一直跳过它
            a.enabled = true;
        }
        self.clients
            .insert(id.to_string(), make_client(&p.uid, &p.token, &p.unid));
        self.current = Some(id.to_string());
        let _ = crate::api::accounts::save(&self.book);
        // 同步写一份 session.json，让 CLI 也能直接用（原来只有 Web 有登录态，
        // CLI 永远报「未登录」）。
        let sess = crate::api::session::Session {
            username: self
                .book
                .get(id)
                .map(|account| account.username.clone())
                .unwrap_or_default(),
            uid: p.uid.clone(),
            token: p.token.clone(),
            unid: p.unid.clone(),
            name: p.name.clone(),
            campus_name: p.campus_name.clone(),
            depart: p.depart.clone(),
            grade_class: p.grade_class.clone(),
            ..Default::default()
        };
        let _ = crate::api::session::save_session(&sess);
    }

    pub(super) fn persist(&self) {
        if let Err(e) = crate::api::accounts::save(&self.book) {
            eprintln!("保存账号库失败: {e}");
        }
    }

    /// 安装导入的账号库，并同步 CLI 会话，避免重启时恢复被覆盖的旧账号。
    pub(super) fn install_account_book(
        &mut self,
        dir: &Path,
        book: accounts::Book,
        current: Option<String>,
    ) -> Result<(), Error> {
        let current = current.filter(|id| book.get(id).is_some()).or_else(|| {
            book.accounts
                .iter()
                .find(|a| a.logged_in())
                .or_else(|| book.accounts.first())
                .map(|a| a.id.clone())
        });
        // 先消除旧缓存：即使随后保存失败，旧账号的凭据仍完整保留在旧账号库里。
        session::clear_session_if_below(dir, |_| true)?;
        accounts::save_in_dir(dir, &book)?;
        self.book = book;
        self.current = current;
        self.clients.clear();
        if let Some(account) = self.current_account().filter(|a| a.logged_in()) {
            session::save_session_below(
                dir,
                &session::Session {
                    uid: account.uid.clone(),
                    token: account.token.clone(),
                    unid: account.unid.clone(),
                    username: account.username.clone(),
                    name: account.name.clone(),
                    campus_name: account.school.clone(),
                    ..Default::default()
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn end_account_session(
        &mut self,
        dir: &Path,
        id: &str,
        action: AccountSessionAction,
    ) -> Result<bool, Error> {
        let mut book = self.book.clone();
        match action {
            AccountSessionAction::Logout => {
                let account = book
                    .get_mut(id)
                    .ok_or_else(|| ErrorKind::client("账号不存在".into()))?;
                account.token.clear();
                account.uid.clear();
                account.unid.clear();
            }
            AccountSessionAction::Delete => {
                if !book.remove(id) {
                    return Err(ErrorKind::client("账号不存在".into()));
                }
            }
        }
        // 先清理会话，再保存账号库，避免 Web 重启时恢复已退出或删除的账号。
        session::clear_session_if_below(dir, |cached| {
            session_owner(&self.book, cached)
                .is_some_and(|index| self.book.accounts[index].id == id)
        })?;
        accounts::save_in_dir(dir, &book)?;

        self.book = book;
        self.clients.remove(id);
        let was_current = self.current.as_deref() == Some(id);
        if was_current {
            self.current = None;
        }
        Ok(was_current)
    }
}

pub(super) fn restore_account_book(dir: &Path) -> accounts::Book {
    let mut book = accounts::load_in_dir(dir);
    // 读时迁移：旧 v1 密文升级成 v2（随机 salt+IV），有升级才落盘一次。
    if accounts::upgrade_legacy_passwords(&mut book) > 0 {
        let _ = accounts::save_in_dir(dir, &book);
    }
    let cached = session::load_session_below(dir);
    if !cached.is_valid() {
        return book;
    }
    if let Some(index) = session_owner(&book, &cached) {
        let account = &mut book.accounts[index];
        if !account.logged_in() {
            account.uid = cached.uid;
            account.token = cached.token;
            account.unid = cached.unid;
        }
    } else {
        // 旧版本可能只存了 session.json，补回账号行，密码留空。
        book.accounts.push(accounts::Account {
            id: cached.uid.clone(),
            username: cached.username,
            uid: cached.uid,
            token: cached.token,
            unid: cached.unid,
            name: cached.name,
            school: cached.campus_name,
            enabled: true,
            ..Default::default()
        });
    }
    book
}

pub(super) fn session_owner(book: &accounts::Book, cached: &session::Session) -> Option<usize> {
    if !cached.is_valid() {
        return None;
    }
    book.accounts
        .iter()
        .position(|account| account.id == cached.uid || account.uid == cached.uid)
        .or_else(|| {
            book.accounts.iter().position(|account| {
                account.uid.is_empty()
                    && !cached.username.is_empty()
                    && account.username == cached.username
            })
        })
}

/// 一次退出或删除的结果；未确认远端退出时删除请求可要求显式确认。
pub(super) struct EndSessionResult {
    pub(super) remote: bool,
    pub(super) was_current: bool,
    pub(super) outcome: EndSessionOutcome,
}

/// 会话操作可能完成、没有目标，或等待用户确认强制删除。
pub(super) enum EndSessionOutcome {
    Ended,
    NotFound,
    NeedsConfirmation,
}

/// 使用固定的会话快照请求远端，网络失败时保留原凭据。
pub(super) fn remote_logout(account: &accounts::Account, client: Option<Client>) -> bool {
    if account.token.is_empty() {
        return false;
    }
    let mut client =
        client.unwrap_or_else(|| make_client(&account.uid, &account.token, &account.unid));
    crate::api::login::logout(&mut client).unwrap_or(false)
}

/// 网络请求放在全局状态锁外；重新加锁后只结束同一份登录态。
pub(super) fn end_session_with(
    state: &Shared,
    dir: &Path,
    id: &str,
    action: AccountSessionAction,
    force: bool,
    logout: impl FnOnce(&accounts::Account, Option<Client>) -> bool,
) -> Result<EndSessionResult, Error> {
    let (account, client) = {
        let st = lock_state(state);
        let Some(account) = st.book.get(id) else {
            if matches!(action, AccountSessionAction::Delete) {
                return Ok(EndSessionResult {
                    remote: false,
                    was_current: false,
                    outcome: EndSessionOutcome::NotFound,
                });
            }
            return Err(ErrorKind::client("账号不存在".into()));
        };
        (account.clone(), st.client_of(id).cloned())
    };
    let remote = logout(&account, client);
    let mut st = lock_state(state);
    let current = st
        .book
        .get(id)
        .ok_or_else(|| ErrorKind::client("退出期间账号已移除，请刷新页面".into()))?;
    if current.uid != account.uid || current.token != account.token || current.unid != account.unid
    {
        return Err(ErrorKind::client(
            "退出期间登录态已更新，已保留新会话，请刷新后重试".into(),
        ));
    }
    if !account.token.is_empty() && !remote && !force {
        if matches!(action, AccountSessionAction::Logout) {
            return Err(ErrorKind::network(
                "服务端未确认退出，已保留本地会话，请检查网络后重试".into(),
            ));
        }
        return Ok(EndSessionResult {
            remote,
            was_current: false,
            outcome: EndSessionOutcome::NeedsConfirmation,
        });
    }
    let was_current = st.end_account_session(dir, id, action)?;
    Ok(EndSessionResult {
        remote,
        was_current,
        outcome: EndSessionOutcome::Ended,
    })
}

pub(super) fn make_client(uid: &str, token: &str, unid: &str) -> Client {
    // 每个账号独立的 device_id，避免被按设备聚合。
    //
    // 作用域必须和登录时完全一致：登录前不知道 uid，用的是手机号。
    // 之前这里传 uid、登录时传手机号，同一个账号会算出两套 device_id，
    // 服务端当成两台手机，直接触发 10121「此账号已在其他设备登录」并把
    // 账号锁一小时。
    let mut c = Client::new(DeviceProfile::for_account(&device_scope(uid)));
    c.creds = crate::api::client::Credentials {
        uid: Some(uid.to_string()),
        token: Some(token.to_string()),
        unid: Some(unid.to_string()),
    };
    c
}

/// 设备作用域：一个账号有且只有一套 `device_id`。
///
/// 账号库里 id 是 uid、username 是手机号。登录前后拿到的标识不同，但必须
/// 映射到同一个作用域，否则就是「换手机登录」。
pub(super) fn device_scope(id_or_username: &str) -> String {
    let book = crate::api::accounts::load();
    // id 命中就直接用 username，保证和登录时一致
    if let Some(a) = book.accounts.iter().find(|a| a.id == id_or_username)
        && !a.username.is_empty()
    {
        return a.username.clone();
    }
    // 传进来本来就是手机号
    id_or_username.to_string()
}

/// 取全局状态锁，**中毒也恢复**。
///
/// 默认的 `lock()` 在某次持锁线程 panic 之后会永久返回 `Err`——`PoisonError`
/// 是粘的，之后每一个请求都跟着失败，整个控制台只能重启。对一个本机单进程
/// 控制台来说，"数据可能不一致" 远好过 "必须重启"，所以这里强制取回内层值
/// 并留一行日志，至少让现象可见。
pub(super) fn lock_state(state: &Shared) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| {
        eprintln!("! [state] 状态锁已中毒（有线程持锁时 panic 过），强制恢复继续");
        e.into_inner()
    })
}

#[cfg(test)]
mod tests {
    use super::device_scope;
    use super::*;
    use crate::test_support::{TestDir, assert_isolated};
    impl State {
        /// 只有测试在用：真实启动走 `restore`。
        pub(super) fn new() -> Self {
            Self {
                book: crate::api::accounts::Book::default(),
                clients: std::collections::HashMap::new(),
                current: None,
            }
        }
    }
    fn saved_account(id: &str, uid: &str, username: &str) -> accounts::Account {
        accounts::Account {
            id: id.into(),
            uid: uid.into(),
            username: username.into(),
            token: format!("test-key-{id}"),
            unid: "test-unid".into(),
            password_enc: "saved-password".into(),
            name: "同名测试账号".into(),
            enabled: true,
            ..Default::default()
        }
    }

    fn fixture(name: &str) -> (TestDir, State) {
        let temp = TestDir::new(name);
        let dir = temp.data();
        assert_isolated(&dir, "Web 账号会话");
        let mut state = State::new();
        state.book.upsert(saved_account("first", "uid-a", "user-a"));
        state
            .book
            .upsert(saved_account("second", "uid-b", "user-b"));
        state.current = Some("first".into());
        accounts::save_in_dir(&dir, &state.book).unwrap();
        (temp, state)
    }

    fn cache_session(dir: &Path, uid: &str, username: &str) {
        let cached = session::Session {
            uid: uid.into(),
            username: username.into(),
            token: "test-cached-key".into(),
            unid: "test-cached-unid".into(),
            name: "同名测试账号".into(),
            ..Default::default()
        };
        session::save_session_below(dir, &cached).unwrap();
    }

    #[test]
    fn submission_stays_bound_to_the_validated_account_after_switching() {
        let (temp, mut state) = fixture("submission-account-binding");
        let mut client = Client::new(DeviceProfile::for_account_in(temp.home(), "user-a"));
        client.creds.uid = Some("uid-a".into());
        state.clients.insert("first".into(), client);
        assert!(state.submission_context(Some("second")).is_err());
        let (id, client) = state.submission_context(Some("first")).unwrap();
        assert_eq!(client.creds.uid.as_deref(), Some("uid-a"));
        state.current = Some("second".into());
        state.mark_submitted(&temp.data(), &id, 123_456).unwrap();
        let restored = accounts::load_in_dir(&temp.data());
        assert_eq!(restored.get("first").unwrap().last_submit_ms, 123_456);
        assert_eq!(restored.get("second").unwrap().last_submit_ms, 0);
    }

    #[test]
    fn failed_remote_logout_preserves_credentials_and_releases_the_state_lock() {
        let (temp, state) = fixture("logout-network-failure");
        cache_session(&temp.data(), "uid-a", "user-a");
        let state = Arc::new(Mutex::new(state));
        let result = end_session_with(
            &state,
            &temp.data(),
            "first",
            AccountSessionAction::Logout,
            false,
            |_, _| {
                assert!(state.try_lock().is_ok(), "网络调用期间不持有全局状态锁");
                false
            },
        );
        assert!(matches!(result, Err(ErrorKind::Network(_))));
        assert!(lock_state(&state).book.get("first").unwrap().logged_in());
        assert!(
            restore_account_book(&temp.data())
                .get("first")
                .unwrap()
                .logged_in()
        );
        assert!(session::load_session_below(&temp.data()).is_valid());
    }

    #[test]
    fn confirmed_logout_only_clears_the_original_session() {
        let (temp, state) = fixture("logout-session-changed");
        let state = Arc::new(Mutex::new(state));
        let result = end_session_with(
            &state,
            &temp.data(),
            "first",
            AccountSessionAction::Logout,
            false,
            |_, _| {
                lock_state(&state).book.get_mut("first").unwrap().token = "new-session".into();
                true
            },
        );
        assert!(result.is_err());
        assert_eq!(
            lock_state(&state).book.get("first").unwrap().token,
            "new-session"
        );
        let result = end_session_with(
            &state,
            &temp.data(),
            "first",
            AccountSessionAction::Logout,
            false,
            |_, _| true,
        )
        .unwrap();
        assert!(result.remote);
        assert!(result.was_current);
        assert!(!lock_state(&state).book.get("first").unwrap().logged_in());
        assert!(
            !restore_account_book(&temp.data())
                .get("first")
                .unwrap()
                .logged_in()
        );
    }

    #[test]
    fn imported_book_replaces_the_legacy_session_before_restart() {
        let (temp, mut state) = fixture("backup-restart");
        let dir = temp.data();
        cache_session(&dir, "uid-a", "user-a");
        let mut imported = accounts::Book::default();
        imported.upsert(saved_account("imported", "uid-imported", "user-imported"));
        state.install_account_book(&dir, imported, None).unwrap();
        let restored = restore_account_book(&dir);
        assert_eq!(restored.accounts.len(), 1);
        assert!(restored.get("first").is_none());
        assert_eq!(session::load_session_below(&dir).uid, "uid-imported");
        state
            .install_account_book(&dir, accounts::Book::default(), None)
            .unwrap();
        assert!(restore_account_book(&dir).accounts.is_empty());
        assert!(!dir.join("session.json").exists());
    }

    #[test]
    fn reloading_after_logout_keeps_saved_account_without_login() {
        let (temp, mut state) = fixture("web-logout-restart");
        let dir = temp.data();
        // 模拟旧版 Web 只在会话文件里保存了 UID 和令牌。
        cache_session(&dir, "uid-a", "");

        assert!(
            state
                .end_account_session(&dir, "first", AccountSessionAction::Logout)
                .unwrap()
        );
        assert!(state.current.is_none());
        assert!(!dir.join("session.json").exists());

        let restored = restore_account_book(&dir);
        let first = restored.get("first").unwrap();
        assert!(!first.logged_in());
        assert!(first.unid.is_empty());
        assert_eq!(first.password_enc, "saved-password");
        assert!(restored.get("second").unwrap().logged_in());
    }

    #[test]
    fn reloading_after_delete_does_not_resurrect_the_account() {
        let (temp, mut state) = fixture("web-delete-restart");
        let dir = temp.data();
        cache_session(&dir, "uid-b", "user-b");

        assert!(
            !state
                .end_account_session(&dir, "second", AccountSessionAction::Delete)
                .unwrap()
        );
        assert_eq!(state.current.as_deref(), Some("first"));
        assert!(!dir.join("session.json").exists());

        let restored = restore_account_book(&dir);
        assert!(restored.get("first").unwrap().logged_in());
        assert_eq!(restored.accounts.len(), 1);
        assert!(restored.get("second").is_none());
    }

    #[test]
    fn logout_preserves_a_legacy_session_until_its_owner_logs_out() {
        let (temp, mut state) = fixture("web-logout-other-session");
        let dir = temp.data();
        let second = state.book.get_mut("second").unwrap();
        second.uid.clear();
        second.token.clear();
        cache_session(&dir, "uid-b", "user-b");

        state
            .end_account_session(&dir, "first", AccountSessionAction::Logout)
            .unwrap();

        let restored = restore_account_book(&dir);
        assert!(!restored.get("first").unwrap().logged_in());
        assert!(restored.get("second").unwrap().logged_in());
        assert_eq!(session::load_session_below(&dir).uid, "uid-b");

        state
            .end_account_session(&dir, "second", AccountSessionAction::Logout)
            .unwrap();
        assert!(!dir.join("session.json").exists());
        assert!(
            !restore_account_book(&dir)
                .get("second")
                .unwrap()
                .logged_in()
        );
    }

    #[test]
    fn malformed_session_is_preserved_and_does_not_prevent_logout() {
        let (temp, mut state) = fixture("web-logout-corrupt-session");
        let dir = temp.data();
        let path = dir.join("session.json");
        std::fs::write(&path, b"\xffmalformed").unwrap();

        state
            .end_account_session(&dir, "first", AccountSessionAction::Logout)
            .unwrap();

        assert_eq!(std::fs::read(path).unwrap(), b"\xffmalformed");
        assert!(!restore_account_book(&dir).get("first").unwrap().logged_in());
    }

    #[test]
    fn session_io_error_leaves_account_state_unchanged() {
        let (temp, mut state) = fixture("web-logout-session-error");
        let dir = temp.data();
        std::fs::create_dir(dir.join("session.json")).unwrap();

        assert!(
            state
                .end_account_session(&dir, "first", AccountSessionAction::Logout)
                .is_err()
        );
        assert!(state.book.get("first").unwrap().logged_in());
        assert!(
            accounts::load_in_dir(&dir)
                .get("first")
                .unwrap()
                .logged_in()
        );
    }

    // ---- merged from former `mod device_scope_tests` ----

    /// 登录前后必须算出同一个设备作用域。
    ///
    /// 登录前只知道手机号、登录后只知道 uid。两者若映射到不同 scope，
    /// 就会生成两套 device_id，服务端当成两台手机，触发 10121
    /// 「此账号已在其他设备登录」并把账号锁一小时。
    #[test]
    fn device_scope_is_stable_across_login() {
        assert_eq!(device_scope("13900000000"), "13900000000");
        assert_eq!(device_scope("99999"), "99999");
        for _ in 0..3 {
            assert_eq!(device_scope("13900000000"), device_scope("13900000000"));
        }
    }
}
