use std::{io, mem::size_of, ptr, slice};

mod latency;

use win_proxy_change::{Backend, EnvValue, Scope, Settings};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GlobalFree, SetLastError},
    Networking::WinInet::{
        INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_PROXY_SETTINGS_CHANGED,
        INTERNET_OPTION_REFRESH, INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_FLAGS_UI,
        INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_OPTIONW_0,
        INTERNET_PER_CONN_PROXY_BYPASS, INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW,
        InternetSetOptionW,
    },
    UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    },
};
use winreg::{
    RegKey, RegValue,
    enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_SZ,
    },
};

const ENV_NAMES: [&str; 3] = ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"];

pub struct Windows;

pub enum LatencyResponse {
    Status(u32),
    OctetStreamOk,
    Challenge,
}

impl Windows {
    pub fn notify_environment() -> io::Result<()> {
        let environment = wide("Environment");
        // The message marshals this UTF-16 buffer only during the synchronous broadcast.
        unsafe {
            SetLastError(ERROR_SUCCESS);
            if SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                environment.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                150,
                ptr::null_mut(),
            ) != 0
            {
                return Ok(());
            }
        }
        // A failed broadcast does not always set a Windows error.
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_SUCCESS as i32) {
            return Err(io::Error::other("Windows 环境变量通知未完成"));
        }
        Err(io::Error::other(format!(
            "Windows 环境变量通知未完成。{error}"
        )))
    }
}

impl Backend for Windows {
    fn read(&self, scope: Scope) -> io::Result<Settings> {
        let mut settings = Settings::default();
        if scope.includes_system() {
            ensure_user_scope()?;
            (settings.flags, settings.server, settings.bypass) = read_wininet()?;
        }
        if scope.includes_environment() {
            settings.env = read_env(true)?;
        }
        Ok(settings)
    }

    fn read_for_reset(&self, scope: Scope) -> io::Result<Settings> {
        let mut settings = Settings::default();
        // Reset only needs the fields it can change. Unreadable values that it
        // promises to preserve cannot block recovery.
        if scope.includes_system() {
            ensure_user_scope()?;
            settings.flags = read_wininet_flags()?;
        }
        if scope.includes_environment() {
            settings.env = read_env(false)?;
        }
        Ok(settings)
    }

    fn read_environment_value_for_rollback(&self, index: usize) -> io::Result<Option<EnvValue>> {
        match open_environment_for_read()? {
            Some(key) => read_env_value(&key, ENV_NAMES[index]),
            None => Ok(None),
        }
    }

    fn write(
        &mut self,
        scope: Scope,
        before: &Settings,
        target: &Settings,
        applied: &mut Settings,
    ) -> io::Result<()> {
        if scope.includes_system() {
            ensure_user_scope()?;
            write_wininet(before, target, applied)?;
        }
        if scope.includes_environment() {
            write_env(&before.env, &target.env, &mut applied.env)?;
        }
        Ok(())
    }
}

