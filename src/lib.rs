use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Write},
    net::Ipv6Addr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

pub mod latency;

const DIRECT: u32 = 1;
const MANUAL_PROXY: u32 = 2;
const AUTO_PROXY_FLAGS: u32 = 4 | 8; // PAC and WPAD
const MAX_PROFILE_NAME_LENGTH: usize = 80;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub windows_bypass: String,
    pub no_proxy: String,
}

impl Profile {
    pub fn parse(
        name: &str,
        host: &str,
        port: &str,
        windows_bypass: &str,
        no_proxy: &str,
    ) -> io::Result<Self> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_PROFILE_NAME_LENGTH
            || name.chars().any(char::is_control)
        {
            return Err(invalid("配置名称需要为 1–80 个字符"));
        }
        let host = host.trim();
        let ipv6 = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);
        let host = if let Ok(address) = ipv6.parse::<Ipv6Addr>() {
            format!("[{address}]")
        } else if !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        {
            url::Host::parse(host)
                .map_err(|_| invalid("代理地址需要为域名、IPv4 或 IPv6"))?
                .to_string()
        } else {
            return Err(invalid("代理地址需要为域名、IPv4 或 IPv6"));
        };
        let port = port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| invalid("端口需要为 1–65535"))?;
        Ok(Self {
            name: name.into(),
            host,
            port,
            windows_bypass: bypass_list(windows_bypass, ';', "Windows 绕过列表")?,
            no_proxy: bypass_list(no_proxy, ',', "NO_PROXY")?,
        })
    }

    fn validated(&self) -> io::Result<Self> {
        Self::parse(
            &self.name,
            &self.host,
            &self.port.to_string(),
            &self.windows_bypass,
            &self.no_proxy,
        )
    }

    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    fn settings(&self, previous_flags: u32) -> Settings {
        // Enable manual proxy without changing the existing direct or automatic modes.
        let url = EnvValue::string(&format!("http://{}", self.endpoint()));
        Settings {
            flags: previous_flags | MANUAL_PROXY,
            server: self.endpoint(),
            bypass: self.windows_bypass.clone(),
            env: [
                Some(url.clone()),
                Some(url),
                (!self.no_proxy.is_empty()).then(|| EnvValue::string(&self.no_proxy)),
            ],
        }
    }
}

fn bypass_list(value: &str, separator: char, label: &str) -> io::Result<String> {
    let mut items = Vec::new();
    for item in value
        .split(separator)
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        if item.chars().any(|c| c.is_control() || c.is_whitespace())
            || item.contains("://")
            || item.contains([';', ',', '@'])
        {
            return Err(invalid(format!(
                "{label}包含无效条目，请使用「{separator}」分隔"
            )));
        }
        items.push(item);
    }
    let result = items.join(&separator.to_string());
    if result.encode_utf16().count() > 2048 {
        return Err(invalid(format!("{label}最多支持 2048 个字符")));
    }
    Ok(result)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub flags: u32,
    pub server: String,
    pub bypass: String,
    pub env: [Option<EnvValue>; 3],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnvValue {
    pub expandable: bool,
    pub bytes: Vec<u8>,
}

impl EnvValue {
    pub fn string(value: &str) -> Self {
        Self {
            expandable: false,
            bytes: value
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
        }
    }

    fn literal_text(&self) -> Option<String> {
        let (units, remainder) = self.bytes.as_chunks::<2>();
        if !remainder.is_empty() {
            return None;
        }
        let units: Vec<_> = units.iter().copied().map(u16::from_le_bytes).collect();
        let end = units
            .iter()
            .rposition(|&unit| unit != 0)
            .map_or(0, |index| index + 1);
        let text = String::from_utf16(&units[..end]).ok()?;
        // A literal expandable string works like a plain string. Actual expansions depend on the client.
        (!text.contains('\0') && !(self.expandable && text.contains('%'))).then_some(text)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Scope {
    System,
    Environment,
    Both,
}

impl Scope {
    pub fn includes_system(self) -> bool {
        matches!(self, Self::System | Self::Both)
    }

    pub fn includes_environment(self) -> bool {
        matches!(self, Self::Environment | Self::Both)
    }

    fn from_parts(system: bool, environment: bool) -> Option<Self> {
        match (system, environment) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::System),
            (false, true) => Some(Self::Environment),
            (false, false) => None,
        }
    }
}

