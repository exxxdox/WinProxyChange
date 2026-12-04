#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("WinProxyChange requires Windows.");
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
mod desktop {
    use std::{cell::RefCell, io, path::Path, rc::Rc, time::Duration};

    use slint::{ComponentHandle, StandardListViewItem, Timer, TimerMode, VecModel};
    use win_proxy_change::{App, Profile, Scope};

    use crate::windows::Windows;

    slint::include_modules!();

    pub fn run() -> Result<(), slint::PlatformError> {
        let ui = ProxyWindow::new()?;
        let app = std::env::home_dir()
            .ok_or_else(|| io::Error::other("找不到用户主目录"))
            .and_then(|home| open_app(&home));
        let _status_timer = match app {
            Ok(app) => Some(bind(&ui, app)),
            Err(error) => {
                report(&ui, Err(error), "");
                None
            }
        };
        ui.run()
    }

    fn open_app(home: &Path) -> io::Result<App> {
        App::open(&home.join(".config").join("win-proxy-change"))
    }

    fn bind(ui: &ProxyWindow, app: App) -> Timer {
        ui.set_ready(true);
        refresh(ui, &app);
        load_form(ui, &app, if app.profiles().is_empty() { -1 } else { 0 });

        let app = Rc::new(RefCell::new(app));
        let timer = Timer::default();
        let weak = ui.as_weak();
        let state = app.clone();
        // Refresh only the header so polling cannot disrupt selection or unsaved edits.
        timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
            if let Some(ui) = weak.upgrade() {
                refresh_current_status(&ui, &state.borrow());
            }
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_select_profile(move |index| {
            if let Some(ui) = weak.upgrade() {
                load_form(&ui, &state.borrow(), index);
                report(&ui, Ok(()), "");
            }
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_discard_profile(move || {
            if let Some(ui) = weak.upgrade() {
                load_form(&ui, &state.borrow(), ui.get_selected());
                report(&ui, Ok(()), "");
            }
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_save_profile(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let index = usize::try_from(ui.get_selected()).ok();
            let destination = index.unwrap_or(app.profiles().len());
            let result = Profile::parse(
                ui.get_profile_name().as_str(),
                ui.get_host().as_str(),
                ui.get_port().as_str(),
                ui.get_windows_bypass().as_str(),
                ui.get_no_proxy().as_str(),
            )
            .and_then(|profile| app.save_profile(index, profile));
            if result.is_ok() {
                refresh(&ui, &app);
                load_form(&ui, &app, destination as i32);
            }
            report(&ui, result, "配置已保存。");
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_duplicate_profile(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let result = app
                .duplicate_profile(ui.get_selected() as usize)
                .map(|index| {
                    refresh(&ui, &app);
                    load_form(&ui, &app, index as i32);
                });
            report(&ui, result, "已保存副本。");
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_delete_profile(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let index = ui.get_selected();
            let result = app.delete_profile(index as usize);
            if result.is_ok() {
                refresh(&ui, &app);
                load_form(&ui, &app, index.min(app.profiles().len() as i32 - 1));
            }
            report(&ui, result, "配置已删除。");
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_apply_profile(move |scope| {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let (scope, message) = match scope {
                ApplyScope::System => (Scope::System, "已应用到系统代理。"),
                ApplyScope::Environment => (
                    Scope::Environment,
                    "已应用到环境变量。已打开的终端可能需要重启。",
                ),
                ApplyScope::Both => (
                    Scope::Both,
                    "已应用到系统代理和环境变量。已打开的终端可能需要重启。",
                ),
            };
            let result = app.apply(ui.get_selected() as usize, scope, &mut Windows);
            refresh(&ui, &app);
            report(&ui, result, message);
        });

        let weak = ui.as_weak();
        ui.on_reset_settings(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = app.borrow_mut();
            let result = app.reset(&mut Windows);
            refresh(&ui, &app);
            report(
                &ui,
                result,
                "已关闭手动代理并删除用户级 HTTP_PROXY 和 HTTPS_PROXY。",
            );
        });
        timer
    }

    fn refresh(ui: &ProxyWindow, app: &App) {
        ui.set_profiles(
            Rc::new(VecModel::from_iter(app.profiles().iter().map(|profile| {
                StandardListViewItem::from(slint::SharedString::from(profile.name.as_str()))
            })))
            .into(),
        );
        refresh_current_status(ui, app);
        ui.set_needs_recovery(app.needs_recovery());
    }

    fn refresh_current_status(ui: &ProxyWindow, app: &App) {
        let [system, environment] = app.current_status(&Windows);
        ui.set_system_status(system.into());
        ui.set_environment_status(environment.into());
    }

    fn load_form(ui: &ProxyWindow, app: &App, index: i32) {
        let profile = usize::try_from(index)
            .ok()
            .and_then(|i| app.profiles().get(i));
        ui.set_selected(if profile.is_some() { index } else { -1 });
        ui.set_profile_name(profile.map_or("", |p| &p.name).into());
        ui.set_host(profile.map_or("", |p| &p.host).into());
        ui.set_port(
            profile
                .map(|p| p.port.to_string())
                .unwrap_or_default()
                .into(),
        );
        ui.set_windows_bypass(profile.map_or("", |p| &p.windows_bypass).into());
        ui.set_no_proxy(profile.map_or("", |p| &p.no_proxy).into());
        ui.set_dirty(false);
    }

    fn report(ui: &ProxyWindow, result: io::Result<()>, success: &str) {
        ui.set_message_error(result.is_err());
        ui.set_message(
            result
                .err()
                .map_or_else(|| success.into(), |error| error.to_string().into()),
        );
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tempfile::tempdir;

        #[test]
        fn stores_profiles_and_lock_under_dot_config_in_the_user_home() {
            let home = tempdir().unwrap();
            let old_dir = home.path().join(".config").join("WinProxyChange");
            std::fs::create_dir_all(&old_dir).unwrap();
            let old_state = old_dir.join("state.json");
            std::fs::write(&old_state, "old state").unwrap();

            let mut app = open_app(home.path()).unwrap();
            assert!(app.profiles().is_empty());
            let profile = Profile::parse("Example", "localhost", "8080", "", "").unwrap();
            app.save_profile(None, profile).unwrap();
            drop(app);

            let config = home.path().join(".config").join("win-proxy-change");
            assert!(config.join("state.json").is_file());
            assert!(config.join("app.lock").is_file());
            assert_eq!(std::fs::read_to_string(old_state).unwrap(), "old state");
            assert_eq!(open_app(home.path()).unwrap().profiles()[0].name, "Example");
        }
    }
}

#[cfg(windows)]
fn main() -> Result<(), slint::PlatformError> {
    desktop::run()
}
