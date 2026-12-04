use std::{io, mem::size_of, ptr, slice};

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
            let mut flags = flags_query();
            query_wininet(slice::from_mut(&mut flags))?;
            settings.flags = unsafe { flags.Value.dwValue };
        }
        if scope.includes_environment() {
            settings.env = read_env(false)?;
        }
        Ok(settings)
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
    // Set the endpoint before enabling it, and track each successful call so a
    // partial failure can only roll back fields this operation actually wrote.
    if before.server != target.server {
        write_wininet_string(INTERNET_PER_CONN_PROXY_SERVER, &target.server)?;
        applied.server.clone_from(&target.server);
    }
    if before.bypass != target.bypass {
        write_wininet_string(INTERNET_PER_CONN_PROXY_BYPASS, &target.bypass)?;
        applied.bypass.clone_from(&target.bypass);
    }
    if before.flags != target.flags {
        write_wininet_option(
            INTERNET_PER_CONN_FLAGS,
            INTERNET_PER_CONN_OPTIONW_0 {
                dwValue: target.flags,
            },
        )?;
        applied.flags = target.flags;
    }
    if before.flags == applied.flags
        && before.server == applied.server
        && before.bypass == applied.bypass
    {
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

fn write_wininet_string(option: u32, value: &str) -> io::Result<()> {
    let mut value = wide(value);
    write_wininet_option(
        option,
        INTERNET_PER_CONN_OPTIONW_0 {
            pszValue: value.as_mut_ptr(),
        },
    )
}

fn write_wininet_option(option: u32, value: INTERNET_PER_CONN_OPTIONW_0) -> io::Result<()> {
    let mut option = INTERNET_PER_CONN_OPTIONW {
        dwOption: option,
        Value: value,
    };
    let mut list = option_list(slice::from_mut(&mut option));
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
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let key = match user.open_subkey_with_flags("Environment", KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok([None, None, None]),
        Err(error) => return Err(error),
    };
    read_env_values(&key, include_no_proxy)
}

fn read_env_values(key: &RegKey, include_no_proxy: bool) -> io::Result<[Option<EnvValue>; 3]> {
    let names = if include_no_proxy {
        &ENV_NAMES[..]
    } else {
        &ENV_NAMES[..2]
    };
    let mut values = [None, None, None];
    for (&name, value) in names.iter().zip(&mut values) {
        match key.get_raw_value(name) {
            Ok(raw) if matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) => {
                // Preserve the exact registry bytes, including expandable values and empty strings.
                *value = Some(EnvValue {
                    expandable: raw.vtype == REG_EXPAND_SZ,
                    bytes: raw.bytes.into_owned(),
                });
            }
            Ok(_) => return Err(io::Error::other(format!("{name} 的注册表类型不是字符串"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(values)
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
