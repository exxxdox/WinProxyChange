use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Write},
    net::Ipv6Addr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

const DIRECT: u32 = 1;
const MANUAL_PROXY: u32 = 2;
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
        // Keep PAC and auto-detection settings as they were before this switch.
        let url = EnvValue::string(&format!("http://{}", self.endpoint()));
        Settings {
            flags: previous_flags | DIRECT | MANUAL_PROXY,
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

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Settings {
    pub flags: u32,
    pub server: String,
    pub bypass: String,
    pub env: [Option<EnvValue>; 3],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
}

pub trait Backend {
    // Unselected fields retain their defaults and their settings stores are left unread.
    fn read(&self, scope: Scope) -> io::Result<Settings>;
    fn write(&mut self, scope: Scope, settings: &Settings) -> io::Result<()>;
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct State {
    profiles: Vec<Profile>,
    baseline: Option<Settings>,
    baseline_scope: Option<Scope>,
    active_system: Option<String>,
    active_environment: Option<String>,
    #[serde(rename = "active", skip_serializing)]
    legacy_active: Option<String>,
    pending: bool,
}

impl State {
    fn backed_up_scope(&self) -> Option<Scope> {
        // Earlier versions always captured both stores and did not record a scope.
        self.baseline
            .as_ref()
            .map(|_| self.baseline_scope.unwrap_or(Scope::Both))
    }

    fn remember(&mut self, scope: Scope, before: &Settings) {
        let previous_scope = self.backed_up_scope();
        let baseline = self.baseline.get_or_insert_with(Settings::default);

        // Each store gets its own first-use snapshot, even when first applied at different times.
        if scope.includes_system() && !previous_scope.is_some_and(Scope::includes_system) {
            baseline.flags = before.flags;
            baseline.server.clone_from(&before.server);
            baseline.bypass.clone_from(&before.bypass);
        }
        if scope.includes_environment() && !previous_scope.is_some_and(Scope::includes_environment)
        {
            baseline.env.clone_from(&before.env);
        }
        self.baseline_scope = Some(match previous_scope {
            Some(previous) if previous != scope => Scope::Both,
            _ => scope,
        });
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
        // Only one instance may change system settings or commit their recovery snapshot.
        lock.try_lock().map_err(|error| {
            io::Error::other(format!("无法锁定配置目录，请关闭其他实例。{error}"))
        })?;
        let path = dir.join("state.json");
        let mut state: State = match File::open(&path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        if let Some(active) = state.legacy_active.take() {
            state.active_system = Some(active.clone());
            state.active_environment = Some(active);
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

    pub fn active_system(&self) -> Option<&str> {
        self.state.active_system.as_deref()
    }

    pub fn active_environment(&self) -> Option<&str> {
        self.state.active_environment.as_deref()
    }

    pub fn can_reset(&self) -> bool {
        self.state.baseline.is_some()
    }

    pub fn needs_recovery(&self) -> bool {
        self.state.pending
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
        if self.needs_recovery() {
            return Err(invalid("上次设置更新未完成，请先重置"));
        }
        let profile = self
            .profiles()
            .get(index)
            .ok_or_else(|| invalid("找不到配置"))?
            .validated()?;
        let before = backend.read(scope)?;
        let target = profile.settings(before.flags);
        self.change(backend, scope, &before, &target, |next| {
            if scope.includes_system() {
                next.active_system = Some(profile.name.clone());
            }
            if scope.includes_environment() {
                next.active_environment = Some(profile.name);
            }
        })
    }

    pub fn reset(&mut self, backend: &mut impl Backend) -> io::Result<()> {
        let (Some(mut target), Some(scope)) =
            (self.state.baseline.clone(), self.state.backed_up_scope())
        else {
            return Ok(());
        };
        let before = backend.read(scope)?;
        // Restore only the connection flags the application can change.
        let managed_flags = DIRECT | MANUAL_PROXY;
        target.flags = (before.flags & !managed_flags) | (target.flags & managed_flags);
        self.change(backend, scope, &before, &target, |next| {
            next.baseline = None;
            next.baseline_scope = None;
            next.active_system = None;
            next.active_environment = None;
        })
    }

    fn change(
        &mut self,
        backend: &mut impl Backend,
        scope: Scope,
        before: &Settings,
        target: &Settings,
        finish: impl FnOnce(&mut State),
    ) -> io::Result<()> {
        let previous = self.state.clone();
        let mut recovery = previous.clone();
        recovery.remember(scope, before);
        recovery.pending = true;

        // Persist the selected stores' recovery snapshots before any Windows writes.
        let mut next = recovery.clone();
        next.pending = false;
        finish(&mut next);
        self.save(recovery)?;

        if let Err(error) = write_checked(backend, scope, target).and_then(|()| self.save(next)) {
            return match write_checked(backend, scope, before).and_then(|()| self.save(previous)) {
                Ok(()) => Err(io::Error::other(format!("更新失败，已回滚。{error}"))),
                Err(rollback) => Err(io::Error::other(format!(
                    "更新和回滚失败，请重试重置。{error} / {rollback}"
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

fn write_checked(backend: &mut impl Backend, scope: Scope, target: &Settings) -> io::Result<()> {
    backend.write(scope, target)?;
    let actual = backend.read(scope)?;
    let system_matches = !scope.includes_system()
        || (actual.flags == target.flags
            && actual.server == target.server
            && actual.bypass == target.bypass);
    let environment_matches = !scope.includes_environment() || actual.env == target.env;
    if !system_matches || !environment_matches {
        return Err(io::Error::other("Windows 设置读回与写入值不一致"));
    }
    Ok(())
}
