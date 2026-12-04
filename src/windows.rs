use std::{io, mem::size_of, ptr, slice};

use win_proxy_change::{Backend, EnvValue, Scope, Settings};
use windows_sys::Win32::{
    Foundation::GlobalFree,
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

impl Backend for Windows {
    fn read(&self, scope: Scope) -> io::Result<Settings> {
        let mut settings = Settings::default();
        if scope.includes_system() {
            ensure_user_scope()?;
            (settings.flags, settings.server, settings.bypass) = read_wininet()?;
        }
        if scope.includes_environment() {
            settings.env = read_env()?;
        }
        Ok(settings)
    }

    fn write(&mut self, scope: Scope, before: &Settings, target: &Settings) -> io::Result<()> {
        if scope.includes_system() {
            ensure_user_scope()?;
            write_wininet(before, target)?;
        }
        if scope.includes_environment() {
            write_env(&before.env, &target.env)?;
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
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS_UI,
            ..Default::default()
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_SERVER,
            ..Default::default()
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
            ..Default::default()
        },
    ];
    let mut list = option_list(&mut options);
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
    let error = (success == 0).then(io::Error::last_os_error);
    // Each union arm is selected by its dwOption, and the zeroed string pointers are safe
    // to inspect even when a query fails after filling only part of the options.
    let (flags, server, bypass) = unsafe {
        (
            options[0].Value.dwValue,
            take_wininet_string(options[1].Value.pszValue),
            take_wininet_string(options[2].Value.pszValue),
        )
    };
    match error {
        Some(error) => Err(io::Error::other(format!("读取 Windows 代理失败。{error}"))),
        None => Ok((flags, server?, bypass?)),
    }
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

fn write_wininet(before: &Settings, target: &Settings) -> io::Result<()> {
    let mut server = wide(&target.server);
    let mut bypass = wide(&target.bypass);
    let options = [
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 {
                dwValue: target.flags,
            },
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_SERVER,
            Value: INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: server.as_mut_ptr(),
            },
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
            Value: INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: bypass.as_mut_ptr(),
            },
        },
    ];
    // Only write options changed by the operation, so reset cannot reapply the stored endpoint.
    let changed = [
        before.flags != target.flags,
        before.server != target.server,
        before.bypass != target.bypass,
    ];
    let mut options: Vec<_> = options
        .into_iter()
        .zip(changed)
        .filter_map(|(option, changed)| changed.then_some(option))
        .collect();
    if options.is_empty() {
        return Ok(());
    }
    let mut list = option_list(&mut options);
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

fn read_env() -> io::Result<[Option<EnvValue>; 3]> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let key = match user.open_subkey_with_flags("Environment", KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok([None, None, None]),
        Err(error) => return Err(error),
    };
    read_env_values(&key)
}

fn read_env_values(key: &RegKey) -> io::Result<[Option<EnvValue>; 3]> {
    let mut values = [None, None, None];
    for (name, value) in ENV_NAMES.into_iter().zip(&mut values) {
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

fn write_env(before: &[Option<EnvValue>; 3], values: &[Option<EnvValue>; 3]) -> io::Result<()> {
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
    write_env_values(&key, before, values)?;

    // Each top-level window gets its own timeout, so broadcast away from the UI thread.
    std::thread::spawn(|| {
        let environment = wide("Environment");
        // The message uses the UTF-16 buffer only during this synchronous broadcast.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                environment.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                150,
                ptr::null_mut(),
            );
        }
    });
    Ok(())
}

fn write_env_values(
    key: &RegKey,
    before: &[Option<EnvValue>; 3],
    values: &[Option<EnvValue>; 3],
) -> io::Result<()> {
    // An unmodified entry (such as NO_PROXY during reset) is never written to the registry.
    for ((name, value), old) in ENV_NAMES.into_iter().zip(values).zip(before) {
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
        } else if let Err(error) = key.delete_value(name)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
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
            write_env_values(&key, &[None, None, None], &first)?;
            let stored = read_env_values(&key)?;
            // Simulate another program changing NO_PROXY after the operation read its snapshot.
            let mut external = first.clone();
            external[2] = Some(EnvValue::string("external.test"));
            write_env_values(&key, &first, &external)?;
            write_env_values(&key, &first, &[None, None, first[2].clone()])?;
            Ok((first, stored, read_env_values(&key)?))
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
}