pub trait Backend {
    // Unselected fields retain their defaults and their settings stores are left unread.
    fn read(&self, scope: Scope) -> io::Result<Settings>;

    // Reset does not need the stored proxy address, bypass list or NO_PROXY value.
    fn read_for_reset(&self, scope: Scope) -> io::Result<Settings> {
        self.read(scope)
    }

    fn read_environment_value_for_rollback(&self, index: usize) -> io::Result<Option<EnvValue>> {
        Ok(self.read(Scope::Environment)?.env[index].clone())
    }

    // Record writes that may have taken effect so rollback can check those fields individually.
    fn write(
        &mut self,
        scope: Scope,
        before: &Settings,
        target: &Settings,
        applied: &mut Settings,
    ) -> io::Result<()>;
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct State {
    profiles: Vec<Profile>,
    pending_scope: Option<Scope>,
    #[serde(rename = "pending", default, skip_serializing)]
    legacy_pending: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub struct ScopeStatus {
    pub text: String,
    /// Saved host or a short description when no single endpoint is known.
    pub overview: String,
    /// Kept separate so a long hostname never hides the port.
    pub port: Option<u16>,
    /// Index in the current profile order, only when exactly one profile matches.
    pub profile_index: Option<usize>,
    /// All matching rows, in the current profile order.
    pub profile_indices: Vec<usize>,
}

impl ScopeStatus {
    pub fn shares_matches_with(&self, other: &Self) -> bool {
        // Equal addresses alone don't imply that the bypass rules matched the same rows.
        !self.profile_indices.is_empty() && self.profile_indices == other.profile_indices
    }

    fn unmarked(text: &str, overview: &str) -> Self {
        Self {
            text: text.into(),
            overview: overview.into(),
            port: None,
            profile_index: None,
            profile_indices: Vec::new(),
        }
    }
}

pub struct App {
    path: PathBuf,
    state: State,
    _lock: File,
}

impl App {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("app.lock"))?;
        // Only one instance may change system settings or write the transaction state.
        lock.try_lock().map_err(|error| {
            io::Error::other(format!("无法锁定配置目录，请关闭其他实例。{error}"))
        })?;
        let path = dir.join("state.json");
        let mut state: State = match File::open(&path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        // An interrupted update from an older release could have targeted either store.
        if std::mem::take(&mut state.legacy_pending) {
            state.pending_scope = Some(Scope::Both);
        }
        Ok(Self {
            path,
            state,
            _lock: lock,
        })
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.state.profiles
    }

    pub fn current_status(&self, backend: &impl Backend) -> [String; 2] {
        self.current_status_details(backend)
            .map(|status| status.text)
    }

    /// Capture labels and matching rows together so a status suffix or a profile
    /// named like a status message cannot change which row gets marked.
    pub fn current_status_details(&self, backend: &impl Backend) -> [ScopeStatus; 2] {
        // Read each store independently so one inaccessible setting cannot hide the other.
        let system = backend.read(Scope::System).map_or_else(
            |_| ScopeStatus::unmarked("读取失败", "读取失败"),
            |live| {
                let mut status = if live.flags & MANUAL_PROXY == 0 {
                    let overview = if live.flags & AUTO_PROXY_FLAGS != 0 {
                        "自动代理"
                    } else {
                        "已关闭"
                    };
                    ScopeStatus::unmarked("手动代理已关闭", overview)
                } else {
                    self.matching_status("已开启，未匹配配置", |profile| {
                        profile.endpoint().eq_ignore_ascii_case(&live.server)
                            && profile.windows_bypass.eq_ignore_ascii_case(&live.bypass)
                    })
                };
                if live.flags & AUTO_PROXY_FLAGS != 0 {
                    status.text.push_str("，自动代理已启用");
                }
                status
            },
        );
        let environment = backend.read(Scope::Environment).map_or_else(
            |_| ScopeStatus::unmarked("读取失败", "读取失败"),
            |live| match &live.env {
                [None, None, None] => ScopeStatus::unmarked("未设置 HTTP(S)_PROXY", "未设置"),
                [None, None, Some(_)] => {
                    ScopeStatus::unmarked("未设置 HTTP(S)_PROXY，仅设置 NO_PROXY", "仅 NO_PROXY")
                }
                [http, https, _] => {
                    let fallback = match (http.is_some(), https.is_some()) {
                        (true, false) => "仅设置 HTTP_PROXY，未匹配配置",
                        (false, true) => "仅设置 HTTPS_PROXY，未匹配配置",
                        _ => "已设置 HTTP(S)_PROXY，未匹配配置",
                    };
                    let [http, https, no_proxy] = live
                        .env
                        .each_ref()
                        .map(|value| value.as_ref().and_then(EnvValue::literal_text));
                    self.matching_status(fallback, |profile| {
                        let endpoint = format!("http://{}", profile.endpoint());
                        http.as_deref() == Some(endpoint.as_str())
                            && https.as_deref() == Some(endpoint.as_str())
                            && (no_proxy.as_deref() == Some(profile.no_proxy.as_str())
                                || (live.env[2].is_none() && profile.no_proxy.is_empty()))
                    })
                }
            },
        );
        [system, environment]
    }

    fn matching_status(
        &self,
        fallback: &str,
        mut matches: impl FnMut(&Profile) -> bool,
    ) -> ScopeStatus {
        let profile_indices: Vec<_> = self
            .profiles()
            .iter()
            .enumerate()
            .filter_map(|(i, profile)| matches(profile).then_some(i))
            .collect();
        let Some(&first) = profile_indices.first() else {
            return ScopeStatus::unmarked(fallback, "未匹配");
        };

        // Every match agrees on the endpoint. Legacy profiles may contain credentials,
        // so use a validated match for both the header and the status card.
        let (overview, port) = match profile_indices
            .iter()
            .find_map(|&i| self.profiles()[i].validated().ok())
        {
            Some(valid) => (valid.host, Some(valid.port)),
            None => ("地址不可用".into(), None),
        };
        let count = profile_indices.len();
        let text = if count == 1 {
            self.profiles()[first].name.clone()
        } else if let Some(port) = port {
            format!("{overview}:{port}（匹配 {count} 项）")
        } else {
            format!("{overview}（匹配 {count} 项）")
        };
        ScopeStatus {
            text,
            overview,
            port,
            profile_index: (count == 1).then_some(first),
            profile_indices,
        }
    }

    pub fn needs_recovery(&self) -> bool {
        self.state.pending_scope.is_some()
    }

    pub fn needs_recovery_for(&self, scope: Scope) -> bool {
        self.state.pending_scope.is_some_and(|pending| {
            (scope.includes_system() && pending.includes_system())
                || (scope.includes_environment() && pending.includes_environment())
        })
    }

    pub fn acknowledge_recovery(&mut self) -> io::Result<()> {
        if !self.needs_recovery() {
            return Ok(());
        }
        // A restart leaves no before-values. Keep the live settings the user reviewed.
        let mut next = self.state.clone();
        next.pending_scope = None;
        self.save(next)
    }

    pub fn save_profile(&mut self, index: Option<usize>, profile: Profile) -> io::Result<()> {
        let profile = profile.validated()?;
        let mut next = self.state.clone();
        if self.has_profile_name(index, &profile.name) {
            return Err(invalid("已有同名配置"));
        }
        if let Some(index) = index {
            *next
                .profiles
                .get_mut(index)
                .ok_or_else(|| invalid("找不到配置"))? = profile;
        } else {
            next.profiles.push(profile);
        }
        self.save(next)
    }

    pub fn duplicate_profile(&mut self, index: usize) -> io::Result<usize> {
        let mut profile = self
            .profiles()
            .get(index)
            .ok_or_else(|| invalid("找不到配置"))?
            .clone();
        let mut number = 1;
        loop {
            let suffix = if number == 1 {
                "（副本）".to_owned()
            } else {
                format!("（副本 {number}）")
            };
            // Reserve enough characters for the suffix, even when the original name is full.
            let prefix: String = profile
                .name
                .chars()
                .take(MAX_PROFILE_NAME_LENGTH - suffix.chars().count())
                .collect();
            let name = format!("{}{suffix}", prefix.trim_end());
            if !self.has_profile_name(None, &name) {
                profile.name = name;
                let destination = self.profiles().len();
                self.save_profile(None, profile)?;
                return Ok(destination);
            }
            number += 1;
        }
    }

    pub fn move_profile(&mut self, from: usize, to: usize) -> io::Result<()> {
        let count = self.profiles().len();
        if from >= count || to >= count {
            return Err(invalid("找不到配置"));
        }
        if from == to {
            return Ok(());
        }

        // Only publish the new order after the existing atomic save succeeds.
        let mut next = self.state.clone();
        let profile = next.profiles.remove(from);
        next.profiles.insert(to, profile);
        self.save(next)
    }

    fn has_profile_name(&self, except: Option<usize>, name: &str) -> bool {
        self.profiles().iter().enumerate().any(|(index, profile)| {
            Some(index) != except && profile.name.eq_ignore_ascii_case(name)
        })
    }

    pub fn delete_profile(&mut self, index: usize) -> io::Result<()> {
        let mut next = self.state.clone();
        if index >= next.profiles.len() {
            return Err(invalid("找不到配置"));
        }
        next.profiles.remove(index);
        self.save(next)
    }

    pub fn apply(
        &mut self,
        index: usize,
        scope: Scope,
        backend: &mut impl Backend,
    ) -> io::Result<()> {
        if self.needs_recovery_for(scope) {
            return Err(invalid("上次设置更新未完成，请先检查并确认当前设置"));
        }
        let profile = self
            .profiles()
            .get(index)
            .ok_or_else(|| invalid("找不到配置"))?
            .validated()?;
        let before = backend.read(scope)?;
        let target = profile.settings(before.flags);
        self.change(backend, scope, &before, &target, false)
    }

    pub fn reset(&mut self, backend: &mut impl Backend) -> io::Result<()> {
        self.reset_scope(Scope::Both, backend)
    }

    pub fn reset_scope(&mut self, scope: Scope, backend: &mut impl Backend) -> io::Result<()> {
        let before = backend.read_for_reset(scope)?;
        let mut target = before.clone();
        if scope.includes_system() && target.flags & MANUAL_PROXY != 0 {
            target.flags &= !MANUAL_PROXY;
            // A connection configured only for manual proxy needs a direct connection mode.
            if target.flags == 0 {
                target.flags = DIRECT;
            }
        }
        if scope.includes_environment() {
            target.env[0] = None;
            target.env[1] = None;
        }
        self.change(backend, scope, &before, &target, true)
    }

    fn change(
        &mut self,
        backend: &mut impl Backend,
        scope: Scope,
        before: &Settings,
        target: &Settings,
        reset: bool,
    ) -> io::Result<()> {
        let previous = self.state.clone();
        let previous_system = self.needs_recovery_for(Scope::System);
        let previous_environment = self.needs_recovery_for(Scope::Environment);
        let mut recovery = previous.clone();
        recovery.pending_scope = Scope::from_parts(
            previous_system || scope.includes_system(),
            previous_environment || scope.includes_environment(),
        );

        // Record an interrupted update across restarts without storing old credentials.
        let mut next = previous.clone();
        if reset {
            next.pending_scope = Scope::from_parts(
                previous_system && !scope.includes_system(),
                previous_environment && !scope.includes_environment(),
            );
        }
        self.save(recovery)?;

        let mut applied = before.clone();
        let result = backend
            .write(scope, before, target, &mut applied)
            .and_then(|()| verify_change(backend, scope, target, reset))
            .and_then(|()| self.save(next));
        if let Err(error) = result {
            // Restore each store independently so a failed read in one cannot strand the other.
            let system = rollback_system(backend, before, &applied, reset);
            let environment = rollback_environment(backend, &before.env, &applied.env);
            let mut restored = previous;
            restored.pending_scope = Scope::from_parts(
                previous_system || system.is_err(),
                previous_environment || environment.is_err(),
            );
            let save = self.save(restored);
            return match system.and(environment).and(save) {
                Ok(()) => Err(io::Error::other(format!("更新失败，已回滚。{error}"))),
                Err(rollback) => Err(io::Error::other(format!(
                    "更新失败，回滚未完成。请检查并确认当前设置。{error} / {rollback}"
                ))),
            };
        }
        Ok(())
    }

    fn save(&mut self, next: State) -> io::Result<()> {
        let mut file =
            tempfile::NamedTempFile::new_in(self.path.parent().expect("state directory"))?;
        serde_json::to_writer_pretty(file.as_file_mut(), &next)?;
        file.as_file_mut().flush()?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        self.state = next;
        Ok(())
    }
}

fn verify_change(
    backend: &impl Backend,
    scope: Scope,
    target: &Settings,
    reset: bool,
) -> io::Result<()> {
    let actual = read_for_change(backend, scope, reset)?;
    // Applying promises every selected value, while reset promises only proxy disablement.
    let system_matches = if reset {
        actual.flags & MANUAL_PROXY == 0
    } else {
        actual.flags & MANUAL_PROXY == target.flags & MANUAL_PROXY
            && actual.server == target.server
            && actual.bypass == target.bypass
    };
    let environment_matches = if reset {
        actual.env[..2] == [None, None]
    } else {
        actual.env == target.env
    };
    if (scope.includes_system() && !system_matches)
        || (scope.includes_environment() && !environment_matches)
    {
        Err(io::Error::other("Windows 设置读回与目标值不一致"))
    } else {
        Ok(())
    }
}

fn read_for_change(backend: &impl Backend, scope: Scope, reset: bool) -> io::Result<Settings> {
    if reset {
        backend.read_for_reset(scope)
    } else {
        backend.read(scope)
    }
}

fn rollback_system(
    backend: &mut impl Backend,
    before: &Settings,
    applied: &Settings,
    reset: bool,
) -> io::Result<()> {
    if before.flags == applied.flags
        && before.server == applied.server
        && before.bypass == applied.bypass
    {
        return Ok(());
    }

    let actual = read_for_change(backend, Scope::System, reset)?;
    let mut target = actual.clone();
    // Restore only bits we changed and that still hold our applied value.
    let flags_to_restore = (before.flags ^ applied.flags) & !(actual.flags ^ applied.flags);
    target.flags = actual.flags ^ flags_to_restore;
    restore_field(
        &actual.server,
        &applied.server,
        &before.server,
        &mut target.server,
    );
    restore_field(
        &actual.bypass,
        &applied.bypass,
        &before.bypass,
        &mut target.bypass,
    );
    if target == actual {
        return Ok(());
    }

    let mut restored = actual.clone();
    backend.write(Scope::System, &actual, &target, &mut restored)?;
    let verified = read_for_change(backend, Scope::System, reset)?;
    let system_matches = verified.flags & flags_to_restore == target.flags & flags_to_restore
        && (actual.server == target.server || verified.server == target.server)
        && (actual.bypass == target.bypass || verified.bypass == target.bypass);
    if !system_matches {
        return Err(io::Error::other("Windows 设置读回与回滚值不一致"));
    }
    Ok(())
}

fn rollback_environment(
    backend: &mut impl Backend,
    before: &[Option<EnvValue>; 3],
    applied: &[Option<EnvValue>; 3],
) -> io::Result<()> {
    let mut first_error = None;
    for (index, (old, written)) in before.iter().zip(applied).enumerate() {
        if old == written {
            continue;
        }
        // A bad value must not block restoration of the other variables.
        let result = (|| {
            let current = backend.read_environment_value_for_rollback(index)?;
            if &current != written {
                return Ok(());
            }
            let mut actual = Settings::default();
            actual.env[index] = current;
            let mut target = actual.clone();
            target.env[index].clone_from(old);
            let mut restored = actual.clone();
            backend.write(Scope::Environment, &actual, &target, &mut restored)?;
            if &backend.read_environment_value_for_rollback(index)? != old {
                return Err(io::Error::other("Windows 环境变量读回与回滚值不一致"));
            }
            Ok(())
        })();
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn restore_field<T: Clone + PartialEq>(actual: &T, applied: &T, before: &T, target: &mut T) {
    // Another desktop tool may have changed the field after this process wrote it.
    if before != applied && actual == applied {
        target.clone_from(before);
    }
}