fn ensure_user_scope() -> io::Result<()> {
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let scope = machine
        .open_subkey(r"SOFTWARE\Policies\Microsoft\Windows\CurrentVersion\Internet Settings")
        .and_then(|key| key.get_value::<u32, _>("ProxySettingsPerUser"));
    match scope {
        // This LAN settings API can target a machine-wide profile on managed PCs.
        Ok(0) => Err(io::Error::other("组织策略已将 Windows 代理设为计算机范围")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn option_list(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> INTERNET_PER_CONN_OPTION_LISTW {
    INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
        // A null connection targets the default LAN proxy for the current user.
        pszConnection: ptr::null_mut(),
        dwOptionCount: options.len() as u32,
        dwOptionError: 0,
        pOptions: options.as_mut_ptr(),
    }
}

fn read_wininet() -> io::Result<(u32, String, String)> {
    let mut options = [
        flags_query(),
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_SERVER,
            ..Default::default()
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
            ..Default::default()
        },
    ];
    let result = query_wininet(&mut options);
    // Each union arm is selected by its dwOption, and the zeroed string pointers are safe
    // to inspect even when a query fails after filling only part of the options.
    let (flags, server, bypass) = unsafe {
        (
            options[0].Value.dwValue,
            take_wininet_string(options[1].Value.pszValue),
            take_wininet_string(options[2].Value.pszValue),
        )
    };
    result?;
    Ok((flags, server?, bypass?))
}

fn flags_query() -> INTERNET_PER_CONN_OPTIONW {
    INTERNET_PER_CONN_OPTIONW {
        dwOption: INTERNET_PER_CONN_FLAGS_UI,
        ..Default::default()
    }
}

fn read_wininet_flags() -> io::Result<u32> {
    let mut flags = flags_query();
    query_wininet(slice::from_mut(&mut flags))?;
    // The single FLAGS_UI option returns a DWORD in this arm of the union.
    Ok(unsafe { flags.Value.dwValue })
}

fn query_wininet(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> io::Result<()> {
    let mut list = option_list(options);
    let mut length = list.dwSize;
    // The options and list remain live for the call. WinINet owns the output allocations.
    let success = unsafe {
        InternetQueryOptionW(
            ptr::null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            ptr::from_mut(&mut list).cast(),
            &mut length,
        )
    };
    if success == 0 {
        return Err(io::Error::other(format!(
            "读取 Windows 代理失败。{}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

unsafe fn take_wininet_string(value: *mut u16) -> io::Result<String> {
    if value.is_null() {
        return Ok(String::new());
    }
    // Successful string options return a NUL-terminated UTF-16 buffer released with GlobalFree.
    unsafe {
        let mut len = 0;
        while *value.add(len) != 0 {
            len += 1;
        }
        let decoded = String::from_utf16(slice::from_raw_parts(value, len));
        GlobalFree(value.cast());
        decoded.map_err(io::Error::other)
    }
}

fn write_wininet(before: &Settings, target: &Settings, applied: &mut Settings) -> io::Result<()> {
    if !write_wininet_options(
        before,
        target,
        applied,
        |strings_changed| {
            if strings_changed {
                read_wininet()
            } else {
                Ok((read_wininet_flags()?, String::new(), String::new()))
            }
        },
        set_wininet_options,
    )? {
        return Ok(());
    }
    // Publish the system change and refresh the current WinINet instance's cache.
    for option in [
        INTERNET_OPTION_PROXY_SETTINGS_CHANGED,
        INTERNET_OPTION_REFRESH,
    ] {
        if unsafe { InternetSetOptionW(ptr::null(), option, ptr::null(), 0) } == 0 {
            return Err(io::Error::other(format!(
                "刷新 Windows 代理失败。{}",
                io::Error::last_os_error()
            )));
        }
    }
    Ok(())
}

fn write_wininet_options(
    before: &Settings,
    target: &Settings,
    applied: &mut Settings,
    read_live: impl FnOnce(bool) -> io::Result<(u32, String, String)>,
    set_options: impl FnOnce(&mut [INTERNET_PER_CONN_OPTIONW]) -> io::Result<()>,
) -> io::Result<bool> {
    let owned_flags = before.flags ^ target.flags;
    let strings_changed = before.server != target.server || before.bypass != target.bypass;
    if !strings_changed && owned_flags == 0 {
        return Ok(false);
    }
    let (live_flags, live_server, live_bypass) = read_live(strings_changed)?;
    let mut server = pending_wininet_string(&before.server, &target.server, &live_server, "地址")?;
    let mut bypass =
        pending_wininet_string(&before.bypass, &target.bypass, &live_bypass, "绕过列表")?;
    let mut changed_flags = 0;
    let mut options = Vec::with_capacity(3);

    // Submit all changed options together so readers have less opportunity to see a mixed setup.
    if let Some(server) = &mut server {
        options.push(wininet_string_option(
            INTERNET_PER_CONN_PROXY_SERVER,
            server,
        ));
    }
    if let Some(bypass) = &mut bypass {
        options.push(wininet_string_option(
            INTERNET_PER_CONN_PROXY_BYPASS,
            bypass,
        ));
    }
    if owned_flags != 0 {
        let next_flags = (live_flags & !owned_flags) | (target.flags & owned_flags);
        changed_flags = live_flags ^ next_flags;
        if changed_flags != 0 {
            options.push(INTERNET_PER_CONN_OPTIONW {
                dwOption: INTERNET_PER_CONN_FLAGS,
                Value: INTERNET_PER_CONN_OPTIONW_0 {
                    dwValue: next_flags,
                },
            });
        }
    }
    if options.is_empty() {
        return Ok(false);
    }

    // WinINet does not guarantee an atomic update. Track attempted options before the call
    // so that a partial error can still be rolled back where the live value matches the target.
    if server.is_some() {
        applied.server.clone_from(&target.server);
    }
    if bypass.is_some() {
        applied.bypass.clone_from(&target.bypass);
    }
    applied.flags = (before.flags & !changed_flags) | (target.flags & changed_flags);
    set_options(&mut options)?;
    Ok(true)
}

fn pending_wininet_string(
    before: &str,
    target: &str,
    live: &str,
    label: &str,
) -> io::Result<Option<Vec<u16>>> {
    // Do not claim values another process already set or overwrite its unrelated edit.
    if before == target || live == target {
        return Ok(None);
    }
    if live != before {
        return Err(io::Error::other(format!(
            "Windows 代理{label}在操作期间发生变化，请检查当前设置后重试"
        )));
    }
    Ok(Some(wide(target)))
}

fn wininet_string_option(option: u32, value: &mut [u16]) -> INTERNET_PER_CONN_OPTIONW {
    INTERNET_PER_CONN_OPTIONW {
        dwOption: option,
        Value: INTERNET_PER_CONN_OPTIONW_0 {
            pszValue: value.as_mut_ptr(),
        },
    }
}

fn set_wininet_options(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> io::Result<()> {
    let mut list = option_list(options);
    // The list and pointed-to UTF-16 buffers remain live for the synchronous API call.
    let success = unsafe {
        InternetSetOptionW(
            ptr::null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            ptr::from_mut(&mut list).cast(),
            list.dwSize,
        )
    };
    if success == 0 {
        return Err(io::Error::other(format!(
            "写入 Windows 代理失败。{}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn read_env(include_no_proxy: bool) -> io::Result<[Option<EnvValue>; 3]> {
    match open_environment_for_read()? {
        Some(key) => read_env_values(&key, include_no_proxy),
        None => Ok([None, None, None]),
    }
}

fn open_environment_for_read() -> io::Result<Option<RegKey>> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    match user.open_subkey_with_flags("Environment", KEY_QUERY_VALUE) {
        Ok(key) => Ok(Some(key)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_env_values(key: &RegKey, include_no_proxy: bool) -> io::Result<[Option<EnvValue>; 3]> {
    let names = if include_no_proxy {
        &ENV_NAMES[..]
    } else {
        &ENV_NAMES[..2]
    };
    let mut values = [None, None, None];
    for (&name, value) in names.iter().zip(&mut values) {
        *value = read_env_value(key, name)?;
    }
    Ok(values)
}

fn read_env_value(key: &RegKey, name: &str) -> io::Result<Option<EnvValue>> {
    match key.get_raw_value(name) {
        // Preserve the exact registry bytes, including expandable values and empty strings.
        Ok(raw) if matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) => Ok(Some(EnvValue {
            expandable: raw.vtype == REG_EXPAND_SZ,
            bytes: raw.bytes.into_owned(),
        })),
        Ok(_) => Err(io::Error::other(format!("{name} 的注册表类型不是字符串"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_env(
    before: &[Option<EnvValue>; 3],
    values: &[Option<EnvValue>; 3],
    applied: &mut [Option<EnvValue>; 3],
) -> io::Result<()> {
    if before == values {
        return Ok(());
    }
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let key = match user.open_subkey_with_flags("Environment", KEY_SET_VALUE) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !before
                .iter()
                .zip(values)
                .any(|(old, value)| old != value && value.is_some())
            {
                return Ok(());
            }
            user.create_subkey_with_flags("Environment", KEY_SET_VALUE)?
                .0
        }
        Err(error) => return Err(error),
    };
    write_env_values(&key, before, values, applied)
}

fn write_env_values(
    key: &RegKey,
    before: &[Option<EnvValue>; 3],
    values: &[Option<EnvValue>; 3],
    applied: &mut [Option<EnvValue>; 3],
) -> io::Result<()> {
    // An unmodified entry (such as NO_PROXY during reset) is never written to the registry.
    for (index, name) in ENV_NAMES.into_iter().enumerate() {
        let old = &before[index];
        let value = &values[index];
        if old == value {
            continue;
        }
        if let Some(value) = value {
            let vtype = if value.expandable {
                REG_EXPAND_SZ
            } else {
                REG_SZ
            };
            key.set_raw_value(
                name,
                &RegValue {
                    vtype,
                    bytes: value.bytes.as_slice().into(),
                },
            )?;
        } else if let Err(error) = key.delete_value(name) {
            if error.kind() == io::ErrorKind::NotFound {
                continue; // Another process already removed the value.
            }
            return Err(error);
        }
        applied[index].clone_from(value);
    }
    Ok(())
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn writes_lan_changes_together_and_keeps_live_automatic_flags() {
        let before = Settings {
            flags: 1,
            ..Settings::default()
        };
        let target = Settings {
            flags: 3,
            server: "new.test:8080".into(),
            bypass: "<local>".into(),
            ..before.clone()
        };
        let mut applied = before.clone();
        let changed = write_wininet_options(
            &before,
            &target,
            &mut applied,
            |strings_changed| {
                assert!(strings_changed);
                Ok((9, before.server.clone(), before.bypass.clone()))
            },
            |options| {
                assert_eq!(options.len(), 3);
                assert_eq!(options[0].dwOption, INTERNET_PER_CONN_PROXY_SERVER);
                assert_eq!(options[1].dwOption, INTERNET_PER_CONN_PROXY_BYPASS);
                assert_eq!(options[2].dwOption, INTERNET_PER_CONN_FLAGS);
                // The pending manual-proxy change is merged with WPAD enabled externally.
                assert_eq!(unsafe { options[2].Value.dwValue }, 11);
                Ok(())
            },
        )
        .unwrap();
        assert!(changed);
        assert_eq!(applied, target);
    }

    #[test]
    fn does_not_claim_flags_that_another_process_already_set() {
        let before = Settings {
            flags: 1,
            ..Settings::default()
        };
        let target = Settings {
            flags: 3,
            ..before.clone()
        };
        let mut applied = before.clone();
        let changed = write_wininet_options(
            &before,
            &target,
            &mut applied,
            |strings_changed| {
                assert!(!strings_changed);
                Ok((11, String::new(), String::new()))
            },
            |_| panic!("a no-op must not call InternetSetOption"),
        )
        .unwrap();
        assert!(!changed);
        assert_eq!(applied, before);
    }

    #[test]
    fn retains_attempted_options_for_readback_after_a_failed_batch() {
        let before = Settings {
            flags: 1,
            ..Settings::default()
        };
        let target = Settings {
            flags: 3,
            server: "new.test:8080".into(),
            ..before.clone()
        };
        let mut applied = before.clone();
        let result = write_wininet_options(
            &before,
            &target,
            &mut applied,
            |_| Ok((11, before.server.clone(), before.bypass.clone())),
            |_| Err(io::Error::other("batch failed")),
        );
        assert!(result.is_err());
        assert_eq!(applied.flags, 1);
        assert_eq!(applied.server, "new.test:8080");
    }

    #[test]
    fn failed_batch_does_not_claim_server_already_set_by_another_process() {
        let before = Settings::default();
        let target = Settings {
            server: "new.test:8080".into(),
            bypass: "<local>".into(),
            ..before.clone()
        };
        let mut applied = before.clone();
        let result = write_wininet_options(
            &before,
            &target,
            &mut applied,
            |_| Ok((0, target.server.clone(), before.bypass.clone())),
            |options| {
                assert_eq!(options.len(), 1);
                assert_eq!(options[0].dwOption, INTERNET_PER_CONN_PROXY_BYPASS);
                Err(io::Error::other("batch failed"))
            },
        );
        assert!(result.is_err());
        assert_eq!(applied.server, before.server);
        assert_eq!(applied.bypass, target.bypass);
    }

    #[test]
    fn refuses_batch_that_would_overwrite_an_external_bypass_edit() {
        let before = Settings::default();
        let target = Settings {
            server: "new.test:8080".into(),
            bypass: "<local>".into(),
            ..before.clone()
        };
        let mut applied = before.clone();
        let result = write_wininet_options(
            &before,
            &target,
            &mut applied,
            |_| Ok((0, before.server.clone(), "external.test".into())),
            |_| panic!("conflicting batches must not call InternetSetOption"),
        );
        assert!(result.is_err());
        assert_eq!(applied, before);
    }

    #[test]
    fn reads_live_lan_settings_without_changing_them() {
        read_wininet().unwrap();
    }

    #[test]
    fn proxy_variables_round_trip_and_selective_deletion_in_a_temporary_registry_key() {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = format!(
            r"Software\WinProxyChange-test-{}-{suffix}",
            std::process::id()
        );
        let (key, _) = user.create_subkey(&path).unwrap();
        let result = (|| -> io::Result<_> {
            let mut expanded = EnvValue::string("%USERPROFILE%");
            expanded.expandable = true;
            let first = [
                Some(expanded),
                Some(EnvValue::string("")),
                Some(EnvValue::string("localhost")),
            ];
            let empty = [None, None, None];
            let mut applied = empty.clone();
            write_env_values(&key, &empty, &first, &mut applied)?;
            assert_eq!(applied, first);
            let stored = read_env_values(&key, true)?;
            // Simulate another program changing NO_PROXY after the operation read its snapshot.
            key.set_value("NO_PROXY", &"external.test")?;
            let target = [None, None, first[2].clone()];
            write_env_values(&key, &first, &target, &mut applied)?;
            assert_eq!(applied, target);
            Ok((first, stored, read_env_values(&key, true)?))
        })();
        drop(key);
        user.delete_subkey(&path).unwrap();
        let (first, stored, cleared) = result.unwrap();
        assert_eq!(stored, first);
        assert_eq!(
            cleared,
            [None, None, Some(EnvValue::string("external.test"))]
        );
    }

    #[test]
    fn environment_reset_ignores_a_non_string_no_proxy_value() {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let path = format!(r"Software\WinProxyChange-reset-test-{}", std::process::id());
        let (key, _) = user.create_subkey(&path).unwrap();
        let result = (|| -> io::Result<_> {
            key.set_value("HTTP_PROXY", &"http://example.test:8080")?;
            key.set_value("HTTPS_PROXY", &"http://example.test:8080")?;
            key.set_value("NO_PROXY", &123_u32)?;
            assert_eq!(
                read_env_value(&key, "HTTP_PROXY")?,
                Some(EnvValue::string("http://example.test:8080"))
            );
            assert!(read_env_value(&key, "NO_PROXY").is_err());
            let before = read_env_values(&key, false)?;
            let mut applied = before.clone();
            write_env_values(&key, &before, &[None, None, None], &mut applied)?;
            assert_eq!(applied, [None, None, None]);
            Ok((
                read_env_values(&key, false)?,
                key.get_value::<u32, _>("NO_PROXY")?,
            ))
        })();
        drop(key);
        user.delete_subkey(&path).unwrap();
        let (cleared, no_proxy) = result.unwrap();
        assert_eq!(cleared, [None, None, None]);
        assert_eq!(no_proxy, 123);
    }
}
