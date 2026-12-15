#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("WinProxyChange requires Windows.");
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
mod window_position;

#[cfg(windows)]
mod desktop {
    use std::{
        cell::RefCell,
        io,
        path::{Path, PathBuf},
        rc::Rc,
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    use serde::{Deserialize, Serialize};
    use slint::{
        CloseRequestResponse, ComponentHandle, StandardListViewItem, Timer, TimerMode, VecModel,
        winit_030::{
            EventResult, WinitWindowAccessor,
            winit::{event::WindowEvent, window::Theme},
        },
    };
    use win_proxy_change::{App, Profile, Scope, Settings, latency::Route};

    use crate::{
        window_position,
        windows::{LatencyResponse, Windows},
    };

    slint::include_modules!();

    #[derive(Default)]
    struct EnvironmentNotification(Option<JoinHandle<io::Result<()>>>);

    impl EnvironmentNotification {
        fn start(
            &mut self,
            notify: impl FnOnce() -> io::Result<()> + Send + 'static,
        ) -> io::Result<()> {
            // Keep the original result available until the UI has collected it.
            if self.0.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "上一条环境变量通知尚未完成",
                ));
            }
            self.0 = Some(thread::Builder::new().spawn(notify)?);
            Ok(())
        }

        fn poll(&mut self) -> Option<io::Result<()>> {
            if self.0.as_ref().is_some_and(JoinHandle::is_finished) {
                self.wait()
            } else {
                None
            }
        }

        fn wait(&mut self) -> Option<io::Result<()>> {
            self.0.take().map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("通知线程异常退出")))
            })
        }
    }

    pub fn run() -> Result<(), slint::PlatformError> {
        let ui = ProxyWindow::new()?;
        let notification = Rc::new(RefCell::new(EnvironmentNotification::default()));
        let dir = std::env::home_dir().as_deref().map(config_dir);
        bind_theme(&ui, dir.as_ref().map(|dir| dir.join("theme")));
        window_position::restore(
            ui.window(),
            dir.as_ref()
                .map(|dir| dir.join("window-position.json"))
                .as_deref(),
            (ui.get_startup_width(), ui.get_startup_height()),
        );
        let _status_timer = match dir
            .as_deref()
            .ok_or_else(|| io::Error::other("找不到用户主目录"))
            .and_then(|dir| bind(&ui, dir, &notification))
        {
            Ok(timer) => Some(timer),
            Err(error) => {
                report(&ui, Err(error), "");
                None
            }
        };
        bind_latency(&ui, Windows::latency_settings, |url, route| {
            Windows::latency_status(url, route, LATENCY_TIMEOUT.as_millis() as u32)
        });
        let result = ui.run();
        // Closing the last window must not end the process while a broadcast is in flight.
        let _ = notification.borrow_mut().wait();
        result
    }

    const LATENCY_TIMEOUT: Duration = Duration::from_secs(5);

    fn latency_label(site: Site, result: io::Result<LatencyResponse>, elapsed: Duration) -> String {
        match (site, result) {
            _ if elapsed >= LATENCY_TIMEOUT => "超时".into(),
            (_, Ok(LatencyResponse::Challenge)) => "需验证".into(),
            (Site::Gstatic, Ok(LatencyResponse::Status(204)))
            | (Site::Cloudflare, Ok(LatencyResponse::OctetStreamOk)) => {
                format!("{} ms", elapsed.as_millis())
            }
            (Site::Gstatic, Ok(LatencyResponse::OctetStreamOk)) => "HTTP 200".into(),
            (_, Ok(LatencyResponse::Status(status))) => format!("HTTP {status}"),
            (_, Err(error)) if error.kind() == io::ErrorKind::TimedOut => "超时".into(),
            (_, Err(_)) => "失败".into(),
        }
    }

    #[derive(Clone, Copy)]
    enum Site {
        Gstatic,
        Cloudflare,
    }

    impl Site {
        // Use the same host for proxy bypass rules and the actual HTTPS request.
        fn endpoint(self) -> (&'static str, &'static str) {
            match self {
                Self::Gstatic => ("www.gstatic.com", "/generate_204"),
                Self::Cloudflare => ("speed.cloudflare.com", "/__down?bytes=0"),
            }
        }

        fn report(self, ui: &ProxyWindow, scope: Scope, label: &str) {
            let update = |mut latency: Latency| {
                match self {
                    Self::Gstatic => latency.gstatic = label.into(),
                    Self::Cloudflare => latency.cloudflare = label.into(),
                }
                latency
            };
            if scope.includes_system() {
                ui.set_system_latency(update(ui.get_system_latency()));
            }
            if scope.includes_environment() {
                ui.set_environment_latency(update(ui.get_environment_latency()));
            }
        }
    }

    fn bind_latency(
        ui: &ProxyWindow,
        read: impl Fn() -> [Option<Settings>; 2] + 'static,
        request: impl Fn(&str, &Route) -> io::Result<LatencyResponse> + Clone + Send + 'static,
    ) {
        let weak = ui.as_weak();
        let timer = Rc::new(Timer::default());
        ui.on_measure_latency(move || {
            let Some(ui) = weak.upgrade() else { return };
            // Each run gets its own receiver. Restarting the timer drops the old
            // receiver so a slow response cannot overwrite a newer proxy's result.
            let (send, results) = std::sync::mpsc::channel();
            let start = Instant::now();
            ui.set_system_latency(Latency::default());
            ui.set_environment_latency(Latency::default());
            let probe = |site: Site, scope, route| {
                let request = request.clone();
                let send = send.clone();
                if thread::Builder::new()
                    .spawn(move || {
                        let (host, path) = site.endpoint();
                        let url = format!("https://{host}{path}");
                        let started = Instant::now();
                        let label = latency_label(site, request(&url, &route), started.elapsed());
                        let _ = send.send((site, scope, label));
                    })
                    .is_err()
                {
                    site.report(&ui, scope, "失败");
                }
            };
            let [system, environment] = read();
            for site in [Site::Gstatic, Site::Cloudflare] {
                let (host, _) = site.endpoint();
                // Two matching profiles can still bypass different sites. Always
                // let WinINet resolve the actual system request, including PAC.
                let system_route = system
                    .as_ref()
                    .map_or(Route::Windows, |s| s.system_route(host));
                let env_route = environment.as_ref().and_then(|s| s.environment_route(host));
                if env_route.as_ref() == Some(&system_route) {
                    probe(site, Scope::Both, Route::Windows);
                } else {
                    probe(site, Scope::System, Route::Windows);
                    if let Some(route) = env_route {
                        probe(site, Scope::Environment, route);
                    } else {
                        site.report(&ui, Scope::Environment, "不可用");
                    }
                }
            }
            let weak = ui.as_weak();
            let running = Rc::downgrade(&timer);
            timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
                let Some(ui) = weak.upgrade() else { return };
                for (site, scope, label) in results.try_iter() {
                    site.report(&ui, scope, &label);
                }
                // WinINet timeouts apply to individual steps, including retries.
                // Bound the total wait for the UI independently.
                if start.elapsed() >= LATENCY_TIMEOUT {
                    let expire = |mut latency: Latency| {
                        for result in [&mut latency.gstatic, &mut latency.cloudflare] {
                            if result.is_empty() {
                                *result = "超时".into();
                            }
                        }
                        latency
                    };
                    ui.set_system_latency(expire(ui.get_system_latency()));
                    ui.set_environment_latency(expire(ui.get_environment_latency()));
                }
                if !ui.get_measuring()
                    && let Some(timer) = running.upgrade()
                {
                    timer.stop();
                }
            });
        });
        ui.invoke_measure_latency();
    }

    fn config_dir(home: &Path) -> PathBuf {
        home.join(".config").join("win-proxy-change")
    }

    // Keep appearance independent of proxy state, including pending recovery records.
    fn load_theme(path: &Path) -> ThemeMode {
        match std::fs::read_to_string(path).unwrap_or_default().trim() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }

    fn store_theme(path: &Path, mode: ThemeMode) -> io::Result<()> {
        let value = match mode {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        std::fs::write(path, value)
    }

    fn set_title_bar(window: &slint::Window, mode: ThemeMode) {
        window.with_winit_window(|native| {
            native.set_theme(match mode {
                ThemeMode::System => None,
                ThemeMode::Dark => Some(Theme::Dark),
                ThemeMode::Light => Some(Theme::Light),
            })
        });
    }

    fn bind_theme(ui: &ProxyWindow, path: Option<PathBuf>) {
        let mode = path.as_deref().map(load_theme).unwrap_or(ThemeMode::System);
        if mode != ThemeMode::System {
            ui.invoke_apply_theme(mode);
        }

        // The native window may not exist until the event loop starts. Keep tracking
        // Windows while a manual choice overrides both the controls and title bar.
        let weak = ui.as_weak();
        let mut initial = true;
        ui.window().on_winit_window_event(move |window, event| {
            if (initial || matches!(event, WindowEvent::ThemeChanged(_)))
                && let Some(ui) = weak.upgrade()
                && let Some(theme) = window.with_winit_window(|w| w.theme())
            {
                initial = false;
                ui.invoke_system_theme_changed(theme == Some(Theme::Dark));
                if ui.get_theme_mode() != ThemeMode::System {
                    set_title_bar(window, ui.get_theme_mode());
                }
            }
            EventResult::Propagate
        });
        let weak = ui.as_weak();
        ui.on_theme_selected(move |mode| {
            let Some(ui) = weak.upgrade() else { return };
            set_title_bar(ui.window(), mode);
            if ui.get_ready()
                && let Some(path) = &path
                && let Err(error) = store_theme(path, mode)
            {
                report(
                    &ui,
                    Err(io::Error::other(format!("无法保存颜色主题。{error}"))),
                    "",
                );
            }
        });
    }

    #[derive(Default, Deserialize, Serialize)]
    struct EditorPreferences {
        selected: Option<usize>,
        sidebar_width: Option<f32>,
    }

    fn bind(
        ui: &ProxyWindow,
        dir: &Path,
        notification: &Rc<RefCell<EnvironmentNotification>>,
    ) -> io::Result<Timer> {
        let app = App::open(dir)?;
        let editor_file = dir.join("editor.json");
        let editor: EditorPreferences = std::fs::read(&editor_file)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        if let Some(width) = editor
            .sidebar_width
            .filter(|width| width.is_finite() && *width > 0.)
        {
            ui.set_sidebar_width(width);
        }
        ui.set_ready(true);
        refresh(ui, &app);
        let selected = editor
            .selected
            .filter(|&i| i < app.profiles().len())
            .unwrap_or(0);
        load_form(ui, &app, selected as i32);

        let position_file = dir.join("window-position.json");
        let weak = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                if !ui.invoke_allow_close() {
                    return CloseRequestResponse::KeepWindowShown;
                }
                // Save only UI preferences while holding the config lock. A failed
                // preference write must not block exit or affect proxy recovery.
                let editor = EditorPreferences {
                    selected: ui.get_last_profile().try_into().ok(),
                    sidebar_width: Some(ui.get_sidebar_width()),
                };
                if let Ok(data) = serde_json::to_vec(&editor) {
                    let _ = std::fs::write(&editor_file, data);
                }
                window_position::save(ui.window(), &position_file);
            }
            CloseRequestResponse::HideWindow
        });

        let app = Rc::new(RefCell::new(app));
        let timer = Timer::default();
        let weak = ui.as_weak();
        let state = app.clone();
        // Update status and badges without replacing the list or disturbing a draft or drag.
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
        ui.on_move_profile(move |from, to| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_dirty() {
                return;
            }
            let mut app = state.borrow_mut();
            let result = app.move_profile(from as usize, to as usize);
            if result.is_ok() {
                // Preserve the exact row, including older state files with duplicate names.
                let moved = |index| match index {
                    selected if selected == from => to,
                    selected if from < selected && selected <= to => selected - 1,
                    selected if to <= selected && selected < from => selected + 1,
                    selected => selected,
                };
                // A move also changes the row indices used by the live badges.
                refresh(&ui, &app);
                ui.set_last_profile(moved(ui.get_last_profile()));
                ui.set_selected(moved(ui.get_selected()));
            }
            report(&ui, result, "配置顺序已保存。");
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

        let notification_timer = Rc::new(Timer::default());
        let weak = ui.as_weak();
        let retry_notification = notification.clone();
        let retry_timer = notification_timer.clone();
        ui.on_retry_notification(move || {
            if let Some(ui) = weak.upgrade() {
                notify_environment(&ui, &retry_notification, &retry_timer);
            }
        });

        let weak = ui.as_weak();
        let state = app.clone();
        ui.on_acknowledge_recovery(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let result = app.acknowledge_recovery();
            refresh_recovery(&ui, &app);
            report(&ui, result, "已保留当前 Windows 代理设置。");
        });

        let weak = ui.as_weak();
        let state = app.clone();
        let apply_notification = notification.clone();
        let apply_timer = notification_timer.clone();
        ui.on_apply_profile(move |scope| {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = state.borrow_mut();
            let scope = app_scope(scope);
            let message = match scope {
                Scope::System => "已应用到系统代理。",
                Scope::Environment => "已应用到环境变量。已打开的终端可能需要重启。",
                Scope::Both => "已应用到系统代理和环境变量。已打开的终端可能需要重启。",
            };
            let result = app.apply(ui.get_selected() as usize, scope, &mut Windows);
            refresh(&ui, &app);
            ui.invoke_measure_latency();
            report(&ui, result, message);
            if scope.includes_environment() {
                notify_environment(&ui, &apply_notification, &apply_timer);
            }
        });

        let weak = ui.as_weak();
        let notification = notification.clone();
        ui.on_reset_settings(move |scope| {
            let Some(ui) = weak.upgrade() else { return };
            let mut app = app.borrow_mut();
            let scope = app_scope(scope);
            let message = match scope {
                Scope::System => "已关闭 Windows 手动代理。",
                Scope::Environment => "已删除用户级 HTTP_PROXY 和 HTTPS_PROXY。",
                Scope::Both => "已关闭手动代理并删除用户级 HTTP_PROXY 和 HTTPS_PROXY。",
            };
            let result = app.reset_scope(scope, &mut Windows);
            refresh(&ui, &app);
            ui.invoke_measure_latency();
            report(&ui, result, message);
            if scope.includes_environment() {
                notify_environment(&ui, &notification, &notification_timer);
            }
        });
        Ok(timer)
    }

    fn app_scope(scope: ApplyScope) -> Scope {
        match scope {
            ApplyScope::System => Scope::System,
            ApplyScope::Environment => Scope::Environment,
            ApplyScope::Both => Scope::Both,
        }
    }

    fn notify_environment(
        ui: &ProxyWindow,
        notification: &Rc<RefCell<EnvironmentNotification>>,
        timer: &Rc<Timer>,
    ) {
        // Broadcasts also refresh processes after a settings rollback.
        if let Err(error) = notification.borrow_mut().start(Windows::notify_environment) {
            if error.kind() == io::ErrorKind::WouldBlock {
                return;
            }
            report_notification(ui, Err(error));
            return;
        }
        ui.set_notification_error("".into());
        ui.set_notifying(true);
        let weak = ui.as_weak();
        let weak_timer = Rc::downgrade(timer);
        let notification = notification.clone();
        timer.start(TimerMode::Repeated, Duration::from_millis(80), move || {
            if let Some(result) = notification.borrow_mut().poll() {
                if let Some(timer) = weak_timer.upgrade() {
                    timer.stop();
                }
                if let Some(ui) = weak.upgrade() {
                    report_notification(&ui, result);
                }
            }
        });
    }

    fn report_notification(ui: &ProxyWindow, result: io::Result<()>) {
        ui.set_notifying(false);
        ui.set_notification_error(result.err().map_or_else(Default::default, |error| {
            format!("通知其他应用刷新环境变量失败。{error}").into()
        }));
    }

    fn refresh(ui: &ProxyWindow, app: &App) {
        refresh_profiles(ui, app);
        refresh_current_status(ui, app);
        refresh_recovery(ui, app);
    }

    fn refresh_profiles(ui: &ProxyWindow, app: &App) {
        ui.set_profiles(
            Rc::new(VecModel::from_iter(app.profiles().iter().map(|profile| {
                StandardListViewItem::from(slint::SharedString::from(profile.name.as_str()))
            })))
            .into(),
        );
    }

    fn refresh_recovery(ui: &ProxyWindow, app: &App) {
        ui.set_system_needs_recovery(app.needs_recovery_for(Scope::System));
        ui.set_environment_needs_recovery(app.needs_recovery_for(Scope::Environment));
    }

    fn refresh_current_status(ui: &ProxyWindow, app: &App) {
        let [system, environment] = app.current_status_details(&Windows);
        // Keep the badge models separate: replacing the profile list cancels an active drag.
        let badges = |indices: &[usize]| {
            let mut rows = vec![false; app.profiles().len()];
            for &index in indices {
                rows[index] = true;
            }
            Rc::new(VecModel::from(rows)).into()
        };
        ui.set_shared_profile(system.shares_matches_with(&environment));
        ui.set_system_matches(badges(&system.profile_indices));
        ui.set_environment_matches(badges(&environment.profile_indices));
        ui.set_system_status(system.text.into());
        ui.set_environment_status(environment.text.into());
        ui.set_system_overview(system.overview.into());
        ui.set_environment_overview(environment.overview.into());
        ui.set_system_port(system.port.unwrap_or_default().into());
        ui.set_environment_port(environment.port.unwrap_or_default().into());
    }

    fn load_form(ui: &ProxyWindow, app: &App, index: i32) {
        let profile = usize::try_from(index)
            .ok()
            .and_then(|i| app.profiles().get(i));
        ui.set_selected(if profile.is_some() { index } else { -1 });
        // A new draft has no saved row. Keep the last real selection until it is saved.
        if profile.is_some() || app.profiles().is_empty() {
            ui.set_last_profile(ui.get_selected());
        }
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
        match result {
            Ok(()) => ui.invoke_report_result(success.into(), false),
            Err(error) => ui.invoke_report_result(error.to_string().into(), true),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use LatencyResponse::Status;
        use std::sync::mpsc;
        use tempfile::tempdir;

        fn setup_platform() {
            use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
            use slint::platform::{Platform, WindowAdapter};

            struct TestPlatform;
            impl Platform for TestPlatform {
                fn create_window_adapter(
                    &self,
                ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                    Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
                }
            }

            slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        }

        #[test]
        fn cloudflare_accepts_only_binary_success_and_prioritizes_challenges() {
            use std::io::{BufRead, BufReader, Write};
            use std::net::TcpListener;

            // Exercise WinINet's actual response headers without relying on a live challenge.
            for (status, header, expected) in [
                ("403 Forbidden", "", "HTTP 403"),
                ("403 Forbidden", "cf-mitigated: other\r\n", "HTTP 403"),
                ("403 Forbidden", "Cf-Mitigated: challenge\r\n", "需验证"),
                ("200 OK", "", "HTTP 200"),
                ("200 OK", "Content-Type: text/html\r\n", "HTTP 200"),
                (
                    "200 OK",
                    "Content-Type: application/octet-stream-extra\r\n",
                    "HTTP 200",
                ),
                (
                    "200 OK",
                    "Content-Type: application/octet-stream\r\ncf-mitigated: challenge\r\n",
                    "需验证",
                ),
                (
                    "200 OK",
                    "Content-Type: application/octet-stream\r\n",
                    "0 ms",
                ),
                (
                    "200 OK",
                    "Content-Type: Application/Octet-Stream; version=1\r\n",
                    "0 ms",
                ),
                ("204 No Content", "", "HTTP 204"),
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let url = format!("http://{}/__down?bytes=0", listener.local_addr().unwrap());
                let server = thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.set_read_timeout(Some(LATENCY_TIMEOUT)).unwrap();
                    for line in BufReader::new(&stream).lines() {
                        if line.unwrap().is_empty() {
                            break;
                        }
                    }
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\n{header}Content-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                });
                let response = Windows::latency_status(&url, &Route::Direct, 5000).unwrap();
                server.join().unwrap();
                assert_eq!(
                    latency_label(Site::Cloudflare, Ok(response), Duration::ZERO),
                    expected,
                    "{status} {header}"
                );
            }
        }

        #[test]
        fn gstatic_only_accepts_204_and_timeouts_take_precedence() {
            let elapsed = Duration::from_millis(123);
            assert_eq!(
                latency_label(Site::Gstatic, Ok(Status(204)), elapsed),
                "123 ms"
            );
            assert_eq!(
                latency_label(Site::Gstatic, Ok(LatencyResponse::OctetStreamOk), elapsed),
                "HTTP 200"
            );
            for status in [200, 302, 503] {
                assert_eq!(
                    latency_label(Site::Gstatic, Ok(Status(status)), elapsed),
                    format!("HTTP {status}")
                );
            }
            assert_eq!(
                latency_label(Site::Gstatic, Ok(Status(204)), LATENCY_TIMEOUT),
                "超时"
            );
            assert_eq!(
                latency_label(
                    Site::Cloudflare,
                    Ok(LatencyResponse::Challenge),
                    LATENCY_TIMEOUT
                ),
                "超时"
            );
            assert_eq!(
                latency_label(
                    Site::Cloudflare,
                    Err(io::ErrorKind::TimedOut.into()),
                    elapsed
                ),
                "超时"
            );
            assert_eq!(
                latency_label(Site::Cloudflare, Err(io::ErrorKind::Other.into()), elapsed),
                "失败"
            );
        }

        #[test]
        fn rechecking_latency_discards_the_previous_networks_pending_response() {
            setup_platform();
            let ui = ProxyWindow::new().unwrap();
            let (send, receive) = mpsc::sync_channel(0);
            let first = std::sync::Arc::new(std::sync::Mutex::new(Some(receive)));
            let (started, running) = mpsc::channel();
            bind_latency(
                &ui,
                || [Some(Settings::default()), Some(Settings::default())],
                move |url, _| match url {
                    "https://www.gstatic.com/generate_204" => {
                        // Hold only the original request. The replacement must finish independently.
                        let pending = first.lock().unwrap().take();
                        if let Some(wait) = pending {
                            started.send(()).unwrap();
                            wait.recv().unwrap();
                            Ok(Status(503))
                        } else {
                            Ok(Status(204))
                        }
                    }
                    "https://speed.cloudflare.com/__down?bytes=0" => Ok(LatencyResponse::Challenge),
                    _ => panic!("unexpected URL"),
                },
            );
            let wait_until = |condition: &dyn Fn() -> bool| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !condition() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(10));
                    slint::platform::update_timers_and_animations();
                }
            };
            running.recv_timeout(Duration::from_secs(2)).unwrap();
            wait_until(&|| ui.get_system_latency().cloudflare == "需验证");
            assert!(ui.get_system_latency().gstatic.is_empty());
            ui.invoke_measure_latency();
            assert!(ui.get_environment_latency().cloudflare.is_empty());
            wait_until(&|| !ui.get_measuring());
            send.send(()).unwrap();
            // Give the old result a polling cycle to surface if its timer survived.
            let released = Instant::now();
            wait_until(&|| released.elapsed() >= Duration::from_millis(100));
            assert!(ui.get_system_latency().gstatic.ends_with(" ms"));
            assert_eq!(ui.get_system_latency().cloudflare, "需验证");
            assert_eq!(ui.get_system_latency(), ui.get_environment_latency());
        }

        #[test]
        fn latency_reuses_only_equal_routes_and_rereads_settings_on_retest() {
            setup_platform();
            let ui = ProxyWindow::new().unwrap();
            let settings = Rc::new(RefCell::new(Settings {
                flags: 3,
                server: "localhost:8080".into(),
                ..Default::default()
            }));
            let current = settings.clone();
            let (sent, requests) = mpsc::channel();
            bind_latency(
                &ui,
                move || {
                    let live = current.borrow().clone();
                    [Some(live.clone()), Some(live)]
                },
                move |url, route| {
                    sent.send((url.to_owned(), route.clone())).unwrap();
                    Ok(Status(match route {
                        Route::Windows => 301,
                        Route::Direct => 302,
                        Route::Http(_) => 303,
                    }))
                },
            );
            let finish = || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while ui.get_measuring() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(10));
                    slint::platform::update_timers_and_animations();
                }
                requests.try_iter().collect::<Vec<_>>()
            };
            assert_eq!(finish().len(), 4);
            assert_eq!(ui.get_system_latency().gstatic, "HTTP 301");
            assert_eq!(ui.get_environment_latency().gstatic, "HTTP 302");
            settings.borrow_mut().env[1] =
                Some(win_proxy_change::EnvValue::string("http://localhost:8080"));
            ui.invoke_measure_latency();
            assert_eq!(finish().len(), 2);
            assert_eq!(ui.get_system_latency(), ui.get_environment_latency());
            settings.borrow_mut().env[2] =
                Some(win_proxy_change::EnvValue::string("speed.cloudflare.com"));
            ui.invoke_measure_latency();
            let split = finish();
            assert_eq!(split.len(), 3);
            assert!(split.contains(&(
                "https://speed.cloudflare.com/__down?bytes=0".into(),
                Route::Direct
            )));
            assert_eq!(ui.get_environment_latency().gstatic, "HTTP 301");
            assert_eq!(ui.get_environment_latency().cloudflare, "HTTP 302");
            settings.borrow_mut().env[1] =
                Some(win_proxy_change::EnvValue::string("http://localhost:9999"));
            settings.borrow_mut().env[2] = None;
            ui.invoke_measure_latency();
            assert_eq!(finish().len(), 4);
            assert_eq!(ui.get_environment_latency().cloudflare, "HTTP 303");
            settings.borrow_mut().env[1] = Some(win_proxy_change::EnvValue::string("invalid:port"));
            ui.invoke_measure_latency();
            assert_eq!(finish().len(), 2);
            assert_eq!(ui.get_system_latency().gstatic, "HTTP 301");
            assert_eq!(ui.get_environment_latency().gstatic, "不可用");
        }

        #[test]
        fn reopening_restores_the_saved_row_after_reordering_and_starting_a_draft() {
            setup_platform();
            let dir = tempdir().unwrap();
            let mut app = App::open(dir.path()).unwrap();
            for name in ["A", "B", "C"] {
                app.save_profile(
                    None,
                    Profile::parse(name, "localhost", "8080", "", "").unwrap(),
                )
                .unwrap();
            }
            drop(app);
            let notification = Rc::new(RefCell::new(EnvironmentNotification::default()));
            {
                let ui = ProxyWindow::new().unwrap();
                let _timer = bind(&ui, dir.path(), &notification).unwrap();
                ui.show().unwrap();
                ui.invoke_select_profile(2);
                ui.invoke_select_profile(-1);
                ui.invoke_move_profile(2, 1);
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
            let ui = ProxyWindow::new().unwrap();
            let _timer = bind(&ui, dir.path(), &notification).unwrap();
            assert_eq!(ui.get_profile_name(), "C");
            assert_eq!(ui.get_selected(), 1);
            assert!(!ui.get_dirty());
        }

        #[test]
        fn reopening_restores_the_dragged_width_even_after_a_temporary_resize() {
            use slint::platform::{PointerEventButton, WindowEvent};
            use slint::{LogicalPosition, LogicalSize};
            setup_platform();
            let dir = tempdir().unwrap();
            let notification = Rc::new(RefCell::new(EnvironmentNotification::default()));
            let open = || {
                let ui = ProxyWindow::new().unwrap();
                let timer = bind(&ui, dir.path(), &notification).unwrap();
                ui.show().unwrap();
                ui.window().set_size(LogicalSize::new(940., 704.));
                (ui, timer)
            };
            let divider = |ui: &ProxyWindow| {
                let image = ui.window().take_snapshot().unwrap();
                let stride = image.width() as usize * 4;
                let row = &image.as_bytes()[224 * stride..225 * stride];
                (100..500)
                    .find(|x| row[x * 4..x * 4 + 4] == row[..4])
                    .unwrap()
            };
            let expected = {
                let (ui, _timer) = open();
                let start = divider(&ui);
                let button = PointerEventButton::Left;
                let position = LogicalPosition::new(start as f32 + 6., 254.);
                ui.window()
                    .dispatch_event(WindowEvent::PointerPressed { position, button });
                let position = LogicalPosition::new(position.x + 120., 254.);
                ui.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
                ui.window()
                    .dispatch_event(WindowEvent::PointerReleased { position, button });
                assert_eq!(divider(&ui), start + 120);
                ui.window().set_size(LogicalSize::new(760., 704.));
                assert!(divider(&ui) < start + 120);
                ui.window().dispatch_event(WindowEvent::CloseRequested);
                start + 120
            };
            let (ui, _timer) = open();
            assert_eq!(divider(&ui), expected);
        }

        #[test]
        fn moving_a_selected_profile_keeps_its_form_with_duplicate_saved_names() {
            setup_platform();
            let dir = tempdir().unwrap();
            let first = Profile::parse("Proxy", "localhost", "8080", "", "").unwrap();
            let second = Profile::parse("Proxy", "localhost", "8081", "", "").unwrap();
            let state = serde_json::json!({ "profiles": [first, second] });
            std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
            let ui = ProxyWindow::new().unwrap();
            let _timer = bind(
                &ui,
                dir.path(),
                &Rc::new(RefCell::new(EnvironmentNotification::default())),
            )
            .unwrap();

            ui.invoke_move_profile(0, 1);
            assert_eq!(ui.get_selected(), 1);
            assert_eq!(ui.get_port(), "8080");

            ui.invoke_move_profile(0, 1);
            assert_eq!(ui.get_selected(), 0);
            assert_eq!(ui.get_port(), "8080");
        }

        #[test]
        fn notification_stays_pending_reports_failure_and_allows_retry() {
            let mut notification = EnvironmentNotification::default();
            let (release, wait) = mpsc::channel();
            notification
                .start(move || {
                    wait.recv().unwrap();
                    Err(io::Error::other("broadcast failed"))
                })
                .unwrap();

            assert!(notification.poll().is_none());
            assert_eq!(
                notification.start(|| Ok(())).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            release.send(()).unwrap();
            assert_eq!(
                notification.wait().unwrap().unwrap_err().to_string(),
                "broadcast failed"
            );

            notification.start(|| Ok(())).unwrap();
            assert!(notification.wait().unwrap().is_ok());
        }

        #[test]
        fn theme_preference_round_trips_without_requiring_valid_proxy_settings() {
            let dir = tempdir().unwrap();
            let file = dir.path().join("theme");
            assert_eq!(load_theme(&file), ThemeMode::System);
            for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System] {
                store_theme(&file, mode).unwrap();
                assert_eq!(load_theme(&file), mode);
            }
            std::fs::write(&file, "obsolete").unwrap();
            assert_eq!(load_theme(&file), ThemeMode::System);
        }

        #[test]
        fn stores_profiles_and_lock_under_dot_config_in_the_user_home() {
            let home = tempdir().unwrap();
            let old_dir = home.path().join(".config").join("WinProxyChange");
            std::fs::create_dir_all(&old_dir).unwrap();
            let old_state = old_dir.join("state.json");
            std::fs::write(&old_state, "old state").unwrap();

            let mut app = App::open(&config_dir(home.path())).unwrap();
            assert!(app.profiles().is_empty());
            let profile = Profile::parse("Example", "localhost", "8080", "", "").unwrap();
            app.save_profile(None, profile).unwrap();
            drop(app);

            let config = home.path().join(".config").join("win-proxy-change");
            assert!(config.join("state.json").is_file());
            assert!(config.join("app.lock").is_file());
            assert_eq!(std::fs::read_to_string(old_state).unwrap(), "old state");
            assert_eq!(
                App::open(&config_dir(home.path())).unwrap().profiles()[0].name,
                "Example"
            );
        }
    }
}

#[cfg(windows)]
fn main() -> Result<(), slint::PlatformError> {
    desktop::run()
}
